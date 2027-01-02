//! Commands sent from control threads (UI, controller) to the real-time
//! processor.
//!
//! Commands are applied at the start of the next processed block, in the
//! order they were sent. Positions are in seconds of track time, knob values
//! are normalised (documented per variant). Commands that refer to a deck or
//! channel beyond the configured count are ignored.

use std::sync::Arc;

use crate::track::{SampleData, TrackData};

/// Top-level command.
#[derive(Debug)]
pub enum Command {
    /// A command for deck `0..decks`.
    Deck(usize, DeckCommand),
    /// A command for mixer channel `0..decks` (channel *n* plays deck *n*).
    Channel(usize, ChannelCommand),
    /// Master section: crossfader, master and headphone levels.
    Mixer(MixerCommand),
    /// A command for Tempo FX unit `0..TEMPO_FX_UNITS`.
    TempoFx(usize, TempoFxCommand),
    /// Effect slot 1 or 2 of a Tempo FX unit in multi mode (slot 0 is
    /// addressed by [`Command::TempoFx`]). The target follows slot 0.
    TempoFxSlot {
        unit: usize,
        slot: usize,
        cmd: TempoFxCommand,
    },
    /// Multi mode of a Tempo FX unit: three effects in a chain.
    SetTempoFxMulti(usize, bool),
    /// Every effect off at once: both Tempo FX units with their slots and
    /// tails, exit FX, Hold FX and the channel FX knobs (a 5 ms fade, then
    /// silence in every effect path).
    FxPanic,
    /// Hold FX of mixer channel `0..decks` (an FX unit of its own per
    /// channel, independent of the two Tempo FX units).
    HoldFx(usize, HoldFxCommand),
    /// Sampler slots (`0..SAMPLER_TOTAL`) and step sequencer.
    Sampler(SamplerCommand),
    /// Pattern Player `0..PATTERN_PLAYERS` (one per MX2 deck).
    Pattern(usize, PatternCommand),
    /// Global quantize: snaps cue/loop/hot-cue positions to the beatgrid and
    /// keeps phase on jumps.
    SetQuantize(bool),
    /// Explicitly selects the sync master deck (`None` = automatic: the
    /// first playing deck that is not synced to another one). Loading or
    /// unloading that deck releases the choice, so the deck that is playing
    /// stays master.
    SetMasterDeck(Option<usize>),
    /// Enables/disables the record tap (master stereo into the record ring).
    SetRecordTap(bool),
    /// Enables/disables the voice tap: the microphone / aux input on its
    /// own (after its level, before talkover ducks the music) into a second
    /// ring, sample-aligned with the record tap ([`crate::Engine::take_voice_tap`]).
    SetVoiceTap(bool),
    /// Starts deck `deck` when the master clock reaches `beat` (a grid beat
    /// of the sync master, e.g. its next phrase start), within one audio
    /// block. Without a playing master the deck starts at once. `None`
    /// cancels; Play, Pause, Cue, Load and a new request replace it.
    StartOnBeat { deck: usize, beat: Option<f64> },
    /// Microphone / aux input channel.
    Input(InputCommand),
    /// Internal: attaches an additional command queue (see
    /// [`crate::Engine::new_sender`]).
    #[doc(hidden)]
    AttachSender(rtrb::Consumer<Command>),
}

/// Microphone / aux input (see [`crate::InputState`]).
pub enum InputCommand {
    /// Attaches a capture ring of interleaved samples with `channels`
    /// channels at the engine sample rate (replaces a previous one).
    Attach(rtrb::Consumer<f32>, u16),
    Detach,
    SetOn(bool),
    /// Level 0..=1.5 (square law, 1 = 0 dB).
    SetLevel(f32),
    /// Input to the headphone cue bus.
    SetCue(bool),
    /// Duck the music while the input carries signal.
    SetTalkover(bool),
    /// Music level while ducked, dB (−40..=0).
    SetTalkoverDepth(f32),
}

impl std::fmt::Debug for InputCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InputCommand::Attach(_, ch) => write!(f, "Attach({ch} ch)"),
            InputCommand::Detach => write!(f, "Detach"),
            InputCommand::SetOn(v) => write!(f, "SetOn({v})"),
            InputCommand::SetLevel(v) => write!(f, "SetLevel({v})"),
            InputCommand::SetCue(v) => write!(f, "SetCue({v})"),
            InputCommand::SetTalkover(v) => write!(f, "SetTalkover({v})"),
            InputCommand::SetTalkoverDepth(v) => write!(f, "SetTalkoverDepth({v})"),
        }
    }
}

