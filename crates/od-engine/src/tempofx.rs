//! Tempo FX units (two on the mixer, one Hold FX unit per channel), synced to
//! a beat clock, with exit FX.
//!
//! Each unit processes its target's interleaved stereo buffer in place:
//! Tempo FX kind → tape (history, vinyl brake, backspin, echo out) → release
//! crossfade. Buffers are allocated in [`FxUnit::new`] only.

use std::f32::consts::{PI, TAU};

use crate::command::{
    TempoFxCommand, TempoFxKind, FxTail, FxTarget, HoldFxCommand, HoldFxEffect, ExitFxKind,
};
use crate::dsp::delay::DelayLine;
use crate::dsp::pitchshift::PitchShifter;
use crate::dsp::reverb::Reverb;
use crate::dsp::smooth::Smoothed;
use crate::dsp::svf::Svf;
use crate::state::{TempoFxState, HoldFxState};

/// Beat clock for one block.
#[derive(Clone, Copy, Debug)]
pub struct BeatClock {
    pub bpm: f64,
    /// Beat position at the first frame of the block.
    pub beat: f64,
    /// Beats advanced per output frame.
    pub beats_per_frame: f64,
}

impl BeatClock {
    pub fn beat_frames(&self) -> f32 {
        if self.beats_per_frame > 0.0 {
            (1.0 / self.beats_per_frame) as f32
        } else {
            24_000.0
        }
    }
}

const PHASER_STAGES: usize = 6;
const KINDS: usize = TempoFxKind::ALL.len();
/// Wet energy per frame below which a tail counts as silent.
const QUIET: f32 = 1e-10;
const FLANGER_MAX_S: f32 = 0.02;
const SHIFT_WINDOW_S: f32 = 0.045;
/// Stretch grain length.
const GRAIN_S: f32 = 0.06;
/// Shepard sweep: band-passes one octave apart from the lowest centre.
const SHEPARD_BANDS: usize = 6;
const SHEPARD_LOW_HZ: f32 = 55.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum TapeMode {
    Brake,
    Backspin,
    EchoOut,
}

/// History ring of the unit's output; plays it back slowed down, backwards
/// or as an echo for vinyl brake, backspin and echo out.
struct Tape {
    line: DelayLine,
    mode: Option<TapeMode>,
    /// Frames the read head lags behind the newest frame.
    lag: f64,
    elapsed: f64,
    duration: f64,
    echo_period: f32,
}

impl Tape {
    fn new(frames: usize) -> Self {
        Self {
            line: DelayLine::new(frames),
            mode: None,
            lag: 0.0,
            elapsed: 0.0,
            duration: 1.0,
            echo_period: 1.0,
        }
    }

    fn start(&mut self, mode: TapeMode, beats: f32, beat_frames: f32) {
        let cap = self.line.capacity() as f64;
        let len = (beats.max(1.0 / 32.0) * beat_frames) as f64;
        self.duration = match mode {
            // The lag grows by at most the elapsed time / 2 (linear brake).
            TapeMode::Brake => len.clamp(64.0, cap * 1.8),
            // Backwards at up to 3× plus the writer moving on.
            TapeMode::Backspin => len.clamp(64.0, cap / 3.0),
            TapeMode::EchoOut => len,
        };
        self.echo_period = (beats.clamp(1.0 / 32.0, 1.0) * beat_frames).clamp(16.0, cap as f32);
        self.mode = Some(mode);
        self.lag = 0.0;
        self.elapsed = 0.0;
    }

    /// Records `x` and returns the tape output (or `x` without a mode).
    #[inline]
    fn tick(&mut self, x: [f32; 2]) -> [f32; 2] {
        let Some(mode) = self.mode else {
            self.line.push(x);
            return x;
        };
        let t = (self.elapsed / self.duration).min(1.0);
        self.elapsed += 1.0;
        match mode {
            TapeMode::Brake | TapeMode::Backspin => {
                self.line.push(x);
                let speed = if mode == TapeMode::Brake {
                    1.0 - t
                } else {
                    // 1 → −3 within 30 ms, then decelerating to a stop.
                    let swing = (self.elapsed / 1440.0).min(1.0);
                    let back = -3.0 * (1.0 - t) * (1.0 - t);
                    1.0 + (back - 1.0) * swing
                };
                let cap = (self.line.capacity() - 2) as f64;
                self.lag = (self.lag + 1.0 - speed).clamp(0.0, cap);
                // Fade over the last 15 % so the stop is click-free.
                let amp = ((1.0 - t) / 0.15).min(1.0) as f32;
                let y = self.line.read(1.0 + self.lag as f32);
                [y[0] * amp, y[1] * amp]
            }
            TapeMode::EchoOut => {
                let e = self.line.read(self.echo_period);
                self.line.push([e[0] * 0.6, e[1] * 0.6]);
                e
            }
        }
    }
}

