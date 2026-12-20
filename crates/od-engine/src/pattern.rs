//! Pattern Players: one per MX2 deck, eight kit voices, a bank of whole-kit
//! grooves, locked to a continuous master clock. A deck loop, cue or jump
//! does not rewind that clock, so the pattern keeps its full length.
//!
//! CREATE writes grooves into the bank. Play starts on the next beat; a
//! groove change while playing waits for the next bar. Each player keeps
//! its own kit, sample, steps, pitch, decay and volume, so deck 1 never
//! overwrites deck 2.

use std::sync::Arc;

use crate::command::PatternCommand;
use crate::config::{PATTERN_GROOVES, PATTERN_PLAYERS, PATTERN_SAMPLES, SEQ_STEPS, SEQ_SWING_MAX};
use crate::dsp::smooth::Smoothed;
use crate::rt::RtCtx;
use crate::state::PatternPlayerState;
use crate::tempofx::BeatClock;
use crate::track::SampleData;

/// Declick fade length in frames.
const FADE: u32 = 128;

#[derive(Clone, Copy, Debug, Default)]
struct Tail {
    pos: f64,
    remaining: u32,
}

struct Voice {
    data: Option<Arc<SampleData>>,
    playing: bool,
    pos: f64,
    tail: Tail,
}

struct Groove {
    steps: [u16; PATTERN_SAMPLES],
    swing: f32,
    half_time: bool,
}

impl Groove {
    fn empty() -> Self {
        Self {
            steps: [0; PATTERN_SAMPLES],
            swing: 0.0,
            half_time: false,
        }
    }

    fn filled(&self) -> bool {
        self.steps.iter().any(|&m| m != 0)
    }
}

struct Player {
    voices: [Voice; PATTERN_SAMPLES],
    grooves: [Groove; PATTERN_GROOVES],
    kit: u8,
    sample: u8,
    groove: u8,
    pending_groove: Option<u8>,
    pitch: [f32; PATTERN_SAMPLES],
    decay: [u8; PATTERN_SAMPLES],
    volume: Smoothed,
    playing: bool,
    waiting: bool,
    origin: f64,
    origin_now: bool,
    start_beat: Option<f64>,
    last_step: f64,
    step: u8,
    page: u8,
    last_beat: f64,
}

/// Two independent Pattern Players.
pub struct PatternPlayers {
    players: [Player; PATTERN_PLAYERS],
}

fn steps_per_beat(half_time: bool) -> f64 {
    if half_time { 2.0 } else { 4.0 }
}

fn step_beat(n: f64, swing: f64, half_time: bool) -> f64 {
    let late = if (n as i64).rem_euclid(2) == 1 { swing } else { 0.0 };
    (n + late) / steps_per_beat(half_time)
}

#[inline]
fn hermite(xm1: f32, x0: f32, x1: f32, x2: f32, t: f32) -> f32 {
    let c1 = 0.5 * (x1 - xm1);
    let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
    ((c3 * t + c2) * t + c1) * t + x0
}

#[inline]
fn frame_at(s: &[f32], pos: f64) -> [f32; 2] {
    let total = (s.len() / 2) as isize;
    let ip = pos.floor();
    let t = (pos - ip) as f32;
    let i = ip as isize;
    if t == 0.0 && i >= 0 && i < total {
        let k = i as usize * 2;
        return [s[k], s[k + 1]];
    }
    let get = |j: isize, c: usize| -> f32 {
        if j >= 0 && j < total {
            s[j as usize * 2 + c]
        } else {
            0.0
        }
    };
    let mut out = [0.0; 2];
    for (c, o) in out.iter_mut().enumerate() {
        *o = hermite(get(i - 1, c), get(i, c), get(i + 1, c), get(i + 2, c), t);
    }
    out
}

fn offset_of(b: f64, clock: &BeatClock) -> usize {
    ((b - clock.beat) / clock.beats_per_frame - 1e-6)
        .ceil()
        .max(0.0) as usize
}

fn pitch_speed(semitones: f32) -> f64 {
    if !semitones.is_finite() {
        return 1.0;
    }
    (semitones as f64 / 12.0).exp2()
}