/// What beat sync matches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SyncMode {
    /// Tempo and beat phase.
    #[default]
    Beat,
    /// Tempo only; the DJ keeps the phase by hand.
    Tempo,
}

/// Tempo fader range (± percent).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TempoRange {
    Six,
    Eight,
    #[default]
    Ten,
    Sixteen,
    /// ±100 % (wide).
    Wide,
}

impl TempoRange {
    pub fn fraction(self) -> f64 {
        match self {
            TempoRange::Six => 0.06,
            TempoRange::Eight => 0.08,
            TempoRange::Ten => 0.10,
            TempoRange::Sixteen => 0.16,
            TempoRange::Wide => 1.0,
        }
    }
}

/// What the jog wheel top does when touched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JogMode {
    /// Touching the platter holds the record; turning it scratches.
    #[default]
    Vinyl,
    /// Turning bends the pitch temporarily (the player-style jog mode).
    Bend,
}

/// Direction for memory-cue navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryCueJump {
    Previous,
    Next,
    /// Jumps to the memory cue with this index (sorted by position).
    Index(usize),
}

/// Slicer pad mode: a domain of `beats` beats (aligned to the beatgrid) is
/// split into [`crate::SLICER_SLICES`] slices, one per pad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SlicerCommand {
    /// Enables the slicer with the domain (a multiple of `beats` on the
    /// grid, 1 … 64 beats) that contains the playhead. Without `loop_mode`
    /// the domain moves on with playback; with `loop_mode` it is looped.
    Enable { beats: f64, loop_mode: bool },
    /// Disables the slicer (releases a held slice, ends the domain loop).
    Disable,
    /// Slice pad `slice` (0..8). Press: with quantize the playhead jumps to
    /// the same phase within the slice (the beat stays on the grid), without
    /// quantize to the slice start; the slice repeats while held. Release
    /// resumes where normal playback would be (slip).
    Pad { slice: usize, pressed: bool },
}