pub struct FxUnit {
    sr: f32,
    kind: TempoFxKind,
    target: FxTarget,
    on: bool,
    level: f32,
    beats: f32,
    params: [f32; KINDS],
    param_s: f32,
    tap_bpm: Option<f32>,
    tap_beat: f64,
    last_bpm: f32,
    /// 0 = dry … 1 = effect fully engaged (on/off ramp × level).
    mix: Smoothed,
    delay: DelayLine,
    /// Glided delay time in frames (0 = not initialised).
    delay_len: f32,
    short: DelayLine,
    reverb: Reverb,
    /// Tempo reverb send high-pass state (low-pass memory), per channel.
    reverb_send_lp: [f32; 2],
    svf: Svf,
    fb_filter: [f32; 2],
    /// Low cut echo: one-pole high-pass in the feedback (last in, last out).
    hp: [[f32; 2]; 2],
    /// Stretch: read position in the capture (frames) and, per grain, where
    /// it started and how far it got.
    stretch_pos: f64,
    grains: [(f64, f32); 2],
    shepard: [Svf; SHEPARD_BANDS],
    gate: f32,
    phaser_z: [[f32; PHASER_STAGES]; 2],
    phaser_fb: [f32; 2],
    roll_buf: Vec<[f32; 2]>,
    roll_len: usize,
    roll_pos: usize,
    roll_filled: usize,
    roll_resize: bool,
    shifter: PitchShifter,
    tape: Tape,
    /// Pending tape start (computed with the block's beat length).
    tape_start: Option<(TapeMode, f32)>,
    /// The deck quantize setting: Echo Out then waits for the grid.
    quantize: bool,
    /// Quantized Echo Out pressed but not scheduled yet: its length in beats.
    echo_pending: Option<f32>,
    /// A scheduled quantized Echo Out: the beat it engages on and its
    /// length in beats.
    echo_cut: Option<(f64, f32)>,
    release: Option<ExitFxKind>,
    rel_mix: Smoothed,
    /// A tail kind is still ringing after switching off.
    ringing: bool,
    quiet_frames: f32,
    counter: usize,
    pad: HoldFxState,
    /// Remix effects: progress 0..1 of the move since switching on, its
    /// step per frame, the noise filter and generator.
    ramp: f32,
    ramp_step: f32,
    noise_svf: Svf,
    rng: u32,
    /// What rings out after switching off, its echo line, reverb and
    /// damping state; `tail_ringing` while it is audible.
    tail: FxTail,
    tail_delay: DelayLine,
    tail_reverb: Reverb,
    tail_fb: [f32; 2],
    tail_ringing: bool,
    tail_quiet: f32,
    /// A grid-locked build-up ([`TempoFxCommand::BuildUp`]).
    build: Option<BuildLock>,
    /// Panic: the whole unit fades to dry (gain 1 → 0), then every buffer
    /// is cleared.
    kill: bool,
    kill_gain: f32,
}

/// A build-up that rises until a bar line: its length in bars, and the
/// beats it runs between (`NaN` until the first block has a clock).
#[derive(Clone, Copy, Debug)]
struct BuildLock {
    bars: u8,
    start: f64,
    end: f64,
}

impl BuildLock {
    /// From `beat` to the next line of `bars` bars on the grid, or the one
    /// after when less than a bar is left.
    fn span(bars: u8, beat: f64) -> (f64, f64) {
        let len = bars.max(1) as f64 * 4.0;
        let mut end = ((beat + 1e-6) / len).floor() * len + len;
        if end - beat < 4.0 {
            end += len;
        }
        (beat, end)
    }
}

impl FxUnit {
    /// `max_seconds`: longest delay / roll / tape history.
    pub fn new(sample_rate: u32, max_seconds: f32, target: FxTarget) -> Self {
        let sr = sample_rate as f32;
        let max = (sr * max_seconds) as usize;
        Self {
            sr,
            kind: TempoFxKind::Echo,
            target,
            on: false,
            level: 0.5,
            beats: 0.75,
            params: std::array::from_fn(|i| TempoFxKind::ALL[i].default_param()),
            param_s: 0.0,
            tap_bpm: None,
            tap_beat: 0.0,
            last_bpm: 120.0,
            mix: Smoothed::new(0.0, (sr * 0.01) as u32),
            delay: DelayLine::new(max),
            delay_len: 0.0,
            short: DelayLine::new((sr * FLANGER_MAX_S) as usize + 8),
            reverb: Reverb::new(sample_rate),
            reverb_send_lp: [0.0; 2],
            svf: Svf::new(1000.0, 0.7, sr),
            fb_filter: [0.0; 2],
            hp: [[0.0; 2]; 2],
            stretch_pos: 0.0,
            grains: [(0.0, 0.0), (0.0, 0.5)],
            shepard: std::array::from_fn(|_| Svf::new(1000.0, 4.0, sr)),
            gate: 1.0,
            phaser_z: [[0.0; PHASER_STAGES]; 2],
            phaser_fb: [0.0; 2],
            roll_buf: vec![[0.0; 2]; max],
            roll_len: 0,
            roll_pos: 0,
            roll_filled: 0,
            roll_resize: false,
            shifter: PitchShifter::new((sr * SHIFT_WINDOW_S) as usize, sr),
            tape: Tape::new(max),
            tape_start: None,
            quantize: true,
            echo_pending: None,
            echo_cut: None,
            release: None,
            rel_mix: Smoothed::new(0.0, (sr * 0.008) as u32),
            ringing: false,
            quiet_frames: 0.0,
            counter: 0,
            pad: HoldFxState::default(),
            ramp: 0.0,
            ramp_step: 0.0,
            noise_svf: Svf::new(1000.0, 2.0, sr),
            rng: 0x9E37_79B9,
            tail: FxTail::Off,
            tail_delay: DelayLine::new((sr * 2.0) as usize),
            tail_reverb: Reverb::new(sample_rate),
            tail_fb: [0.0; 2],
            tail_ringing: false,
            tail_quiet: 0.0,
            build: None,
            kill: false,
            kill_gain: 1.0,
        }
    }

    /// Panic: fades the unit to dry within 5 ms, then silences every
    /// buffer (tails, exit FX, rolls) and switches it off.
    pub fn panic(&mut self) {
        self.kill = true;
        self.on = false;
        self.cancel_echo();
        self.build = None;
        self.pad.held = false;
    }

