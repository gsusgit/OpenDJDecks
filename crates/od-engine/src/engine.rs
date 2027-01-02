//! The control-side [`Engine`] handle and the real-time [`EngineProcessor`].

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::tempofx::{BeatClock, FxUnit};
use crate::command::{
    PendingSwap, SwapAt,
    TempoFxCommand, Command, CrossfaderCurve, DeckCommand, FxTarget, MixerCommand, XfAssign,
};
use crate::config::MAX_DECKS;
use crate::config::{TEMPO_FX_SLOTS, TEMPO_FX_UNITS, EngineConfig, MAX_SENDERS};
use crate::deck::{Deck, SyncTarget};
use crate::dsp::limiter::Limiter;
use crate::dsp::meter::Meter;
use crate::dsp::smooth::Smoothed;
use crate::dsp::soft_clip;
use crate::mixer::{Channel, crossfader_gains, level_gain, swap_beat};
use crate::rt::{Garbage, RtCtx};
use crate::pattern::PatternPlayers;
use crate::sampler::Sampler;
use crate::state::{AudibleState, EngineState, Event};
use crate::track::TrackData;

const COMMAND_CAPACITY: usize = 1024;
const EVENT_CAPACITY: usize = 1024;
const GARBAGE_CAPACITY: usize = 256;
/// Record ring length in seconds of stereo audio.
const RECORD_SECONDS: usize = 10;
/// Contribution RMS above which a playing deck counts as audible (−40 dBFS).
const AUDIBLE_THRESHOLD: f32 = 0.01;
/// Longest delay / roll / tape history of the two Tempo FX units, seconds.
const TEMPO_FX_SECONDS: f32 = 8.0;
/// Same for the per-channel Hold FX units.
const HOLD_FX_SECONDS: f32 = 4.0;
/// Crossfader dead zone at each end for Tempo Blend (matches Cut curve).
const BLEND_DEAD_ZONE: f64 = 0.04;
/// Smoothing time constant (~17 ms) for Tempo Blend target BPM against HID steps.
const BLEND_SMOOTH_S: f64 = 0.017;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlendZone {
    EndA,
    Middle,
    EndB,
}

fn align_bpm(bpm: f64, reference: f64) -> f64 {
    let ratio = bpm / reference;
    if ratio > 1.5 {
        bpm * 0.5
    } else if ratio < 0.75 {
        bpm * 2.0
    } else {
        bpm
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("engine command queue is full")]
    QueueFull,
    #[error("too many command senders (max {MAX_SENDERS})")]
    TooManySenders,
}

/// Output buffers for one call of [`EngineProcessor::process`]. All are
/// interleaved stereo with at least `frames * 2` samples.
pub struct Outputs<'a> {
    pub master: &'a mut [f32],
    /// Headphone (cue) output; `None` if the device has no headphone pair.
    pub headphones: Option<&'a mut [f32]>,
    /// Booth output (master bus × booth level, independent of the master
    /// level); `None` if not routed.
    pub booth: Option<&'a mut [f32]>,
    /// Per-deck outputs ([67]): each deck as it plays (stems, keylock, Stem
    /// FX; before trim, EQ, fader and crossfader), for an external mixer.
    /// [`MAX_DECKS`] stereo pairs per frame: deck `d` of frame `i` at
    /// `(i * MAX_DECKS + d) * 2`, so at least `frames * 2 * MAX_DECKS`
    /// samples. `None` if not routed.
    pub decks: Option<&'a mut [f32]>,
}

/// Non-real-time handle: send commands, read the state snapshot and events.
pub struct Engine {
    config: EngineConfig,
    commands: rtrb::Producer<Command>,
    state: triple_buffer::Output<EngineState>,
    events: rtrb::Consumer<Event>,
    garbage: rtrb::Consumer<Garbage>,
    record: Option<RecordTap>,
    voice: Option<RecordTap>,
    active_senders: Arc<AtomicUsize>,
}

/// An additional, independent command queue (e.g. for the controller
/// thread). Created with [`Engine::new_sender`]; dropping it detaches it.
pub struct CommandSender {
    producer: rtrb::Producer<Command>,
}

impl CommandSender {
    pub fn send(&mut self, cmd: Command) -> Result<(), EngineError> {
        self.producer.push(cmd).map_err(|_| EngineError::QueueFull)
    }
}

/// Lock-free tap of the master output (interleaved stereo `f32`), drained by
/// a non-real-time writer such as the recorder.
pub struct RecordTap {
    consumer: rtrb::Consumer<f32>,
    pub sample_rate: u32,
}

impl RecordTap {
    /// Moves all available samples into `out` (appending). Returns the
    /// number of samples appended (always a multiple of 2).
    pub fn drain_into(&mut self, out: &mut Vec<f32>) -> usize {
        let n = self.consumer.slots() & !1;
        if n == 0 {
            return 0;
        }
        let Ok(chunk) = self.consumer.read_chunk(n) else {
            return 0;
        };
        let (a, b) = chunk.as_slices();
        out.extend_from_slice(a);
        out.extend_from_slice(b);
        chunk.commit_all();
        n
    }

    /// Samples currently waiting.
    pub fn available(&self) -> usize {
        self.consumer.slots()
    }
}