#[derive(Debug)]
pub enum DeckCommand {
    /// Loads a track (replacing any loaded one) and pauses. With auto cue
    /// on (default) the deck is cued to the first memory cue, else to the
    /// first audible sound ([`TrackData::first_sound`]); with auto cue off
    /// to the start of the track. The hot cue bank, the track key
    /// ([`DeckCommand::SetTrackKey`]) and an armed active loop are reset.
    Load(Arc<TrackData>),
    /// Replaces the loaded track's data with a new build of the *same* track
    /// (same [`TrackData::id`]), e.g. once stems were separated, without
    /// interrupting playback: position, play state, loops, cues, tempo,
    /// sync and keylock are kept. Ignored if another track (or none) is
    /// loaded. Stem levels ramp from unity to their targets (no clicks).
    SwapTrackData(Arc<TrackData>),
    Unload,
    Play,
    Pause,
    TogglePlay,
    /// Player-style cue button. `true` = pressed, `false` = released.
    ///
    /// * Paused away from the cue point: pressing sets the cue point at the
    ///   current (quantized) position and previews from it while held.
    /// * Paused at the cue point: plays while held; release returns to the
    ///   cue point and pauses (unless Play was pressed while holding).
    /// * Playing: returns to the cue point and pauses.
    Cue(bool),
    /// Tempo fader position −1..=1 (0 = original tempo); scaled by the range.
    SetTempoFader(f32),
    SetTempoRange(TempoRange),
    SetKeylock(bool),
    /// Key shift in semitones (−12..=12, fractional allowed). Works with and
    /// without keylock: a non-zero shift routes the deck through the Rubber
    /// Band stretcher (without keylock the tempo pitch change is kept and the
    /// shift is added on top). Setting it switches key sync off.
    SetKeyShift(f32),
    /// Key sync: sets the key shift to the smallest whole shift (at most
    /// ±2 semitones) that makes the deck's key (incl. the tempo pitch change
    /// without keylock) harmonically compatible with the sync master's key:
    /// the same Camelot number or an adjacent one, whatever the letter. If
    /// the key is already compatible, nothing changes. Computed when key
    /// sync is turned on, when the track key changes and when the master's
    /// key changes, and applied as a short ramp; turning it off ramps the
    /// shift back to ±0. Needs [`DeckCommand::SetTrackKey`] on both decks;
    /// no effect on the master deck itself.
    SetKeySync(bool),
    /// Musical key of the loaded track (from analysis/library), used by key
    /// sync. Reset to `None` by `Load`.
    SetTrackKey(Option<od_core::MusicalKey>),
    /// Your correction of the track's auto gain in dB (stored per track,
    /// added to the loudness-derived gain). Kept across `Load`; send it
    /// with each track.
    SetGainAdjust(f32),
    /// Metronome for grid editing: a short click on every beat of the
    /// loaded track's grid (higher on the 1 of the bar) at `level`
    /// (linear, 0..=1). With `cue` the click goes to the cue bus (the
    /// headphones), otherwise into the deck's own output (the Prepare
    /// preview). Kept across `Load`.
    SetMetronome { on: bool, level: f32, cue: bool },
    /// Beat sync to the master deck (BPM and phase, see [`SyncMode`]).
    SetSync(bool),
    /// Tempo-only or beat sync.
    SetSyncMode(SyncMode),
    /// Temporary relative speed offset, e.g. ±0.04 while a nudge button is
    /// held; 0.0 to release.
    SetPitchBend(f32),
    SetJogMode(JogMode),
    /// Jog platter touch on/off.
    JogTouch(bool),
    /// Jog rotation in platter revolutions (one revolution = 1.8 s of
    /// audio, like a 33⅓ rpm record). Scratches while touched in vinyl mode,
    /// bends the pitch otherwise; searches while paused.
    JogTurn(f32),
    /// Selects the active hot cue bank `0..HOT_CUE_BANKS`. All hot cue
    /// commands (`slot` 0..8) address the active bank.
    SetHotCueBank(usize),
    /// Hot cue pad A–H (`slot` 0..8). Pressing an empty slot stores a hot
    /// cue (a loop hot cue if a loop is active); pressing a stored slot
    /// jumps (quantized), and while paused previews until released.
    HotCue {
        slot: usize,
        pressed: bool,
    },
    /// Stores a hot cue at the current (quantized) position, or the active
    /// loop.
    SetHotCue {
        slot: usize,
    },
    /// Stores a hot cue at an explicit position (e.g. edited in the UI).
    SetHotCueAt {
        slot: usize,
        start: f64,
        loop_end: Option<f64>,
    },
    DeleteHotCue {
        slot: usize,
    },
    /// How the pad of hot cue `slot` (active bank) plays it.
    SetHotCueTrigger {
        slot: usize,
        trigger: od_core::CueTrigger,
    },
    /// Jumps to a memory cue and makes it the cue point.
    MemoryCue(MemoryCueJump),
    /// Recalls a saved loop (a memory cue with a loop end): previous/next
    /// relative to the playhead, or by index among the saved loops. Jumps to
    /// its start (quantized while playing) and activates it.
    SavedLoop(MemoryCueJump),
    /// Arms an *active loop* (seconds, `start < end`): when the playhead
    /// reaches `start` while playing forward, the loop engages (sample
    /// accurate). `None` disarms. Reset by `Load`.
    SetActiveLoop(Option<(f64, f64)>),
    /// Sets the loop to `start..end` (seconds) as it was: engaged when
    /// `active`, else only remembered for RELOOP (session restore).
    SetLoop { start: f64, end: f64, active: bool },
    /// Sets the loop in point at the current (quantized) position.
    LoopIn,
    /// Sets the loop out point and activates the loop.
    LoopOut,
    /// Leaves the active loop (playback continues past loop out).
    LoopExit,
    /// Re-activates the last loop and jumps to its start.
    Reloop,
    /// Activates a loop of `beats` beats (1/32 … 512) starting at the current
    /// beat (quantized) or position.
    AutoLoop {
        beats: f64,
    },
    LoopHalve,
    LoopDouble,
    /// Loop roll: while held, loops `beats` beats; playback continues
    /// underneath and resumes from there on release (like slip).
    LoopRoll {
        beats: f64,
        on: bool,
    },
    /// Slip mode: during loops, scratches, reverse and rolls the playhead
    /// keeps advancing underneath; ending the action resumes from there.
    SetSlip(bool),
    /// Moves the playhead by ±N beats (moves an active loop with it).
    BeatJump {
        beats: f64,
    },
    /// Beat jump size in beats for [`DeckCommand::BeatJumpStep`]
    /// (1/32 … 512, default 4).
    SetBeatJumpSize(f64),
    /// Beat jump by the configured size, forward or back.
    BeatJumpStep {
        forward: bool,
    },
    SetReverse(bool),
    /// Censor: plays in reverse while held (`true`) and resumes on release
    /// where normal playback would be (slip), whether or not slip is on.
    Censor(bool),
    /// Timed censor: censors for `beats` beats of the deck's tempo, then
    /// returns where normal playback would be (slip).
    CensorFor {
        beats: f64,
    },
    /// SEARCH buttons (FF / REW): while non-zero the playhead runs at this
    /// many times real time (positive forward, negative backward), audibly,
    /// whether or not the deck plays; 0 releases. Keylock is bypassed.
    Search(f64),
    /// Auto cue on load (default on), see [`DeckCommand::Load`]. Kept across
    /// loads.
    SetAutoCue(bool),
    /// Seeks to an absolute position in seconds.
    Seek {
        seconds: f64,
    },
    /// Needle search on the strip: `fraction` 0..=1 of the track length.
    NeedleSearch {
        fraction: f64,
    },
    /// Jumps to `seconds` with a short gain ramp (~15 ms out, ~15 ms in)
    /// so the cut is not a click. While playing, `quantize` waits for the
    /// next beat when the deck has a grid. Paused decks jump at once and
    /// stay paused. An active loop whose range does not contain the target
    /// is left (its points stay, for RELOOP).
    JumpSmooth {
        seconds: f64,
        quantize: bool,
    },
    /// Traktor-style overview jump: moves by a whole number of beats
    /// (`beats`, a multiple of 4 keeps the bar phase) from wherever the
    /// playhead is, keeping the exact fractional position inside the beat.
    /// The target is computed on the audio thread when the ~6 ms fade-out
    /// ends, so there is no UI-to-audio latency drift. Paused decks jump at
    /// once and stay paused. No grid or `beats == 0`: no-op. An active loop
    /// whose range does not contain the target is left (its points stay,
    /// for RELOOP).
    BeatJumpSmooth {
        beats: i32,
    },
    /// Slicer pad mode, see [`SlicerCommand`].
    Slicer(SlicerCommand),
    /// Keyboard pad mode: plays hot cue `slot` (active bank) at `semitones`
    /// key shift. Press sets the key shift (key sync off) and jumps to the
    /// hot cue at once (no quantize wait); while paused it previews until
    /// released, like a hot cue pad. The shift stays after release.
    Keyboard {
        slot: usize,
        semitones: f32,
        pressed: bool,
    },
    /// Level 0..=1 of one part of the track (1 = unchanged, 0 = muted).
    /// Ramped over ~20 ms. Only audible if the loaded track has stems
    /// ([`crate::DeckState::stems_available`]); levels persist across loads.
    SetStemLevel {
        stem: crate::stems::Stem,
        level: f32,
    },
    /// Stem audition ([66]): the stems of the mask (bit =
    /// [`crate::Stem::index`]) play on the headphone cue on their own, at
    /// full level whatever their deck level; the deck's own output and the
    /// master stay as they are. 0 = off. Needs stems; Stem FX on the same
    /// deck takes precedence ([`crate::DeckState::stem_audition`] says what
    /// is live).
    SetStemAudition(u8),
}