    /// The tail adds its own sound after switching off (kinds with a tail
    /// of their own ring out anyway).
    fn tail_active(&self) -> bool {
        self.tail != FxTail::Off && !self.kind.has_tail()
    }

    pub fn target(&self) -> FxTarget {
        self.target
    }

    /// Follows the deck quantize setting (quantized Echo Out).
    pub fn set_quantize(&mut self, q: bool) {
        self.quantize = q;
    }

    /// Drops a quantized Echo Out that has not engaged yet.
    fn cancel_echo(&mut self) {
        self.echo_pending = None;
        self.echo_cut = None;
    }

    fn param(&self) -> f32 {
        self.params[self.kind.index()]
    }

    fn set_kind(&mut self, k: TempoFxKind) {
        if k == self.kind {
            return;
        }
        // The long delay only ever holds gated input: clear it only while a
        // tail is still in it (rare; keeps kind changes cheap).
        if self.ringing {
            self.delay.clear();
            self.reverb.clear();
            self.ringing = false;
        }
        self.kind = k;
        self.delay_len = 0.0;
        self.svf.reset();
        self.fb_filter = [0.0; 2];
        self.hp = [[0.0; 2]; 2];
        for f in &mut self.shepard {
            f.reset();
        }
        self.gate = 1.0;
        self.phaser_z = [[0.0; PHASER_STAGES]; 2];
        self.phaser_fb = [0.0; 2];
        self.param_s = self.param();
        self.roll_filled = 0;
        self.roll_len = 0;
        self.roll_pos = 0;
        if self.on {
            self.engage();
        }
    }

    /// Effect switched on (or kind changed while on).
    fn engage(&mut self) {
        self.ramp = 0.0;
        self.stretch_pos = 0.0;
        self.grains = [(0.0, 0.0), (0.0, 0.5)];
        self.roll_filled = 0;
        self.roll_pos = 0;
        self.roll_len = 0;
        if self.kind.has_tail() {
            self.ringing = true;
        }
        if self.kind == TempoFxKind::VinylBrake && self.release.is_none() {
            self.tape_start = Some((TapeMode::Brake, self.beats));
        }
    }

    fn set_on(&mut self, on: bool) {
        if on && !self.on {
            self.on = true;
            self.engage();
        }
        if !on {
            self.build = None;
        }
        self.on = on;
        if on && self.tail_active() {
            self.tail_ringing = true;
        }
    }

    fn set_release(&mut self, kind: ExitFxKind, beats: f32, on: bool) {
        if on {
            self.on = false;
            self.cancel_echo();
            self.release = Some(kind);
            if kind == ExitFxKind::EchoOut && self.quantize {
                // Scheduled on the grid by the next block (unless the clock
                // does not advance: then it starts at once).
                self.echo_pending = Some(beats);
                self.tape_start = None;
            } else {
                let mode = match kind {
                    ExitFxKind::VinylBrake => TapeMode::Brake,
                    ExitFxKind::Backspin => TapeMode::Backspin,
                    ExitFxKind::EchoOut => TapeMode::EchoOut,
                };
                self.tape_start = Some((mode, beats));
            }
            self.rel_mix.set(1.0);
        } else if self.echo_pending.is_some() || self.echo_cut.is_some() {
            // Let go before the quantized Echo Out engaged: nothing happened.
            self.cancel_echo();
            self.release = None;
            self.rel_mix.reset(0.0);
        } else if self.release.is_some() {
            self.rel_mix.set(0.0);
        }
    }

    pub fn apply(&mut self, cmd: TempoFxCommand) {
        match cmd {
            TempoFxCommand::SetKind(k) => self.set_kind(k),
            TempoFxCommand::SetTarget(t) => self.target = t,
            TempoFxCommand::SetOn(on) => self.set_on(on),
            TempoFxCommand::SetLevel(l) => self.level = l.clamp(0.0, 1.0),
            TempoFxCommand::SetBeats(b) => {
                let b = b.clamp(1.0 / 32.0, 16.0);
                if b != self.beats {
                    self.beats = b;
                    self.roll_resize = true;
                }
            }
            TempoFxCommand::SetParam(p) => self.params[self.kind.index()] = p.clamp(-1.0, 1.0),
            TempoFxCommand::SetTapBpm(b) => self.tap_bpm = b.map(|b| b.clamp(40.0, 300.0)),
            TempoFxCommand::Release { kind, beats, on } => self.set_release(kind, beats, on),
            TempoFxCommand::SetTail(t) => {
                self.tail = t;
                if t == FxTail::Off {
                    self.tail_ringing = false;
                    self.tail_delay.clear();
                    self.tail_reverb.clear();
                } else if self.on && self.tail_active() {
                    self.tail_ringing = true;
                }
            }
            TempoFxCommand::BuildUp { bars } => {
                if bars == 0 {
                    if self.build.is_some() {
                        self.set_on(false);
                    }
                    self.build = None;
                } else {
                    self.set_kind(TempoFxKind::BuildUp);
                    self.set_on(false);
                    self.set_on(true);
                    self.build = Some(BuildLock {
                        bars,
                        start: f64::NAN,
                        end: f64::NAN,
                    });
                }
            }
        }
    }

