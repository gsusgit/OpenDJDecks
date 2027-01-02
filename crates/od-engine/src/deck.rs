//! One deck: transport, cueing, loops, slip, sync, jog and the playback
//! resampler / keylock.
//!
//! All positions inside the deck are in frames at the engine rate (`f64`);
//! cues and the beatgrid are converted from seconds on the fly.

use std::sync::Arc;

use od_core::MusicalKey;

use crate::command::{DeckCommand, JogMode, MemoryCueJump, SlicerCommand, TempoRange};
use crate::config::{HOT_CUE_BANKS, HOT_CUES, Profile, SLICER_SLICES};
use crate::keylock::{MAX_FEED, Stretcher};
use crate::rt::RtCtx;
use crate::state::{DeckState, Event, LoopState, SlicerState};
use crate::stems::{StemRamp, frame_at};
use crate::track::{HotCue, TrackData};

/// Audio length of one jog platter revolution (33⅓ rpm record).
pub const SECONDS_PER_REVOLUTION: f64 = 1.8;

/// Silence before the first sample, so a scratch at the start still has
/// room to move backward. About four platter revolutions.
pub const LEAD_IN_S: f64 = 8.0;

/// Pitch bend from turning the platter when it does not scratch (not
/// touched, or bend mode): extra speed per revolution per second of turn.
/// A turn moves the track ahead or back by this many seconds per
/// revolution (a sixteenth of a turn: 5 ms).
pub const JOG_BEND_PER_REV_PER_S: f64 = 0.08;

/// Time over which turned revolutions are spread before they become a
/// speed. Platter turns reach the engine in batches (once per window frame,
/// up to 33 ms in low-CPU mode); taken as arriving within one audio block
/// they made short bends of many per cent.
const JOG_BEND_SPREAD_S: f64 = 0.06;
/// Time constant with which scratch movement follows the jog.
const SCRATCH_SMOOTHING_S: f64 = 0.012;
/// A platter let go while it still turns this far from the play speed (as a
/// fraction of it, either way) spins out: the track follows it until it is
/// back near the play speed or stops (a spinback, a brake).
const SPIN_OUT_MARGIN: f64 = 0.3;
/// A spinning-out platter that sends nothing for this long has stopped.
const SPIN_OUT_IDLE_S: f64 = 0.08;
/// Maximum continuous phase-correction speed offset while synced.
const MAX_PHASE_CORRECTION: f64 = 0.03;

/// Sync master information handed to followers before each block.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SyncTarget {
    pub bpm: f64,
    /// Master beat position (fractional) at the start of the block.
    pub beat: f64,
    pub playing: bool,
    /// The master deck, its track key and its audible pitch offset in
    /// semitones (key shift, plus the tempo pitch change without keylock).
    pub master_key: Option<(usize, MusicalKey, f64)>,
    /// The master deck's own key shift (without the tempo pitch change).
    pub master_shift: f32,
}

/// Key sync moves the key shift to its target over this time (seconds for
/// the full ±2 semitones; shorter moves are proportionally quicker).
const KEY_SYNC_RAMP_S: f64 = 0.1;
/// Ramp speed in semitones per second.
const KEY_SYNC_RAMP_RATE: f64 = 2.0 / KEY_SYNC_RAMP_S;

/// Slicer domain.
#[derive(Clone, Copy, Debug)]
struct Slicer {
    beats: f64,
    loop_mode: bool,
    /// Domain start as a grid beat (`None` without a grid).
    start_beat: Option<f64>,
    start: f64,
    end: f64,
    held: Option<usize>,
}

/// A jump scheduled for an exact frame offset (quantized hot cue jumps).
#[derive(Clone, Copy, Debug)]
struct PendingJump {
    /// Frames of output until the jump happens.
    in_frames: usize,
    target: f64,
    loop_range: Option<(f64, f64)>,
}

/// Gain ramp of a smooth jump ([`DeckCommand::JumpSmooth`]): ~6 ms out, ~4 ms in.
#[derive(Clone, Copy, Debug)]
enum SmoothJump {
    /// Waiting until the fade-out can finish on `downbeat` (a frame of the grid).
    Wait { downbeat: f64, target: f64 },
    /// Fading the current audio down to silence, then jumping.
    Out {
        left: usize,
        total: usize,
        target: f64,
        from: f32,
        /// Quantized jumps end this fade on this downbeat frame.
        downbeat: Option<f64>,
        /// Source-frame distance from the start of the fade to `downbeat`.
        fade_span: f64,
        /// Relative beat jump ([`DeckCommand::BeatJumpSmooth`]): the target
        /// is resolved from the playhead when the fade-out ends.
        beats: Option<i32>,
    },
    /// Fading the new audio back up to unity.
    In { left: usize, total: usize },
}

/// What a quantized reverse / censor starts once the playhead reaches the
/// nearest beat line ahead (`Deck::pending_reverse`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum PendingReverse {
    /// Reverse toggled on.
    Reverse,
    /// Censor, held (`None`) or timed for this many seconds, counted from
    /// the actual start.
    Censor(Option<f64>),
}

pub(crate) struct Deck {
    index: usize,
    sr: f64,
    track: Option<Arc<TrackData>>,
    pos: f64,
    playing: bool,
    at_end: bool,

    tempo_fader: f32,
    tempo_range: TempoRange,
    sync: bool,
    sync_mode: crate::command::SyncMode,
    /// Tempo factor imposed by sync while following a master.
    sync_tempo: Option<f64>,
    /// Tempo factor imposed by Tempo Blend (separate from sync and fader).
    blend_tempo: Option<f64>,
    /// Seconds left of a Tempo Blend ramp back to the fader tempo.
    blend_ramp_left: f64,
    sync_snap_pending: bool,
    phase_correction: f64,
    bend: f64,
    jog_bend: f64,
    jog_bend_accum: f64,
    jog_mode: JogMode,
    jog_touched: bool,
    jog_pending: f64,
    scratch_speed: f64,
    /// Let go while still spinning ([`SPIN_OUT_MARGIN`]): the track keeps
    /// following the platter; seconds since its last movement.
    spin_out: Option<f64>,
    reverse: bool,
    speed: f64,

    keylock: bool,
    key_shift: f32,
    /// Key shift heard now: follows `key_shift` at once, except after a key
    /// sync change, which ramps it to `key_shift` ([`KEY_SYNC_RAMP_S`]).
    key_shift_now: f32,
    /// A key sync ramp is running.
    key_shift_ramping: bool,
    key_sync: bool,
    /// Key sync: compute the shift on the next block (turned on, key or
    /// master changed).
    key_sync_pending: bool,
    /// Key sync: the master deck, its track key and its own key shift the
    /// shift was computed for (tempo changes alone do not recompute).
    key_sync_ref: Option<(usize, MusicalKey, f32)>,
    track_key: Option<MusicalKey>,
    gain_adjust_db: f32,
    stretcher: Option<Stretcher>,
    /// Stem FX: the part sent to a Tempo FX unit on its own (`None` = off),
    /// its stretcher (fed in lock-step with `stretcher`) and its output.
    fx_part: Option<crate::stems::Stem>,
    /// Stem audition ([66]): stems (bit = `Stem::index`) sent to the cue on
    /// their own; 0 = off. Stem FX takes the split first.
    audition: u8,
    part_st: Option<Stretcher>,
    part_buf: Vec<f32>,
    /// Frame offset into `part_buf` of the segment being rendered.
    part_off: usize,
    /// Rendering into a scratch buffer (keylock crossfade): no part output.
    part_suppress: bool,
    part_discard: usize,
    kl_part_in: [Vec<f32>; 2],
    kl_part_out: [Vec<f32>; 2],
    kl_active: bool,
    /// The stretcher is being primed over several blocks; output comes from
    /// the resampler until the playhead reaches `kl_target`.
    kl_priming: bool,
    /// Input frame at which the primed stretcher's output starts.
    kl_target: f64,
    kl_feed_pos: i64,
    /// Input frames the stretcher's feed is ahead of the playhead, not
    /// following the loop: the feed is placed again from it when the loop
    /// changes, so audio and playhead never drift a loop length apart.
    kl_lead: f64,
    /// The loop range the feed last followed ([`Deck::kl_loop_range`]).
    kl_loop: Option<(i64, i64)>,
    kl_discard: usize,
    kl_in: [Vec<f32>; 2],
    kl_out: [Vec<f32>; 2],
    /// Resampler output used to crossfade into the stretcher output.
    kl_mix: Vec<f32>,

    cue_point: f64,
    cue_preview: bool,
    play_latched: bool,
    hot_cues: [[Option<HotCue>; HOT_CUES]; HOT_CUE_BANKS],
    hot_bank: usize,
    hot_preview: Option<usize>,
    /// A MOMENTARY hot cue held while playing: on release the deck returns
    /// where it would have been (slip).
    hot_momentary: Option<usize>,
    auto_cue: bool,
    beat_jump_size: f64,
    censor: bool,
    /// Seconds left of a timed censor ([`DeckCommand::CensorFor`]).
    censor_left: Option<f64>,
    /// Search speed while a SEARCH button is held (0 = off).
    search: f64,
    /// Armed active loop (frames).
    active_loop: Option<(f64, f64)>,
    slicer: Option<Slicer>,

    loop_in: Option<f64>,
    loop_out: Option<f64>,
    loop_active: bool,
    loop_beats: Option<f64>,
    roll: bool,
    roll_saved: Option<(Option<f64>, Option<f64>, bool, Option<f64>)>,

    slip: bool,
    slip_pos: f64,
    slip_diverged: bool,

    pending_jump: Option<PendingJump>,
    /// Smooth jump in progress (wait, fade out, or fade in).
    smooth_jump: Option<SmoothJump>,
    /// Output gain of the smooth jump, 1 when idle.
    smooth_gain: f32,
    /// Set while the smooth jump itself calls [`Deck::jump_to`].
    smooth_internal: bool,
    /// Quantized reverse / censor waiting for the beat line ahead (frames).
    pending_reverse: Option<(f64, PendingReverse)>,
    /// Reverse toggle started with quantize: keeps the hidden slip position
    /// and returns to it (in phase) when toggled off, like censor.
    reverse_slip: bool,

    /// Stem levels set by the user (vocals, drums, bass, inst).
    stem_target: [f32; 4],
    /// Smoothed levels applied to output frames (resampler path).
    stem_play: StemRamp,
    /// Smoothed levels applied to the frames fed to the keylock stretcher.
    stem_feed: StemRamp,

    metronome: Metronome,
}

/// Click on every beat of the grid (grid editing). The clicks are built
/// once with the deck; rendering only copies them.
struct Metronome {
    on: bool,
    level: f32,
    cue: bool,
    /// 1.5 kHz (the 1 of the bar) and 1 kHz clicks, 8 ms, decaying.
    high: Box<[f32]>,
    low: Box<[f32]>,
    /// Click playing: which one and how far into it.
    playing: Option<(bool, usize)>,
    /// Mono click output of the last block.
    out: Vec<f32>,
    /// The last block held a click.
    sounding: bool,
}

impl Metronome {
    fn new(sample_rate: u32, max_block: usize) -> Self {
        let click = |freq: f64| -> Box<[f32]> {
            let sr = sample_rate as f64;
            let n = (0.008 * sr) as usize;
            (0..n)
                .map(|i| {
                    let t = i as f64 / sr;
                    // 0.2 ms attack, then an exponential decay to ≈ −35 dB.
                    let env = (t / 0.0002).min(1.0) * (-t / 0.0018).exp();
                    ((std::f64::consts::TAU * freq * t).sin() * env) as f32
                })
                .collect()
        };
        Self {
            on: false,
            level: 0.5,
            cue: true,
            high: click(1500.0),
            low: click(1000.0),
            playing: None,
            out: vec![0.0; max_block],
            sounding: false,
        }
    }
}

#[inline]
fn hermite(xm1: f32, x0: f32, x1: f32, x2: f32, t: f32) -> f32 {
    let c1 = 0.5 * (x1 - xm1);
    let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
    ((c3 * t + c2) * t + c1) * t + x0
}

impl Deck {
    pub fn new(index: usize, sample_rate: u32, max_block: usize, profile: Profile) -> Self {
        let stretcher = Stretcher::new(sample_rate, profile);
        // Stem FX under keylock needs a second stretcher (not on Lite).
        let part_st = if profile == Profile::Full {
            Stretcher::new(sample_rate, profile)
        } else {
            None
        };
        Self {
            index,
            sr: sample_rate as f64,
            track: None,
            pos: 0.0,
            playing: false,
            at_end: false,
            tempo_fader: 0.0,
            tempo_range: TempoRange::default(),
            sync: false,
            sync_mode: crate::command::SyncMode::Beat,
            sync_tempo: None,
            blend_tempo: None,
            blend_ramp_left: 0.0,
            sync_snap_pending: false,
            phase_correction: 0.0,
            bend: 0.0,
            jog_bend: 0.0,
            jog_bend_accum: 0.0,
            jog_mode: JogMode::default(),
            jog_touched: false,
            jog_pending: 0.0,
            scratch_speed: 0.0,
            spin_out: None,
            reverse: false,
            speed: 0.0,
            keylock: false,
            key_shift: 0.0,
            key_shift_now: 0.0,
            key_shift_ramping: false,
            key_sync: false,
            key_sync_pending: false,
            key_sync_ref: None,
            track_key: None,
            gain_adjust_db: 0.0,
            stretcher,
            fx_part: None,
            audition: 0,
            part_st,
            part_buf: vec![0.0; max_block * 2],
            part_off: 0,
            part_suppress: false,
            part_discard: 0,
            kl_part_in: [vec![0.0; MAX_FEED], vec![0.0; MAX_FEED]],
            kl_part_out: [
                vec![0.0; max_block.max(MAX_FEED)],
                vec![0.0; max_block.max(MAX_FEED)],
            ],
            kl_active: false,
            kl_priming: false,
            kl_target: 0.0,
            kl_mix: vec![0.0; MAX_FEED * 2],
            kl_feed_pos: 0,
            kl_lead: 0.0,
            kl_loop: None,
            kl_discard: 0,
            kl_in: [vec![0.0; MAX_FEED], vec![0.0; MAX_FEED]],
            kl_out: [
                vec![0.0; max_block.max(MAX_FEED)],
                vec![0.0; max_block.max(MAX_FEED)],
            ],
            cue_point: 0.0,
            cue_preview: false,
            play_latched: false,
            hot_cues: [[None; HOT_CUES]; HOT_CUE_BANKS],
            hot_bank: 0,
            hot_preview: None,
            hot_momentary: None,
            auto_cue: true,
            beat_jump_size: 4.0,
            censor: false,
            censor_left: None,
            search: 0.0,
            active_loop: None,
            slicer: None,
            loop_in: None,
            loop_out: None,
            loop_active: false,
            loop_beats: None,
            roll: false,
            roll_saved: None,
            slip: false,
            slip_pos: 0.0,
            slip_diverged: false,
            pending_jump: None,
            smooth_jump: None,
            smooth_gain: 1.0,
            smooth_internal: false,
            pending_reverse: None,
            reverse_slip: false,
            stem_target: [1.0; 4],
            stem_play: StemRamp::new(sample_rate),
            stem_feed: StemRamp::new(sample_rate),
            metronome: Metronome::new(sample_rate, max_block),
        }
    }