/// Channel FX (one knob per channel, −1..=1; 0 = off).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChannelFxKind {
    /// Negative = low-pass, positive = high-pass.
    #[default]
    Filter,
    /// Filtered white noise added to the channel.
    Noise,
    /// Reverb send with high/low-passed tail.
    Space,
    /// Bit/sample-rate reduction.
    Crush,
    /// Tempo-synced echo (3/4 beat), filtered by knob direction; tails ring
    /// out when the knob returns to the centre.
    Echo,
    /// Pitch shift: left lowers, right raises (±12 semitones at the ends).
    Pitch,
    /// Dub echo: 1/2-beat echo with long, saturating, filtered feedback;
    /// tails ring out.
    DubEcho,
    /// Left: beat-synced 1/16 gate (depth = knob); right: band-pass sweep
    /// rising with the knob.
    Sweep,
    /// Auto Channel FX: one knob for a combination — left a low-pass with a
    /// 3/4-beat echo, right a high-pass with a reverb, both growing with
    /// the turn; tails ring out.
    Auto,
}

/// Crossfader assignment of a channel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XfAssign {
    A,
    B,
    #[default]
    Thru,
}

/// Channel fader response curve.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FaderCurve {
    /// Linear in amplitude.
    Linear,
    /// Logarithmic feel (amplitude = x²); default.
    #[default]
    Smooth,
    /// Steep: most of the gain in the first quarter (fast mixing).
    Sharp,
}

/// Crossfader response curve.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CrossfaderCurve {
    /// Constant power (sin/cos), smooth blends.
    #[default]
    ConstantPower,
    /// Linear crossfade (−6 dB in the middle).
    Linear,
    /// Scratch cut: both sides full except within a few % of the ends.
    Cut,
}