    /// Hold FX (units owned by a channel).
    pub fn apply_pad(&mut self, cmd: HoldFxCommand) {
        match cmd {
            HoldFxCommand::Press(p) => {
                self.pad = HoldFxState {
                    held: true,
                    preset: Some(p),
                };
                match p.effect {
                    HoldFxEffect::Beat(kind) => {
                        if self.release.is_some() {
                            self.rel_mix.set(0.0);
                        }
                        self.set_kind(kind);
                        self.params[kind.index()] = p.param.clamp(-1.0, 1.0);
                        self.param_s = self.param();
                        self.level = p.level.clamp(0.0, 1.0);
                        self.beats = p.beats.clamp(1.0 / 32.0, 16.0);
                        self.set_on(false);
                        self.set_on(true);
                    }
                    HoldFxEffect::Release(kind) => self.set_release(kind, p.beats, true),
                }
            }
            HoldFxCommand::Release => {
                self.pad.held = false;
                if self.release.is_some() {
                    self.set_release(ExitFxKind::EchoOut, 1.0, false);
                }
                self.set_on(false);
            }
        }
    }

    pub fn pad_state(&self) -> HoldFxState {
        self.pad
    }

    pub fn state(&self) -> TempoFxState {
        TempoFxState {
            kind: self.kind,
            target: self.target,
            on: self.on,
            level: self.level,
            beats: self.beats,
            param: self.param(),
            tap_bpm: self.tap_bpm,
            bpm: self.last_bpm,
            release: self.release,
            ringing: !self.on && (self.ringing || self.tail_ringing || self.release.is_some()),
            tail: self.tail,
            build_bars: self.build.map_or(0, |b| b.bars),
            build_progress: if self.build.is_some() { self.ramp } else { 0.0 },
            build_bars_left: self
                .build
                .filter(|b| b.end.is_finite())
                .map_or(-1.0, |b| ((b.end - self.tap_beat).max(0.0) / 4.0) as f32),
        }
    }

    pub fn is_idle(&self) -> bool {
        !self.on
            && self.mix.is_settled()
            && self.mix.current() == 0.0
            && !self.ringing
            && !self.tail_ringing
            && !self.kill
            && self.release.is_none()
            && self.tape_start.is_none()
    }