    // ----- helpers -------------------------------------------------------

    fn frames(&self) -> f64 {
        self.track.as_ref().map_or(0.0, |t| t.frames() as f64)
    }

    fn has_grid(&self) -> bool {
        self.track.as_ref().is_some_and(|t| !t.beatgrid.is_empty())
    }

    /// Fractional beat number at a frame position.
    pub fn beat_at(&self, frames: f64) -> Option<f64> {
        self.track
            .as_ref()?
            .beatgrid
            .beat_position(frames / self.sr)
    }

    /// Frame position of a fractional beat number.
    fn frames_of_beat(&self, beat: f64) -> Option<f64> {
        self.track
            .as_ref()?
            .beatgrid
            .time_of_beat(beat)
            .map(|t| t * self.sr)
    }

    /// Track BPM (grid) at the playhead: the grid's stated tempo of the
    /// current beat. Beat times are stored to the millisecond, so measuring
    /// neighbouring beats would make the readout (and sync) flicker.
    pub fn track_bpm(&self) -> Option<f64> {
        let grid = &self.track.as_ref()?.beatgrid;
        let i = grid.beat_index_at(self.pos / self.sr).unwrap_or(0);
        grid.beats.get(i).map(|b| b.bpm).filter(|b| *b > 0.0)
    }

    pub(crate) fn fader_tempo(&self) -> f64 {
        (1.0 + self.tempo_fader as f64 * self.tempo_range.fraction()).max(0.0)
    }

    /// Base BPM (track BPM × pitch fader), ignoring sync and Tempo Blend.
    pub(crate) fn base_bpm(&self) -> Option<f64> {
        self.track_bpm().map(|b| b * self.fader_tempo())
    }

    /// Requests a beat-phase snap on the next block (used when Tempo Blend
    /// auto-starts a deck on a downbeat).
    pub(crate) fn request_sync_snap(&mut self) {
        if self.sync_mode == crate::command::SyncMode::Beat {
            self.sync_snap_pending = true;
        }
    }

    /// Tempo factor from Tempo Blend, sync or fader (without bends).
    pub fn tempo(&self) -> f64 {
        self.blend_tempo
            .or(self.sync_tempo)
            .unwrap_or_else(|| self.fader_tempo())
    }

    /// Effective BPM (track BPM × tempo), if the track has a grid.
    pub fn bpm(&self) -> Option<f64> {
        self.track_bpm().map(|b| b * self.tempo())
    }