#[derive(Clone, Copy, Debug)]
pub enum ChannelCommand {
    /// Trim gain in dB (−inf..+12 dB knob), added to auto-gain.
    SetTrim(f32),
    /// Applies the track's loudness-derived gain.
    SetAutoGain(bool),
    /// EQ band (0 = low, 1 = mid, 2 = high), knob −1..=1, −1 = kill (isolator).
    SetEq {
        band: usize,
        value: f32,
    },
    SetEqMode(crate::dsp::eq::EqMode),
    /// Kill of EQ band `band` (0 = low, 1 = mid, 2 = high): on, the band
    /// sits at the knob's −1 (isolator: silent; classic: −26 dB); off, it
    /// returns to the knob.
    SetEqKill {
        band: usize,
        on: bool,
    },
    SetChannelFx(ChannelFxKind),
    /// Channel FX knob −1..=1, 0 = bypass.
    SetChannelFxAmount(f32),
    /// Channel FX on / off. Off leaves the channel dry and keeps the knob.
    SetChannelFxEnabled(bool),
    /// Channel FX on one part of the deck's track only (needs stems; a Tempo
    /// FX unit on a part of the same deck takes precedence). `None` = the
    /// whole channel.
    SetChannelFxPart(Option<crate::stems::Stem>),
    /// Channel fader 0..=1.
    SetFader(f32),
    SetFaderCurve(FaderCurve),
    SetCrossfaderAssign(XfAssign),
    /// Headphone cue (PFL) on/off.
    SetCue(bool),
    /// Cut-in: while on, the channel reaches the master as if the
    /// crossfader were open on its side (the channel fader still counts).
    SetCutIn(bool),
}

#[derive(Clone, Copy, Debug)]
pub enum MixerCommand {
    /// Crossfader −1 (full A) ..= 1 (full B).
    SetCrossfader(f32),
    SetCrossfaderCurve(CrossfaderCurve),
    /// Master level 0..=1 (1 = 0 dB; the knob maps 0.0 → −inf).
    SetMasterLevel(f32),
    /// Headphone mix 0 = cue only ..= 1 = master only.
    SetHeadphoneMix(f32),
    /// Headphone level 0..=1.
    SetHeadphoneLevel(f32),
    /// Sampler output level 0..=1.
    SetSamplerLevel(f32),
    /// Sampler to the headphone cue bus.
    SetSamplerCue(bool),
    /// Test tone (a quiet 440 Hz sine) on the master bus, before the master
    /// level, and the headphone cue bus.
    SetTestTone(bool),
    /// Booth output level 0..=1 (square law, 1 = 0 dB). The booth output is
    /// the master bus after Tempo FX, before master level and limiter,
    /// soft-clipped; see [`crate::Outputs::booth`].
    SetBoothLevel(f32),
    /// Master cue: adds the master output to the headphone cue bus.
    SetMasterCue(bool),
    /// Split cue: the headphones carry the cue bus in mono on the left and
    /// the master in mono on the right (the headphone mix is set aside).
    SetSplitCue(bool),
    /// Crossfader in use (the default); off, every channel plays as if
    /// assigned THRU, wherever the crossfader stands.
    SetCrossfaderOn(bool),
    /// Tempo Blend: crossfader position glides tempo between A and B decks.
    SetTempoBlend(bool),
    /// External mixer ([67]): the internal mixer is bypassed. The decks
    /// sound only on their own outputs ([`crate::Outputs::decks`], the deck
    /// as it plays, before trim, EQ, fader and crossfader); the master bus
    /// keeps the sampler and the microphone input, the cue bus the sampler
    /// cue and stem auditions.
    SetExternalMixer(bool),
    /// Master limiter + soft clip (default on).
    SetLimiter(bool),
    ResetClipIndicators,
    /// Swaps EQ band `band` (knob and kill) between channels `a` and `b`,
    /// now or on the master clock's next beat or bar. A second request for
    /// the same pair and band while one waits cancels it; another request
    /// replaces it.
    SwapEq {
        a: usize,
        b: usize,
        band: usize,
        at: SwapAt,
    },
}

/// When an EQ swap happens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SwapAt {
    /// At once.
    #[default]
    Now,
    /// On the next beat of the master clock.
    Beat,
    /// On the next downbeat (bar) of the master clock.
    Bar,
}

/// An EQ swap waiting for its beat or bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PendingSwap {
    pub a: usize,
    pub b: usize,
    pub band: usize,
    pub at: SwapAt,
}