impl Voice {
    fn empty() -> Self {
        Self {
            data: None,
            playing: false,
            pos: 0.0,
            tail: Tail::default(),
        }
    }

    fn start(&mut self) {
        if self.data.is_none() {
            return;
        }
        if self.playing {
            self.tail = Tail {
                pos: self.pos,
                remaining: FADE,
            };
        }
        self.playing = true;
        self.pos = 0.0;
    }

    fn stop(&mut self) {
        if self.playing {
            self.tail = Tail {
                pos: self.pos,
                remaining: FADE,
            };
        }
        self.playing = false;
    }

    fn render(&mut self, out: &mut [f32], gain: f32, speed: f64) {
        let Some(d) = &self.data else {
            self.playing = false;
            self.tail.remaining = 0;
            return;
        };
        let total = d.frames() as f64;
        if total <= 0.0 {
            self.playing = false;
            self.tail.remaining = 0;
            return;
        }
        for f in out.as_chunks_mut::<2>().0 {
            if self.tail.remaining > 0 {
                let w = self.tail.remaining as f32 / FADE as f32;
                if self.tail.pos < total {
                    let v = frame_at(&d.samples, self.tail.pos);
                    f[0] += v[0] * gain * w;
                    f[1] += v[1] * gain * w;
                }
                self.tail.pos += speed;
                self.tail.remaining -= 1;
            }
            if self.playing {
                if self.pos >= total {
                    self.playing = false;
                    continue;
                }
                let v = frame_at(&d.samples, self.pos);
                f[0] += v[0] * gain;
                f[1] += v[1] * gain;
                self.pos += speed;
            }
        }
    }
}

impl Player {
    fn new(sample_rate: u32) -> Self {
        let ramp = (sample_rate as f32 * 0.01) as u32;
        Self {
            voices: std::array::from_fn(|_| Voice::empty()),
            grooves: std::array::from_fn(|_| Groove::empty()),
            kit: 0,
            sample: 0,
            groove: 0,
            pending_groove: None,
            pitch: [0.0; PATTERN_SAMPLES],
            decay: [50; PATTERN_SAMPLES],
            volume: Smoothed::new(1.0, ramp),
            playing: false,
            waiting: false,
            origin: 0.0,
            origin_now: false,
            start_beat: None,
            last_step: -1e9,
            step: 0,
            page: 0,
            last_beat: 0.0,
        }
    }

    fn live(&self) -> &Groove {
        &self.grooves[self.groove as usize]
    }

    fn live_mut(&mut self) -> &mut Groove {
        &mut self.grooves[self.groove as usize]
    }

    fn apply_groove(&mut self, g: u8) {
        let half = self.live().half_time;
        self.groove = g;
        self.pending_groove = None;
        if half != self.live().half_time {
            self.last_step = -1e9;
        }
    }

    fn rate(&self) -> f64 {
        steps_per_beat(self.live().half_time)
    }

    fn swing(&self) -> f64 {
        f64::from(self.live().swing)
    }

    fn step_beat(&self, n: f64) -> f64 {
        self.origin + step_beat(n, self.swing(), self.live().half_time)
    }

    fn first_step_from(&self, b: f64) -> f64 {
        let x = (b - self.origin) * self.rate();
        let k = (x - 1e-9).ceil();
        let prev = k - 1.0;
        let swung = (prev as i64).rem_euclid(2) == 1 && prev + self.swing() >= x - 1e-9;
        if self.swing() > 0.0 && swung {
            prev
        } else {
            k
        }
    }