    pub fn is_loaded(&self) -> bool {
        self.track.is_some()
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn sync_enabled(&self) -> bool {
        self.sync
    }

    pub fn current_beat(&self) -> Option<f64> {
        self.beat_at(self.pos)
    }

    /// Position (1..=4) of the current beat in its bar, from the grid.
    pub fn bar_position(&self) -> Option<u8> {
        let grid = &self.track.as_ref()?.beatgrid;
        let i = grid.beat_index_at(self.pos / self.sr)?;
        grid.beats.get(i).map(|b| b.bar_position)
    }

    /// Auto gain of the loaded track with your correction, in dB.
    pub fn auto_gain_db(&self) -> f32 {
        self.track().map_or(0.0, |t| t.auto_gain_db + self.gain_adjust_db)
    }

    pub fn track(&self) -> Option<&Arc<TrackData>> {
        self.track.as_ref()
    }

    fn snap(&self, frames: f64, quantize: bool) -> f64 {
        if quantize
            && self.has_grid()
            && let Some(b) = self.beat_at(frames)
            && let Some(f) = self.frames_of_beat(b.round())
        {
            return f.max(0.0);
        }
        frames
    }

    fn beat_len_frames(&self) -> f64 {
        let bpm = self.track_bpm().unwrap_or(120.0);
        60.0 / bpm * self.sr
    }

    /// Stem FX: sends `part` to its own output ([`Deck::part_output`]) instead
    /// of the main one. A change re-primes keylock so both stretchers start
    /// together.
    pub(crate) fn set_fx_part(&mut self, part: Option<crate::stems::Stem>) {
        if self.fx_part != part {
            let before = self.split();
            self.fx_part = part;
            self.resplit(before);
        }
    }

    /// Stem audition ([66]): the stems of `mask` (bit = `Stem::index`) go to
    /// the headphone cue on their own, the deck's output stays as it is.
    pub(crate) fn set_audition(&mut self, mask: u8) {
        let mask = mask & 0x0F;
        if self.audition != mask {
            let before = self.split();
            self.audition = mask;
            self.resplit(before);
        }
    }

    /// A changed split re-primes keylock so both stretchers start together.
    fn resplit(&mut self, before: Option<crate::stems::PartSplit>) {
        if self.split() != before {
            self.kl_active = false;
            self.kl_priming = false;
        }
    }

    /// What is split off: Stem FX first, else the audition.
    fn split(&self) -> Option<crate::stems::PartSplit> {
        use crate::stems::PartSplit;
        match (self.fx_part, self.audition) {
            (Some(p), _) => Some(PartSplit::Fx(p)),
            (None, 0) => None,
            (None, m) => Some(PartSplit::Audition(m)),
        }
    }

    /// The audition mask in effect (0 while Stem FX holds the split or the
    /// track has no stems).
    pub(crate) fn audition_live(&self) -> u8 {
        let stems = self.track.as_ref().is_some_and(|t| t.stems.is_some());
        match self.split() {
            Some(crate::stems::PartSplit::Audition(m)) if stems => m,
            _ => 0,
        }
    }

    /// The part split off for Stem FX in the last block, if any.
    pub(crate) fn part_output(&mut self, frames: usize) -> Option<&mut [f32]> {
        let active = matches!(self.split(), Some(crate::stems::PartSplit::Fx(_)))
            && self.track.as_ref().is_some_and(|t| t.stems.is_some());
        active.then(|| &mut self.part_buf[..frames * 2])
    }

    /// The auditioned stems of the last block (cue only), if any.
    pub(crate) fn audition_output(&self, frames: usize) -> Option<&[f32]> {
        (self.audition_live() != 0).then(|| &self.part_buf[..frames * 2])
    }

    /// Splitting in the keylock path (needs the part stretcher).
    fn split_keylock(&self, track: &TrackData) -> Option<crate::stems::PartSplit> {
        self.split()
            .filter(|_| self.part_st.is_some() && track.stems.is_some())
    }


    fn fade_out_frames(&self) -> usize {
        ((self.sr * 0.006).round() as usize).max(1)
    }

    fn fade_in_frames(&self) -> usize {
        ((self.sr * 0.004).round() as usize).max(1)
    }

    fn cancel_smooth(&mut self) {
        self.smooth_jump = None;
        self.smooth_gain = 1.0;
        self.smooth_internal = false;
    }

    /// Leaves an active loop when `target` is outside it. Loop points stay
    /// so RELOOP can bring the loop back.
    fn exit_loop_if_outside(&mut self, target: f64) {
        if !self.loop_active {
            return;
        }
        if let (Some(i), Some(o)) = (self.loop_in, self.loop_out)
            && (target < i || target >= o)
        {
            let was = self.slip_action_active();
            self.loop_active = false;
            self.update_slip(was);
        }
    }

    fn begin_smooth_out(&mut self, target: f64) {
        let total = self.fade_out_frames();
        self.smooth_jump = Some(SmoothJump::Out {
            left: total,
            total,
            target,
            from: self.smooth_gain,
            downbeat: None,
            fade_span: 0.0,
            beats: None,
        });
    }

    /// Starts the immediate ~6 ms fade-out of a relative beat jump.
    fn begin_smooth_out_beats(&mut self, beats: i32) {
        let total = self.fade_out_frames();
        self.smooth_jump = Some(SmoothJump::Out {
            left: total,
            total,
            target: self.pos,
            from: self.smooth_gain,
            downbeat: None,
            fade_span: 0.0,
            beats: Some(beats),
        });
    }

    /// Frame `beats` beats away from the playhead, keeping the fractional
    /// position inside the beat. `None` without a grid.
    fn beat_jump_target(&self, beats: i32) -> Option<f64> {
        if !self.has_grid() {
            return None;
        }
        let cur = self.beat_at(self.pos)?;
        self.frames_of_beat(cur + beats as f64)
    }

    /// [`DeckCommand::BeatJumpSmooth`]: bar-quantized relative jump that
    /// keeps the phase inside the beat.
    fn beat_jump_smooth(&mut self, beats: i32) {
        if beats == 0 || !self.has_grid() {
            return;
        }
        self.stop_spin_out();
        self.pending_jump = None;
        if !self.playing {
            self.cancel_smooth();
            if let Some(target) = self.beat_jump_target(beats) {
                self.exit_loop_if_outside(target);
                self.jump_to(target);
            }
            return;
        }
        // Keep the current gain so a jump that interrupts a fade does not click.
        self.begin_smooth_out_beats(beats);
    }

    fn begin_smooth_out_at_downbeat(&mut self, target: f64, downbeat: f64) {
        let span = self.frames_until(downbeat).unwrap_or(0.0).max(1.0);
        let total = self.fade_out_frames();
        self.smooth_jump = Some(SmoothJump::Out {
            left: total,
            total,
            target,
            from: self.smooth_gain,
            downbeat: Some(downbeat),
            fade_span: span,
            beats: None,
        });
    }

    /// Next grid downbeat strictly after `after` frames. Uses each beat's
    /// `bar_position == 1`, so a downbeat that is not beat index % 4 == 0
    /// still counts. Past the last beat, continues in 4-beat bars.
    fn next_downbeat_after(&self, after: f64) -> Option<f64> {
        let grid = &self.track.as_ref()?.beatgrid;
        if grid.beats.is_empty() {
            return None;
        }
        for b in &grid.beats {
            let f = b.time * self.sr;
            if b.bar_position == 1 && f > after + 0.5 {
                return Some(f);
            }
        }
        let last = grid.beats.iter().rposition(|b| b.bar_position == 1)?;
        let mut beat = last as f64;
        loop {
            beat += 4.0;
            let f = self.frames_of_beat(beat)?;
            if f > after + 0.5 {
                return Some(f);
            }
            if beat > last as f64 + 4.0 * 10_000.0 {
                return None;
            }
        }
    }

    /// Output frames of playback until `frame`, following an active loop.
    fn output_frames_until(&self, frame: f64) -> Option<f64> {
        let dist = self.frames_until(frame)?;
        let speed = self.speed.max(1e-3);
        Some(dist / speed)
    }

    /// Downbeat whose fade-out can finish on it: the next one, or the one
    /// after that when the playhead is closer than the fade-out.
    fn downbeat_for_smooth_jump(&self) -> Option<f64> {
        if !self.has_grid() || self.reverse || self.speed <= 0.0 {
            return None;
        }
        let fade = self.fade_out_frames() as f64;
        let first = self.next_downbeat_after(self.pos)?;
        let wait = self.output_frames_until(first)?;
        if wait + 1e-6 >= fade {
            return Some(first);
        }
        self.next_downbeat_after(first)
    }

    fn jump_smooth(&mut self, seconds: f64, quantize: bool, ctx: &RtCtx) {
        self.stop_spin_out();
        self.pending_jump = None;
        let target = seconds * self.sr;
        if !self.playing {
            self.cancel_smooth();
            self.exit_loop_if_outside(target);
            self.jump_to(target);
            return;
        }
        // Keep the current gain so a jump that interrupts a fade does not click.
        self.smooth_jump = None;
        if quantize
            && ctx.quantize
            && let Some(downbeat) = self.downbeat_for_smooth_jump()
        {
            if self.loop_active
                && let (Some(i), Some(o)) = (self.loop_in, self.loop_out)
                && (downbeat < i || downbeat >= o)
            {
                self.exit_loop_if_outside(downbeat);
            }
            let fade = self.fade_out_frames() as f64;
            let wait = self.output_frames_until(downbeat).unwrap_or(0.0);
            if wait > fade + 0.5 {
                self.smooth_jump = Some(SmoothJump::Wait { downbeat, target });
            } else {
                self.begin_smooth_out_at_downbeat(target, downbeat);
            }
            return;
        }
        self.begin_smooth_out(target);
    }

    fn finish_smooth_out(&mut self, target: f64) {
        self.exit_loop_if_outside(target);
        self.smooth_internal = true;
        self.jump_to(target);
        self.smooth_internal = false;
        self.smooth_gain = 0.0;
        let total = self.fade_in_frames();
        self.smooth_jump = Some(SmoothJump::In { left: total, total });
    }

    fn apply_smooth_gain(&mut self, out: &mut [f32], done: usize, seg: usize, before: f64) {
        let split = self.split().is_some();
        let speed = self.speed;
        let loop_range = match (self.loop_active, self.loop_in, self.loop_out) {
            (true, Some(i), Some(o)) if o > i => Some((i, o)),
            _ => None,
        };
        let mut p = before;
        for i in 0..seg {
            match self.smooth_jump {
                Some(SmoothJump::Out {
                    from,
                    downbeat: Some(downbeat),
                    fade_span,
                    ..
                }) => {
                    let mut dist = downbeat - p;
                    if dist < 0.0
                        && let Some((li, lo)) = loop_range
                        && downbeat >= li
                        && p <= lo
                    {
                        dist = (lo - p) + (downbeat - li);
                    }
                    let span = fade_span.max(1.0);
                    self.smooth_gain = from * (dist / span).clamp(0.0, 1.0) as f32;
                }
                Some(SmoothJump::Out {
                    left,
                    total,
                    from,
                    ..
                }) if left > 0 => {
                    self.smooth_gain = from * (left as f32 / total as f32);
                }
                Some(SmoothJump::In { left, total }) if left > 0 => {
                    self.smooth_gain = 1.0 - (left as f32 / total as f32);
                }
                _ => {}
            }
            let g = self.smooth_gain;
            let at = (done + i) * 2;
            out[at] *= g;
            out[at + 1] *= g;
            if split {
                self.part_buf[at] *= g;
                self.part_buf[at + 1] *= g;
            }
            p += speed;
            if let Some((li, lo)) = loop_range {
                if speed > 0.0 && p >= lo {
                    p -= (lo - li) * ((p - lo) / (lo - li)).floor().max(0.0) + (lo - li);
                }
            }
            match &mut self.smooth_jump {
                Some(SmoothJump::Out { left, downbeat: None, .. }) => {
                    *left = left.saturating_sub(1);
                }
                Some(SmoothJump::In { left, .. }) => {
                    *left = left.saturating_sub(1);
                }
                _ => {}
            }
        }
        if matches!(self.smooth_jump, Some(SmoothJump::In { left: 0, .. })) {
            self.smooth_jump = None;
            self.smooth_gain = 1.0;
        }
    }

    /// Any positional discontinuity: the keylock stretcher must re-prime.
    fn jump_to(&mut self, frames: f64) {
        if !self.smooth_internal {
            self.cancel_smooth();
        }
        self.pending_reverse = None;
        self.pos = frames.clamp(-LEAD_IN_S * self.sr, self.frames().max(0.0));
        self.kl_active = false;
        self.kl_priming = false;
        self.at_end = false;
        if self.sync {
            self.sync_snap_pending = true;
        }
    }

    fn slip_action_active(&self) -> bool {
        self.loop_active
            || self.roll
            || self.reverse
            || (self.jog_touched && self.jog_mode == JogMode::Vinyl)
            || self.spin_out.is_some()
    }

    /// Call before and after any state change that may start or end a slip
    /// action.
    fn update_slip(&mut self, was_active: bool) {
        let now_active = self.slip_action_active();
        let slipping =
            self.slip || self.roll || self.roll_saved.is_some() || self.censor || self.reverse_slip;
        if !was_active && now_active && slipping {
            self.slip_pos = self.pos;
            self.slip_diverged = true;
        } else if was_active && !now_active && self.slip_diverged {
            self.slip_diverged = false;
            let target = self.slip_pos;
            self.jump_to(target);
        }
    }

    fn hot_cue_frames(&self, hc: &HotCue) -> (f64, Option<f64>) {
        (hc.start * self.sr, hc.loop_end.map(|e| e * self.sr))
    }

    fn emit_hot_cue_set(&self, slot: usize, ctx: &mut RtCtx) {
        if let (Some(t), Some(cue)) = (&self.track, self.hot_cues[self.hot_bank][slot]) {
            ctx.event(Event::HotCueSet {
                deck: self.index,
                track: t.id,
                bank: self.hot_bank,
                slot,
                cue,
            });
        }
    }

    fn store_hot_cue(&mut self, slot: usize, ctx: &mut RtCtx) {
        let cue = match (self.loop_active, self.loop_in, self.loop_out) {
            (true, Some(i), Some(o)) => HotCue {
                start: i / self.sr,
                loop_end: Some(o / self.sr),
                trigger: od_core::CueTrigger::Cue,
            },
            _ => HotCue {
                start: self.snap(self.pos, ctx.quantize) / self.sr,
                loop_end: None,
                trigger: od_core::CueTrigger::Cue,
            },
        };
        self.hot_cues[self.hot_bank][slot] = Some(cue);
        self.emit_hot_cue_set(slot, ctx);
    }

    /// Jumps to a cue (optionally with loop). While playing with quantize the
    /// jump waits for the next beat so the new position starts on the beat.
    fn jump_to_cue(&mut self, start: f64, loop_range: Option<(f64, f64)>, ctx: &RtCtx) {
        if self.playing
            && ctx.quantize
            && self.has_grid()
            && !self.reverse
            && let Some(b) = self.beat_at(self.pos)
        {
            let next = if (b - b.round()).abs() < 1e-6 {
                b.round()
            } else {
                b.floor() + 1.0
            };
            if let Some(nf) = self.frames_of_beat(next) {
                let speed = self.tempo().max(1e-3);
                let in_frames = ((nf - self.pos) / speed).round().max(0.0) as usize;
                self.pending_jump = Some(PendingJump {
                    in_frames,
                    target: start,
                    loop_range,
                });
                return;
            }
        }
        self.perform_jump(start, loop_range);
    }

    fn perform_jump(&mut self, start: f64, loop_range: Option<(f64, f64)>) {
        let was = self.slip_action_active();
        if let Some((i, o)) = loop_range {
            self.loop_in = Some(i);
            self.loop_out = Some(o);
            self.loop_active = true;
            self.loop_beats = None;
        }
        self.jump_to(start);
        self.update_slip(was);
    }

    fn set_loop(&mut self, start: f64, end: f64, beats: Option<f64>) {
        let was = self.slip_action_active();
        self.loop_in = Some(start);
        self.loop_out = Some(end);
        self.loop_beats = beats;
        self.loop_active = true;
        if self.pos >= end {
            let len = end - start;
            let p = start + (self.pos - start).rem_euclid(len);
            self.jump_to(p);
        }
        // Inside the loop range the stretcher's look-ahead may already be
        // past the loop end: re-prime keylock.
        self.kl_active = false;
        self.update_slip(was);
    }

    fn exit_loop(&mut self) {
        let was = self.slip_action_active();
        self.loop_active = false;
        self.update_slip(was);
    }

    /// Out point for LOOP OUT. With quantize the loop is a whole number of
    /// beats from the in point (at least one, also when the in point was
    /// rounded forward past the playhead); without it the out sits exactly at
    /// the playhead.
    fn loop_out_at(&self, i: f64, quantize: bool) -> f64 {
        if quantize
            && self.has_grid()
            && let (Some(bi), Some(bp)) = (self.beat_at(i), self.beat_at(self.pos))
            && bp >= bi - 0.5
            && let Some(f) = self.frames_of_beat(bi + (bp - bi).round().max(1.0))
        {
            return f;
        }
        self.pos
    }

    /// Start/end frames of an auto loop of `beats` beats at the playhead.
    /// With quantize an auto loop starts on the nearest beat (or loop-size
    /// unit below one beat), a roll (`nearest` false) on the last one passed
    /// so it starts at once.
    fn auto_loop_range(&self, beats: f64, quantize: bool, nearest: bool) -> (f64, f64) {
        let beats = beats.clamp(1.0 / 32.0, 512.0);
        if self.has_grid()
            && let Some(cur) = self.beat_at(self.pos)
        {
            let start_beat = if quantize {
                let unit = beats.min(1.0);
                if nearest {
                    (cur / unit).round() * unit
                } else {
                    (cur / unit + 1e-9).floor() * unit
                }
            } else {
                cur
            };
            if let (Some(s), Some(e)) = (
                self.frames_of_beat(start_beat),
                self.frames_of_beat(start_beat + beats),
            ) {
                return (s, e);
            }
        }
        let len = beats * self.beat_len_frames();
        (self.pos, self.pos + len)
    }

    // ----- commands ------------------------------------------------------

    pub fn apply(&mut self, cmd: DeckCommand, ctx: &mut RtCtx) {
        if !matches!(cmd, DeckCommand::Load(_)) && self.track.is_none() {
            match cmd {
                DeckCommand::SetTempoFader(v) => self.tempo_fader = v.clamp(-1.0, 1.0),
                DeckCommand::SetTempoRange(r) => self.tempo_range = r,
                DeckCommand::SetKeylock(on) => self.keylock = on,
                DeckCommand::SetKeyShift(s) => {
                    self.key_shift = s.clamp(-12.0, 12.0);
                    self.key_shift_now = self.key_shift;
                    self.key_shift_ramping = false;
                    self.key_sync = false;
                }
                DeckCommand::SetKeySync(on) => self.set_key_sync(on),
                DeckCommand::SetAutoCue(on) => self.auto_cue = on,
                DeckCommand::SetMetronome { on, level, cue } => self.set_metronome(on, level, cue),
                DeckCommand::SetBeatJumpSize(b) => self.beat_jump_size = b.clamp(1.0 / 32.0, 512.0),
                DeckCommand::SetHotCueBank(b) if b < HOT_CUE_BANKS => self.hot_bank = b,
                DeckCommand::SetSync(on) => self.sync = on,
                DeckCommand::SetJogMode(m) => self.jog_mode = m,
                DeckCommand::SetSlip(on) => self.slip = on,
                DeckCommand::SetStemLevel { stem, level } => self.set_stem_level(stem, level),
                DeckCommand::SetStemAudition(m) => self.set_audition(m),
                // Never drop track data on the audio thread.
                DeckCommand::SwapTrackData(t) => ctx.dispose_track(t),
                _ => {}
            }
            return;
        }
        match cmd {
            DeckCommand::Load(track) => self.load(track, ctx),
            DeckCommand::SwapTrackData(track) => self.swap_track_data(track, ctx),
            DeckCommand::SetStemLevel { stem, level } => self.set_stem_level(stem, level),
            DeckCommand::SetStemAudition(m) => self.set_audition(m),
            DeckCommand::Unload => {
                if let Some(old) = self.track.take() {
                    ctx.dispose_track(old);
                }
                self.reset_transport();
                ctx.event(Event::TrackUnloaded { deck: self.index });
            }
            DeckCommand::Play => {
                self.stop_spin_out();
                if self.cue_preview || self.hot_preview.is_some() {
                    self.play_latched = true;
                }
                if !self.playing {
                    self.start_playing();
                }
            }
            DeckCommand::Pause => {
                self.stop_spin_out();
                self.playing = false;
                self.blend_tempo = None;
                self.blend_ramp_left = 0.0;
                self.cue_preview = false;
                self.hot_preview = None;
                self.pending_jump = None;
                self.pending_reverse = None;
                self.cancel_smooth();
            }
            DeckCommand::TogglePlay => {
                self.stop_spin_out();
                if self.playing && !self.cue_preview && self.hot_preview.is_none() {
                    self.playing = false;
                    self.blend_tempo = None;
                    self.blend_ramp_left = 0.0;
                    self.pending_jump = None;
                    self.pending_reverse = None;
                    self.cancel_smooth();
                } else {
                    self.apply(DeckCommand::Play, ctx);
                }
            }
            DeckCommand::Cue(pressed) => self.cue_button(pressed, ctx),
            DeckCommand::SetTempoFader(v) => {
                self.tempo_fader = v.clamp(-1.0, 1.0);
            }
            DeckCommand::SetTempoRange(r) => self.tempo_range = r,
            DeckCommand::SetKeylock(on) => {
                if on != self.keylock {
                    self.keylock = on;
                    self.kl_active = false;
                }
            }
            DeckCommand::SetKeyShift(s) => {
                self.key_shift = s.clamp(-12.0, 12.0);
                self.key_shift_now = self.key_shift;
                self.key_shift_ramping = false;
                self.key_sync = false;
            }
            DeckCommand::SetKeySync(on) => self.set_key_sync(on),
            DeckCommand::SetTrackKey(k) => {
                if k != self.track_key && self.key_sync {
                    self.key_sync_pending = true;
                }
                self.track_key = k;
            }
            DeckCommand::SetGainAdjust(db) => self.gain_adjust_db = db.clamp(-12.0, 12.0),
            DeckCommand::SetMetronome { on, level, cue } => self.set_metronome(on, level, cue),
            DeckCommand::SetAutoCue(on) => self.auto_cue = on,
            DeckCommand::SetBeatJumpSize(b) => self.beat_jump_size = b.clamp(1.0 / 32.0, 512.0),
            DeckCommand::BeatJumpStep { forward } => {
                let b = if forward {
                    self.beat_jump_size
                } else {
                    -self.beat_jump_size
                };
                self.beat_jump(b);
            }
            DeckCommand::SetHotCueBank(b) => {
                if b < HOT_CUE_BANKS {
                    self.hot_bank = b;
                }
            }
            DeckCommand::SetSyncMode(m) => self.sync_mode = m,
            DeckCommand::Censor(on) => {
                self.censor_left = None;
                if on {
                    self.start_censor(None, ctx.quantize);
                } else {
                    if matches!(self.pending_reverse, Some((_, PendingReverse::Censor(_)))) {
                        self.pending_reverse = None;
                    }
                    self.set_censor(false);
                }
            }
            DeckCommand::CensorFor { beats } => {
                let bpm = self.bpm().unwrap_or(120.0).max(1.0);
                let left = Some(beats.max(0.0) * 60.0 / bpm);
                if self.censor {
                    // Already censoring: restart the timer, as before.
                    self.censor_left = left;
                } else {
                    self.start_censor(left, ctx.quantize);
                }
            }
            DeckCommand::Search(rate) => self.search = rate.clamp(-16.0, 16.0),
            DeckCommand::SavedLoop(dir) => self.memory_cue(dir, true, ctx),
            DeckCommand::SetLoop { start, end, active } => {
                if start.is_finite() && end.is_finite() && end > start {
                    let (s, e) = (start * self.sr, end * self.sr);
                    if active {
                        self.set_loop(s, e, None);
                    } else {
                        self.loop_in = Some(s);
                        self.loop_out = Some(e);
                        self.loop_beats = None;
                        self.exit_loop();
                    }
                }
            }
            DeckCommand::SetActiveLoop(range) => {
                self.active_loop = range
                    .filter(|(a, b)| a.is_finite() && b.is_finite() && b > a)
                    .map(|(a, b)| (a * self.sr, b * self.sr));
            }
            DeckCommand::Slicer(c) => self.slicer_command(c, ctx),
            DeckCommand::Keyboard {
                slot,
                semitones,
                pressed,
            } if slot < HOT_CUES => {
                if pressed {
                    self.key_sync = false;
                    self.key_shift = semitones.clamp(-12.0, 12.0);
                    self.key_shift_now = self.key_shift;
                    self.key_shift_ramping = false;
                }
                self.hot_cue_pad(slot, pressed, false, ctx);
            }
            DeckCommand::Keyboard { .. } => {}
            DeckCommand::SetSync(on) => {
                if on && !self.sync {
                    self.sync_snap_pending = true;
                }
                if !on && let Some(t) = self.sync_tempo.take() {
                    // Keep the synced tempo: move the (virtual) fader there.
                    let r = self.tempo_range.fraction();
                    self.tempo_fader = (((t - 1.0) / r) as f32).clamp(-1.0, 1.0);
                }
                self.sync = on;
            }
            DeckCommand::SetPitchBend(b) => self.bend = (b as f64).clamp(-0.9, 0.9),
            DeckCommand::SetJogMode(m) => self.jog_mode = m,
            DeckCommand::JogTouch(t) => {
                let was = self.slip_action_active();
                let vinyl = self.jog_mode == JogMode::Vinyl;
                if !t && self.jog_touched && vinyl {
                    // Let go: still spinning away from the play speed (a
                    // spinback), the platter keeps the track until it settles.
                    // Paused, any platter still moving keeps the track, so a
                    // backspin is heard while the platter coasts; turns of a
                    // platter let go while still stay silent searches.
                    let play = self.tempo().max(0.01);
                    // Movement received but not yet played counts too.
                    let pending = self.jog_pending / (SCRATCH_SMOOTHING_S * self.sr);
                    let moving = self.scratch_speed.abs().max(pending.abs()) > 0.2 * play;
                    let spin = if self.playing {
                        let off = (self.scratch_speed - play).abs() > SPIN_OUT_MARGIN * play;
                        moving && off
                    } else {
                        moving
                    };
                    self.spin_out = spin.then_some(0.0);
                }
                self.jog_touched = t;
                if t && vinyl {
                    self.jog_pending = 0.0;
                    self.scratch_speed = 0.0;
                    self.kl_active = false;
                    self.spin_out = None;
                }
                self.update_slip(was);
            }
            DeckCommand::JogTurn(rev) => {
                let rev = rev as f64;
                let scratch = self.jog_touched && self.jog_mode == JogMode::Vinyl;
                if scratch || self.spin_out.is_some() {
                    if let Some(idle) = self.spin_out.as_mut() {
                        *idle = 0.0;
                    }
                    self.jog_pending += rev * SECONDS_PER_REVOLUTION * self.sr;
                } else if !self.playing {
                    // Search while paused.
                    let target = self.pos + rev * SECONDS_PER_REVOLUTION * self.sr;
                    self.jump_to(target);
                } else {
                    self.jog_bend_accum += rev;
                }
            }
            DeckCommand::HotCue { slot, pressed } if slot < HOT_CUES => {
                self.hot_cue_pad(slot, pressed, true, ctx)
            }
            DeckCommand::HotCue { .. } => {}
            DeckCommand::SetHotCue { slot } if slot < HOT_CUES => self.store_hot_cue(slot, ctx),
            DeckCommand::SetHotCueAt {
                slot,
                start,
                loop_end,
            } if slot < HOT_CUES => {
                // A moved cue keeps how its pad plays it.
                let trigger = self.hot_cues[self.hot_bank][slot].map(|h| h.trigger).unwrap_or_default();
                self.hot_cues[self.hot_bank][slot] = Some(HotCue {
                    start,
                    loop_end,
                    trigger,
                });
                self.emit_hot_cue_set(slot, ctx);
            }
            DeckCommand::SetHotCueTrigger { slot, trigger } if slot < HOT_CUES => {
                if let Some(h) = self.hot_cues[self.hot_bank][slot].as_mut() {
                    h.trigger = trigger;
                }
            }
            DeckCommand::SetHotCueTrigger { .. } => {}
            DeckCommand::DeleteHotCue { slot } if slot < HOT_CUES => {
                if self.hot_cues[self.hot_bank][slot].take().is_some()
                    && let Some(t) = &self.track
                {
                    ctx.event(Event::HotCueDeleted {
                        deck: self.index,
                        track: t.id,
                        bank: self.hot_bank,
                        slot,
                    });
                }
            }
            DeckCommand::SetHotCue { .. }
            | DeckCommand::SetHotCueAt { .. }
            | DeckCommand::DeleteHotCue { .. } => {}
            DeckCommand::MemoryCue(dir) => self.memory_cue(dir, false, ctx),
            DeckCommand::LoopIn => {
                self.loop_in = Some(self.snap(self.pos, ctx.quantize));
                self.loop_out = None;
                self.loop_beats = None;
                self.exit_loop();
            }
            DeckCommand::LoopOut => {
                if let Some(i) = self.loop_in {
                    let o = self.loop_out_at(i, ctx.quantize);
                    if o > i + 1.0 {
                        self.set_loop(i, o, None);
                    }
                }
            }
            DeckCommand::LoopExit => {
                // Exit also cancels an in point still waiting for its out.
                if self.loop_out.is_none() {
                    self.loop_in = None;
                }
                self.exit_loop();
            }
            DeckCommand::Reloop => {
                if self.loop_active {
                    self.exit_loop();
                } else if let (Some(i), Some(o)) = (self.loop_in, self.loop_out) {
                    self.perform_jump(i, Some((i, o)));
                } else {
                    // RELOOP/EXIT with only an in point: cancel it.
                    self.loop_in = None;
                }
            }
            DeckCommand::AutoLoop { beats } => {
                if self.loop_active && self.loop_beats == Some(beats) && !self.roll {
                    self.exit_loop();
                } else {
                    let (s, e) = self.auto_loop_range(beats, ctx.quantize, true);
                    self.set_loop(s, e, Some(beats.clamp(1.0 / 32.0, 512.0)));
                }
            }
            DeckCommand::LoopHalve => self.resize_loop(0.5),
            DeckCommand::LoopDouble => self.resize_loop(2.0),
            DeckCommand::LoopRoll { beats, on } => self.loop_roll(beats, on, ctx),
            DeckCommand::SetSlip(on) => {
                if !on
                    && self.slip_diverged
                    && !self.roll
                    && !self.censor
                    && !self.reverse_slip
                {
                    // Turning slip off keeps the current playhead.
                    self.slip_diverged = false;
                }
                self.slip = on;
            }
            DeckCommand::BeatJump { beats } => self.beat_jump(beats),
            DeckCommand::SetReverse(on) => {
                if on {
                    if !self.reverse && self.pending_reverse.is_none() && !self.censor {
                        if let Some(target) = self.quantized_reverse_target(ctx.quantize) {
                            self.pending_reverse = Some((target, PendingReverse::Reverse));
                        } else {
                            self.begin_reverse(ctx.quantize);
                        }
                    }
                } else {
                    if matches!(self.pending_reverse, Some((_, PendingReverse::Reverse))) {
                        // Switched off before the beat line: never reverses.
                        self.pending_reverse = None;
                    }
                    if self.reverse && !self.censor {
                        let was = self.slip_action_active();
                        self.reverse = false;
                        self.kl_active = false;
                        self.update_slip(was);
                        self.reverse_slip = false;
                    }
                }
            }
            DeckCommand::Seek { seconds } => {
                self.stop_spin_out();
                self.pending_jump = None;
                self.jump_to(seconds * self.sr);
            }
            DeckCommand::NeedleSearch { fraction } => {
                self.stop_spin_out();
                self.pending_jump = None;
                let f = fraction.clamp(0.0, 1.0) * self.frames();
                self.jump_to(f);
            }
            DeckCommand::JumpSmooth { seconds, quantize } => {
                self.jump_smooth(seconds, quantize, ctx);
            }
            DeckCommand::BeatJumpSmooth { beats } => {
                self.beat_jump_smooth(beats);
            }
        }
    }

    fn load(&mut self, track: Arc<TrackData>, ctx: &mut RtCtx) {
        if let Some(old) = self.track.take() {
            ctx.dispose_track(old);
        }
        let id = track.id;
        let start = if self.auto_cue {
            track
                .memory_cues
                .first()
                .map_or(track.first_sound, |c| c.start)
                * self.sr
        } else {
            0.0
        };
        self.track = Some(track);
        self.reset_transport();
        self.pos = start;
        self.cue_point = start;
        self.hot_cues = self.track.as_ref().unwrap().hot_cues;
        self.hot_bank = 0;
        self.track_key = None;
        // New audio: no ramp from the previous track's state.
        self.stem_play.level = self.stem_target;
        self.stem_feed.level = self.stem_target;
        ctx.event(Event::TrackLoaded {
            deck: self.index,
            track: id,
        });
    }

    fn swap_track_data(&mut self, track: Arc<TrackData>, ctx: &mut RtCtx) {
        let same = self.track.as_ref().is_some_and(|t| t.id == track.id);
        if !same {
            ctx.dispose_track(track);
            return;
        }
        let had_stems = self.track.as_ref().is_some_and(|t| t.stems.is_some());
        if let Some(old) = self.track.replace(track) {
            ctx.dispose_track(old);
        }
        let end = self.frames();
        if self.pos > end {
            self.pos = end;
        }
        // The mix is unchanged, so the keylock stretcher keeps running; the
        // stem mix (if levels ≠ 1) fades in from unity instead of jumping.
        let has_stems = self.track.as_ref().is_some_and(|t| t.stems.is_some());
        if has_stems && !had_stems {
            self.stem_play.level = [1.0; 4];
            self.stem_feed.level = [1.0; 4];
        }
    }

    fn set_stem_level(&mut self, stem: crate::stems::Stem, level: f32) {
        let level = if level.is_finite() {
            level.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.stem_target[stem.index()] = level;
    }

    /// Whether frames must go through the stem mix (else: plain mix). Snaps
    /// the ramp when the track has no stems.
    fn stems_active(track: &TrackData, ramp: &mut StemRamp, target: &[f32; 4]) -> bool {
        if track.stems.is_none() {
            ramp.level = *target;
            return false;
        }
        !(ramp.settled(target) && *target == [1.0; 4])
    }

    /// Ends a platter coast (spinback / backspin) at once.
    fn stop_spin_out(&mut self) {
        if self.spin_out.take().is_some() {
            self.jog_pending = 0.0;
            self.scratch_speed = 0.0;
        }
    }

    fn reset_transport(&mut self) {
        self.pos = 0.0;
        self.playing = false;
        self.at_end = false;
        self.cue_point = 0.0;
        self.cue_preview = false;
        self.play_latched = false;
        self.hot_preview = None;
        self.hot_momentary = None;
        self.loop_in = None;
        self.loop_out = None;
        self.loop_active = false;
        self.loop_beats = None;
        self.roll = false;
        self.roll_saved = None;
        self.slip_diverged = false;
        self.reverse = false;
        self.reverse_slip = false;
        self.censor = false;
        self.censor_left = None;
        self.pending_reverse = None;
        self.active_loop = None;
        self.slicer = None;
        self.jog_pending = 0.0;
        self.scratch_speed = 0.0;
        self.spin_out = None;
        self.pending_jump = None;
        self.cancel_smooth();
        self.kl_active = false;
        self.sync_tempo = None;
        self.blend_tempo = None;
        self.blend_ramp_left = 0.0;
        // A new track (or none): key sync ends and the shift it applied goes
        // back to ±0. A manual key shift is kept, as before.
        if self.key_sync {
            self.key_sync = false;
            self.key_shift = 0.0;
        }
        self.key_sync_pending = false;
        self.key_sync_ref = None;
        self.key_shift_now = self.key_shift;
        self.key_shift_ramping = false;
        if self.track.is_none() {
            self.hot_cues = [[None; HOT_CUES]; HOT_CUE_BANKS];
            self.track_key = None;
        }
    }

    fn start_playing(&mut self) {
        if self.at_end {
            return;
        }
        self.playing = true;
        if self.sync {
            self.sync_snap_pending = true;
        }
    }

    fn at_cue(&self) -> bool {
        (self.pos - self.cue_point).abs() < 1.0
    }

    fn cue_button(&mut self, pressed: bool, ctx: &mut RtCtx) {
        if pressed {
            self.stop_spin_out();
        }
        if pressed {
            if self.playing && !self.cue_preview {
                // Back cue.
                self.playing = false;
                self.blend_tempo = None;
                self.blend_ramp_left = 0.0;
                self.hot_preview = None;
                self.pending_jump = None;
                let c = self.cue_point;
                self.jump_to(c);
            } else if !self.playing {
                if self.at_cue() {
                    self.cue_preview = true;
                    self.play_latched = false;
                    self.start_playing();
                } else {
                    let c = self.snap(self.pos, ctx.quantize);
                    self.cue_point = c;
                    self.jump_to(c);
                    if let Some(t) = &self.track {
                        ctx.event(Event::CuePointSet {
                            deck: self.index,
                            track: t.id,
                            position: c / self.sr,
                        });
                    }
                }
            }
        } else if self.cue_preview {
            self.cue_preview = false;
            if !self.play_latched {
                self.playing = false;
                let c = self.cue_point;
                self.jump_to(c);
            }
            self.play_latched = false;
        }
    }

    fn hot_cue_pad(&mut self, slot: usize, pressed: bool, quantized: bool, ctx: &mut RtCtx) {
        use od_core::CueTrigger;
        if pressed {
            let Some(hc) = self.hot_cues[self.hot_bank][slot] else {
                if quantized {
                    self.store_hot_cue(slot, ctx);
                }
                return;
            };
            let (start, end) = self.hot_cue_frames(&hc);
            let range = end.map(|e| (start, e));
            let previewing = self.hot_preview.is_some() || self.cue_preview;
            match hc.trigger {
                // Plays on from the cue, also from a paused deck.
                CueTrigger::Latch if !self.playing || previewing => {
                    self.pending_jump = None;
                    self.perform_jump(start, range);
                    self.hot_preview = None;
                    self.cue_preview = false;
                    self.play_latched = false;
                    self.start_playing();
                    return;
                }
                // Plays from the cue while held, also while playing.
                CueTrigger::Gate => {
                    self.pending_jump = None;
                    self.perform_jump(start, range);
                    self.hot_preview = Some(slot);
                    self.cue_preview = false;
                    self.play_latched = false;
                    self.start_playing();
                    return;
                }
                // While playing: the track runs on underneath and comes back
                // on release.
                CueTrigger::Momentary if self.playing && !previewing => {
                    if !self.slip_diverged {
                        self.slip_pos = self.pos;
                        self.slip_diverged = true;
                    }
                    self.hot_momentary = Some(slot);
                    self.pending_jump = None;
                    self.jump_to(start);
                    return;
                }
                _ => {}
            }
            if self.playing && self.hot_preview.is_none() && !self.cue_preview {
                if quantized {
                    self.jump_to_cue(start, range, ctx);
                } else {
                    self.pending_jump = None;
                    self.perform_jump(start, range);
                }
            } else {
                // Paused (or previewing): jump and preview while held.
                self.pending_jump = None;
                self.perform_jump(start, range);
                self.hot_preview = Some(slot);
                self.cue_preview = false;
                self.play_latched = false;
                self.start_playing();
            }
        } else if self.hot_momentary == Some(slot) {
            self.hot_momentary = None;
            if self.slip_diverged && !(self.slip && self.slip_action_active()) {
                self.slip_diverged = false;
                let t = self.slip_pos;
                self.jump_to(t);
            }
        } else if self.hot_preview == Some(slot) {
            self.hot_preview = None;
            if !self.play_latched {
                self.playing = false;
                if let Some(hc) = self.hot_cues[self.hot_bank][slot] {
                    let (s, _) = self.hot_cue_frames(&hc);
                    self.jump_to(s);
                }
            }
            self.play_latched = false;
        }
    }

    /// Memory cue (or, with `loops_only`, saved loop) navigation.
    fn memory_cue(&mut self, dir: MemoryCueJump, loops_only: bool, ctx: &mut RtCtx) {
        let Some(track) = &self.track else { return };
        let t = self.pos / self.sr;
        let cues = track
            .memory_cues
            .iter()
            .filter(|c| !loops_only || c.loop_end.is_some());
        let found = match dir {
            MemoryCueJump::Next => cues.clone().find(|c| c.start > t + 0.01).copied(),
            MemoryCueJump::Previous => cues.clone().rev().find(|c| c.start < t - 0.01).copied(),
            MemoryCueJump::Index(i) => cues.clone().nth(i).copied(),
        };
        if let Some(c) = found {
            let id = track.id;
            let start = c.start * self.sr;
            self.cue_point = start;
            ctx.event(Event::CuePointSet {
                deck: self.index,
                track: id,
                position: c.start,
            });
            let range = c.loop_end.map(|e| (start, e * self.sr));
            if self.playing {
                self.jump_to_cue(start, range, ctx);
            } else {
                self.perform_jump(start, range);
            }
        }
    }

    fn resize_loop(&mut self, factor: f64) {
        let (Some(i), Some(o)) = (self.loop_in, self.loop_out) else {
            return;
        };
        let len = (o - i) * factor;
        if len < 8.0 || len > self.sr * 1200.0 {
            return;
        }
        let beats = self
            .loop_beats
            .map(|b| (b * factor).clamp(1.0 / 32.0, 512.0));
        let new_out = match (beats, self.beat_at(i)) {
            (Some(_), Some(bi)) if self.has_grid() => {
                let b = self.loop_beats.unwrap() * factor;
                self.frames_of_beat(bi + b).unwrap_or(i + len)
            }
            _ => i + len,
        };
        self.loop_out = Some(new_out);
        self.loop_beats = beats;
        if self.loop_active && self.pos >= new_out {
            let l = new_out - i;
            let p = i + (self.pos - i).rem_euclid(l);
            self.jump_to(p);
        }
    }

    fn loop_roll(&mut self, beats: f64, on: bool, ctx: &mut RtCtx) {
        if on {
            if self.roll_saved.is_none() {
                self.roll_saved = Some((
                    self.loop_in,
                    self.loop_out,
                    self.loop_active,
                    self.loop_beats,
                ));
            }
            if !self.slip_diverged {
                self.slip_pos = self.pos;
                self.slip_diverged = true;
            }
            self.roll = true;
            // The nearest grid line, exactly as LOOP does: a roll pressed on
            // the beat starts on it instead of on the line before.
            let (s, e) = self.auto_loop_range(beats, ctx.quantize, true);
            self.loop_in = Some(s);
            self.loop_out = Some(e);
            self.loop_beats = Some(beats);
            self.loop_active = true;
            self.kl_active = false;
        } else if self.roll {
            self.roll = false;
            if let Some((i, o, a, b)) = self.roll_saved.take() {
                self.loop_in = i;
                self.loop_out = o;
                self.loop_active = a;
                self.loop_beats = b;
            }
            if self.slip_diverged && !(self.slip && self.slip_action_active()) {
                self.slip_diverged = false;
                let t = self.slip_pos;
                self.jump_to(t);
            }
        }
    }

    /// Frame of the nearest beat line when it lies strictly ahead of the
    /// playhead (pressed in the second half of a beat), with quantize on, a
    /// grid, and forward playback outside a loop; `None` starts right away.
    fn quantized_reverse_target(&self, quantize: bool) -> Option<f64> {
        if !quantize || !self.playing || self.loop_active || !self.has_grid() {
            return None;
        }
        let cur = self.beat_at(self.pos)?;
        let target = self.frames_of_beat(cur.round())?;
        (target > self.pos + 1e-3).then_some(target)
    }

    /// Reverse toggled on, now. With quantize and a grid it tracks the hidden
    /// slip position so toggling off returns in phase, like censor.
    fn begin_reverse(&mut self, quantize: bool) {
        let was = self.slip_action_active();
        self.reverse = true;
        self.kl_active = false;
        if quantize && self.has_grid() {
            self.reverse_slip = true;
        }
        self.update_slip(was);
    }

    /// Censor pressed (held, or timed for `left` seconds). With quantize and
    /// the nearest beat line ahead, waits for that line before reversing.
    fn start_censor(&mut self, left: Option<f64>, quantize: bool) {
        if self.censor || matches!(self.pending_reverse, Some((_, PendingReverse::Censor(_)))) {
            return;
        }
        if let Some(target) = self.quantized_reverse_target(quantize) {
            self.pending_reverse = Some((target, PendingReverse::Censor(left)));
            return;
        }
        self.pending_reverse = None;
        self.censor_left = left;
        self.set_censor(true);
    }

    /// Activates a waiting reverse / censor once the playhead reaches its beat
    /// line, flipping `speed` so the rest of the current audio block plays
    /// backwards immediately.
    fn start_pending_reverse(&mut self) {
        let Some((_, kind)) = self.pending_reverse.take() else {
            return;
        };
        match kind {
            PendingReverse::Reverse => self.begin_reverse(true),
            PendingReverse::Censor(left) => {
                self.censor_left = left;
                self.set_censor(true);
            }
        }
        let scratching =
            (self.jog_touched && self.jog_mode == JogMode::Vinyl) || self.spin_out.is_some();
        if self.reverse && self.playing && self.search == 0.0 && !scratching {
            self.speed = -self.speed.abs();
        }
    }

    fn set_censor(&mut self, on: bool) {
        if on == self.censor {
            return;
        }
        let was = self.slip_action_active();
        if on {
            self.censor = true;
            self.reverse = true;
            self.kl_active = false;
            self.update_slip(was);
        } else {
            self.reverse = false;
            self.kl_active = false;
            self.update_slip(was);
            self.censor = false;
            self.reverse_slip = false;
        }
    }

    /// Slicer domain containing `frames`, for `beats` beats.
    fn slicer_domain(&self, frames: f64, beats: f64) -> (Option<f64>, f64, f64) {
        if self.has_grid()
            && let Some(b) = self.beat_at(frames)
        {
            let sb = (b / beats + 1e-9).floor() * beats;
            if let (Some(s), Some(e)) = (self.frames_of_beat(sb), self.frames_of_beat(sb + beats)) {
                return (Some(sb), s, e);
            }
        }
        let len = beats * self.beat_len_frames();
        (None, frames, frames + len)
    }

    /// Where normal playback is (slip shadow while diverged).
    fn reference_pos(&self) -> f64 {
        if self.slip_diverged {
            self.slip_pos
        } else {
            self.pos
        }
    }

    fn slicer_command(&mut self, cmd: SlicerCommand, ctx: &mut RtCtx) {
        match cmd {
            SlicerCommand::Enable { beats, loop_mode } => {
                if let Some(sl) = self.slicer
                    && sl.held.is_some()
                {
                    self.slicer_release();
                }
                let beats = if beats.is_finite() {
                    beats.clamp(1.0, 64.0)
                } else {
                    8.0
                };
                let (start_beat, start, end) = self.slicer_domain(self.reference_pos(), beats);
                self.slicer = Some(Slicer {
                    beats,
                    loop_mode,
                    start_beat,
                    start,
                    end,
                    held: None,
                });
                if loop_mode {
                    self.set_loop(start, end, Some(beats));
                }
            }
            SlicerCommand::Disable => {
                if let Some(sl) = self.slicer {
                    if sl.held.is_some() {
                        self.slicer_release();
                    }
                    if sl.loop_mode
                        && self.loop_active
                        && self.loop_in == Some(sl.start)
                        && self.loop_out == Some(sl.end)
                    {
                        self.exit_loop();
                    }
                }
                self.slicer = None;
            }
            SlicerCommand::Pad { slice, pressed } if slice < SLICER_SLICES => {
                let Some(sl) = self.slicer else { return };
                if pressed {
                    self.slicer_press(sl, slice, ctx.quantize);
                } else if sl.held == Some(slice) {
                    self.slicer_release();
                }
            }
            SlicerCommand::Pad { .. } => {}
        }
    }

    fn slicer_press(&mut self, mut sl: Slicer, slice: usize, quantize: bool) {
        let n = SLICER_SLICES as f64;
        let slice_beats = sl.beats / n;
        let (s0, s1, target) = match sl.start_beat {
            Some(sb) => {
                let b0 = sb + slice as f64 * slice_beats;
                let (Some(s0), Some(s1)) = (
                    self.frames_of_beat(b0),
                    self.frames_of_beat(b0 + slice_beats),
                ) else {
                    return;
                };
                let target = match self.beat_at(self.pos) {
                    Some(cur) if quantize => {
                        let phase = (cur - sb).rem_euclid(slice_beats);
                        self.frames_of_beat(b0 + phase).unwrap_or(s0)
                    }
                    _ => s0,
                };
                (s0, s1, target)
            }
            None => {
                let len = (sl.end - sl.start) / n;
                let s0 = sl.start + slice as f64 * len;
                let target = if quantize {
                    s0 + (self.pos - sl.start).rem_euclid(len)
                } else {
                    s0
                };
                (s0, s0 + len, target)
            }
        };
        if self.roll_saved.is_none() {
            self.roll_saved = Some((
                self.loop_in,
                self.loop_out,
                self.loop_active,
                self.loop_beats,
            ));
        }
        if !self.slip_diverged {
            self.slip_pos = self.pos;
            self.slip_diverged = true;
        }
        self.roll = true;
        self.pending_jump = None;
        self.loop_in = Some(s0);
        self.loop_out = Some(s1);
        self.loop_beats = Some(slice_beats);
        self.loop_active = true;
        self.jump_to(target.clamp(s0, s1 - 1.0));
        sl.held = Some(slice);
        self.slicer = Some(sl);
    }

    fn slicer_release(&mut self) {
        if let Some(sl) = &mut self.slicer {
            sl.held = None;
        }
        if self.roll {
            self.roll = false;
            if let Some((i, o, a, b)) = self.roll_saved.take() {
                self.loop_in = i;
                self.loop_out = o;
                self.loop_active = a;
                self.loop_beats = b;
            }
            if self.slip_diverged && !(self.slip && self.slip_action_active()) {
                self.slip_diverged = false;
                let t = self.slip_pos;
                self.jump_to(t);
            }
        }
    }

    /// Moves a non-looping slicer domain along with playback.
    fn update_slicer(&mut self) {
        let Some(mut sl) = self.slicer else { return };
        let r = self.reference_pos();
        if sl.loop_mode {
            // The slip shadow loops inside the domain like the playhead.
            let len = sl.end - sl.start;
            if self.slip_diverged && len > 0.0 && self.slip_pos >= sl.end {
                self.slip_pos = sl.start + (self.slip_pos - sl.start).rem_euclid(len);
            }
            return;
        }
        if r >= sl.end || r < sl.start {
            let (sb, s, e) = self.slicer_domain(r, sl.beats);
            sl.start_beat = sb;
            sl.start = s;
            sl.end = e;
            self.slicer = Some(sl);
        }
    }

    fn slicer_state(&self) -> SlicerState {
        let Some(sl) = self.slicer else {
            return SlicerState::default();
        };
        let len = sl.end - sl.start;
        let r = self.reference_pos();
        let current = if len > 0.0 {
            (((r - sl.start) / len * SLICER_SLICES as f64).floor())
                .clamp(0.0, SLICER_SLICES as f64 - 1.0) as u8
        } else {
            0
        };
        SlicerState {
            active: true,
            loop_mode: sl.loop_mode,
            beats: sl.beats,
            start: sl.start / self.sr,
            end: sl.end / self.sr,
            current,
            held: sl.held.map(|h| h as u8),
        }
    }

    /// Audible pitch offset in semitones (key shift + tempo pitch without
    /// keylock).
    fn pitch_semitones(&self) -> f64 {
        let tempo = if self.keylock {
            0.0
        } else {
            12.0 * self.tempo().max(1e-6).log2()
        };
        f64::from(self.key_shift_now) + tempo
    }

    /// The loaded track's key and this deck's audible pitch offset in
    /// semitones, from the target key shift (not a key sync ramp in
    /// progress), for key sync.
    pub fn key_shift_target(&self) -> f32 {
        self.key_shift
    }

    pub fn key_reference(&self) -> Option<(MusicalKey, f64)> {
        let tempo = if self.keylock {
            0.0
        } else {
            12.0 * self.tempo().max(1e-6).log2()
        };
        self.track_key
            .map(|k| (k, f64::from(self.key_shift) + tempo))
    }

    fn set_key_sync(&mut self, on: bool) {
        if on == self.key_sync {
            return;
        }
        self.key_sync = on;
        self.key_sync_ref = None;
        if on {
            self.key_sync_pending = true;
        } else {
            // Back to the original key, ramped.
            self.key_sync_pending = false;
            self.key_shift = 0.0;
            self.key_shift_ramping = self.key_shift_now != 0.0;
        }
    }

    /// Key sync, once per change rather than every block: when it is turned
    /// on, when the track key changes, or when the master's key changes
    /// (another master, another track or key on it), move the key shift to
    /// the smallest whole shift (≤ 2 semitones) that makes the key heard on
    /// this deck fuzzy compatible with the master's. Already compatible:
    /// nothing changes.
    fn update_key_sync(&mut self, sync: Option<SyncTarget>, is_master: bool) {
        if !self.key_sync || is_master || self.track.is_none() {
            return;
        }
        // Keylock off mid-blend: do not recompute key sync from gliding tempo
        // so it never introduces semitone jumps mid-transition.
        if !self.keylock && self.blend_tempo.is_some() {
            return;
        }
        let Some(t) = sync else {
            return;
        };
        let Some((md, mk, mo)) = t.master_key else {
            return;
        };
        let Some(k) = self.track_key else {
            return;
        };
        let changed = self
            .key_sync_ref
            .is_none_or(|(rd, rk, rs)| rd != md || rk != mk || rs != t.master_shift);
        if !self.key_sync_pending && !changed {
            return;
        }
        self.key_sync_pending = false;
        self.key_sync_ref = Some((md, mk, t.master_shift));
        let tempo = if self.keylock {
            0.0
        } else {
            12.0 * self.tempo().max(1e-6).log2()
        };
        if let Some(s) = k.key_sync_shift(f64::from(self.key_shift) + tempo, mk, mo) {
            // `s` is a change from the current shift.
            let target = (self.key_shift + f32::from(s)).clamp(-12.0, 12.0);
            if target != self.key_shift {
                self.key_shift = target;
                self.key_shift_ramping = self.key_shift_now != target;
            }
        }
    }

    /// Advances a key sync ramp by one block. A ramp away from ±0 with
    /// keylock off waits until the stretcher plays, so the resampler (and
    /// the crossfade into the stretcher) never carries a half-done shift.
    fn advance_key_shift_ramp(&mut self, frames: usize) {
        if !self.key_shift_ramping {
            return;
        }
        let shifted = self.keylock || self.key_shift != 0.0 || self.key_shift_now != 0.0;
        if !self.kl_active && shifted && self.stretcher.is_some() {
            return;
        }
        let step = (KEY_SYNC_RAMP_RATE * frames as f64 / self.sr) as f32;
        let d = self.key_shift - self.key_shift_now;
        if d.abs() <= step {
            self.key_shift_now = self.key_shift;
            self.key_shift_ramping = false;
        } else {
            self.key_shift_now += step * d.signum();
        }
    }

    fn beat_jump(&mut self, beats: f64) {
        let target = match self.beat_at(self.pos) {
            Some(b) if self.has_grid() => self.frames_of_beat(b + beats),
            _ => None,
        }
        .unwrap_or(self.pos + beats * self.beat_len_frames());
        let shift = target - self.pos;
        if self.loop_active
            && let (Some(i), Some(o)) = (self.loop_in, self.loop_out)
        {
            self.loop_in = Some(i + shift);
            self.loop_out = Some(o + shift);
        }
        if self.slip_diverged {
            self.slip_pos += shift;
        }
        self.jump_to(target);
    }

    // ----- per-block processing -----------------------------------------

    /// Updates sync/blend tempo, phase correction and computes the block's speed.
    pub fn prepare(
        &mut self,
        frames: usize,
        sync: Option<SyncTarget>,
        is_master: bool,
        blend_bpm: Option<f64>,
    ) {
        let block_s = frames as f64 / self.sr;
        if let Some(left) = self.censor_left {
            let left = left - block_s;
            if left <= 0.0 {
                self.censor_left = None;
                self.set_censor(false);
            } else {
                self.censor_left = Some(left);
            }
        }
        // Jog bend in bend mode / outer ring: proportional to turn speed,
        // the turned revolutions spread over JOG_BEND_SPREAD_S.
        let mut take = self.jog_bend_accum * (1.0 - (-block_s / JOG_BEND_SPREAD_S).exp());
        if (self.jog_bend_accum - take).abs() < 1e-7 {
            take = self.jog_bend_accum;
        }
        self.jog_bend_accum -= take;
        let v = take / block_s.max(1e-6); // rev/s
        let target_bend = (v * JOG_BEND_PER_REV_PER_S).clamp(-0.9, 0.9);
        let a = (-block_s / 0.05).exp();
        self.jog_bend = self.jog_bend * a + target_bend * (1.0 - a);
        if self.jog_bend.abs() < 1e-5 {
            self.jog_bend = 0.0;
        }

        self.update_key_sync(sync, is_master);
        self.advance_key_shift_ramp(frames);

        self.phase_correction = 0.0;
        let was_blending = self.blend_tempo.is_some() && self.blend_ramp_left == 0.0;
        if let Some(target_bpm) = blend_bpm
            && self.track.is_some()
            && self.playing
        {
            if let Some(my_bpm) = self.track_bpm() {
                let mut ratio = target_bpm / my_bpm;
                if ratio > 1.5 {
                    ratio *= 0.5;
                } else if ratio < 0.75 {
                    ratio *= 2.0;
                }
                self.blend_tempo = Some(ratio);
                self.blend_ramp_left = 0.0;
                if !is_master
                    && let Some(t) = sync
                {
                    if !was_blending && self.sync_mode == crate::command::SyncMode::Beat {
                        self.sync_snap_pending = true;
                    }
                    let k = {
                        let r = t.bpm / my_bpm;
                        if r > 1.5 {
                            0.5
                        } else if r < 0.75 {
                            2.0
                        } else {
                            1.0
                        }
                    };
                    let bending = self.bend != 0.0 || self.jog_bend != 0.0 || self.jog_touched;
                    if t.playing
                        && self.playing
                        && self.sync_mode == crate::command::SyncMode::Beat
                        && !bending
                        && !self.reverse
                        && let Some(my_beat) = self.beat_at(self.pos)
                    {
                        let target_phase = (t.beat * k).rem_euclid(1.0);
                        let my_phase = my_beat.rem_euclid(1.0);
                        let mut err = target_phase - my_phase;
                        if err >= 0.5 {
                            err -= 1.0;
                        } else if err < -0.5 {
                            err += 1.0;
                        }
                        let period = self.beat_len_frames();
                        let err_frames = err * period;
                        if self.sync_snap_pending {
                            let target = self.pos + err_frames;
                            self.jump_to(target.max(0.0));
                            self.sync_snap_pending = false;
                        } else if err_frames.abs() > 0.5 {
                            // Remove the error over ~50 ms.
                            let c = err_frames / (self.sr * 0.05) / ratio;
                            self.phase_correction =
                                c.clamp(-MAX_PHASE_CORRECTION, MAX_PHASE_CORRECTION);
                        }
                    }
                }
            }
        } else {
            if self.sync && !is_master && self.track.is_some() {
                if let (Some(t), Some(my_bpm)) = (sync, self.track_bpm()) {
                    // Choose half/double tempo multiples so the ratio stays near 1.
                    let mut k = 1.0;
                    let mut ratio = t.bpm / my_bpm;
                    if ratio > 1.5 {
                        k = 0.5;
                        ratio *= 0.5;
                    } else if ratio < 0.75 {
                        k = 2.0;
                        ratio *= 2.0;
                    }
                    self.sync_tempo = Some(ratio);
                    let bending = self.bend != 0.0 || self.jog_bend != 0.0 || self.jog_touched;
                    if t.playing
                        && self.playing
                        && self.sync_mode == crate::command::SyncMode::Beat
                        && !bending
                        && !self.reverse
                        && let Some(my_beat) = self.beat_at(self.pos)
                    {
                        let target_phase = (t.beat * k).rem_euclid(1.0);
                        let my_phase = my_beat.rem_euclid(1.0);
                        let mut err = target_phase - my_phase;
                        if err >= 0.5 {
                            err -= 1.0;
                        } else if err < -0.5 {
                            err += 1.0;
                        }
                        let period = self.beat_len_frames();
                        let err_frames = err * period;
                        if self.sync_snap_pending {
                            let target = self.pos + err_frames;
                            self.jump_to(target.max(0.0));
                            self.sync_snap_pending = false;
                        } else if err_frames.abs() > 0.5 {
                            // Remove the error over ~50 ms.
                            let c = err_frames / (self.sr * 0.05) / ratio;
                            self.phase_correction =
                                c.clamp(-MAX_PHASE_CORRECTION, MAX_PHASE_CORRECTION);
                        }
                    }
                }
            } else if let Some(t) = self.sync_tempo.take() {
                // Became master (or lost the master): keep the synced tempo by
                // moving the virtual fader there.
                let r = self.tempo_range.fraction();
                self.tempo_fader = (((t - 1.0) / r) as f32).clamp(-1.0, 1.0);
            }

            if let Some(cur) = self.blend_tempo {
                if !self.playing || self.track.is_none() {
                    self.blend_tempo = None;
                    self.blend_ramp_left = 0.0;
                } else {
                    const BLEND_RAMP_S: f64 = 0.1;
                    if self.blend_ramp_left <= 0.0 {
                        self.blend_ramp_left = BLEND_RAMP_S;
                    }
                    let target = if self.sync && !is_master {
                        self.sync_tempo.unwrap_or_else(|| self.fader_tempo())
                    } else {
                        self.fader_tempo()
                    };
                    if block_s >= self.blend_ramp_left || (cur - target).abs() < 1e-5 {
                        self.blend_tempo = None;
                        self.blend_ramp_left = 0.0;
                    } else {
                        let frac = block_s / self.blend_ramp_left;
                        self.blend_tempo = Some(cur + (target - cur) * frac);
                        self.blend_ramp_left -= block_s;
                    }
                }
            }
        }

        // A spinning-out platter hands back once it nears the play speed
        // going forward, or stops sending.
        if let Some(idle) = self.spin_out {
            let idle = idle + block_s;
            self.spin_out = Some(idle);
            let play = self.tempo().max(0.01);
            // Paused, the platter coming back to the play speed means
            // nothing: the coast ends when the platter stops sending.
            let settled = self.playing
                && self.scratch_speed > 0.0
                && (self.scratch_speed - play).abs() <= SPIN_OUT_MARGIN * play;
            if settled || idle > SPIN_OUT_IDLE_S {
                let was = self.slip_action_active();
                self.spin_out = None;
                self.jog_pending = 0.0;
                self.update_slip(was);
            }
        }
        let scratching =
            (self.jog_touched && self.jog_mode == JogMode::Vinyl) || self.spin_out.is_some();
        if self.search != 0.0 {
            self.scratch_speed = 0.0;
            self.speed = self.search;
        } else if scratching || (self.scratch_speed != 0.0 && !self.playing) {
            // Follow the jog: consume pending movement with a short time constant.
            let alpha = 1.0 - (-block_s / SCRATCH_SMOOTHING_S).exp();
            let mv = self.jog_pending * alpha;
            self.jog_pending -= mv;
            self.scratch_speed = mv / frames.max(1) as f64;
            if !scratching && self.jog_pending.abs() < 1.0 {
                self.scratch_speed = 0.0;
                self.jog_pending = 0.0;
            }
            self.speed = self.scratch_speed;
        } else if self.playing {
            self.scratch_speed = 0.0;
            let s = self.tempo() * (1.0 + self.bend + self.jog_bend + self.phase_correction);
            self.speed = if self.reverse { -s } else { s };
        } else {
            self.speed = 0.0;
        }
    }

    fn use_keylock(&self) -> bool {
        (self.keylock || self.key_shift != 0.0 || self.key_shift_now != 0.0)
            && self.search == 0.0
            && self.stretcher.is_some()
            && self.playing
            && self.speed > 0.05
            && !(self.jog_touched && self.jog_mode == JogMode::Vinyl)
            && !self.reverse
    }

    /// Stretcher pitch scale: key shift, plus the speed without keylock.
    fn pitch_scale(&self) -> f64 {
        let shift = 2f64.powf(f64::from(self.key_shift_now) / 12.0);
        if self.keylock {
            shift
        } else {
            shift * self.speed
        }
    }

    /// Renders `frames` frames of interleaved stereo into `out`.
    fn set_metronome(&mut self, on: bool, level: f32, cue: bool) {
        let m = &mut self.metronome;
        m.on = on;
        m.level = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.5 };
        m.cue = cue;
        if !on {
            m.playing = None;
        }
    }

    /// The metronome's click for the last rendered block (mono, `frames`
    /// long) and whether it goes to the cue bus; `None` when silent.
    pub fn metronome_out(&self, frames: usize) -> Option<(&[f32], bool)> {
        let m = &self.metronome;
        (m.on && m.sounding).then(|| (&m.out[..frames.min(m.out.len())], m.cue))
    }

    /// Writes this block's clicks: a click starts where the playhead
    /// crosses a beat of the grid between `before` and the current
    /// position (frames), playing forward without a jump.
    fn render_metronome(&mut self, before: f64, frames: usize) {
        let frames = frames.min(self.metronome.out.len());
        if !self.metronome.on {
            self.metronome.sounding = false;
            return;
        }
        let mut start: Option<(usize, bool)> = None;
        if self.playing
            && self.pos > before
            && let (Some(b0), Some(b1)) = (self.beat_at(before), self.beat_at(self.pos))
        {
            let k = b0.ceil();
            if k >= 0.0 && k < b1 && b1 - b0 < 1.0 {
                let at = ((k - b0) / (b1 - b0) * frames as f64) as usize;
                let high = self
                    .track
                    .as_ref()
                    .and_then(|t| t.beatgrid.beats.get(k as usize))
                    .is_some_and(|b| b.bar_position == 1);
                start = Some((at.min(frames.saturating_sub(1)), high));
            }
        }
        let m = &mut self.metronome;
        let out = &mut m.out[..frames];
        out.fill(0.0);
        let mut sounding = false;
        let mut play = |from: usize, high: bool, pos: usize, out: &mut [f32]| -> Option<(bool, usize)> {
            let click = if high { &m.high } else { &m.low };
            let n = (click.len() - pos.min(click.len())).min(out.len() - from);
            for (o, c) in out[from..from + n].iter_mut().zip(&click[pos..pos + n]) {
                *o += c * m.level;
            }
            sounding |= n > 0;
            (pos + n < click.len()).then_some((high, pos + n))
        };
        let mut next = m.playing.take();
        match start {
            Some((at, high)) => {
                if let Some((h, pos)) = next {
                    // The previous click rings until the new one starts.
                    let cut = &mut out[..at];
                    let _ = play(0, h, pos, cut);
                }
                next = play(at, high, 0, out);
            }
            None => {
                if let Some((h, pos)) = next {
                    next = play(0, h, pos, out);
                }
            }
        }
        m.playing = next;
        m.sounding = sounding;
    }

    pub fn render(&mut self, out: &mut [f32], frames: usize, ctx: &mut RtCtx) {
        let before = self.pos;
        self.render_inner(out, frames, ctx);
        self.render_metronome(before, frames);
    }

    fn render_inner(&mut self, out: &mut [f32], frames: usize, ctx: &mut RtCtx) {
        let out = &mut out[..frames * 2];
        if self.split().is_some() {
            self.part_buf[..frames * 2].fill(0.0);
        }
        if self.track.is_none() {
            out.fill(0.0);
            return;
        }
        if !self.playing && self.smooth_jump.is_some() {
            self.cancel_smooth();
        }
        let mut done = 0;
        while done < frames {
            if let Some(SmoothJump::Wait { downbeat, target }) = self.smooth_jump {
                let fade = self.fade_out_frames() as f64;
                match self.output_frames_until(downbeat) {
                    Some(wait) if wait <= fade + 0.5 => {
                        self.begin_smooth_out_at_downbeat(target, downbeat);
                    }
                    Some(_) => {}
                    None => self.cancel_smooth(),
                }
            }
            if let Some(SmoothJump::Out {
                target,
                downbeat: Some(downbeat),
                ..
            }) = self.smooth_jump
            {
                let reached = self.frames_until(downbeat).is_none_or(|d| d <= 0.5);
                if reached {
                    self.finish_smooth_out(target);
                }
            } else if let Some(SmoothJump::Out { left: 0, target, downbeat: None, beats, .. }) = self.smooth_jump {
                match beats {
                    // Relative jump: resolve it right at this sample.
                    Some(b) => match self.beat_jump_target(b) {
                        Some(t) => self.finish_smooth_out(t),
                        None => {
                            self.smooth_gain = 0.0;
                            let total = self.fade_in_frames();
                            self.smooth_jump = Some(SmoothJump::In { left: total, total });
                        }
                    },
                    None => self.finish_smooth_out(target),
                }
            }
            // Quantized reverse / censor waiting for its beat line.
            if let Some((target, _)) = self.pending_reverse {
                if !self.playing || self.speed <= 0.0 || self.loop_active {
                    self.pending_reverse = None;
                } else if self.pos >= target - 0.5 {
                    self.start_pending_reverse();
                }
            }
            let mut seg = frames - done;
            if let Some(pj) = &self.pending_jump {
                seg = seg.min(pj.in_frames);
            }
            match self.smooth_jump {
                Some(SmoothJump::Wait { downbeat, .. }) => {
                    if let Some(wait) = self.output_frames_until(downbeat) {
                        let fade = self.fade_out_frames() as f64;
                        let until_fade = (wait - fade).ceil().max(1.0);
                        if until_fade < seg as f64 {
                            seg = until_fade as usize;
                        }
                    }
                }
                Some(SmoothJump::Out {
                    downbeat: Some(downbeat),
                    ..
                }) => {
                    if let Some(dist) = self.frames_until(downbeat) {
                        let speed = self.speed.max(1e-3);
                        let k = (dist / speed).ceil().max(1.0);
                        if k < seg as f64 {
                            seg = k as usize;
                        }
                    }
                }
                Some(SmoothJump::Out { left, downbeat: None, .. }) if left > 0 => seg = seg.min(left),
                Some(SmoothJump::In { left, .. }) if left > 0 => seg = seg.min(left),
                _ => {}
            }
            if let Some((target, _)) = self.pending_reverse {
                let k = ((target - self.pos) / self.speed).ceil().max(1.0);
                if k < seg as f64 {
                    seg = k as usize;
                }
            }
            // Armed active loop: stop the segment where the playhead reaches it.
            let arm = self
                .active_loop
                .filter(|&(s, _)| !self.loop_active && self.speed > 0.0 && self.pos < s);
            if let Some((s, _)) = arm {
                let k = ((s - self.pos) / self.speed).ceil().max(1.0);
                if k < seg as f64 {
                    seg = k as usize;
                }
            }
            if seg > 0 {
                let before = self.pos;
                let was_slip = self.slip_diverged;
                self.part_off = done;
                self.render_segment(&mut out[done * 2..(done + seg) * 2], seg, ctx);
                if self.smooth_jump.is_some() || self.smooth_gain < 1.0 {
                    self.apply_smooth_gain(out, done, seg, before);
                }
                done += seg;
                // Slip shadow advances at the plain tempo for frames rendered
                // while diverged (per-segment so mid-block reverse starts stay
                // exact).
                if was_slip && self.playing {
                    self.slip_pos =
                        (self.slip_pos + self.tempo() * seg as f64).min(self.frames());
                }
                if let Some((s, e)) = arm
                    && before < s
                    && self.pos >= s
                    && self.pos < e
                    && !self.loop_active
                {
                    self.set_loop(s, e, None);
                }
            }
            if let Some((target, _)) = self.pending_reverse
                && self.pos >= target - 0.5
            {
                self.start_pending_reverse();
            }
            if let Some(pj) = &mut self.pending_jump {
                pj.in_frames -= seg.min(pj.in_frames);
                if pj.in_frames == 0 {
                    let pj = self.pending_jump.take().unwrap();
                    self.perform_jump(pj.target, pj.loop_range);
                }
            }
        }
        self.update_slicer();
    }

    fn render_segment(&mut self, out: &mut [f32], n: usize, ctx: &mut RtCtx) {
        if self.speed == 0.0 {
            out.fill(0.0);
            self.kl_active = false;
            self.kl_priming = false;
            return;
        }
        if self.use_keylock() {
            if self.kl_active {
                self.render_keylock(out, n);
            } else {
                self.render_priming(out, n);
            }
        } else {
            self.kl_active = false;
            self.kl_priming = false;
            self.render_resample(out, n);
        }
        self.check_end(ctx);
    }

    fn check_end(&mut self, ctx: &mut RtCtx) {
        let end = self.frames();
        let scratching = self.jog_touched && self.jog_mode == JogMode::Vinyl;
        if self.pos >= end && self.speed > 0.0 && !scratching {
            self.pos = end;
            if self.playing {
                self.playing = false;
                self.cue_preview = false;
                self.hot_preview = None;
                self.pending_reverse = None;
                self.at_end = true;
                self.kl_active = false;
                ctx.event(Event::TrackEnded { deck: self.index });
            }
        }
        let lead = -LEAD_IN_S * self.sr;
        if self.pos < lead {
            self.pos = lead;
        }
    }

    /// The loop the stretcher's feed follows, in whole input frames.
    fn kl_loop_range(&self) -> Option<(i64, i64)> {
        match (self.loop_active, self.loop_in, self.loop_out) {
            (true, Some(i), Some(o)) if o - i >= 2.0 => Some((i.round() as i64, o.round() as i64)),
            _ => None,
        }
    }

    /// Places the feed again after the loop changed: where the playhead
    /// will be once the stretcher's buffered input has played, inside the
    /// new loop. Without this, leaving or growing a loop while the feed had
    /// already wrapped would play the audio a loop length behind the
    /// playhead (and the waveform) until the next re-prime.
    fn kl_resync_feed(&mut self, range: Option<(i64, i64)>) {
        let mut p = (self.pos + self.kl_lead).round() as i64;
        if let Some((i, o)) = range
            && o > i
            && p >= o
        {
            p = i + (p - o).rem_euclid(o - i);
        }
        self.kl_feed_pos = p;
        self.kl_loop = range;
    }

    /// Frames the playhead travels (forward, following an active loop)
    /// until it reaches `target`, or `None` if it has already passed it.
    fn frames_until(&self, target: f64) -> Option<f64> {
        let d = target - self.pos;
        if d >= 0.0 {
            return Some(d);
        }
        match (self.loop_active, self.loop_in, self.loop_out) {
            (true, Some(i), Some(o)) if o > i && target >= i && self.pos <= o => {
                Some((o - self.pos) + (target - i))
            }
            _ => None,
        }
    }

    /// Fills `kl_in[..req]` with input frames from `kl_feed_pos` (stem
    /// levels applied, following an active loop) and advances it.
    fn fill_feed(&mut self, track: &TrackData, req: usize, loop_range: Option<(i64, i64)>) {
        let frames = track.frames() as i64;
        let split = self.split_keylock(track);
        let [l, r] = &mut self.kl_in;
        let [pl, pr] = &mut self.kl_part_in;
        let mut p = self.kl_feed_pos;
        let stems = (Self::stems_active(track, &mut self.stem_feed, &self.stem_target)
            || split.is_some())
        .then_some(track.stems.as_ref())
        .flatten();
        for k in 0..req {
            if let Some(st) = stems {
                self.stem_feed.tick(&self.stem_target);
                if let Some(part) = split {
                    let (cm, cp) = part.coefs(self.stem_feed.level);
                    (l[k], r[k]) = frame_at(&track.samples, st, p as isize, &cm);
                    (pl[k], pr[k]) = frame_at(&track.samples, st, p as isize, &cp);
                } else {
                    let c = self.stem_feed.coefs();
                    (l[k], r[k]) = frame_at(&track.samples, st, p as isize, &c);
                }
            } else if p < 0 || p >= frames {
                l[k] = 0.0;
                r[k] = 0.0;
            } else {
                let j = p as usize * 2;
                l[k] = track.samples[j];
                r[k] = track.samples[j + 1];
            }
            p += 1;
            if let Some((i, o)) = loop_range
                && p >= o
            {
                p = i + (p - o);
            }
        }
        self.kl_feed_pos = p;
        self.kl_lead += req as f64;
    }

    /// Feeds the stretcher from `kl_feed_pos` with at most `budget` input
    /// frames, until `need` output frames are available.
    fn kl_feed(&mut self, st: &mut Stretcher, track: &TrackData, need: usize, budget: usize) {
        let loop_range = self.kl_loop_range();
        let mut fed = 0;
        while st.available() < need && fed < budget {
            let req = st
                .samples_required()
                .clamp(64, MAX_FEED)
                .min(budget - fed)
                .max(64);
            self.fill_feed(track, req, loop_range);
            let [l, r] = &self.kl_in;
            st.process(&l[..req], &r[..req]);
            self.feed_part(track, req);
            fed += req;
        }
    }

    /// Feeds the part stretcher the frames `fill_feed` just produced.
    fn feed_part(&mut self, track: &TrackData, req: usize) {
        if self.split_keylock(track).is_some()
            && let Some(ps) = self.part_st.as_mut()
        {
            let [pl, pr] = &self.kl_part_in;
            ps.process(&pl[..req], &pr[..req]);
        }
    }

    /// Drops the part stretcher's start delay, as `kl_drop_discard` does.
    fn part_drop_discard(&mut self) {
        let Some(ps) = self.part_st.as_mut() else {
            return;
        };
        while self.part_discard > 0 {
            let [l, r] = &mut self.kl_part_out;
            let k = self.part_discard.min(l.len()).min(ps.available());
            if k == 0 {
                break;
            }
            let got = ps.retrieve(&mut l[..k], &mut r[..k]);
            if got == 0 {
                break;
            }
            self.part_discard -= got;
        }
    }

    /// Drops the stretcher's start delay as its output becomes available.
    fn kl_drop_discard(&mut self, st: &mut Stretcher) {
        while self.kl_discard > 0 {
            let [l, r] = &mut self.kl_out;
            let k = self.kl_discard.min(l.len()).min(st.available());
            if k == 0 {
                break;
            }
            let got = st.retrieve(&mut l[..k], &mut r[..k]);
            if got == 0 {
                break;
            }
            self.kl_discard -= got;
        }
    }

    /// Keylock (re-)start without a load spike: the stretcher is primed a
    /// little at a time while the resampler plays; at `kl_target` the output
    /// crossfades into the stretcher.
    fn render_priming(&mut self, out: &mut [f32], n: usize) {
        let Some(mut st) = self.stretcher.take() else {
            self.render_resample(out, n);
            return;
        };
        let Some(track) = self.track.take() else {
            self.stretcher = Some(st);
            return;
        };
        // Input fed per block: twice real time keeps a prime well inside the
        // block budget even for the R3 engine and several decks at once.
        let budget = (n * 2).max(256);
        let restart = !self.kl_priming
            || self.frames_until(self.kl_target).is_none()
            || self.kl_loop_range() != self.kl_loop;
        if restart {
            st.reset();
            if let Some(ps) = self.part_st.as_mut() {
                ps.reset();
            }
            st.set_time_ratio(1.0 / self.speed);
            let pad = st.preferred_start_pad();
            let delay = st.start_delay();
            let prime = (pad + delay + n) as f64;
            // The playhead moves `speed` frames per output frame while the
            // stretcher is fed `budget / n` input frames per output frame.
            let ahead =
                prime * self.speed * n as f64 / budget as f64 * 1.5 + 2.0 * n as f64 * self.speed;
            let mut target = (self.pos + ahead).round();
            if let (true, Some(i), Some(o)) = (self.loop_active, self.loop_in, self.loop_out)
                && o > i
                && target >= o
            {
                target = i + (target - o).rem_euclid(o - i);
            }
            self.kl_target = target;
            self.kl_feed_pos = target as i64 - pad as i64;
            // The stretcher's output starts at `target`, `pad` frames after its first input.
            self.kl_lead = -(pad as f64);
            self.kl_loop = self.kl_loop_range();
            self.kl_discard = delay;
            self.part_discard = delay;
            self.kl_priming = true;
        }
        st.set_time_ratio(1.0 / self.speed);
        st.set_pitch_scale(self.pitch_scale());
        let pitch = self.pitch_scale();
        if let Some(ps) = self.part_st.as_mut() {
            ps.set_time_ratio(1.0 / self.speed);
            ps.set_pitch_scale(pitch);
        }
        self.kl_feed(&mut st, &track, self.kl_discard + n, budget);
        self.kl_drop_discard(&mut st);
        self.part_drop_discard();
        let ready = self.kl_discard == 0 && st.available() >= n;
        let until = self.frames_until(self.kl_target).unwrap_or(f64::MAX);
        let k = ((until / self.speed).ceil() as usize).min(n);
        self.track = Some(track);
        self.stretcher = Some(st);
        // Resampler up to the target.
        self.render_resample(&mut out[..k * 2], k);
        if k >= n || !ready {
            if k < n {
                self.render_resample(&mut out[k * 2..], n - k);
            }
            return;
        }
        // Switch at the target: render both and crossfade over 64 frames.
        let m = n - k;
        let saved = self.pos;
        let mut mix = std::mem::take(&mut self.kl_mix);
        self.part_suppress = true;
        self.render_resample(&mut mix[..m * 2], m);
        self.part_suppress = false;
        self.pos = saved;
        self.kl_priming = false;
        self.kl_active = true;
        self.part_off += k;
        self.render_keylock(&mut out[k * 2..], m);
        self.part_off -= k;
        let fade = m.min(64);
        for i in 0..fade {
            let w = (i + 1) as f32 / (fade + 1) as f32;
            for c in 0..2 {
                let j = (k + i) * 2 + c;
                out[j] = out[j] * w + mix[i * 2 + c] * (1.0 - w);
            }
        }
        self.kl_mix = mix;
    }

    fn render_resample(&mut self, out: &mut [f32], n: usize) {
        {
            let track = self.track.as_ref().unwrap();
            let split = self.split().is_some() && !self.part_suppress && track.stems.is_some();
            if Self::stems_active(track, &mut self.stem_play, &self.stem_target) || split {
                self.render_resample_stems(out, n);
                return;
            }
        }
        let track = self.track.as_ref().unwrap();
        let s = &track.samples;
        let total = (s.len() / 2) as isize;
        let speed = self.speed;
        let mut pos = self.pos;
        let loop_check = self.loop_active && self.loop_in.is_some() && self.loop_out.is_some();
        let (li, lo) = (self.loop_in.unwrap_or(0.0), self.loop_out.unwrap_or(0.0));
        let get = |i: isize| -> (f32, f32) {
            if i >= 0 && i < total {
                let k = i as usize * 2;
                (s[k], s[k + 1])
            } else {
                (0.0, 0.0)
            }
        };
        for f in out.as_chunks_mut::<2>().0.iter_mut().take(n) {
            let ip = pos.floor();
            let t = (pos - ip) as f32;
            let i = ip as isize;
            if i >= 1 && i + 2 < total {
                let k = i as usize * 2;
                let w = &s[k - 2..k + 6];
                f[0] = hermite(w[0], w[2], w[4], w[6], t);
                f[1] = hermite(w[1], w[3], w[5], w[7], t);
            } else {
                let (a0, a1) = get(i - 1);
                let (b0, b1) = get(i);
                let (c0, c1) = get(i + 1);
                let (d0, d1) = get(i + 2);
                f[0] = hermite(a0, b0, c0, d0, t);
                f[1] = hermite(a1, b1, c1, d1, t);
            }
            pos += speed;
            if loop_check && lo > li {
                let len = lo - li;
                if speed > 0.0 && pos >= lo {
                    pos -= len * ((pos - lo) / len).floor().max(0.0) + len;
                } else if speed < 0.0 && pos < li {
                    pos += len * ((li - pos) / len).floor().max(0.0) + len;
                }
            }
            if speed < 0.0 && pos < -LEAD_IN_S * self.sr {
                pos = -LEAD_IN_S * self.sr;
            }
        }
        self.pos = pos;
    }

    /// [`Deck::render_resample`] with stem levels applied per source frame.
    fn render_resample_stems(&mut self, out: &mut [f32], n: usize) {
        let track = self.track.as_ref().unwrap();
        let Some(stems) = track.stems.as_ref() else {
            return;
        };
        let s = &track.samples;
        let speed = self.speed;
        let mut pos = self.pos;
        let loop_check = self.loop_active && self.loop_in.is_some() && self.loop_out.is_some();
        let (li, lo) = (self.loop_in.unwrap_or(0.0), self.loop_out.unwrap_or(0.0));
        let target = self.stem_target;
        let split = self.split().filter(|_| !self.part_suppress);
        let ramp = &mut self.stem_play;
        let off = self.part_off;
        let part_buf = &mut self.part_buf;
        for (idx, f) in out.as_chunks_mut::<2>().0.iter_mut().take(n).enumerate() {
            ramp.tick(&target);
            let (c, cp) = match split {
                Some(part) => {
                    let (m, p) = part.coefs(ramp.level);
                    (m, Some(p))
                }
                None => (ramp.coefs(), None),
            };
            let ip = pos.floor();
            let t = (pos - ip) as f32;
            let i = ip as isize;
            let (a0, a1) = frame_at(s, stems, i - 1, &c);
            let (b0, b1) = frame_at(s, stems, i, &c);
            let (c0, c1) = frame_at(s, stems, i + 1, &c);
            let (d0, d1) = frame_at(s, stems, i + 2, &c);
            f[0] = hermite(a0, b0, c0, d0, t);
            f[1] = hermite(a1, b1, c1, d1, t);
            if let Some(cp) = cp {
                let (a0, a1) = frame_at(s, stems, i - 1, &cp);
                let (b0, b1) = frame_at(s, stems, i, &cp);
                let (c0, c1) = frame_at(s, stems, i + 1, &cp);
                let (d0, d1) = frame_at(s, stems, i + 2, &cp);
                part_buf[(off + idx) * 2] = hermite(a0, b0, c0, d0, t);
                part_buf[(off + idx) * 2 + 1] = hermite(a1, b1, c1, d1, t);
            }
            pos += speed;
            if loop_check && lo > li {
                let len = lo - li;
                if speed > 0.0 && pos >= lo {
                    pos -= len * ((pos - lo) / len).floor().max(0.0) + len;
                } else if speed < 0.0 && pos < li {
                    pos += len * ((li - pos) / len).floor().max(0.0) + len;
                }
            }
            if speed < 0.0 && pos < -LEAD_IN_S * self.sr {
                pos = -LEAD_IN_S * self.sr;
            }
        }
        self.pos = pos;
    }

    fn render_keylock(&mut self, out: &mut [f32], n: usize) {
        // Temporarily move the Arc out (no refcount traffic, never dropped here).
        let Some(track) = self.track.take() else {
            return;
        };
        let Some(mut st) = self.stretcher.take() else {
            self.track = Some(track);
            return;
        };
        st.set_time_ratio(1.0 / self.speed);
        st.set_pitch_scale(self.pitch_scale());
        let pitch = self.pitch_scale();
        if let Some(ps) = self.part_st.as_mut() {
            ps.set_time_ratio(1.0 / self.speed);
            ps.set_pitch_scale(pitch);
        }
        let loop_range = self.kl_loop_range();
        if loop_range != self.kl_loop {
            self.kl_resync_feed(loop_range);
        }
        // Feed until enough output is available.
        let mut guard = 0;
        while st.available() < n + self.kl_discard && guard < 64 {
            guard += 1;
            let req = st.samples_required().clamp(64, MAX_FEED);
            self.fill_feed(&track, req, loop_range);
            let [l, r] = &self.kl_in;
            st.process(&l[..req], &r[..req]);
            self.feed_part(&track, req);
        }
        self.part_drop_discard();
        // Drop the start delay after a (re-)prime.
        while self.kl_discard > 0 {
            let [l, r] = &mut self.kl_out;
            let k = self.kl_discard.min(l.len()).min(st.available());
            if k == 0 {
                break;
            }
            let got = st.retrieve(&mut l[..k], &mut r[..k]);
            if got == 0 {
                break;
            }
            self.kl_discard -= got;
        }
        let split = self.split_keylock(&track).is_some();
        let [l, r] = &mut self.kl_out;
        let want = n.min(st.available());
        let got = if want > 0 {
            st.retrieve(&mut l[..want], &mut r[..want])
        } else {
            0
        };
        // The part stretcher runs in lock-step: same input, same output count.
        if split
            && !self.part_suppress
            && let Some(ps) = self.part_st.as_mut()
        {
            let [pl, pr] = &mut self.kl_part_out;
            let pgot = if got > 0 {
                ps.retrieve(
                    &mut pl[..got.min(ps.available())],
                    &mut pr[..got.min(ps.available())],
                )
            } else {
                0
            };
            let off = self.part_off;
            for i in 0..pgot.min(n) {
                self.part_buf[(off + i) * 2] = pl[i];
                self.part_buf[(off + i) * 2 + 1] = pr[i];
            }
        }
        for (i, f) in out.as_chunks_mut::<2>().0.iter_mut().take(n).enumerate() {
            if i < got {
                f[0] = l[i];
                f[1] = r[i];
            } else {
                f[0] = 0.0;
                f[1] = 0.0;
            }
        }
        self.stretcher = Some(st);
        self.track = Some(track);
        let mut p = self.pos + self.speed * n as f64;
        self.kl_lead -= self.speed * n as f64;
        if let (true, Some(i), Some(o)) = (self.loop_active, self.loop_in, self.loop_out)
            && o > i
            && p >= o
        {
            p = i + (p - o).rem_euclid(o - i);
        }
        self.pos = p;
    }

    pub fn state(&self, is_master: bool) -> DeckState {
        let sr = self.sr;
        let track_bpm = self.track_bpm().unwrap_or(0.0);
        let beat = self.beat_at(self.pos).unwrap_or(0.0);
        let beat_in_bar = self
            .track
            .as_ref()
            .and_then(|t| {
                t.beatgrid
                    .beat_index_at(self.pos / sr)
                    .map(|i| t.beatgrid.beats[i].bar_position)
            })
            .unwrap_or(0);
        DeckState {
            track: self.track.as_ref().map(|t| t.id),
            duration: self.frames() / sr,
            position: self.pos / sr,
            playing: self.playing,
            speed: self.speed,
            tempo: self.tempo(),
            tempo_fader: self.tempo_fader,
            tempo_range: self.tempo_range,
            track_bpm,
            bpm: track_bpm * self.tempo(),
            beat,
            beat_in_bar,
            keylock: self.keylock,
            key_shift: self.key_shift,
            key_sync: self.key_sync,
            track_key: self.track_key,
            pitch_semitones: self.pitch_semitones() as f32,
            sync: self.sync,
            is_master,
            slip: self.slip,
            slip_position: self.slip_diverged.then(|| self.slip_pos / sr),
            reverse: self.reverse
                || matches!(self.pending_reverse, Some((_, PendingReverse::Reverse))),
            censor: self.censor
                || matches!(self.pending_reverse, Some((_, PendingReverse::Censor(_)))),
            scratching: (self.jog_touched && self.jog_mode == JogMode::Vinyl)
                || self.spin_out.is_some(),
            jog_mode: self.jog_mode,
            cue_point: self.cue_point / sr,
            auto_cue: self.auto_cue,
            hot_cues: self.hot_cues[self.hot_bank],
            hot_cue_bank: self.hot_bank,
            hot_cue_banks: self.hot_cues,
            loop_state: LoopState {
                active: self.loop_active,
                start: self.loop_in.map(|v| v / sr),
                end: self.loop_out.map(|v| v / sr),
                beats: self.loop_beats,
                roll: self.roll,
            },
            active_loop: self.active_loop.map(|(a, b)| (a / sr, b / sr)),
            beat_jump_size: self.beat_jump_size,
            slicer: self.slicer_state(),
            at_end: self.at_end,
            stems_available: self.track.as_ref().is_some_and(|t| t.stems.is_some()),
            stem_levels: self.stem_target,
            stem_audition: self.audition,
            stem_audition_live: self.audition_live(),
            // Filled in by the engine (it holds the waiting starts).
            start_on_beat: None,
        }
    }
}