/// Tempo FX type. Every effect is synced to the BPM and beat of its unit's
/// clock: the targeted channel's deck (if it plays a track with a grid),
/// else the master clock, or a tapped BPM ([`TempoFxCommand::SetTapBpm`]).
/// `beats` is the effect length, `level` the depth / wet amount and `param`
/// (−1..=1, remembered per kind) is documented per variant. Kinds marked
/// *tail* keep ringing out after being switched off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TempoFxKind {
    /// Echo with feedback, a repeat every `beats`. Tail.
    #[default]
    Echo,
    /// Single repeat after `beats`. Tail.
    Delay,
    /// Echo alternating left/right every `beats`. Tail.
    PingPong,
    /// Reverb; `beats` sets the size; `param` sets the depth, and turning it
    /// up builds a long, loud wash. Tail.
    Reverb,
    /// Flanger, one LFO cycle per `beats`.
    Flanger,
    /// Phaser, one LFO cycle per `beats`.
    Phaser,
    /// Repeats the `beats` captured from switching on; changing `beats`
    /// while on changes the repeat length within the capture.
    Roll,
    /// Like roll, but changing `beats` while on re-captures from the live
    /// signal (playback has continued underneath).
    SlipRoll,
    /// Synced filter sweep, one cycle per `beats`; `param` ≤ 0 low-pass,
    /// > 0 high-pass.
    Filter,
    /// Synced volume gate (open for the first half of each `beats`).
    Trans,
    /// Pitch shift by `param × 12` semitones (default +6).
    Pitch,
    /// Slows the signal to a stop over `beats` beats when switched on.
    VinylBrake,
    /// Echo whose repeats are pitch-shifted by `param × 12` semitones each
    /// (default +3), spiralling up or down. Tail.
    Helix,
    /// Long diffuse echo; changing `beats` glides the delay time (pitch
    /// sweep). Tail.
    Spiral,
    /// Remix effect: a riser over `beats` from switching on — the low end
    /// is cut ever higher while a noise sweep climbs; holds at the top.
    /// `param` > 0 more noise, < 0 less.
    BuildUp,
    /// Remix effect: the opposite move over `beats` — the highs close down
    /// and the level dips, for a breakdown; holds at the bottom.
    Breakdown,
    /// Remix effect: repeats the `beats` captured from switching on,
    /// played backwards.
    ReverseRoll,
    /// Echo whose repeats lose more of their low end each time round;
    /// `param` moves the cut (−1 ≈ 200 Hz … +1 ≈ 1.6 kHz). Tail.
    LowCutEcho,
    /// Delay with four taps across `beats` (¼, ½, ¾ and the whole),
    /// alternating left and right and growing louder. Tail.
    MultiTap,
    /// Flanger with strong feedback and a short, bright sweep, one cycle per
    /// `beats`.
    Jet,
    /// Plays the sound from switching on slower without changing its pitch
    /// (grains); `param` sets the speed (−1 = ¼, 0 = ½, +1 = ¾).
    Stretch,
    /// Shepard sweep: octave-spaced band-passes that seem to rise for ever,
    /// one octave per `beats`.
    ShepardSaw,
    /// Shepard sweep going up for half of `beats` and down for the other.
    ShepardTri,
}

impl TempoFxKind {
    pub const ALL: [TempoFxKind; 23] = [
        TempoFxKind::Echo,
        TempoFxKind::Delay,
        TempoFxKind::PingPong,
        TempoFxKind::Reverb,
        TempoFxKind::Flanger,
        TempoFxKind::Phaser,
        TempoFxKind::Roll,
        TempoFxKind::SlipRoll,
        TempoFxKind::Filter,
        TempoFxKind::Trans,
        TempoFxKind::Pitch,
        TempoFxKind::VinylBrake,
        TempoFxKind::Helix,
        TempoFxKind::Spiral,
        TempoFxKind::BuildUp,
        TempoFxKind::Breakdown,
        TempoFxKind::ReverseRoll,
        TempoFxKind::LowCutEcho,
        TempoFxKind::MultiTap,
        TempoFxKind::Jet,
        TempoFxKind::Stretch,
        TempoFxKind::ShepardSaw,
        TempoFxKind::ShepardTri,
    ];

    /// Index into [`TempoFxKind::ALL`].
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Whether the effect keeps ringing out after being switched off.
    pub const fn has_tail(self) -> bool {
        matches!(
            self,
            TempoFxKind::Echo
                | TempoFxKind::Delay
                | TempoFxKind::PingPong
                | TempoFxKind::Reverb
                | TempoFxKind::Helix
                | TempoFxKind::Spiral
                | TempoFxKind::LowCutEcho
                | TempoFxKind::MultiTap
        )
    }

    /// Default `param` of the kind.
    pub const fn default_param(self) -> f32 {
        match self {
            TempoFxKind::Pitch => 0.5,
            TempoFxKind::Helix => 0.25,
            _ => 0.0,
        }
    }
}