    fn apply(&mut self, cmd: PatternCommand, ctx: &mut RtCtx) {
        match cmd {
            PatternCommand::Load { sample, data } => {
                if let Some(v) = self.voices.get_mut(sample) {
                    if let Some(old) = v.data.replace(data) {
                        ctx.dispose_sample(old);
                    }
                    v.playing = false;
                    v.tail.remaining = 0;
                    v.pos = 0.0;
                } else {
                    ctx.dispose_sample(data);
                }
            }
            PatternCommand::Unload { sample } => {
                if let Some(v) = self.voices.get_mut(sample) {
                    if let Some(old) = v.data.take() {
                        ctx.dispose_sample(old);
                    }
                    v.playing = false;
                    v.tail.remaining = 0;
                }
            }
            PatternCommand::SetKit(k) => self.kit = k,
            PatternCommand::SelectSample(s) => {
                if (s as usize) < PATTERN_SAMPLES {
                    self.sample = s;
                }
            }
            PatternCommand::SetGroove(g) => {
                if (g as usize) < PATTERN_GROOVES {
                    if self.playing {
                        self.pending_groove = Some(g);
                    } else {
                        self.apply_groove(g);
                    }
                }
            }
            PatternCommand::StoreGroove {
                groove,
                steps,
                swing,
                half_time,
            } => {
                if groove < PATTERN_GROOVES {
                    let swing = if swing.is_finite() {
                        swing.clamp(0.0, SEQ_SWING_MAX)
                    } else {
                        0.0
                    };
                    self.grooves[groove] = Groove {
                        steps,
                        swing,
                        half_time,
                    };
                }
            }
            PatternCommand::SetSteps { sample, mask } => {
                if sample < PATTERN_SAMPLES {
                    self.live_mut().steps[sample] = mask;
                }
            }
            PatternCommand::ToggleStep { step } => {
                if step < SEQ_STEPS {
                    let s = self.sample as usize;
                    let bit = 1u16 << step;
                    self.live_mut().steps[s] ^= bit;
                }
            }
            PatternCommand::ClearSample => {
                let s = self.sample as usize;
                self.live_mut().steps[s] = 0;
            }
            PatternCommand::SetPitch(p) => {
                let s = self.sample as usize;
                self.pitch[s] = if p.is_finite() {
                    p.clamp(-12.0, 12.0)
                } else {
                    0.0
                };
            }
            PatternCommand::SetDecay(d) => {
                self.decay[self.sample as usize] = d.min(100);
            }
            PatternCommand::SetVolume(v) => {
                self.volume.set(if v.is_finite() {
                    v.clamp(0.0, 1.5)
                } else {
                    1.0
                });
            }
            PatternCommand::SetPage(p) => self.page = u8::from(p > 0),
            PatternCommand::TogglePage => self.page ^= 1,
            PatternCommand::Play(on) => {
                if on && !self.playing {
                    self.last_step = -1e9;
                    self.waiting = true;
                    self.origin_now = false;
                    self.start_beat = None;
                }
                if !on {
                    self.waiting = false;
                    self.origin_now = false;
                    self.start_beat = None;
                    self.pending_groove = None;
                    self.voices.iter_mut().for_each(Voice::stop);
                }
                self.playing = on;
            }
            PatternCommand::PlayFrom(beat) => {
                match beat.filter(|b| b.is_finite()) {
                    Some(b) => {
                        self.origin = b;
                        self.origin_now = false;
                        self.start_beat = Some(b);
                    }
                    None => {
                        self.origin_now = false;
                        self.start_beat = None;
                    }
                }
                self.waiting = true;
                self.last_step = -1e9;
                self.playing = true;
            }
            PatternCommand::SetSwing(swing) => {
                self.live_mut().swing = if swing.is_finite() {
                    swing.clamp(0.0, SEQ_SWING_MAX)
                } else {
                    0.0
                };
            }
            PatternCommand::SetHalfTime(on) => {
                if on != self.live().half_time {
                    self.last_step = -1e9;
                    self.live_mut().half_time = on;
                }
            }
        }
    }