impl Engine {
    /// Creates an engine. The processor is moved to the audio thread (see
    /// `od_audio_io::AudioHost::start`), the handle stays on the control side.
    pub fn new(config: EngineConfig) -> (Engine, EngineProcessor) {
        let config = config.validated();
        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(COMMAND_CAPACITY);
        let (ev_tx, ev_rx) = rtrb::RingBuffer::new(EVENT_CAPACITY);
        let (gb_tx, gb_rx) = rtrb::RingBuffer::new(GARBAGE_CAPACITY);
        let (rec_tx, rec_rx) =
            rtrb::RingBuffer::new(config.sample_rate as usize * 2 * RECORD_SECONDS);
        let (voice_tx, voice_rx) =
            rtrb::RingBuffer::new(config.sample_rate as usize * 2 * RECORD_SECONDS);
        let mut initial = EngineState {
            sample_rate: config.sample_rate,
            decks_count: config.decks,
            ..Default::default()
        };
        initial.channels.iter_mut().for_each(|c| {
            c.fader = 1.0;
            c.auto_gain = true;
            c.gain_to_master = 1.0;
        });
        let (st_in, st_out) = triple_buffer::triple_buffer(&initial);
        let active_senders = Arc::new(AtomicUsize::new(0));
        let processor = EngineProcessor::new(
            config,
            cmd_rx,
            st_in,
            ev_tx,
            gb_tx,
            rec_tx,
            voice_tx,
            active_senders.clone(),
        );
        let engine = Engine {
            config,
            commands: cmd_tx,
            state: st_out,
            events: ev_rx,
            garbage: gb_rx,
            record: Some(RecordTap {
                consumer: rec_rx,
                sample_rate: config.sample_rate,
            }),
            voice: Some(RecordTap {
                consumer: voice_rx,
                sample_rate: config.sample_rate,
            }),
            active_senders,
        };
        (engine, processor)
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// Queues a command for the next audio block.
    pub fn send(&mut self, cmd: Command) -> Result<(), EngineError> {
        self.collect_garbage();
        self.commands.push(cmd).map_err(|_| EngineError::QueueFull)
    }

    /// Shorthand for `send(Command::Deck(deck, cmd))`.
    pub fn deck(&mut self, deck: usize, cmd: DeckCommand) -> Result<(), EngineError> {
        self.send(Command::Deck(deck, cmd))
    }

    /// Prepares a track for this engine (decode + resample). Slow; call from
    /// a worker thread, then send `DeckCommand::Load`.
    pub fn prepare_track(
        &self,
        id: od_core::TrackId,
        path: &std::path::Path,
        beatgrid: od_core::Beatgrid,
        cues: &[od_core::Cue],
        auto_gain_db: f32,
    ) -> Result<Arc<TrackData>, od_decode::DecodeError> {
        TrackData::load(
            id,
            path,
            self.config.sample_rate,
            beatgrid,
            cues,
            auto_gain_db,
        )
    }

    /// Creates an additional command queue for another thread.
    pub fn new_sender(&mut self) -> Result<CommandSender, EngineError> {
        if self.active_senders.load(Ordering::Acquire) >= MAX_SENDERS {
            return Err(EngineError::TooManySenders);
        }
        let (tx, rx) = rtrb::RingBuffer::new(COMMAND_CAPACITY);
        self.active_senders.fetch_add(1, Ordering::AcqRel);
        self.send(Command::AttachSender(rx))?;
        Ok(CommandSender { producer: tx })
    }

    /// Latest published state snapshot.
    pub fn state(&mut self) -> &EngineState {
        self.state.read()
    }

    /// Drains pending events.
    pub fn events(&mut self) -> impl Iterator<Item = Event> + '_ {
        std::iter::from_fn(move || self.events.pop().ok())
    }

    /// Takes the record tap (once). Recording starts when
    /// `Command::SetRecordTap(true)` is sent.
    pub fn take_record_tap(&mut self) -> Option<RecordTap> {
        self.record.take()
    }

    /// Takes the voice tap (once): the microphone / aux input alone, block
    /// for block beside the record tap. It fills while both
    /// `Command::SetRecordTap(true)` and `Command::SetVoiceTap(true)` are set.
    pub fn take_voice_tap(&mut self) -> Option<RecordTap> {
        self.voice.take()
    }

    /// Frees objects the processor released (tracks, samples, queues).
    /// Called automatically by [`Engine::send`]; call periodically otherwise.
    pub fn collect_garbage(&mut self) {
        while let Ok(g) = self.garbage.pop() {
            drop(g);
        }
    }
}

/// Real-time processor. Lives on the audio thread; [`EngineProcessor::process`]
/// never allocates, locks, or blocks.
pub struct EngineProcessor {
    config: EngineConfig,
    sr: f64,
    commands: rtrb::Consumer<Command>,
    extra: [Option<rtrb::Consumer<Command>>; MAX_SENDERS],
    active_senders: Arc<AtomicUsize>,
    state_in: triple_buffer::Input<EngineState>,
    events: rtrb::Producer<Event>,
    garbage: rtrb::Producer<Garbage>,
    record: rtrb::Producer<f32>,
    record_enabled: bool,
    record_dropped: u64,
    voice: rtrb::Producer<f32>,
    voice_enabled: bool,
    leaked: u64,

    decks: Vec<Deck>,
    channels: Vec<Channel>,
    /// Tempo FX slots, `unit * TEMPO_FX_SLOTS + slot`.
    tempo_fx: Vec<FxUnit>,
    tempo_fx_multi: [bool; TEMPO_FX_UNITS],
    hold_fx: Vec<FxUnit>,
    sampler: Sampler,
    pattern: PatternPlayers,
    input: crate::input::AuxInput,
    limiter: Limiter,
    limiter_on: bool,
    master_meter: Meter,
    hp_meter: Meter,

    deck_bufs: Vec<Vec<f32>>,
    master_buf: Vec<f32>,
    cue_buf: Vec<f32>,
    sampler_buf: Vec<f32>,
    input_buf: Vec<f32>,
    booth_buf: Vec<f32>,
    /// The decks before the mixer, interleaved as [`Outputs::decks`].
    deck_out_buf: Vec<f32>,

    quantize: bool,
    explicit_master: Option<usize>,
    master: Option<usize>,
    master_bpm: f64,
    free_beat: f64,
    /// Pattern Player beat at the start of the current block.
    pattern_beat: f64,
    /// Beats the previous block advanced on the Pattern Player clock.
    pattern_advance: f64,
    /// Master beat at the start of the previous block, while that deck plays.
    pattern_master_beat: f64,
    /// The master deck was playing on the previous block.
    pattern_master_playing: bool,
    /// Pattern Player clock is glued to the master deck beat.
    pattern_locked: bool,
    /// EQ swap waiting for its beat: the request and the master-clock beat
    /// it happens on (set on the first block after the request).
    pending_swap: Option<(PendingSwap, Option<f64>)>,
    /// Decks waiting to start on a master-clock beat.
    pending_start: [Option<f64>; MAX_DECKS],
    crossfader: f32,
    xf_curve: CrossfaderCurve,
    master_level: f32,
    master_gain: Smoothed,
    hp_mix: f32,
    hp_level: f32,
    hp_gain: Smoothed,
    sampler_level: f32,
    sampler_cue: bool,
    test_tone: bool,
    test_tone_phase: f32,
    test_tone_gain: f32,
    booth_level: f32,
    booth_gain: Smoothed,
    master_cue: bool,
    split_cue: bool,
    crossfader_on: bool,
    tempo_blend: bool,
    blend_bpm: Option<f64>,
    blend_pair: Option<(usize, usize)>,
    blend_zone: BlendZone,
    blend_auto_pending: [bool; MAX_DECKS],
    external_mixer: bool,
    frames_total: u64,
    state: EngineState,
}