    /// Processes interleaved stereo in place.
    pub fn process(&mut self, buf: &mut [f32], clock_in: &BeatClock) {
        let clock = match self.tap_bpm {
            Some(bpm) => {
                let bpf = bpm as f64 / 60.0 / self.sr as f64;
                BeatClock {
                    bpm: bpm as f64,
                    beat: self.tap_beat,
                    beats_per_frame: bpf,
                }
            }
            None => *clock_in,
        };
        let frames = buf.len() / 2;
        self.tap_beat = clock.beat + clock.beats_per_frame * frames as f64;
        self.last_bpm = clock.bpm as f32;
        self.mix.set(if self.on { self.level } else { 0.0 });
        if self.is_idle() {
            // Keep the history for backspin, and the short buffers current
            // so switching on later starts from continuous audio (no click).
            for f in buf.as_chunks_mut::<2>().0 {
                let x = [f[0], f[1]];
                self.tape.line.push(x);
                self.short.push(x);
                self.shifter.push(x);
            }
            return;
        }
        let beat_frames = clock.beat_frames();
        if let Some((mode, beats)) = self.tape_start.take() {
            self.tape.start(mode, beats, beat_frames);
        }
        // Quantized Echo Out: the nearest beat line is the target; the dry
        // signal keeps playing and being recorded until the echo length
        // after it, so the target beat is caught instead of the one before.
        if let Some(beats) = self.echo_pending.take() {
            if !self.quantize || clock.beats_per_frame <= 0.0 {
                self.tape.start(TapeMode::EchoOut, beats, beat_frames);
            } else {
                let echo_beats = beats.clamp(1.0 / 32.0, 1.0) as f64;
                let cut = clock.beat.round() + echo_beats;
                if clock.beat >= cut {
                    self.tape.start(TapeMode::EchoOut, beats, beat_frames);
                } else {
                    self.echo_cut = Some((cut, beats));
                }
            }
        }
        let cap = self.delay.capacity() as f32;
        let target_len = (self.beats * beat_frames).clamp(16.0, cap);
        let glide_s = if self.kind == TempoFxKind::Spiral {
            0.35
        } else {
            0.03
        };
        let glide = 1.0 - (-1.0 / (self.sr * glide_s)).exp();
        if self.delay_len <= 0.0 {
            self.delay_len = target_len;
        }
        if self.roll_resize {
            self.roll_resize = false;
            let len = (target_len as usize).clamp(16, self.roll_buf.len());
            match self.kind {
                TempoFxKind::SlipRoll => {
                    self.roll_filled = 0;
                    self.roll_pos = 0;
                    self.roll_len = len;
                }
                TempoFxKind::Roll | TempoFxKind::ReverseRoll if self.roll_len > 0 => {
                    self.roll_len = len;
                    self.roll_pos %= len;
                }
                _ => {}
            }
        }
        self.ramp_step = 1.0 / (self.beats * beat_frames).max(1.0);
        // A grid-locked build-up: the ramp follows the beat to its bar line.
        if let Some(b) = self.build.as_mut() {
            if !b.start.is_finite() {
                (b.start, b.end) = BuildLock::span(b.bars, clock.beat);
            }
            let span = (b.end - b.start).max(1.0);
            self.ramp = ((clock.beat - b.start) / span).clamp(0.0, 1.0) as f32;
            self.ramp_step = (clock.beats_per_frame / span) as f32;
        }
        let tail_on = self.tail_active();
        let tail_len = (self.beats.clamp(0.25, 1.0) * beat_frames).clamp(16.0, self.tail_delay.capacity() as f32 - 2.0);
        let kill_step = 1.0 / (self.sr * 0.005);
        let level = self.level.max(1e-3);
        let param_a = 1.0 - (-1.0 / (self.sr * 0.02)).exp();
        let param_t = self.param();
        let mut wet_energy = 0.0f32;
        for (i, f) in buf.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let m = self.mix.next();
            self.param_s += (param_t - self.param_s) * param_a;
            self.delay_len += (target_len - self.delay_len) * glide;
            let beat = clock.beat + i as f64 * clock.beats_per_frame;
            if let Some((cut, beats)) = self.echo_cut
                && beat >= cut
            {
                self.echo_cut = None;
                self.tape.start(TapeMode::EchoOut, beats, beat_frames);
            }
            // LFO phase locked to the beat, cycle = `beats` beats.
            let phase = ((beat / self.beats as f64).rem_euclid(1.0)) as f32;
            let x = [f[0], f[1]];
            let (y, wet) = self.kind_frame(x, m, phase);
            if !matches!(self.kind, TempoFxKind::Flanger | TempoFxKind::Jet) {
                self.short.push(x);
            }
            if !matches!(self.kind, TempoFxKind::Pitch | TempoFxKind::Helix) {
                self.shifter.push(x);
            }
            wet_energy += wet[0] * wet[0] + wet[1] * wet[1];
            let t = self.tape.tick(y);
            let mut out = y;
            if self.kind == TempoFxKind::VinylBrake {
                out = [y[0] + (t[0] - y[0]) * m, y[1] + (t[1] - y[1]) * m];
            }
            if self.release.is_some() {
                let r = self.rel_mix.next();
                out = [out[0] + (t[0] - out[0]) * r, out[1] + (t[1] - out[1]) * r];
            }
            // Tail: fed with the effect's sound while it is engaged, heard
            // once it lets go (`g` falls with the on / off ramp).
            if tail_on && self.tail_ringing {
                let g = (m / level).clamp(0.0, 1.0);
                let send = [out[0] * g, out[1] * g];
                let w = match self.tail {
                    FxTail::Echo => {
                        let wet = self.tail_delay.read(tail_len);
                        for ch in 0..2 {
                            self.tail_fb[ch] += (wet[ch] - self.tail_fb[ch]) * 0.5;
                        }
                        self.tail_delay.push([
                            send[0] + self.tail_fb[0] * 0.55,
                            send[1] + self.tail_fb[1] * 0.55,
                        ]);
                        self.tail_fb
                    }
                    _ => {
                        self.tail_reverb.room = 0.88;
                        self.tail_reverb.damp = 0.46;
                        let r = self.tail_reverb.process(send);
                        [r[0] * 2.3, r[1] * 2.3]
                    }
                };
                let heard = 1.0 - g;
                out = [out[0] + w[0] * heard, out[1] + w[1] * heard];
                wet_energy += (w[0] * w[0] + w[1] * w[1]) * heard;
            }
            if self.kill {
                out = [x[0] + (out[0] - x[0]) * self.kill_gain, x[1] + (out[1] - x[1]) * self.kill_gain];
                self.kill_gain = (self.kill_gain - kill_step).max(0.0);
            }
            f[0] = out[0];
            f[1] = out[1];
        }
        // Panic finished fading: silence everything that could still sound.
        if self.kill && self.kill_gain <= 0.0 {
            self.silence();
        }
        // The build-up reached its bar line: off for the drop.
        if self.build.is_some_and(|b| clock.beat + clock.beats_per_frame * frames as f64 >= b.end) {
            self.set_on(false);
        }
        // The tail went quiet.
        if self.tail_ringing && !self.on {
            if !tail_on {
                self.tail_ringing = false;
            } else if self.mix.current() == 0.0 && wet_energy / frames.max(1) as f32 <= QUIET {
                self.tail_quiet += frames as f32;
                if self.tail_quiet > tail_len + 4096.0 {
                    self.tail_ringing = false;
                    self.tail_quiet = 0.0;
                }
            } else {
                self.tail_quiet = 0.0;
            }
        }
        // Release finished fading back to dry.
        if self.release.is_some() && self.rel_mix.is_settled() && self.rel_mix.current() == 0.0 {
            self.release = None;
            self.tape.mode = None;
        }
        if !self.on
            && self.mix.current() == 0.0
            && self.kind == TempoFxKind::VinylBrake
            && self.release.is_none()
        {
            self.tape.mode = None;
        }
        // Tail detection: silent for longer than the delay time.
        if self.ringing && !self.on {
            if wet_energy / frames.max(1) as f32 <= QUIET {
                self.quiet_frames += frames as f32;
            } else {
                self.quiet_frames = 0.0;
            }
            if self.quiet_frames > self.delay_len + 2048.0 {
                self.ringing = false;
                self.quiet_frames = 0.0;
            }
        } else {
            self.quiet_frames = 0.0;
        }
    }

    /// After a panic: every buffer empty, the unit off and dry.
    fn silence(&mut self) {
        self.kill = false;
        self.kill_gain = 1.0;
        self.on = false;
        self.mix.reset(0.0);
        self.rel_mix.reset(0.0);
        self.release = None;
        self.tape.mode = None;
        self.tape_start = None;
        self.cancel_echo();
        self.delay.clear();
        self.reverb.clear();
        self.tail_delay.clear();
        self.tail_reverb.clear();
        self.tail_fb = [0.0; 2];
        self.fb_filter = [0.0; 2];
        self.ringing = false;
        self.tail_ringing = false;
        self.quiet_frames = 0.0;
        self.tail_quiet = 0.0;
        self.roll_filled = 0;
        self.roll_len = 0;
        self.roll_pos = 0;
        self.ramp = 0.0;
    }

    /// One frame of the Tempo FX kind: `(output, wet part for tail tracking)`.
    #[inline]
    fn kind_frame(&mut self, x: [f32; 2], m: f32, phase: f32) -> ([f32; 2], [f32; 2]) {
        let d = self.delay_len;
        match self.kind {
            TempoFxKind::Echo | TempoFxKind::Delay => {
                let wet = self.delay.read(d);
                let fb = if self.kind == TempoFxKind::Echo {
                    0.55
                } else {
                    0.0
                };
                let mut w = [0.0; 2];
                for ch in 0..2 {
                    // Gentle damping in the feedback path.
                    self.fb_filter[ch] += (wet[ch] - self.fb_filter[ch]) * 0.45;
                    w[ch] = self.fb_filter[ch];
                }
                // Input gated by `m` so tails ring out after switching off.
                self.delay
                    .push([x[0] * m + w[0] * fb, x[1] * m + w[1] * fb]);
                ([x[0] + w[0], x[1] + w[1]], w)
            }
            TempoFxKind::PingPong => {
                let wet = self.delay.read(d);
                let mono = (x[0] + x[1]) * 0.5 * m;
                // Left repeats after d, then crosses to the right after 2d …
                self.delay.push([mono + wet[1] * 0.6, wet[0] * 0.75]);
                ([x[0] + wet[0], x[1] + wet[1]], wet)
            }
            TempoFxKind::Reverb => {
                // PARAM is the depth / build-up intensity: turning it up
                // lengthens the tail from a compact room (~1.2 s) through a
                // rich hall (~3 s at the centre) to a huge wash (~11 s),
                // opens the brightness and lifts the send high-pass so the
                // kick never muddies the build-up. The level stays even.
                let depth = ((self.param_s + 1.0) * 0.5).clamp(0.0, 1.0);
                let mut t60 = if depth <= 0.5 {
                    1.2 * (3.1f32 / 1.2).powf(depth * 2.0)
                } else {
                    3.1 * (11.0f32 / 3.1).powf((depth - 0.5) * 2.0)
                };
                // The beat length sets the size, gently around the default.
                let size = (self.beats / 4.0).clamp(0.0, 1.0);
                t60 *= 0.88 + 0.28 * size;
                // `room` is the former comb feedback for this decay time.
                const REF_DELAY_S: f32 = 1409.75 / 44_100.0;
                self.reverb.room = 0.001f32.powf(REF_DELAY_S / t60).clamp(0.5, 0.9935);
                self.reverb.damp = (0.52 - 0.40 * depth).clamp(0.08, 0.9);
                // Send high-pass, ~120 Hz .. ~320 Hz as PARAM rises.
                let fc = 120.0 * (320.0f32 / 120.0).powf(depth);
                let hp = (1.0 - (-TAU * fc / self.sr).exp()).clamp(0.0, 1.0);
                // Level stays subtle through the lower quarter, then opens.
                let shaped = m.powf(1.7);
                let mut send = [0.0f32; 2];
                for ch in 0..2 {
                    let v = x[ch] * shaped;
                    let lp = self.reverb_send_lp[ch] + hp * (v - self.reverb_send_lp[ch]);
                    let lp = if lp.abs() < 1.0e-18 { 0.0 } else { lp };
                    self.reverb_send_lp[ch] = lp;
                    send[ch] = v - lp;
                }
                let wet = self.reverb.process(send);
                // Longer decays store more energy: normalise to the centre
                // depth so PARAM builds density, not loudness.
                let norm = (3.1 / t60).sqrt().clamp(0.45, 1.7);
                let gain = 2.0 * norm;
                // Gentle soft limiter on the wet output.
                let soft = |v: f32| 1.15 * (v / 1.15).tanh();
                let w = [soft(wet[0] * gain), soft(wet[1] * gain)];
                ([x[0] + w[0], x[1] + w[1]], w)
            }
            TempoFxKind::Spiral => {
                let wet = self.delay.read(d);
                for ch in 0..2 {
                    self.fb_filter[ch] += (wet[ch] - self.fb_filter[ch]) * 0.3;
                }
                let [a, b] = self.fb_filter;
                let fb = 0.72;
                self.delay.push([
                    x[0] * m + (0.8 * a + 0.2 * b) * fb,
                    x[1] * m + (0.8 * b + 0.2 * a) * fb,
                ]);
                ([x[0] + a, x[1] + b], [a, b])
            }
            TempoFxKind::Helix => {
                let wet = self.delay.read(d);
                let ratio = 2f32.powf(self.param_s);
                let shifted = self.shifter.process(wet, ratio);
                self.delay
                    .push([x[0] * m + shifted[0] * 0.7, x[1] * m + shifted[1] * 0.7]);
                ([x[0] + wet[0], x[1] + wet[1]], wet)
            }
            TempoFxKind::Flanger => {
                let lfo = 0.5 - 0.5 * (phase * TAU).cos();
                let dd = self.sr * (0.0005 + 0.006 * lfo);
                let wet = self.short.read(dd);
                self.short.push([x[0] + wet[0] * 0.6, x[1] + wet[1] * 0.6]);
                let y = [
                    x[0] * (1.0 - 0.5 * m) + wet[0] * m,
                    x[1] * (1.0 - 0.5 * m) + wet[1] * m,
                ];
                (y, [0.0; 2])
            }
            TempoFxKind::Phaser => {
                let lfo = 0.5 - 0.5 * (phase * TAU).cos();
                let fc = 200.0 * (16.0f32).powf(lfo);
                let t = (PI * fc / self.sr).tan();
                let a = (t - 1.0) / (t + 1.0);
                let mut y = [0.0; 2];
                for ch in 0..2 {
                    let mut v = x[ch] + self.phaser_fb[ch] * 0.5;
                    for s in 0..PHASER_STAGES {
                        let z = self.phaser_z[ch][s];
                        let out = a * v + z;
                        self.phaser_z[ch][s] = v - a * out;
                        v = out;
                    }
                    self.phaser_fb[ch] = v;
                    y[ch] = x[ch] * (1.0 - 0.5 * m) + v * m;
                }
                (y, [0.0; 2])
            }
            TempoFxKind::Roll | TempoFxKind::SlipRoll => {
                if self.roll_len == 0 {
                    self.roll_len = (d as usize).clamp(16, self.roll_buf.len());
                }
                let y = if self.roll_filled < self.roll_len {
                    self.roll_buf[self.roll_filled] = x;
                    self.roll_filled += 1;
                    x
                } else {
                    let r = self.roll_buf[self.roll_pos];
                    self.roll_pos += 1;
                    if self.roll_pos >= self.roll_len {
                        self.roll_pos = 0;
                    }
                    r
                };
                (Self::blend(x, y, m), [0.0; 2])
            }
            TempoFxKind::Filter => {
                if self.counter == 0 {
                    let lfo = 0.5 - 0.5 * (phase * TAU).cos();
                    let fc = if self.param_s > 0.0 {
                        40.0 * (150.0f32).powf(lfo)
                    } else {
                        150.0 * (100.0f32).powf(1.0 - lfo)
                    };
                    self.svf.set(fc, 1.6, self.sr);
                }
                self.counter = (self.counter + 1) % 16;
                let hp = self.param_s > 0.0;
                let a = self.svf.tick(0, x[0]);
                let b = self.svf.tick(1, x[1]);
                let y = if hp { [a.high, b.high] } else { [a.low, b.low] };
                (Self::blend(x, y, m), [0.0; 2])
            }
            TempoFxKind::Trans => {
                let target = if phase < 0.5 { 1.0 } else { 0.0 };
                // 1 ms edges.
                self.gate += (target - self.gate) * (1.0 / (self.sr * 0.001)).min(1.0);
                let g = self.gate;
                (Self::blend(x, [x[0] * g, x[1] * g], m), [0.0; 2])
            }
            TempoFxKind::Pitch => {
                let y = self.shifter.process(x, 2f32.powf(self.param_s));
                (Self::blend(x, y, m), [0.0; 2])
            }
            // Mixed with the tape output in `process`.
            TempoFxKind::VinylBrake => (x, [0.0; 2]),
            TempoFxKind::BuildUp | TempoFxKind::Breakdown => {
                if self.on {
                    self.ramp = (self.ramp + self.ramp_step).min(1.0);
                }
                let r = self.ramp;
                let up = self.kind == TempoFxKind::BuildUp;
                if self.counter == 0 {
                    // Build-up: the cut climbs 40 Hz → 1.6 kHz; breakdown:
                    // the top closes 16 kHz → 350 Hz (exponential sweeps).
                    let fc = if up {
                        40.0 * 40.0f32.powf(r)
                    } else {
                        16_000.0 * (350.0f32 / 16_000.0).powf(r)
                    };
                    self.svf.set(fc, 0.9, self.sr);
                    self.noise_svf.set(400.0 * 25.0f32.powf(r), 3.0, self.sr);
                }
                self.counter = (self.counter + 1) % 16;
                let a = self.svf.tick(0, x[0]);
                let b = self.svf.tick(1, x[1]);
                let y = if up {
                    // White noise through a rising band-pass, louder as it climbs.
                    self.rng ^= self.rng << 13;
                    self.rng ^= self.rng >> 17;
                    self.rng ^= self.rng << 5;
                    let n = (self.rng as f32 / u32::MAX as f32) * 2.0 - 1.0;
                    let nb = self.noise_svf.tick(0, n).band;
                    let amount = 0.35 * r * r * (1.0 + self.param_s).clamp(0.0, 2.0);
                    [a.high + nb * amount, b.high + nb * amount]
                } else {
                    let g = 1.0 - 0.4 * r;
                    [a.low * g, b.low * g]
                };
                (Self::blend(x, y, m), [0.0; 2])
            }
            TempoFxKind::LowCutEcho => self.low_cut_echo(x, m, d),
            TempoFxKind::MultiTap => self.multi_tap(x, m, d),
            TempoFxKind::Jet => self.jet(x, m, phase),
            TempoFxKind::Stretch => self.stretch(x, m, d),
            TempoFxKind::ShepardSaw => self.shepard(x, m, phase, true),
            TempoFxKind::ShepardTri => self.shepard(x, m, phase, false),
            TempoFxKind::ReverseRoll => {
                if self.roll_len == 0 {
                    self.roll_len = (d as usize).clamp(16, self.roll_buf.len());
                    self.roll_pos = self.roll_len;
                }
                let y = if self.roll_filled < self.roll_len {
                    self.roll_buf[self.roll_filled] = x;
                    self.roll_filled += 1;
                    x
                } else {
                    // Backwards through the capture, wrapping at its start.
                    if self.roll_pos == 0 {
                        self.roll_pos = self.roll_len;
                    }
                    self.roll_pos -= 1;
                    self.roll_buf[self.roll_pos]
                };
                (Self::blend(x, y, m), [0.0; 2])
            }
        }
    }

    /// Low cut echo: an echo with a one-pole high-pass on what goes round
    /// again, so each repeat is thinner than the one before.
    fn low_cut_echo(&mut self, x: [f32; 2], m: f32, d: f32) -> ([f32; 2], [f32; 2]) {
        let wet = self.delay.read(d);
        let fc = 200.0 * 8f32.powf((self.param_s + 1.0) * 0.5);
        let a = 1.0 / (1.0 + TAU * fc / self.sr);
        let mut fb = [0.0; 2];
        for ch in 0..2 {
            let [last_in, last_out] = self.hp[ch];
            let y = a * (last_out + wet[ch] - last_in);
            self.hp[ch] = [wet[ch], y];
            fb[ch] = y;
        }
        self.delay.push([x[0] * m + fb[0] * 0.6, x[1] * m + fb[1] * 0.6]);
        ([x[0] + wet[0], x[1] + wet[1]], wet)
    }

    /// Multi tap: four taps across `d`, alternating sides, the last one fed
    /// back softly.
    fn multi_tap(&mut self, x: [f32; 2], m: f32, d: f32) -> ([f32; 2], [f32; 2]) {
        const TAPS: [(f32, f32, usize); 4] = [(0.25, 0.35, 0), (0.5, 0.45, 1), (0.75, 0.55, 0), (1.0, 0.65, 1)];
        let mut w = [0.0; 2];
        for (at, gain, side) in TAPS {
            let t = self.delay.read((d * at).max(2.0));
            let mono = (t[0] + t[1]) * 0.5;
            w[side] += mono * gain;
            w[1 - side] += mono * gain * 0.35;
        }
        let last = self.delay.read(d);
        self.delay.push([x[0] * m + last[0] * 0.3, x[1] * m + last[1] * 0.3]);
        ([x[0] + w[0], x[1] + w[1]], w)
    }

    /// Jet: a resonant flanger with a short, bright sweep.
    fn jet(&mut self, x: [f32; 2], m: f32, phase: f32) -> ([f32; 2], [f32; 2]) {
        let tri = 1.0 - (2.0 * phase - 1.0).abs();
        let dd = self.sr * (0.0002 + 0.0035 * tri);
        let wet = self.short.read(dd);
        self.short.push([x[0] + wet[0] * 0.82, x[1] + wet[1] * 0.82]);
        let y = [
            x[0] * (1.0 - 0.5 * m) + wet[0] * 0.6 * m,
            x[1] * (1.0 - 0.5 * m) + wet[1] * 0.6 * m,
        ];
        (y, [0.0; 2])
    }

    /// Stretch: records from switching on (into the roll buffer) and plays
    /// it back slower with two overlapping grains, so the pitch stays.
    fn stretch(&mut self, x: [f32; 2], m: f32, d: f32) -> ([f32; 2], [f32; 2]) {
        if self.roll_len == 0 {
            self.roll_len = (d.max(self.sr * GRAIN_S * 4.0) as usize).clamp(16, self.roll_buf.len());
        }
        if self.roll_filled < self.roll_len {
            self.roll_buf[self.roll_filled] = x;
            self.roll_filled += 1;
        }
        let len = self.roll_len as f64;
        let filled = self.roll_filled.max(1);
        let grain = (self.sr * GRAIN_S).max(8.0);
        let speed = 0.5 + 0.25 * self.param_s as f64;
        let mut y = [0.0; 2];
        for g in &mut self.grains {
            if g.1 >= 1.0 {
                *g = (self.stretch_pos, g.1 - 1.0);
            }
            let k = g.1 * grain;
            let i = ((g.0 + k as f64) % len) as usize;
            let s = self.roll_buf[i.min(filled - 1)];
            // Hann windows half a grain apart sum to one.
            let w = 0.5 - 0.5 * (g.1 * TAU).cos();
            y[0] += s[0] * w;
            y[1] += s[1] * w;
            g.1 += 1.0 / grain;
        }
        self.stretch_pos = (self.stretch_pos + speed) % len;
        (Self::blend(x, y, m), [0.0; 2])
    }

    /// Shepard sweep: octave-spaced band-passes moving together, each faded
    /// by a bell over the octaves so the bank seems to keep rising (`saw`)
    /// or to swing up and down.
    fn shepard(&mut self, x: [f32; 2], m: f32, phase: f32, saw: bool) -> ([f32; 2], [f32; 2]) {
        let s = if saw { phase } else { 1.0 - (2.0 * phase - 1.0).abs() };
        let mid = (SHEPARD_BANDS as f32 - 1.0) * 0.5;
        let mut y = [0.0; 2];
        for (i, f) in self.shepard.iter_mut().enumerate() {
            let pos = i as f32 + s;
            if self.counter == 0 {
                f.set(SHEPARD_LOW_HZ * 2f32.powf(pos), 4.0, self.sr);
            }
            let w = (-(pos - mid) * (pos - mid) / 2.88).exp();
            y[0] += f.tick(0, x[0]).band * w;
            y[1] += f.tick(1, x[1]).band * w;
        }
        self.counter = (self.counter + 1) % 16;
        (Self::blend(x, [y[0] * 1.6, y[1] * 1.6], m), [0.0; 2])
    }

    #[inline]
    fn blend(x: [f32; 2], y: [f32; 2], m: f32) -> [f32; 2] {
        [x[0] + (y[0] - x[0]) * m, x[1] + (y[1] - x[1]) * m]
    }
}