    fn mix_into(&mut self, out: &mut [f32], clock: &BeatClock) {
        let n = out.len() / 2;
        let bpf = clock.beats_per_frame;
        let timed = bpf > 0.0 && bpf.is_finite();

        if self.playing && self.waiting && self.start_beat.is_none() {
            let b = clock.beat;
            let nearest = b.round();
            let start = if (b - nearest).abs() < 1e-4 {
                nearest
            } else {
                b.ceil()
            };
            self.start_beat = Some(start);
            self.origin = start;
        }

        if self.waiting && self.origin - clock.beat > 8.0 {
            self.waiting = false;
        }

        let mut next_step = self.first_step_from(clock.beat);
        if self.waiting {
            next_step = next_step.max(0.0);
        }
        if next_step <= self.last_step && next_step > self.last_step - 2.0 {
            next_step = self.last_step + 1.0;
        }

        let mut cursor = 0;
        loop {
            let step_off = if timed && self.playing {
                offset_of(self.step_beat(next_step), clock).max(cursor)
            } else {
                usize::MAX
            };
            let bar_off = if timed && self.playing && self.pending_groove.is_some() {
                let beat_now = clock.beat + cursor as f64 * bpf;
                let bar = (beat_now / 4.0 - 1e-9).ceil() * 4.0;
                offset_of(bar, clock).max(cursor)
            } else {
                usize::MAX
            };
            let ev = n.min(step_off).min(bar_off);
            if ev > cursor {
                let seg = &mut out[cursor * 2..ev * 2];
                for f in 0..(ev - cursor) {
                    let gain = self.volume.next();
                    let frame = &mut seg[f * 2..f * 2 + 2];
                    for (i, v) in self.voices.iter_mut().enumerate() {
                        if v.playing || v.tail.remaining > 0 {
                            let speed = pitch_speed(self.pitch[i]);
                            v.render(frame, gain, speed);
                        }
                    }
                }
            }
            if ev >= n {
                break;
            }
            cursor = ev;
            if bar_off == ev
                && let Some(g) = self.pending_groove.take()
            {
                self.apply_groove(g);
            }
            if step_off == ev && self.playing {
                if self.waiting && next_step < 0.0 {
                    next_step += 1.0;
                } else {
                    let step = (next_step as i64).rem_euclid(SEQ_STEPS as i64) as u16;
                    let steps = self.live().steps;
                    for (i, v) in self.voices.iter_mut().enumerate() {
                        if steps[i] & (1 << step) != 0 {
                            v.start();
                        }
                    }
                    self.last_step = next_step;
                    self.waiting = false;
                    self.start_beat = None;
                    next_step += 1.0;
                }
            }
        }
        // Advance the volume ramp through a silent tail of the block.
        if cursor < n {
            for _ in cursor..n {
                let _ = self.volume.next();
            }
        }
        self.last_beat = clock.beat + n as f64 * bpf;
        if self.playing && !self.waiting {
            let now = self.first_step_from(self.last_beat + 1e-9) - 1.0;
            self.step = (now as i64).rem_euclid(SEQ_STEPS as i64) as u8;
        }
    }

    fn state(&self) -> PatternPlayerState {
        let mut loaded = 0u8;
        for (i, v) in self.voices.iter().enumerate() {
            if v.data.is_some() {
                loaded |= 1 << i;
            }
        }
        let mut grooves = 0u8;
        for (i, g) in self.grooves.iter().enumerate() {
            if g.filled() {
                grooves |= 1 << i;
            }
        }
        let sample = self.sample as usize;
        PatternPlayerState {
            playing: self.playing,
            waiting: self.playing && self.waiting,
            kit: self.kit,
            sample: self.sample,
            groove: self.groove,
            pending_groove: self.pending_groove,
            step: self.step,
            page: self.page,
            pitch: self.pitch[sample],
            decay: self.decay[sample],
            volume: self.volume.target(),
            swing: self.live().swing,
            half_time: self.live().half_time,
            steps: self.live().steps,
            grooves,
            loaded,
        }
    }
}

impl PatternPlayers {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            players: std::array::from_fn(|_| Player::new(sample_rate)),
        }
    }

    pub fn apply(&mut self, player: usize, cmd: PatternCommand, ctx: &mut RtCtx) {
        if let Some(p) = self.players.get_mut(player) {
            p.apply(cmd, ctx);
        } else if let PatternCommand::Load { data, .. } = cmd {
            ctx.dispose_sample(data);
        }
    }

    pub fn mix_into(&mut self, out: &mut [f32], clock: &BeatClock) {
        for p in &mut self.players {
            p.mix_into(out, clock);
        }
    }

    pub fn state(&self) -> [PatternPlayerState; PATTERN_PLAYERS] {
        std::array::from_fn(|i| self.players[i].state())
    }
}