/// Exit FX: ends the sound of an FX unit's target musically while
/// engaged. Engaging switches the unit's Tempo FX off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitFxKind {
    /// Slows to a stop over `beats`.
    VinylBrake,
    /// Spins backwards and stops over `beats`.
    Backspin,
    /// Cuts the input and echoes the last `beats` (at most 1) out.
    EchoOut,
}

/// What rings out after a Tempo FX switches off (kinds with their own
/// tail, such as echo and reverb, ring out anyway).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FxTail {
    #[default]
    Off,
    /// The effect's sound at release repeats every beat and fades.
    Echo,
    /// The effect's sound at release blooms into a reverb and fades.
    Reverb,
}

impl FxTail {
    pub const ALL: [FxTail; 3] = [FxTail::Off, FxTail::Echo, FxTail::Reverb];

    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Where a Tempo FX unit is inserted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FxTarget {
    #[default]
    Master,
    Channel(usize),
    /// The sampler output (before it joins the master).
    Sampler,
    /// Stem FX: one part of channel `n`'s deck (the rest stays dry).
    Part(usize, crate::stems::Stem),
}

#[derive(Clone, Copy, Debug)]
pub enum TempoFxCommand {
    SetKind(TempoFxKind),
    SetTarget(FxTarget),
    SetOn(bool),
    /// Wet/dry (depth) 0..=1, ramped.
    SetLevel(f32),
    /// Beat fraction: 1/32 … 16 beats.
    SetBeats(f32),
    /// Effect parameter −1..=1 of the current kind (see [`TempoFxKind`]).
    SetParam(f32),
    /// Tapped BPM (`Some`, 40..=300) overrides the synced clock; `None`
    /// returns to it.
    SetTapBpm(Option<f32>),
    /// Exit FX on the unit's target while `on`, lasting `beats`.
    /// Engaging switches the Tempo FX off; releasing brings the dry signal
    /// back (click-free).
    Release {
        kind: ExitFxKind,
        beats: f32,
        on: bool,
    },
    /// What rings out after the effect switches off.
    SetTail(FxTail),
    /// A build-up locked to the grid: switches to [`TempoFxKind::BuildUp`]
    /// and on, and rises until the next line of `bars` bars (8, 16 or 32;
    /// with less than a bar to go, the one after), where it switches off
    /// for the drop. `bars` 0 cancels.
    BuildUp { bars: u8 },
}

/// What a Hold FX pad does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldFxEffect {
    Beat(TempoFxKind),
    Release(ExitFxKind),
}

/// A Hold FX preset: one pad of the Hold FX pad mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoldFxPreset {
    pub effect: HoldFxEffect,
    /// Effect length in beats (1/32 … 16).
    pub beats: f32,
    /// Depth 0..=1.
    pub level: f32,
    /// Parameter −1..=1 (see [`TempoFxKind`]).
    pub param: f32,
}

/// Hold FX of a channel: momentary effects while a pad is held.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HoldFxCommand {
    /// Pad pressed: engages the preset on the channel. A Tempo FX preset
    /// replaces an engaged one; a release preset releases an engaged Tempo FX
    /// preset through the exit FX.
    Press(HoldFxPreset),
    /// Pad released: the effect switches off (tails ring out); a exit FX
    /// returns to the dry signal.
    Release,
}

/// Sampler slot playback mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SampleMode {
    /// Plays to the end once.
    #[default]
    OneShot,
    /// Repeats until stopped.
    Loop,
    /// Plays (looping) only while the pad is held: stops on `Release`.
    Gate,
}