impl EngineProcessor {
    #[allow(clippy::too_many_arguments)]
    fn new(
        config: EngineConfig,
        commands: rtrb::Consumer<Command>,
        state_in: triple_buffer::Input<EngineState>,
        events: rtrb::Producer<Event>,
        garbage: rtrb::Producer<Garbage>,
        record: rtrb::Producer<f32>,
        voice: rtrb::Producer<f32>,
        active_senders: Arc<AtomicUsize>,
    ) -> Self {
        let sr = config.sample_rate;
        let n = config.decks;
        let block = config.max_block * 2;
        let ramp = (sr as f32 * 0.01) as u32;
        Self {
            config,
            sr: sr as f64,
            commands,
            extra: std::array::from_fn(|_| None),
            active_senders,
            state_in,
            events,
            garbage,
            record,
            record_enabled: false,
            record_dropped: 0,
            voice,
            voice_enabled: false,
            leaked: 0,
            decks: (0..n)
                .map(|i| Deck::new(i, sr, config.max_block, config.profile))
                .collect(),
            channels: (0..n)
                .map(|i| Channel::new(sr, 0x9E37_79B9 ^ (i as u32 + 1)))
                .collect(),
            tempo_fx_multi: [false; TEMPO_FX_UNITS],
            tempo_fx: (0..TEMPO_FX_UNITS * TEMPO_FX_SLOTS)
                .map(|_| FxUnit::new(sr, TEMPO_FX_SECONDS, FxTarget::Master))
                .collect(),
            hold_fx: (0..n)
                .map(|i| FxUnit::new(sr, HOLD_FX_SECONDS, FxTarget::Channel(i)))
                .collect(),
            sampler: Sampler::new(sr),
            pattern: PatternPlayers::new(sr),
            input: crate::input::AuxInput::new(sr),
            limiter: Limiter::new(sr),
            limiter_on: true,
            master_meter: Meter::new(sr),
            hp_meter: Meter::new(sr),
            deck_bufs: (0..n).map(|_| vec![0.0; block]).collect(),
            master_buf: vec![0.0; block],
            cue_buf: vec![0.0; block],
            sampler_buf: vec![0.0; block],
            input_buf: vec![0.0; block],
            booth_buf: vec![0.0; block],
            deck_out_buf: vec![0.0; block * MAX_DECKS],
            quantize: true,
            explicit_master: None,
            master: None,
            master_bpm: 120.0,
            free_beat: 0.0,
            pattern_beat: 0.0,
            pattern_advance: 0.0,
            pattern_master_beat: 0.0,
            pattern_master_playing: false,
            pattern_locked: false,
            pending_swap: None,
            pending_start: [None; MAX_DECKS],
            crossfader: 0.0,
            xf_curve: CrossfaderCurve::default(),
            master_level: 1.0,
            master_gain: Smoothed::new(1.0, ramp),
            hp_mix: 0.0,
            hp_level: 1.0,
            hp_gain: Smoothed::new(1.0, ramp),
            sampler_level: 1.0,
            sampler_cue: false,
            test_tone: false,
            test_tone_phase: 0.0,
            test_tone_gain: 0.0,
            booth_level: 1.0,
            booth_gain: Smoothed::new(1.0, ramp),
            master_cue: false,
            split_cue: false,
            crossfader_on: true,
            tempo_blend: false,
            blend_bpm: None,
            blend_pair: None,
            blend_zone: BlendZone::Middle,
            blend_auto_pending: [false; MAX_DECKS],
            external_mixer: false,
            frames_total: 0,
            state: EngineState {
                sample_rate: sr,
                decks_count: n,
                ..Default::default()
            },
        }
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// Renders `frames` frames. `outputs.master` (and `outputs.headphones`,
    /// if given) must hold at least `frames * 2` samples.
    pub fn process(&mut self, frames: usize, outputs: &mut Outputs<'_>) {
        self.drain_commands();
        let max = self.config.max_block;
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(max);
            self.render_block(n);
            let m = &mut outputs.master[done * 2..(done + n) * 2];
            m.copy_from_slice(&self.master_buf[..n * 2]);
            if let Some(hp) = outputs.headphones.as_deref_mut() {
                hp[done * 2..(done + n) * 2].copy_from_slice(&self.cue_buf[..n * 2]);
            }
            if let Some(b) = outputs.booth.as_deref_mut() {
                b[done * 2..(done + n) * 2].copy_from_slice(&self.booth_buf[..n * 2]);
            }
            if let Some(d) = outputs.decks.as_deref_mut() {
                let w = 2 * MAX_DECKS;
                d[done * w..(done + n) * w].copy_from_slice(&self.deck_out_buf[..n * w]);
            }
            done += n;
        }
        self.publish();
    }

    // ----- commands ------------------------------------------------------

    fn drain_commands(&mut self) {
        let mut budget = COMMAND_CAPACITY;
        while budget > 0 {
            match self.commands.pop() {
                Ok(c) => self.handle(c),
                Err(_) => break,
            }
            budget -= 1;
        }
        for i in 0..MAX_SENDERS {
            let mut budget = COMMAND_CAPACITY;
            while budget > 0 {
                let cmd = match self.extra[i].as_mut() {
                    Some(q) => q.pop().ok(),
                    None => None,
                };
                match cmd {
                    Some(c) => self.handle(c),
                    None => break,
                }
                budget -= 1;
            }
            let abandoned = self.extra[i]
                .as_ref()
                .is_some_and(|q| q.is_abandoned() && q.is_empty());
            if abandoned && let Some(q) = self.extra[i].take() {
                let mut ctx = self.ctx();
                ctx.dispose(Garbage::Commands(q));
                self.active_senders.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    /// Tells each deck which part (if any) a live unit takes for Stem FX,
    /// else the part its channel's Channel FX is on.
    fn update_fx_parts(&mut self) {
        for d in 0..self.decks.len() {
            let part = self.tempo_part(d).or_else(|| self.channels.get(d).and_then(|c| c.color_part));
            self.decks[d].set_fx_part(part);
        }
    }

    /// The part of deck `d` a live Tempo FX unit is on.
    fn tempo_part(&self, d: usize) -> Option<crate::stems::Stem> {
        self.tempo_fx.iter().enumerate().find_map(|(k, u)| {
            let live = k % TEMPO_FX_SLOTS == 0 || self.tempo_fx_multi[k / TEMPO_FX_SLOTS];
            match u.target() {
                FxTarget::Part(c, s) if live && c == d => Some(s),
                _ => None,
            }
        })
    }

    fn ctx(&mut self) -> RtCtx<'_> {
        RtCtx {
            quantize: self.quantize,
            events: &mut self.events,
            garbage: &mut self.garbage,
            leaked: &mut self.leaked,
        }
    }

    fn handle(&mut self, cmd: Command) {
        let mut ctx = RtCtx {
            quantize: self.quantize,
            events: &mut self.events,
            garbage: &mut self.garbage,
            leaked: &mut self.leaked,
        };
        match cmd {
            Command::Deck(d, c) => {
                if matches!(
                    c,
                    DeckCommand::Play
                        | DeckCommand::Pause
                        | DeckCommand::TogglePlay
                        | DeckCommand::Cue(_)
                        | DeckCommand::Load(_)
                        | DeckCommand::Unload
                ) && d < MAX_DECKS
                {
                    self.pending_start[d] = None;
                    self.blend_auto_pending[d] = false;
                }
                // Read before `apply` takes the command.
                let releases_master = matches!(c, DeckCommand::Load(_) | DeckCommand::Unload);
                if let Some(deck) = self.decks.get_mut(d) {
                    deck.apply(c, &mut ctx);
                } else if let DeckCommand::Load(t) = c {
                    ctx.dispose_track(t);
                }
                // Loading or unloading releases a master choice on this deck.
                // Otherwise the finished load would take master back, and a
                // playing deck with sync on would follow the new tempo.
                if releases_master && self.explicit_master == Some(d) {
                    self.explicit_master = None;
                }
            }
            Command::Channel(ch, c) => {
                if let Some(chn) = self.channels.get_mut(ch) {
                    chn.apply(c);
                    if matches!(c, crate::ChannelCommand::SetChannelFxPart(_)) {
                        self.update_fx_parts();
                    }
                }
            }
            Command::Mixer(m) => match m {
                MixerCommand::SetCrossfader(x) => self.crossfader = x.clamp(-1.0, 1.0),
                MixerCommand::SetCrossfaderCurve(c) => self.xf_curve = c,
                MixerCommand::SetMasterLevel(l) => self.master_level = l.clamp(0.0, 1.5),
                MixerCommand::SetHeadphoneMix(x) => self.hp_mix = x.clamp(0.0, 1.0),
                MixerCommand::SetHeadphoneLevel(l) => self.hp_level = l.clamp(0.0, 1.5),
                MixerCommand::SetSamplerLevel(l) => self.sampler_level = l.clamp(0.0, 1.5),
                MixerCommand::SetSamplerCue(on) => self.sampler_cue = on,
                MixerCommand::SetTestTone(on) => self.test_tone = on,
                MixerCommand::SetBoothLevel(l) => self.booth_level = l.clamp(0.0, 1.5),
                MixerCommand::SetMasterCue(on) => self.master_cue = on,
                MixerCommand::SetSplitCue(on) => self.split_cue = on,
                MixerCommand::SetCrossfaderOn(on) => self.crossfader_on = on,
                MixerCommand::SetTempoBlend(on) => self.tempo_blend = on,
                MixerCommand::SetExternalMixer(on) => self.external_mixer = on,
                MixerCommand::SetLimiter(on) => self.limiter_on = on,
                MixerCommand::ResetClipIndicators => {
                    self.master_meter.reset_clip();
                    self.hp_meter.reset_clip();
                    self.channels.iter_mut().for_each(|c| c.meter.reset_clip());
                }
                MixerCommand::SwapEq { a, b, band, at } => {
                    let n = self.channels.len();
                    if a == b || a >= n || b >= n || band >= 3 {
                        return;
                    }
                    let same = |p: &PendingSwap| {
                        p.band == band && ((p.a, p.b) == (a, b) || (p.a, p.b) == (b, a))
                    };
                    if self.pending_swap.is_some_and(|(p, _)| same(&p)) {
                        self.pending_swap = None;
                    } else if at == SwapAt::Now {
                        self.pending_swap = None;
                        self.swap_eq(a, b, band);
                    } else {
                        self.pending_swap = Some((PendingSwap { a, b, band, at }, None));
                    }
                }
            },
            Command::TempoFx(u, c) => {
                if u < TEMPO_FX_UNITS {
                    if let TempoFxCommand::SetTarget(t) = c {
                        // The slots of a unit share its insert point.
                        for s in 1..TEMPO_FX_SLOTS {
                            self.tempo_fx[u * TEMPO_FX_SLOTS + s].apply(TempoFxCommand::SetTarget(t));
                        }
                    }
                    self.tempo_fx[u * TEMPO_FX_SLOTS].apply(c);
                    if matches!(c, TempoFxCommand::SetTarget(_)) {
                        self.update_fx_parts();
                    }
                }
            }
            Command::TempoFxSlot { unit, slot, cmd } => {
                if unit < TEMPO_FX_UNITS
                    && (1..TEMPO_FX_SLOTS).contains(&slot)
                    && !matches!(cmd, TempoFxCommand::SetTarget(_))
                {
                    self.tempo_fx[unit * TEMPO_FX_SLOTS + slot].apply(cmd);
                }
            }
            Command::SetTempoFxMulti(u, on) => {
                if u < TEMPO_FX_UNITS {
                    self.tempo_fx_multi[u] = on;
                }
                self.update_fx_parts();
            }
            Command::HoldFx(ch, c) => {
                if let Some(unit) = self.hold_fx.get_mut(ch) {
                    unit.apply_pad(c);
                }
            }
            Command::FxPanic => {
                self.tempo_fx.iter_mut().for_each(FxUnit::panic);
                self.hold_fx.iter_mut().for_each(FxUnit::panic);
                self.channels.iter_mut().for_each(|c| c.color.panic());
            }
            Command::Sampler(c) => self.sampler.apply(c, &mut ctx),
            Command::Pattern(p, c) => self.pattern.apply(p, c, &mut ctx),
            Command::SetQuantize(q) => {
                self.quantize = q;
                self.tempo_fx.iter_mut().for_each(|u| u.set_quantize(q));
                self.hold_fx.iter_mut().for_each(|u| u.set_quantize(q));
            }
            Command::SetMasterDeck(m) => {
                self.explicit_master = m.filter(|&d| d < self.decks.len());
            }
            Command::SetRecordTap(on) => self.record_enabled = on,
            Command::SetVoiceTap(on) => self.voice_enabled = on,
            Command::StartOnBeat { deck, beat } => {
                if deck < self.decks.len() {
                    self.pending_start[deck] = beat.filter(|b| b.is_finite());
                    self.blend_auto_pending[deck] = false;
                }
            }
            Command::Input(c) => {
                let mut ctx = RtCtx {
                    quantize: self.quantize,
                    events: &mut self.events,
                    garbage: &mut self.garbage,
                    leaked: &mut self.leaked,
                };
                self.input.handle(c, &mut ctx);
            }
            Command::AttachSender(q) => {
                if let Some(slot) = self.extra.iter_mut().find(|s| s.is_none()) {
                    *slot = Some(q);
                } else {
                    ctx.dispose(Garbage::Commands(q));
                    self.active_senders.fetch_sub(1, Ordering::AcqRel);
                }
            }
        }
    }

    // ----- rendering -----------------------------------------------------

    fn select_master(&mut self) {
        let decks = &self.decks;
        let usable = |d: usize| decks[d].is_loaded() && decks[d].track_bpm().is_some();
        let new = if let Some(m) = self.explicit_master.filter(|&m| usable(m)) {
            Some(m)
        } else if let Some(m) = self.master.filter(|&m| usable(m) && decks[m].is_playing()) {
            Some(m)
        } else if let Some(m) = (0..decks.len())
            .find(|&d| usable(d) && decks[d].is_playing() && !decks[d].sync_enabled())
        {
            Some(m)
        } else if let Some(m) = (0..decks.len()).find(|&d| usable(d) && decks[d].is_playing()) {
            Some(m)
        } else {
            self.master.filter(|&m| usable(m))
        };
        if new != self.master {
            self.master = new;
            let _ = self.events.push(Event::MasterDeckChanged { deck: new });
        }
        if let Some(bpm) = self.master.and_then(|m| self.decks[m].bpm()) {
            self.master_bpm = bpm;
        }
    }

    /// Exchanges the knob and kill of EQ band `band` between two channels.
    fn swap_eq(&mut self, a: usize, b: usize, band: usize) {
        let x = self.channels[a].eq_band(band);
        let y = self.channels[b].eq_band(band);
        self.channels[a].set_eq_band(band, y);
        self.channels[b].set_eq_band(band, x);
    }

    /// Runs a waiting EQ swap when its beat falls into this block. Without
    /// a playing master there is no beat to wait for: it happens at once.
    fn run_pending_swap(&mut self, clock: &BeatClock, n: usize, master_playing: bool) {
        let Some((p, target)) = self.pending_swap else {
            return;
        };
        let bar = self
            .master
            .and_then(|m| self.decks[m].bar_position());
        let target = match target {
            // The master jumped back (cue, loop) or changed: aim again.
            Some(t) if t - clock.beat <= 4.5 => Some(t),
            _ => swap_beat(clock.beat, bar, p.at),
        };
        let end = clock.beat + clock.beats_per_frame * n as f64;
        if !master_playing || target.is_none_or(|t| t <= end) {
            self.pending_swap = None;
            self.swap_eq(p.a, p.b, p.band);
        } else {
            self.pending_swap = Some((p, target));
        }
    }

    /// Starts the decks whose beat falls into this block. Without a playing
    /// master there is no beat to wait for: they start at once.
    fn run_pending_starts(&mut self, clock: &BeatClock, n: usize, master_playing: bool) {
        let end = clock.beat + clock.beats_per_frame * n as f64;
        for d in 0..self.decks.len() {
            let Some(t) = self.pending_start[d] else {
                continue;
            };
            if self.decks[d].is_playing() {
                self.pending_start[d] = None;
                self.blend_auto_pending[d] = false;
                continue;
            }
            if !master_playing || self.master == Some(d) || t <= end {
                self.pending_start[d] = None;
                let from_blend = self.blend_auto_pending[d];
                self.blend_auto_pending[d] = false;
                let mut ctx = RtCtx {
                    quantize: self.quantize,
                    events: &mut self.events,
                    garbage: &mut self.garbage,
                    leaked: &mut self.leaked,
                };
                self.decks[d].apply(DeckCommand::Play, &mut ctx);
                if from_blend {
                    self.decks[d].request_sync_snap();
                }
            }
        }
    }

    /// Clock for the Pattern Players. Tempo follows the master. While the
    /// master deck plays forward the beat stays glued to it; a loop, cue,
    /// jump or reverse leaves this beat running so the pattern keeps its
    /// length. The deck clock used by sync and FX is unchanged.
    fn pattern_clock(&mut self, master_info: Option<(f64, bool)>, bpf: f64, n: usize) -> BeatClock {
        let advance = bpf * n as f64;
        let playing = matches!(master_info, Some((_, true)));
        let master_beat = master_info.and_then(|(beat, on)| on.then_some(beat));
        let beat = if let Some(mb) = master_beat.filter(|b| b.is_finite()) {
            if !self.pattern_master_playing {
                self.pattern_locked = true;
                mb
            } else if self.pattern_locked {
                let delta = mb - self.pattern_master_beat;
                let max_forward = self.pattern_advance.abs() * 4.0 + 0.02;
                if delta >= -1e-3 && delta <= max_forward {
                    mb
                } else {
                    self.pattern_locked = false;
                    self.pattern_beat + self.pattern_advance
                }
            } else {
                self.pattern_beat + self.pattern_advance
            }
        } else {
            self.pattern_locked = false;
            self.pattern_beat + self.pattern_advance
        };
        self.pattern_beat = beat;
        self.pattern_advance = advance;
        self.pattern_master_playing = playing;
        if let Some(mb) = master_beat {
            self.pattern_master_beat = mb;
        }
        BeatClock {
            bpm: self.master_bpm,
            beat,
            beats_per_frame: bpf,
        }
    }

    fn blend_side_deck(&self, side: XfAssign) -> Option<usize> {
        (0..self.decks.len())
            .filter(|&d| {
                self.channels[d].xf == side
                    && self.decks[d].is_loaded()
                    && self.decks[d].track_bpm().is_some()
            })
            .min_by_key(|&d| (self.master != Some(d), !(self.channels[d].fader > 0.0), d))
    }

    fn render_block(&mut self, n: usize) {
        self.select_master();
        let sr = self.sr;

        let u = ((self.crossfader as f64 + 1.0) * 0.5).clamp(0.0, 1.0);
        let zone = if u <= BLEND_DEAD_ZONE {
            BlendZone::EndA
        } else if u >= 1.0 - BLEND_DEAD_ZONE {
            BlendZone::EndB
        } else {
            BlendZone::Middle
        };
        let prev_zone = self.blend_zone;
        self.blend_zone = zone;

        let blend_pair = if self.tempo_blend && self.crossfader_on {
            self.blend_side_deck(XfAssign::A)
                .zip(self.blend_side_deck(XfAssign::B))
        } else {
            None
        };

        // Clean master handover at the opposite dead zone (unless explicit).
        if let Some((a, b)) = blend_pair
            && self.explicit_master.is_none()
        {
            let handover = match zone {
                BlendZone::EndA if self.decks[a].is_playing() && self.master != Some(a) => Some(a),
                BlendZone::EndB if self.decks[b].is_playing() && self.master != Some(b) => Some(b),
                _ => None,
            };
            if let Some(new_m) = handover {
                self.master = Some(new_m);
                let _ = self.events.push(Event::MasterDeckChanged { deck: Some(new_m) });
                if let Some(bpm) = self.decks[new_m].bpm() {
                    self.master_bpm = bpm;
                }
            }
        }

        // Beat clock for sync and FX.
        let master_info = self.master.map(|m| {
            let d = &self.decks[m];
            (d.current_beat().unwrap_or(0.0), d.is_playing())
        });
        let bpf = self.master_bpm / 60.0 / sr;
        let clock = match master_info {
            Some((beat, true)) => BeatClock {
                bpm: self.master_bpm,
                beat,
                beats_per_frame: bpf,
            },
            _ => BeatClock {
                bpm: self.master_bpm,
                beat: self.free_beat,
                beats_per_frame: bpf,
            },
        };
        self.free_beat = clock.beat + bpf * n as f64;
        let pattern_clock = self.pattern_clock(master_info, bpf, n);

        // Tempo Blend auto-start: leaving the playing side's dead zone queues
        // the stopped destination deck on the master's next bar (downbeat).
        if let Some((a, b)) = blend_pair {
            if zone == BlendZone::EndA && self.blend_auto_pending[b] {
                self.pending_start[b] = None;
                self.blend_auto_pending[b] = false;
            }
            if zone == BlendZone::EndB && self.blend_auto_pending[a] {
                self.pending_start[a] = None;
                self.blend_auto_pending[a] = false;
            }
            if prev_zone == BlendZone::EndA
                && zone != BlendZone::EndA
                && self.decks[a].is_playing()
                && !self.decks[b].is_playing()
                && self.pending_start[b].is_none()
            {
                let bar = self.master.and_then(|m| self.decks[m].bar_position());
                self.pending_start[b] = swap_beat(clock.beat, bar, SwapAt::Bar);
                self.blend_auto_pending[b] = true;
            } else if prev_zone == BlendZone::EndB
                && zone != BlendZone::EndB
                && self.decks[b].is_playing()
                && !self.decks[a].is_playing()
                && self.pending_start[a].is_none()
            {
                let bar = self.master.and_then(|m| self.decks[m].bar_position());
                self.pending_start[a] = swap_beat(clock.beat, bar, SwapAt::Bar);
                self.blend_auto_pending[a] = true;
            }
        } else {
            for d in 0..self.decks.len() {
                if self.blend_auto_pending[d] {
                    self.pending_start[d] = None;
                    self.blend_auto_pending[d] = false;
                }
            }
        }

        self.run_pending_swap(&clock, n, matches!(master_info, Some((_, true))));
        self.run_pending_starts(&clock, n, matches!(master_info, Some((_, true))));

        // Compute blended target BPM when both sides of the pair are playing.
        let active_blend = blend_pair.and_then(|(a, b)| {
            if !self.decks[a].is_playing() || !self.decks[b].is_playing() {
                return None;
            }
            let bpm_a = self.decks[a].base_bpm()?;
            let bpm_b = self.decks[b].base_bpm()?;
            let bpm_b_aligned = align_bpm(bpm_b, bpm_a);
            let t = ((u - BLEND_DEAD_ZONE) / (1.0 - 2.0 * BLEND_DEAD_ZONE)).clamp(0.0, 1.0);
            let raw = bpm_a + (bpm_b_aligned - bpm_a) * t;
            let block_s = n as f64 / sr;
            let alpha = 1.0 - (-block_s / BLEND_SMOOTH_S).exp();
            let smoothed = if self.blend_pair == Some((a, b)) {
                match self.blend_bpm {
                    Some(prev) => {
                        let next = prev + (raw - prev) * alpha;
                        if (t == 0.0 || t == 1.0) && (next - raw).abs() < 1e-4 {
                            raw
                        } else {
                            next
                        }
                    }
                    None => raw,
                }
            } else {
                raw
            };
            self.blend_bpm = Some(smoothed);
            self.blend_pair = Some((a, b));
            Some((a, b, smoothed))
        });
        if active_blend.is_none() {
            self.blend_bpm = None;
            self.blend_pair = None;
        }
        if let Some((a, b, bpm)) = active_blend
            && let Some(m) = self.master
            && (m == a || m == b)
            && let Some(my_bpm) = self.decks[m].track_bpm()
        {
            self.master_bpm = align_bpm(bpm, my_bpm);
        }

        let master_reference = self
            .master
            .and_then(|m| self.decks[m].key_reference().map(|(k, o)| (m, k, o)));
        let master_shift = self.master.map_or(0.0, |m| self.decks[m].key_shift_target());
        let target = master_info.map(|(beat, playing)| SyncTarget {
            bpm: self.master_bpm,
            beat,
            playing,
            master_key: master_reference,
            master_shift,
        });
        // Per-channel FX clocks: the channel's own deck if it plays a track
        // with a grid, else the master clock.
        let mut clocks = [clock; MAX_DECKS];
        for (i, d) in self.decks.iter().enumerate() {
            if d.is_playing()
                && let (Some(bpm), Some(beat)) = (d.bpm(), d.current_beat())
                && bpm > 1.0
            {
                clocks[i] = BeatClock {
                    bpm,
                    beat,
                    beats_per_frame: bpm / 60.0 / sr,
                };
            }
        }

        // Decks.
        {
            let mut ctx = RtCtx {
                quantize: self.quantize,
                events: &mut self.events,
                garbage: &mut self.garbage,
                leaked: &mut self.leaked,
            };
            for (i, deck) in self.decks.iter_mut().enumerate() {
                let is_master = self.master == Some(i);
                let blend_bpm = active_blend
                    .and_then(|(a, b, bpm)| (i == a || i == b).then_some(bpm));
                deck.prepare(n, if is_master { None } else { target }, is_master, blend_bpm);
                deck.render(&mut self.deck_bufs[i], n, &mut ctx);
            }
        }
        // Stem FX: the split-off part goes through its unit(s), or its
        // channel's Channel FX, then back in.
        for i in 0..self.decks.len() {
            let tempo = self.tempo_part(i).is_some();
            if let Some(ch) = self.channels.get_mut(i) {
                ch.color_on_part = false;
            }
            let Some(part) = self.decks[i].part_output(n) else {
                continue;
            };
            for (k, unit) in self.tempo_fx.iter_mut().enumerate() {
                let live = k % TEMPO_FX_SLOTS == 0 || self.tempo_fx_multi[k / TEMPO_FX_SLOTS];
                if live && matches!(unit.target(), FxTarget::Part(c, _) if c == i) {
                    unit.process(part, &clocks[i]);
                }
            }
            if !tempo
                && let Some(ch) = self.channels.get_mut(i)
                && ch.color_part.is_some()
            {
                ch.color.process(part, &clocks[i]);
                ch.color_on_part = true;
            }
            for (m, p) in self.deck_bufs[i][..n * 2].iter_mut().zip(part.iter()) {
                *m += *p;
            }
        }

        // The decks before the mixer, for their own outputs.
        {
            let w = 2 * MAX_DECKS;
            let outs = &mut self.deck_out_buf[..n * w];
            outs.fill(0.0);
            for (d, buf) in self.deck_bufs.iter().enumerate() {
                for (f, s) in outs.chunks_exact_mut(w).zip(buf[..n * 2].chunks_exact(2)) {
                    f[d * 2] = s[0];
                    f[d * 2 + 1] = s[1];
                }
            }
        }

        // Mixer.
        let len = n * 2;
        let master_buf = &mut self.master_buf[..len];
        let cue_buf = &mut self.cue_buf[..len];
        master_buf.fill(0.0);
        cue_buf.fill(0.0);
        let xf = if self.crossfader_on {
            crossfader_gains(self.crossfader, self.xf_curve)
        } else {
            (1.0, 1.0)
        };
        let master_lin = level_gain(self.master_level);
        self.master_gain.set(master_lin);
        let block_s = n as f32 / sr as f32;
        let contrib_a = (-block_s / 0.25).exp();
        let external = self.external_mixer;
        for (i, ch) in self.channels.iter_mut().enumerate() {
            let buf = &mut self.deck_bufs[i][..len];
            // Stem audition: those stems on the cue, after trim / auto gain.
            if let Some(part) = self.decks[i].audition_output(n) {
                let g = ch.pre_gain.target();
                for (c, s) in cue_buf.iter_mut().zip(part.iter()) {
                    *c += *s * g;
                }
            }
            if external {
                // The external mixer has the deck: nothing reaches the
                // master or the cue here. Its level still tells which deck
                // is playing out loud.
                let ms = buf.iter().map(|v| v * v).sum::<f32>() / len.max(1) as f32;
                ch.contribution = ch.contribution * contrib_a + ms * (1.0 - contrib_a);
                ch.gain_to_master = 1.0;
                ch.update_gains(self.decks[i].auto_gain_db(), xf);
                continue;
            }
            let auto_gain = self.decks[i].auto_gain_db();
            ch.update_gains(auto_gain, xf);
            // Metronome of the preview: in the deck's own output.
            let click = self.decks[i].metronome_out(n);
            if let Some((c, false)) = click {
                for (f, v) in buf.as_chunks_mut::<2>().0.iter_mut().zip(c) {
                    f[0] += v;
                    f[1] += v;
                }
            }
            let ch_clock = clocks[i];
            ch.process_pre(buf, &ch_clock);
            for (k, unit) in self.tempo_fx.iter_mut().enumerate() {
                let live = k % TEMPO_FX_SLOTS == 0 || self.tempo_fx_multi[k / TEMPO_FX_SLOTS];
                if live && unit.target() == FxTarget::Channel(i) {
                    unit.process(buf, &ch_clock);
                }
            }
            self.hold_fx[i].process(buf, &ch_clock);
            // An audition takes the channel's place on the cue.
            if ch.cue && self.decks[i].audition_live() == 0 {
                for (c, s) in cue_buf.iter_mut().zip(buf.iter()) {
                    *c += *s;
                }
            }
            // Metronome of a deck: on the cue bus, whatever the CUE key.
            if let Some((c, true)) = click {
                for (f, v) in cue_buf.as_chunks_mut::<2>().0.iter_mut().zip(c) {
                    f[0] += v;
                    f[1] += v;
                }
            }
            let mut sum_sq = 0.0f32;
            for (m, f) in master_buf
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(buf.chunks_exact(2))
            {
                let g = ch.post_gain.next();
                let l = f[0] * g;
                let r = f[1] * g;
                sum_sq += l * l + r * r;
                m[0] += l;
                m[1] += r;
            }
            let ms = sum_sq / len.max(1) as f32;
            ch.contribution = ch.contribution * contrib_a + ms * (1.0 - contrib_a);
            ch.gain_to_master = ch.post_gain.target() * master_lin;
        }

        let sampler_buf = &mut self.sampler_buf[..len];
        sampler_buf.fill(0.0);
        self.sampler
            .mix_into(sampler_buf, level_gain(self.sampler_level), &clock);
        for (k, unit) in self.tempo_fx.iter_mut().enumerate() {
            let live = k % TEMPO_FX_SLOTS == 0 || self.tempo_fx_multi[k / TEMPO_FX_SLOTS];
            if live && unit.target() == FxTarget::Sampler {
                unit.process(sampler_buf, &clock);
            }
        }
        for (m, s) in master_buf.iter_mut().zip(sampler_buf.iter()) {
            *m += *s;
        }
        if self.sampler_cue {
            for (c, s) in cue_buf.iter_mut().zip(sampler_buf.iter()) {
                *c += *s;
            }
        }
        self.sampler.mix_audition(master_buf, cue_buf, &clock);
        self.pattern.mix_into(master_buf, &pattern_clock);
        // Mic / aux after the decks and sampler (talkover ducks them).
        self.input
            .process(&mut self.input_buf[..len], master_buf, cue_buf);
        for (k, unit) in self.tempo_fx.iter_mut().enumerate() {
            let live = k % TEMPO_FX_SLOTS == 0 || self.tempo_fx_multi[k / TEMPO_FX_SLOTS];
            if live && unit.target() == FxTarget::Master {
                unit.process(master_buf, &clock);
            }
        }
        // Test tone (first-start guide): −18 dBFS with a short ramp.
        if self.test_tone || self.test_tone_gain > 0.0 {
            const LEVEL: f32 = 0.125;
            let ramp = 1.0 / (self.sr as f32 * 0.01);
            let step = 440.0 * std::f32::consts::TAU / self.sr as f32;
            for (m, c) in master_buf
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(cue_buf.as_chunks_mut::<2>().0.iter_mut())
            {
                let target = if self.test_tone { 1.0 } else { 0.0 };
                self.test_tone_gain += (target - self.test_tone_gain).clamp(-ramp, ramp);
                self.test_tone_phase = (self.test_tone_phase + step) % std::f32::consts::TAU;
                let s = self.test_tone_phase.sin() * LEVEL * self.test_tone_gain;
                m[0] += s;
                m[1] += s;
                c[0] += s;
                c[1] += s;
            }
        }
        // Booth: master bus before master level / limiter.
        self.booth_gain.set(level_gain(self.booth_level));
        for (b, m) in self.booth_buf[..len]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(master_buf.chunks_exact(2))
        {
            let g = self.booth_gain.next();
            b[0] = soft_clip(m[0] * g);
            b[1] = soft_clip(m[1] * g);
        }
        if self.master_cue {
            for (c, m) in cue_buf.iter_mut().zip(master_buf.iter()) {
                *c += *m;
            }
        }

        // Headphones: cue bus / master blend, from the master bus before
        // master level / limiter (like the booth), so the master knob never
        // lowers the master in the headphones. DJ-mixer curve: both sides at
        // full in the centre, only the other side fades towards an end.
        let cg = (2.0 * (1.0 - self.hp_mix)).min(1.0);
        let mg = (2.0 * self.hp_mix).min(1.0);
        self.hp_gain.set(level_gain(self.hp_level));
        let split = self.split_cue;
        for (c, m) in cue_buf
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(master_buf.chunks_exact(2))
        {
            let g = self.hp_gain.next();
            if split {
                // Cue in mono on the left, the master in mono on the right.
                let cue = (c[0] + c[1]) * 0.5;
                let main = (m[0] + m[1]) * 0.5;
                c[0] = soft_clip(cue * g);
                c[1] = soft_clip(main * g);
            } else {
                c[0] = soft_clip((c[0] * cg + m[0] * mg) * g);
                c[1] = soft_clip((c[1] * cg + m[1] * mg) * g);
            }
        }
        self.hp_meter.process(cue_buf);

        for f in master_buf.as_chunks_mut::<2>().0 {
            let g = self.master_gain.next();
            f[0] *= g;
            f[1] *= g;
        }
        if self.limiter_on {
            self.limiter.process(master_buf);
        }
        self.master_meter.process(master_buf);

        if self.record_enabled {
            let (pushed, _) = self.record.push_partial_slice(master_buf);
            self.record_dropped += (len - pushed.len()) as u64;
            if self.voice_enabled {
                // The input alone, in the same block as the master: the two
                // files stay sample-aligned.
                let _ = self.voice.push_partial_slice(&self.input_buf[..len]);
            }
        }

        self.frames_total += n as u64;
    }

    fn publish(&mut self) {
        let s = &mut self.state;
        s.frames = self.frames_total;
        for (i, d) in self.decks.iter().enumerate() {
            s.decks[i] = d.state(self.master == Some(i));
            s.decks[i].start_on_beat = self.pending_start[i];
        }
        let mut audible = AudibleState::default();
        // With an external mixer the master knob is not on the decks' way.
        let master_lin = if self.external_mixer {
            1.0
        } else {
            level_gain(self.master_level)
        };
        let mut best: Option<(usize, f32)> = None;
        for (i, c) in self.channels.iter().enumerate() {
            s.channels[i] = c.state();
            s.channels[i].hold_fx = self.hold_fx[i].pad_state();
            let level = c.contribution.max(0.0).sqrt() * master_lin;
            audible.level[i] = level;
            let playing = self.decks[i].is_playing() && self.decks[i].is_loaded();
            audible.audible[i] = playing && level > AUDIBLE_THRESHOLD;
            if audible.audible[i] && best.is_none_or(|(_, l)| level > l) {
                best = Some((i, level));
            }
        }
        audible.dominant = best.map(|(i, _)| i);
        s.audible = audible;
        s.master_meter = self.master_meter.reading();
        s.headphone_meter = self.hp_meter.reading();
        s.limiter_reduction_db = if self.limiter_on {
            self.limiter.gain_reduction_db()
        } else {
            0.0
        };
        s.crossfader = self.crossfader;
        s.crossfader_curve = self.xf_curve;
        s.master_level = self.master_level;
        s.headphone_mix = self.hp_mix;
        s.headphone_level = self.hp_level;
        s.sampler_level = self.sampler_level;
        s.sampler_cue = self.sampler_cue;
        s.booth_level = self.booth_level;
        s.master_cue = self.master_cue;
        s.split_cue = self.split_cue;
        s.crossfader_on = self.crossfader_on;
        s.tempo_blend = self.tempo_blend;
        s.external_mixer = self.external_mixer;
        s.quantize = self.quantize;
        s.master_deck = self.master;
        s.master_bpm = self.master_bpm;
        s.clock_beat = self.free_beat;
        s.pending_swap = self.pending_swap.map(|(p, _)| p);
        for u in 0..TEMPO_FX_UNITS {
            s.tempo_fx[u] = self.tempo_fx[u * TEMPO_FX_SLOTS].state();
            for k in 1..TEMPO_FX_SLOTS {
                s.tempo_fx_slots[u][k - 1] = self.tempo_fx[u * TEMPO_FX_SLOTS + k].state();
            }
        }
        s.tempo_fx_multi = self.tempo_fx_multi;
        s.sampler = self.sampler.state();
        s.sequencer = self.sampler.sequencer();
        s.pattern = self.pattern.state();
        s.auditioning = self.sampler.auditioning();
        s.input = self.input.state();
        s.record_tap = self.record_enabled;
        s.record_dropped = self.record_dropped;
        s.garbage_leaked = self.leaked;
        *self.state_in.input_buffer_mut() = *s;
        self.state_in.publish();
    }
}