/// Sampler commands. `slot` is `0..SAMPLER_TOTAL` (`bank * 16 + pad`);
/// commands with an out-of-range slot are ignored.
#[derive(Debug)]
pub enum SamplerCommand {
    Load {
        slot: usize,
        sample: Arc<SampleData>,
    },
    Unload {
        slot: usize,
    },
    /// Starts (or restarts, crossfading the old voice out) a slot from the
    /// beginning; with sampler quantize at the next quantize boundary of the
    /// master beat clock. While the sequencer records, also stores the
    /// nearest step.
    Trigger {
        slot: usize,
    },
    /// Pad released: stops a slot in `Gate` mode (other modes ignore it).
    Release {
        slot: usize,
    },
    /// Stops a slot (short fade).
    Stop {
        slot: usize,
    },
    StopAll,
    SetMode {
        slot: usize,
        mode: SampleMode,
    },
    /// Slot gain 0..=2 (linear), ramped.
    SetGain {
        slot: usize,
        gain: f32,
    },
    /// Original tempo of the sample (needed for sync).
    SetBpm {
        slot: usize,
        bpm: Option<f64>,
    },
    /// Sync the slot to the master tempo: plays at `master_bpm / bpm` speed
    /// (resampled; pitch follows, like a turntable).
    SetSync {
        slot: usize,
        on: bool,
    },
    /// Trigger quantize in beats of the master clock (e.g. `Some(1.0)`);
    /// `None` = immediate (default).
    SetQuantize(Option<f64>),
    /// Sets/clears step `0..SEQ_STEPS` of a slot's sequencer pattern.
    SeqStep {
        slot: usize,
        step: usize,
        on: bool,
    },
    /// Replaces a slot's pattern (bit `n` = step `n`), e.g. to load a saved
    /// sequence.
    SeqPattern {
        slot: usize,
        mask: u16,
    },
    /// Clears all patterns.
    SeqClear,
    /// Starts/stops the step sequencer. Steps are 16th notes (8ths at half
    /// time) locked to the master beat clock, counted from the sequencer's
    /// origin (beat 0 until [`SamplerCommand::SeqPlayFrom`] sets one: step
    /// = ⌊(beat − origin) × 4⌋ mod 16), triggered sample accurately.
    SeqPlay(bool),
    /// [80] Starts the sequencer with step 1 on beat `beat` of the master
    /// beat clock (CREATE's PLAY: the next bar while a deck plays), or on
    /// the next block when `None`; no step sounds before it. The beat
    /// stays the origin the steps count from.
    SeqPlayFrom(Option<f64>),
    /// [80] Swing, `0..=SEQ_SWING_MAX`: every off-beat step (the second
    /// 16th of each eighth) sounds this share of a step late.
    SeqSwing(f32),
    /// [80] Half time: a step lasts an eighth note, so the 16 steps run
    /// over two bars at half the master tempo.
    SeqHalfTime(bool),
    /// Pattern recording: while on and playing, `Trigger` also stores the
    /// nearest step for the slot.
    SeqRecord(bool),
    /// Plays `sample` once on a voice of its own, outside the slots (CREATE's
    /// HEAR, roadmap [71]): to the cue only when `cue`, else to the master.
    /// Not affected by the sampler level, quantize or `StopAll`.
    Audition {
        sample: Arc<SampleData>,
        cue: bool,
    },
    /// Plays `sample` once on the audition voice from beat `beat` of the
    /// master beat clock (the free-running clock while no master plays) to
    /// beat `until`, sample accurately (CREATE's arrange strip, roadmap
    /// [74]). A note already sounding fades out as it starts; it replaces a
    /// note still waiting. A beat already past starts it at once.
    AuditionAt {
        sample: Arc<SampleData>,
        cue: bool,
        beat: f64,
        until: f64,
    },
    /// Stops the audition (short fade) and drops a waiting note.
    StopAudition,
}

/// Commands for one Pattern Player. `sample` is `0..PATTERN_SAMPLES`;
/// `groove` is `0..PATTERN_GROOVES`. Out-of-range indices are ignored.
#[derive(Debug)]
pub enum PatternCommand {
    /// Loads a kit sound on `sample`.
    Load {
        sample: usize,
        data: Arc<SampleData>,
    },
    Unload {
        sample: usize,
    },
    /// Kit index 0.. (CREATE: TIGHT / WARM / DUSTY).
    SetKit(u8),
    /// Sample the pads and the pitch / decay knobs edit.
    SelectSample(u8),
    /// Groove the player plays. While playing, the change waits for the
    /// next bar of the master clock.
    SetGroove(u8),
    /// Writes a whole-kit groove into the bank. If it is the live groove
    /// and no change is pending, the sounding steps follow at once.
    StoreGroove {
        groove: usize,
        steps: [u16; crate::config::PATTERN_SAMPLES],
        swing: f32,
        half_time: bool,
    },
    /// Replaces the live steps of `sample` and of the current groove.
    SetSteps {
        sample: usize,
        mask: u16,
    },
    /// Toggles step `0..SEQ_STEPS` of the selected sample.
    ToggleStep {
        step: usize,
    },
    /// Clears the selected sample's steps.
    ClearSample,
    /// Playback pitch of the selected sample, semitones −12..=12.
    SetPitch(f32),
    /// Decay of the selected sample, 0..=100 (kept in state; the sound is
    /// re-rendered off the audio thread).
    SetDecay(u8),
    /// Player volume 0..=1.5, ramped.
    SetVolume(f32),
    /// Pad page: 0 = steps 1–8, 1 = steps 9–16.
    SetPage(u8),
    TogglePage,
    /// Starts on the next beat of the master clock, or stops.
    Play(bool),
    /// Starts with step 1 on `beat`, or on the next beat when `None`.
    PlayFrom(Option<f64>),
    SetSwing(f32),
    SetHalfTime(bool),
}
