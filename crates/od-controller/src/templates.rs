//! Translation of mapping-file action names (`"deck.play_pause"`) and their
//! arguments into functions producing [`ControlAction`]s from input values.

use crate::action::*;
use crate::mapping::MappingError;
use std::fmt;
use toml::{Table, Value};

/// Interpreted value of an input after decoding the MIDI message.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputValue {
    Button {
        pressed: bool,
        velocity: u8,
    },
    /// Normalised absolute position 0..=1.
    Absolute(f32),
    /// Signed relative movement in hardware ticks.
    Relative(i32),
}

impl InputValue {
    fn pressed(self) -> bool {
        match self {
            InputValue::Button { pressed, .. } => pressed,
            InputValue::Absolute(v) => v > 0.5,
            InputValue::Relative(d) => d != 0,
        }
    }
    fn unit(self) -> f32 {
        match self {
            InputValue::Absolute(v) => v,
            InputValue::Button { pressed, .. } => {
                if pressed {
                    1.0
                } else {
                    0.0
                }
            }
            InputValue::Relative(_) => 0.0,
        }
    }
    fn ticks(self) -> i32 {
        match self {
            InputValue::Relative(d) => d,
            _ => 0,
        }
    }
    fn velocity(self) -> u8 {
        match self {
            InputValue::Button { velocity, .. } => velocity,
            _ => 0,
        }
    }
}

/// The value type an action naturally consumes; used as the default input mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Natural {
    Button,
    Absolute,
    Relative,
}

type Producer = Box<dyn Fn(Option<u8>, InputValue) -> Option<ControlAction> + Send + Sync>;

pub struct ActionTemplate {
    pub name: String,
    pub natural: Natural,
    /// The action needs a deck / channel / unit binding.
    pub needs_deck: bool,
    /// For `deck.shift`: the input updates the shift modifier.
    pub is_shift: bool,
    produce: Producer,
}

impl fmt::Debug for ActionTemplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActionTemplate")
            .field("name", &self.name)
            .finish()
    }
}

impl ActionTemplate {
    pub fn produce(&self, deck: Option<u8>, v: InputValue) -> Option<ControlAction> {
        if self.needs_deck && deck.is_none() {
            return None;
        }
        (self.produce)(deck, v)
    }
}

struct Args<'a> {
    name: &'a str,
    t: &'a Table,
}

impl Args<'_> {
    fn err(&self, msg: impl Into<String>) -> MappingError {
        MappingError::Action {
            action: self.name.to_string(),
            msg: msg.into(),
        }
    }
    fn f32(&self, key: &str) -> Result<f32, MappingError> {
        match self.t.get(key) {
            Some(Value::Float(f)) => Ok(*f as f32),
            Some(Value::Integer(i)) => Ok(*i as f32),
            Some(_) => Err(self.err(format!("argument `{key}` must be a number"))),
            None => Err(self.err(format!("missing argument `{key}`"))),
        }
    }
    fn u8(&self, key: &str) -> Result<u8, MappingError> {
        match self.t.get(key) {
            Some(Value::Integer(i)) if (0..=255).contains(i) => Ok(*i as u8),
            Some(_) => Err(self.err(format!("argument `{key}` must be an integer 0..255"))),
            None => Err(self.err(format!("missing argument `{key}`"))),
        }
    }
    fn u8_or(&self, key: &str, d: u8) -> Result<u8, MappingError> {
        if self.t.contains_key(key) {
            self.u8(key)
        } else {
            Ok(d)
        }
    }
    fn str(&self, key: &str) -> Result<String, MappingError> {
        match self.t.get(key) {
            Some(Value::String(s)) => Ok(s.clone()),
            Some(_) => Err(self.err(format!("argument `{key}` must be a string"))),
            None => Err(self.err(format!("missing argument `{key}`"))),
        }
    }
    fn bool_or(&self, key: &str, d: bool) -> Result<bool, MappingError> {
        match self.t.get(key) {
            Some(Value::Boolean(b)) => Ok(*b),
            Some(_) => Err(self.err(format!("argument `{key}` must be a boolean"))),
            None => Ok(d),
        }
    }
}

/// All action names understood in mapping files.
pub const ACTION_NAMES: &[&str] = &[
    "ignore",
    "deck.play_pause",
    "deck.cue",
    "deck.jump_to_start",
    "deck.sync",
    "deck.sync_off",
    "deck.master",
    "deck.keylock",
    "deck.key_sync",
    "deck.key_reset",
    "deck.tempo",
    "deck.tempo_range",
    "deck.tempo_reset",
    "deck.tap_bpm",
    "deck.edit_in_prepare",
    "deck.quantize",
    "deck.jog_touch",
    "deck.jog_turn",
    "deck.hot_cue",
    "deck.hot_cue_delete",
    "deck.memory_cue_set",
    "deck.memory_cue_delete",
    "deck.memory_cue_prev",
    "deck.memory_cue_next",
    "deck.loop_in",
    "deck.loop_out",
    "deck.auto_loop",
    "deck.auto_loop_or_exit",
    "deck.loop_roll",
    "deck.loop_halve",
    "deck.loop_double",
    "deck.loop_size",
    "deck.loop_toggle",
    "deck.loop_in_or_halve",
    "deck.loop_out_or_double",
    "deck.loop_call",
    "deck.reloop_exit",
    "deck.loop_capture",
    "deck.phrase_start",
    "deck.bpm_half",
    "deck.bpm_double",
    "deck.beat_jump",
    "deck.beat_jump_step",
    "deck.beat_jump_size",
    "deck.search",
    "deck.slip",
    "deck.vinyl",
    "deck.jog_mode",
    "deck.shift",
    "deck.pad_mode",
    "deck.pad",
    "deck.pad_alt",
    "deck.load",
    "deck.censor",
    "deck.reverse",
    "deck.cut_in",
    "deck.phrase_jump",
    "deck.drop_mark",
    "deck.needle_search",
    "deck.select",
    "deck.stem_level",
    "deck.stem_mute",
    "deck.stem_solo",
    "deck.stem_keep",
    "deck.stem_cue",
    "mixer.trim",
    "mixer.eq_high",
    "mixer.eq_mid",
    "mixer.eq_low",
    "mixer.eq_kill",
    "mixer.channel_fx",
    "mixer.channel_fx_toggle",
    "mixer.fader",
    "mixer.cue",
    "mixer.parts",
    "mixer.crossfader_assign",
    "crossfader",
    "master_level",
    "booth_level",
    "headphone_mix",
    "headphone_level",
    "master_cue",
    "split_cue",
    "crossfader_toggle",
    "tempo_blend",
    "crossfader_curve",
    "eq_swap",
    "tempo_fx.toggle",
    "tempo_fx.release",
    "tempo_fx.level",
    "tempo_fx.param",
    "tempo_fx.beat_down",
    "tempo_fx.beat_up",
    "tempo_fx.auto_beat",
    "tempo_fx.tap",
    "tempo_fx.select_next",
    "tempo_fx.select_prev",
    "tempo_fx.select",
    "tempo_fx.assign",
    "tempo_fx.assign_toggle",
    "tempo_fx.build_up",
    "fx_panic",
    "channel_fx.select",
    "channel_fx.next",
    "channel_fx.toggle",
    "channel_fx.part",
    "channel_fx.filter_toggle",
    "channel_fx.slot",
    "browse.rotate",
    "browse.press",
    "browse.back",
    "browse.view_toggle",
    "browse.preview",
    "browse.similar",
    "sampler.pad",
    "sampler.stop",
    "sampler.bank_next",
    "sampler.bank_prev",
    "sampler.volume",
    "sampler.cue",
    "recording.toggle",
    "mic.toggle",
    "lighting.look",
    "lighting.strobe",
    "lighting.flash",
    "lighting.fog",
    "lighting.blackout",
    "lighting.master",
    "lighting.cue_go",
    "lighting.cue_back",
    "lighting.mode",
    "lighting.pad",
    "lighting.page",
    "lighting.page_next",
    "lighting.page_prev",
    "lighting.group_master",
    "lighting.release",
    "lighting.hold",
    "lighting.tap",
    "pattern_player.cycle",
    "pattern_player.button",
    "pattern_player.pitch",
    "pattern_player.decay",
];

/// Actions whose number argument MIDI learn fills in from its "Number"
/// choice (1-based there), with the argument name and whether the
/// mapping file counts it from 0.
pub const NUMBERED_ACTIONS: [(&str, &str, bool); 4] = [
    ("lighting.look", "look", true),
    ("lighting.pad", "pad", false),
    ("lighting.page", "page", false),
    ("lighting.group_master", "group", false),
];

fn on_press(f: impl Fn(Option<u8>) -> ControlAction + Send + Sync + 'static) -> Producer {
    Box::new(move |d, v| v.pressed().then(|| f(d)))
}

fn deck_press(a: DeckAction) -> Producer {
    on_press(move |d| ControlAction::Deck {
        deck: d.unwrap_or(0),
        action: a.clone(),
    })
}

fn deck_with(f: impl Fn(InputValue) -> Option<DeckAction> + Send + Sync + 'static) -> Producer {
    Box::new(move |d, v| {
        f(v).map(|action| ControlAction::Deck {
            deck: d.unwrap_or(0),
            action,
        })
    })
}

fn mixer_abs(f: fn(f32) -> MixerAction) -> Producer {
    Box::new(move |d, v| {
        Some(ControlAction::Mixer {
            channel: d.unwrap_or(0),
            action: f(v.unit()),
        })
    })
}

fn stem_arg(a: &Args) -> Result<StemPart, MappingError> {
    let s = a.str("stem")?;
    StemPart::parse(&s)
        .ok_or_else(|| a.err(format!("unknown stem `{s}` (vocals, drums, bass, inst)")))
}

fn band_arg(a: &Args) -> Result<EqBand, MappingError> {
    let s = a.str("band")?;
    EqBand::parse(&s).ok_or_else(|| a.err(format!("unknown EQ band `{s}` (low, mid, high)")))
}

fn bipolar(u: f32) -> f32 {
    (u * 2.0 - 1.0).clamp(-1.0, 1.0)
}

/// Parses an action name with its arguments.
pub fn parse_action(name: &str, args: &Table) -> Result<ActionTemplate, MappingError> {
    use Natural::*;
    let a = Args { name, t: args };
    let deck_scoped = name.starts_with("deck.") || name.starts_with("mixer.");
    let mut needs_deck = deck_scoped;
    let mut is_shift = false;
    let (natural, produce): (Natural, Producer) = match name {
        "ignore" => (Button, Box::new(|_, _| Some(ControlAction::Ignored))),
        "deck.play_pause" => (Button, deck_press(DeckAction::PlayPause)),
        "deck.cue" => (
            Button,
            deck_with(|v| {
                Some(if v.pressed() {
                    DeckAction::CuePress
                } else {
                    DeckAction::CueRelease
                })
            }),
        ),
        "deck.jump_to_start" => (Button, deck_press(DeckAction::JumpToStart)),
        "deck.sync" => (Button, deck_press(DeckAction::Sync)),
        "deck.sync_off" => (Button, deck_press(DeckAction::SyncOff)),
        "deck.master" => (Button, deck_press(DeckAction::SetMaster)),
        "deck.keylock" => (Button, deck_press(DeckAction::KeyLock)),
        "deck.key_sync" => (Button, deck_press(DeckAction::KeySync)),
        "deck.key_reset" => (Button, deck_press(DeckAction::KeyReset)),
        "deck.tempo" => (
            Absolute,
            deck_with(|v| Some(DeckAction::Tempo(bipolar(v.unit())))),
        ),
        "deck.tempo_range" => (Button, deck_press(DeckAction::TempoRange)),
        "deck.tempo_reset" => (Button, deck_press(DeckAction::TempoReset)),
        "deck.tap_bpm" => (Button, deck_press(DeckAction::TapBpm)),
        "deck.edit_in_prepare" => (Button, deck_press(DeckAction::EditInPrepare)),
        "deck.quantize" => (Button, deck_press(DeckAction::Quantize)),
        "deck.jog_touch" => (
            Button,
            deck_with(|v| Some(DeckAction::JogTouch(v.pressed()))),
        ),
        "deck.jog_turn" => {
            let mode = match a.str("mode")?.as_str() {
                "scratch" => JogMode::Scratch,
                "bend" => JogMode::Bend,
                "search" => JogMode::Search,
                other => return Err(a.err(format!("unknown jog mode `{other}`"))),
            };
            (
                Relative,
                deck_with(move |v| {
                    let ticks = v.ticks();
                    (ticks != 0).then_some(DeckAction::JogTurn { ticks, mode })
                }),
            )
        }
        "deck.hot_cue" => {
            let slot = a.u8("slot")?;
            (
                Button,
                deck_with(move |v| {
                    Some(DeckAction::HotCue {
                        slot,
                        pressed: v.pressed(),
                    })
                }),
            )
        }
        "deck.hot_cue_delete" => {
            let slot = a.u8("slot")?;
            (Button, deck_press(DeckAction::HotCueDelete { slot }))
        }
        "deck.memory_cue_set" => (Button, deck_press(DeckAction::MemoryCueSet)),
        "deck.memory_cue_delete" => (Button, deck_press(DeckAction::MemoryCueDelete)),
        "deck.memory_cue_prev" => (Button, deck_press(DeckAction::MemoryCuePrev)),
        "deck.memory_cue_next" => (Button, deck_press(DeckAction::MemoryCueNext)),
        "deck.loop_in" => (Button, deck_press(DeckAction::LoopIn)),
        "deck.loop_out" => (Button, deck_press(DeckAction::LoopOut)),
        "deck.auto_loop" => {
            let beats = a.f32("beats")?;
            (Button, deck_press(DeckAction::AutoLoop { beats }))
        }
        "deck.auto_loop_or_exit" => {
            let beats = a.f32("beats")?;
            (Button, deck_press(DeckAction::AutoLoopOrExit { beats }))
        }
        "deck.loop_roll" => {
            let beats = a.f32("beats")?;
            (
                Button,
                deck_with(move |v| {
                    Some(DeckAction::LoopRoll {
                        beats,
                        pressed: v.pressed(),
                    })
                }),
            )
        }
        "deck.loop_halve" => (Button, deck_press(DeckAction::LoopHalve)),
        "deck.loop_double" => (Button, deck_press(DeckAction::LoopDouble)),
        "deck.loop_size" => (
            Relative,
            deck_with(|v| {
                let steps = v.ticks();
                (steps != 0).then_some(DeckAction::LoopSize { steps })
            }),
        ),
        "deck.loop_toggle" => (Button, deck_press(DeckAction::LoopToggle)),
        "deck.loop_in_or_halve" => (Button, deck_press(DeckAction::LoopInOrHalve)),
        "deck.loop_out_or_double" => (Button, deck_press(DeckAction::LoopOutOrDouble)),
        "deck.loop_call" => {
            let forward = a.bool_or("forward", true)?;
            (Button, deck_press(DeckAction::LoopCall { forward }))
        }
        "deck.reloop_exit" => (Button, deck_press(DeckAction::ReloopExit)),
        "deck.loop_capture" => (Button, deck_press(DeckAction::LoopCapture)),
        "deck.phrase_start" => (Button, deck_press(DeckAction::PhraseStart)),
        "deck.bpm_half" => (Button, deck_press(DeckAction::BpmScale(0.5))),
        "deck.bpm_double" => (Button, deck_press(DeckAction::BpmScale(2.0))),
        "deck.beat_jump" => {
            let beats = a.f32("beats")?;
            (Button, deck_press(DeckAction::BeatJump { beats }))
        }
        "deck.beat_jump_step" => (
            Relative,
            deck_with(|v| {
                let steps = v.ticks();
                (steps != 0).then_some(DeckAction::BeatJumpSteps { steps })
            }),
        ),
        "deck.beat_jump_size" => (
            Relative,
            deck_with(|v| {
                let steps = v.ticks();
                (steps != 0).then_some(DeckAction::BeatJumpSize { steps })
            }),
        ),
        "deck.search" => {
            let forward = a.bool_or("forward", true)?;
            (
                Button,
                deck_with(move |v| {
                    Some(DeckAction::Search {
                        forward,
                        pressed: v.pressed(),
                    })
                }),
            )
        }
        "deck.slip" => (Button, deck_press(DeckAction::Slip)),
        "deck.vinyl" => (Button, deck_press(DeckAction::VinylMode)),
        "deck.jog_mode" => {
            let vinyl = match a.str("mode")?.as_str() {
                "vinyl" => true,
                "cd" => false,
                m => return Err(a.err(format!("jog mode `{m}`: vinyl or cd"))),
            };
            (Button, deck_press(DeckAction::SetVinylMode(vinyl)))
        }
        "deck.shift" => {
            is_shift = true;
            (Button, deck_with(|v| Some(DeckAction::Shift(v.pressed()))))
        }
        "deck.pad_mode" => {
            let m = a.str("mode")?;
            let mode =
                PadMode::parse(&m).ok_or_else(|| a.err(format!("unknown pad mode `{m}`")))?;
            (Button, deck_press(DeckAction::PadMode(mode)))
        }
        "deck.pad" => {
            let index = a.u8("index")?;
            (
                Button,
                deck_with(move |v| {
                    Some(DeckAction::Pad {
                        index,
                        pressed: v.pressed(),
                        velocity: v.velocity(),
                    })
                }),
            )
        }
        "deck.pad_alt" => {
            let index = a.u8("index")?;
            (Button, deck_press(DeckAction::PadAlt { index }))
        }
        "deck.load" => (Button, deck_press(DeckAction::Load)),
        "deck.censor" => (Button, deck_with(|v| Some(DeckAction::Censor(v.pressed())))),
        "deck.reverse" => (Button, deck_press(DeckAction::Reverse)),
        "deck.cut_in" => (Button, deck_with(|v| Some(DeckAction::CutIn(v.pressed())))),
        "deck.phrase_jump" => {
            let forward = a.bool_or("forward", true)?;
            (Button, deck_press(DeckAction::PhraseJump { forward }))
        }
        "deck.drop_mark" => (Button, deck_press(DeckAction::DropMark)),
        "deck.needle_search" => (
            Absolute,
            deck_with(|v| Some(DeckAction::NeedleSearch(v.unit()))),
        ),
        "deck.select" => {
            // With `deck = n` the input selects that deck (software layers);
            // otherwise it reports the deck it is bound to (hardware layers).
            if args.contains_key("deck") {
                let target = a.u8("deck")?;
                needs_deck = false;
                (
                    Button,
                    on_press(move |_| ControlAction::Deck {
                        deck: target,
                        action: DeckAction::DeckSelect,
                    }),
                )
            } else {
                (Button, deck_press(DeckAction::DeckSelect))
            }
        }

        // Part isolator knob: centre and above = full level, fully left = muted.
        "deck.stem_level" => {
            let stem = stem_arg(&a)?;
            (
                Absolute,
                deck_with(move |v| {
                    Some(DeckAction::StemLevel {
                        stem,
                        level: (v.unit() * 2.0).min(1.0),
                    })
                }),
            )
        }
        "deck.stem_mute" => {
            let stem = stem_arg(&a)?;
            (Button, deck_press(DeckAction::StemMuteToggle { stem }))
        }
        // Solo while held; the other parts return on release.
        "deck.stem_solo" => {
            let stem = stem_arg(&a)?;
            (Button, deck_with(move |v| Some(DeckAction::StemSolo { stem, on: v.pressed() })))
        }
        "deck.stem_keep" => {
            let stem = stem_arg(&a)?;
            (Button, deck_press(DeckAction::StemKeepOnly { stem }))
        }
        "deck.stem_cue" => {
            let stem = stem_arg(&a)?;
            (Button, deck_press(DeckAction::StemCue { stem }))
        }

        "mixer.trim" => (Absolute, mixer_abs(MixerAction::Trim)),
        "mixer.eq_high" => (Absolute, mixer_abs(MixerAction::EqHigh)),
        "mixer.eq_mid" => (Absolute, mixer_abs(MixerAction::EqMid)),
        "mixer.eq_low" => (Absolute, mixer_abs(MixerAction::EqLow)),
        "mixer.eq_kill" => {
            let band = band_arg(&a)?;
            (
                Button,
                on_press(move |d| ControlAction::Mixer {
                    channel: d.unwrap_or(0),
                    action: MixerAction::EqKill(band),
                }),
            )
        }
        "mixer.channel_fx" => (Absolute, mixer_abs(|u| MixerAction::ChannelFx(bipolar(u)))),
        "mixer.channel_fx_toggle" => (
            Button,
            on_press(|d| ControlAction::Mixer {
                channel: d.unwrap_or(0),
                action: MixerAction::ChannelFxToggle,
            }),
        ),
        "mixer.fader" => (Absolute, mixer_abs(MixerAction::Fader)),
        "mixer.cue" => (
            Button,
            on_press(|d| ControlAction::Mixer {
                channel: d.unwrap_or(0),
                action: MixerAction::CueToggle,
            }),
        ),
        "mixer.parts" => (
            Button,
            on_press(|d| ControlAction::Mixer {
                channel: d.unwrap_or(0),
                action: MixerAction::PartsToggle,
            }),
        ),
        "mixer.crossfader_assign" => {
            let side = match a.str("side")?.as_str() {
                "a" => CrossfaderSide::A,
                "thru" => CrossfaderSide::Thru,
                "b" => CrossfaderSide::B,
                o => return Err(a.err(format!("unknown crossfader side `{o}`"))),
            };
            (
                Button,
                on_press(move |d| ControlAction::Mixer {
                    channel: d.unwrap_or(0),
                    action: MixerAction::CrossfaderAssign(side),
                }),
            )
        }
        "crossfader" => (
            Absolute,
            Box::new(|_, v| Some(ControlAction::Crossfader(v.unit()))),
        ),
        "master_level" => (
            Absolute,
            Box::new(|_, v| Some(ControlAction::MasterLevel(v.unit()))),
        ),
        "booth_level" => (
            Absolute,
            Box::new(|_, v| Some(ControlAction::BoothLevel(v.unit()))),
        ),
        "headphone_mix" => (
            Absolute,
            Box::new(|_, v| Some(ControlAction::HeadphoneMix(v.unit()))),
        ),
        "headphone_level" => (
            Absolute,
            Box::new(|_, v| Some(ControlAction::HeadphoneLevel(v.unit()))),
        ),
        "master_cue" => (Button, on_press(|_| ControlAction::MasterCue)),
        "split_cue" => (Button, on_press(|_| ControlAction::SplitCue)),
        "crossfader_toggle" => (Button, on_press(|_| ControlAction::CrossfaderToggle)),
        "tempo_blend" => (Button, on_press(|_| ControlAction::TempoBlendToggle)),
        "crossfader_curve" => {
            let curve = match a.t.get("curve") {
                None => None,
                Some(Value::String(c))
                    if ["constant_power", "linear", "cut"].contains(&c.as_str()) =>
                {
                    Some(c.clone())
                }
                Some(_) => {
                    return Err(a.err("argument `curve` must be constant_power, linear or cut"));
                }
            };
            (
                Button,
                on_press(move |_| ControlAction::CrossfaderCurve(curve.clone())),
            )
        }
        "fx_panic" => (Button, on_press(|_| ControlAction::FxPanic)),
        "eq_swap" => {
            let band = band_arg(&a)?;
            (Button, on_press(move |_| ControlAction::EqSwap(band)))
        }

        n if n.starts_with("tempo_fx.") => {
            let unit = a.u8_or("unit", 1)?;
            let fx = move |action: TempoFxAction| ControlAction::TempoFx { unit, action };
            match n {
                "tempo_fx.toggle" => (Button, on_press(move |_| fx(TempoFxAction::Toggle))),
                "tempo_fx.release" => {
                    let kind = if a.t.contains_key("kind") {
                        match a.str("kind")?.as_str() {
                            "echo_out" => ReleaseFxKind::EchoOut,
                            "brake" => ReleaseFxKind::Brake,
                            "backspin" => ReleaseFxKind::Backspin,
                            other => {
                                return Err(a.err(format!(
                                    "argument kind must be echo_out, brake or backspin, not {other}"
                                )));
                            }
                        }
                    } else {
                        ReleaseFxKind::EchoOut
                    };
                    (
                        Button,
                        Box::new(move |_, v: InputValue| {
                            Some(fx(TempoFxAction::Release {
                                kind,
                                on: v.pressed(),
                            }))
                        }) as Producer,
                    )
                }
                "tempo_fx.level" => (
                    Absolute,
                    Box::new(move |_, v: InputValue| Some(fx(TempoFxAction::Level(v.unit()))))
                        as Producer,
                ),
                "tempo_fx.param" => (
                    Absolute,
                    Box::new(move |_, v: InputValue| {
                        Some(fx(TempoFxAction::Param(bipolar(v.unit()))))
                    }) as Producer,
                ),
                "tempo_fx.beat_down" => (Button, on_press(move |_| fx(TempoFxAction::BeatDown))),
                "tempo_fx.beat_up" => (Button, on_press(move |_| fx(TempoFxAction::BeatUp))),
                "tempo_fx.auto_beat" => (Button, on_press(move |_| fx(TempoFxAction::AutoBeat))),
                "tempo_fx.tap" => (Button, on_press(move |_| fx(TempoFxAction::Tap))),
                "tempo_fx.select_next" => (Button, on_press(move |_| fx(TempoFxAction::SelectNext))),
                "tempo_fx.select_prev" => (Button, on_press(move |_| fx(TempoFxAction::SelectPrev))),
                "tempo_fx.select" => {
                    let e = a.str("effect")?;
                    (
                        Button,
                        on_press(move |_| fx(TempoFxAction::Select(e.clone()))),
                    )
                }
                "tempo_fx.assign" => {
                    let ch = a.u8("channel")?;
                    (Button, on_press(move |_| fx(TempoFxAction::Assign(ch))))
                }
                "tempo_fx.assign_toggle" => {
                    let ch = a.u8("channel")?;
                    if ch == 0 {
                        return Err(a.err("channel is 1-based"));
                    }
                    (Button, on_press(move |_| fx(TempoFxAction::AssignToggle(ch))))
                }
                "tempo_fx.build_up" => {
                    let bars = a.u8_or("bars", 16)?;
                    if ![8, 16, 32].contains(&bars) {
                        return Err(a.err(format!("bars must be 8, 16 or 32, not {bars}")));
                    }
                    (Button, on_press(move |_| fx(TempoFxAction::BuildUp(bars))))
                }
                _ => return Err(MappingError::UnknownAction(name.to_string())),
            }
        }
        "channel_fx.select" => {
            let e = a.str("effect")?;
            (
                Button,
                on_press(move |_| ControlAction::ChannelFx(ChannelFxAction::Select(e.clone()))),
            )
        }
        "channel_fx.next" => (
            Button,
            on_press(|_| ControlAction::ChannelFx(ChannelFxAction::Next)),
        ),
        "channel_fx.toggle" => (
            Button,
            on_press(|_| ControlAction::ChannelFx(ChannelFxAction::Toggle)),
        ),
        "channel_fx.part" => {
            let stem = stem_arg(&a)?;
            (
                Button,
                on_press(move |_| ControlAction::ChannelFx(ChannelFxAction::Part(stem))),
            )
        }
        "channel_fx.filter_toggle" => (
            Button,
            on_press(|_| ControlAction::ChannelFx(ChannelFxAction::FilterToggle)),
        ),
        "channel_fx.slot" => {
            let slot = a.u8("slot")?;
            if !(1..=4).contains(&slot) {
                return Err(a.err(format!("slot must be 1 to 4, not {slot}")));
            }
            (
                Button,
                on_press(move |_| ControlAction::ChannelFx(ChannelFxAction::Slot(slot))),
            )
        }

        "browse.rotate" => {
            let shifted = a.bool_or("shifted", false)?;
            (
                Relative,
                Box::new(move |_, v| {
                    let delta = v.ticks();
                    (delta != 0).then_some(ControlAction::Browse(BrowseAction::Rotate {
                        delta,
                        shifted,
                    }))
                }),
            )
        }
        "browse.press" => {
            let shifted = a.bool_or("shifted", false)?;
            (
                Button,
                on_press(move |_| ControlAction::Browse(BrowseAction::Press { shifted })),
            )
        }
        "browse.back" => (
            Button,
            on_press(|_| ControlAction::Browse(BrowseAction::Back)),
        ),
        "browse.view_toggle" => (
            Button,
            on_press(|_| ControlAction::Browse(BrowseAction::ViewToggle)),
        ),
        "browse.preview" => (
            Button,
            on_press(|_| ControlAction::Browse(BrowseAction::Preview)),
        ),
        "browse.similar" => (
            Button,
            on_press(|_| ControlAction::Browse(BrowseAction::Similar)),
        ),

        "sampler.pad" => {
            let slot = a.u8("slot")?;
            (
                Button,
                Box::new(move |_, v| {
                    Some(ControlAction::Sampler(SamplerAction::Pad {
                        slot,
                        pressed: v.pressed(),
                        velocity: v.velocity(),
                    }))
                }),
            )
        }
        "sampler.stop" => {
            let slot = a.u8("slot")?;
            (
                Button,
                on_press(move |_| ControlAction::Sampler(SamplerAction::Stop { slot })),
            )
        }
        "sampler.bank_next" => (
            Button,
            on_press(|_| ControlAction::Sampler(SamplerAction::BankNext)),
        ),
        "sampler.bank_prev" => (
            Button,
            on_press(|_| ControlAction::Sampler(SamplerAction::BankPrev)),
        ),
        "sampler.volume" => (
            Absolute,
            Box::new(|_, v| Some(ControlAction::Sampler(SamplerAction::Volume(v.unit())))),
        ),
        "sampler.cue" => (
            Button,
            on_press(|_| ControlAction::Sampler(SamplerAction::CueToggle)),
        ),
        "recording.toggle" => (Button, on_press(|_| ControlAction::RecordingToggle)),
        "mic.toggle" => (Button, on_press(|_| ControlAction::MicToggle)),
        "lighting.look" => {
            let look = a.u8("look")?.min(5);
            (
                Button,
                on_press(move |_| ControlAction::Lighting(LightingAction::Look(look))),
            )
        }
        "lighting.strobe" => (
            Button,
            Box::new(|_, v| Some(ControlAction::Lighting(LightingAction::Strobe(v.pressed())))),
        ),
        "lighting.flash" => (
            Button,
            Box::new(|_, v| Some(ControlAction::Lighting(LightingAction::Flash(v.pressed())))),
        ),
        "lighting.fog" => (
            Button,
            Box::new(|_, v| Some(ControlAction::Lighting(LightingAction::Fog(v.pressed())))),
        ),
        "lighting.blackout" => (
            Button,
            on_press(|_| ControlAction::Lighting(LightingAction::BlackoutToggle)),
        ),
        "lighting.master" => (
            Absolute,
            Box::new(|_, v| Some(ControlAction::Lighting(LightingAction::Master(v.unit())))),
        ),
        "lighting.cue_go" => (
            Button,
            on_press(|_| ControlAction::Lighting(LightingAction::CueGo)),
        ),
        "lighting.cue_back" => (
            Button,
            on_press(|_| ControlAction::Lighting(LightingAction::CueBack)),
        ),
        "lighting.mode" => {
            let m = a.str("mode")?;
            if !["auto", "easy", "pro"].contains(&m.as_str()) {
                return Err(a.err(format!("unknown lighting mode `{m}` (auto, easy, pro)")));
            }
            (
                Button,
                on_press(move |_| ControlAction::Lighting(LightingAction::Mode(m.clone()))),
            )
        }
        "lighting.pad" => {
            let pad = a.u8("pad")?;
            if !(1..=8).contains(&pad) {
                return Err(a.err(format!("pad must be 1 to 8, not {pad}")));
            }
            (
                Button,
                Box::new(move |_, v| {
                    Some(ControlAction::Lighting(LightingAction::Pad {
                        pad: pad - 1,
                        pressed: v.pressed(),
                    }))
                }),
            )
        }
        "lighting.page" => {
            let page = a.u8("page")?;
            if !(1..=4).contains(&page) {
                return Err(a.err(format!("page must be 1 to 4, not {page}")));
            }
            (
                Button,
                on_press(move |_| ControlAction::Lighting(LightingAction::Page(page - 1))),
            )
        }
        "lighting.page_next" => (
            Button,
            on_press(|_| ControlAction::Lighting(LightingAction::PageNext)),
        ),
        "lighting.page_prev" => (
            Button,
            on_press(|_| ControlAction::Lighting(LightingAction::PagePrev)),
        ),
        "lighting.group_master" => {
            let group = a.u8("group")?;
            if group == 0 {
                return Err(a.err("group counts from 1"));
            }
            (
                Absolute,
                Box::new(move |_, v| {
                    Some(ControlAction::Lighting(LightingAction::GroupMaster {
                        group: group - 1,
                        level: v.unit(),
                    }))
                }),
            )
        }
        "lighting.release" => (
            Button,
            on_press(|_| ControlAction::Lighting(LightingAction::Release)),
        ),
        "lighting.hold" => (
            Button,
            on_press(|_| ControlAction::Lighting(LightingAction::Hold)),
        ),
        "lighting.tap" => (
            Button,
            on_press(|_| ControlAction::Lighting(LightingAction::Tap)),
        ),
        n if n.starts_with("pattern_player.") => {
            let unit = a.u8_or("unit", 1)?;
            let pp = move |action: crate::action::PatternPlayerAction| ControlAction::PatternPlayer {
                unit,
                action,
            };
            match n {
                "pattern_player.cycle" => (Button, on_press(move |_| pp(crate::action::PatternPlayerAction::CycleMode))),
                "pattern_player.button" => {
                    let shift = a.bool_or("shift", false)?;
                    (
                        Button,
                        on_press(move |_| pp(crate::action::PatternPlayerAction::Button { shift })),
                    )
                }
                "pattern_player.pitch" => (
                    Absolute,
                    Box::new(move |_, v: InputValue| {
                        Some(pp(crate::action::PatternPlayerAction::Pitch(v.unit())))
                    }) as Producer,
                ),
                "pattern_player.decay" => (
                    Absolute,
                    Box::new(move |_, v: InputValue| {
                        Some(pp(crate::action::PatternPlayerAction::Decay(v.unit())))
                    }) as Producer,
                ),
                _ => return Err(MappingError::UnknownAction(name.to_string())),
            }
        }
        _ => return Err(MappingError::UnknownAction(name.to_string())),
    };
    if name == "ignore" {
        needs_deck = false;
    }
    Ok(ActionTemplate {
        name: name.to_string(),
        natural,
        needs_deck,
        is_shift,
        produce,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_action_parses_with_sample_args() {
        let mut t = Table::new();
        t.insert("slot".into(), Value::Integer(1));
        t.insert("beats".into(), Value::Float(4.0));
        t.insert("mode".into(), Value::String("scratch".into()));
        t.insert("index".into(), Value::Integer(0));
        t.insert("side".into(), Value::String("a".into()));
        t.insert("effect".into(), Value::String("echo".into()));
        t.insert("channel".into(), Value::Integer(1));
        t.insert("stem".into(), Value::String("vocals".into()));
        t.insert("band".into(), Value::String("low".into()));
        for n in ACTION_NAMES {
            let mut args = t.clone();
            if *n == "deck.pad_mode" {
                args.insert("mode".into(), Value::String("hot_cue".into()));
            }
            if *n == "deck.jog_mode" {
                args.insert("mode".into(), Value::String("vinyl".into()));
            }
            if *n == "lighting.mode" {
                args.insert("mode".into(), Value::String("pro".into()));
            }
            args.insert("look".into(), Value::Integer(2));
            args.insert("pad".into(), Value::Integer(3));
            args.insert("page".into(), Value::Integer(2));
            args.insert("group".into(), Value::Integer(1));
            parse_action(n, &args).unwrap_or_else(|e| panic!("{n}: {e}"));
        }
    }

    #[test]
    fn cue_press_and_release() {
        let t = parse_action("deck.cue", &Table::new()).unwrap();
        let p = t.produce(
            Some(2),
            InputValue::Button {
                pressed: true,
                velocity: 127,
            },
        );
        assert_eq!(
            p,
            Some(ControlAction::Deck {
                deck: 2,
                action: DeckAction::CuePress
            })
        );
        let r = t.produce(
            Some(2),
            InputValue::Button {
                pressed: false,
                velocity: 0,
            },
        );
        assert_eq!(
            r,
            Some(ControlAction::Deck {
                deck: 2,
                action: DeckAction::CueRelease
            })
        );
        assert_eq!(
            t.produce(
                None,
                InputValue::Button {
                    pressed: true,
                    velocity: 1
                }
            ),
            None
        );
    }

    #[test]
    fn cut_in_phrase_jump_drop_split_and_curve_map() {
        let t = Table::new();
        assert!(parse_action("deck.cut_in", &t).is_ok());
        let mut back = Table::new();
        back.insert("forward".into(), Value::Boolean(false));
        assert!(parse_action("deck.phrase_jump", &back).is_ok());
        assert!(parse_action("deck.drop_mark", &t).is_ok());
        assert!(parse_action("split_cue", &t).is_ok());
        assert!(parse_action("crossfader_curve", &t).is_ok());
        let mut cut = Table::new();
        cut.insert("curve".into(), Value::String("cut".into()));
        let t = parse_action("crossfader_curve", &cut).unwrap();
        assert_eq!(
            t.produce(None, InputValue::Button { pressed: true, velocity: 127 }),
            Some(ControlAction::CrossfaderCurve(Some("cut".into())))
        );
        let mut bad = Table::new();
        bad.insert("curve".into(), Value::String("steep".into()));
        assert!(parse_action("crossfader_curve", &bad).is_err());
    }

    #[test]
    fn eq_kill_and_swap_map() {
        let press = InputValue::Button {
            pressed: true,
            velocity: 127,
        };
        let mut low = Table::new();
        low.insert("band".into(), Value::String("low".into()));
        let kill = parse_action("mixer.eq_kill", &low).unwrap();
        assert!(kill.needs_deck);
        assert_eq!(
            kill.produce(Some(2), press),
            Some(ControlAction::Mixer {
                channel: 2,
                action: MixerAction::EqKill(EqBand::Low)
            })
        );
        let mut high = Table::new();
        high.insert("band".into(), Value::String("high".into()));
        let swap = parse_action("eq_swap", &high).unwrap();
        assert!(!swap.needs_deck);
        assert_eq!(
            swap.produce(None, press),
            Some(ControlAction::EqSwap(EqBand::High))
        );
        let mut bass = Table::new();
        bass.insert("band".into(), Value::String("bass".into()));
        assert!(parse_action("eq_swap", &bass).is_err());
        assert!(parse_action("mixer.eq_kill", &Table::new()).is_err());
    }

    /// [56] [57] [59] Phrase start, half / double BPM, loop capture and the
    /// loop roll pad mode.
    #[test]
    fn mix_actions_map() {
        let press = InputValue::Button {
            pressed: true,
            velocity: 127,
        };
        for (name, action) in [
            ("deck.loop_capture", DeckAction::LoopCapture),
            ("deck.phrase_start", DeckAction::PhraseStart),
            ("deck.bpm_half", DeckAction::BpmScale(0.5)),
            ("deck.bpm_double", DeckAction::BpmScale(2.0)),
        ] {
            let t = parse_action(name, &Table::new()).unwrap();
            assert!(t.needs_deck, "{name}");
            assert_eq!(
                t.produce(Some(1), press),
                Some(ControlAction::Deck { deck: 1, action }),
                "{name}"
            );
        }
        let mut mode = Table::new();
        mode.insert("mode".into(), Value::String("loop_roll".into()));
        let t = parse_action("deck.pad_mode", &mode).unwrap();
        assert_eq!(
            t.produce(Some(0), press),
            Some(ControlAction::Deck {
                deck: 0,
                action: DeckAction::PadMode(PadMode::LoopRoll)
            })
        );
    }

    /// [77] The MELODY pad mode: a mode button selects it, its pads are
    /// the deck's pads, and both can carry LED feedback.
    #[test]
    fn melody_pad_mode_maps() {
        assert_eq!(PadMode::parse("melody"), Some(PadMode::Melody));
        assert_eq!(PadMode::Melody.name(), "melody");
        assert!(PadMode::ALL.contains(&PadMode::Melody));
        let press = InputValue::Button {
            pressed: true,
            velocity: 127,
        };
        let mut mode = Table::new();
        mode.insert("mode".into(), Value::String("melody".into()));
        let t = parse_action("deck.pad_mode", &mode).unwrap();
        assert!(t.needs_deck);
        assert_eq!(
            t.produce(Some(1), press),
            Some(ControlAction::Deck {
                deck: 1,
                action: DeckAction::PadMode(PadMode::Melody)
            })
        );
        let mut pad = Table::new();
        pad.insert("index".into(), Value::Integer(2));
        assert_eq!(
            parse_action("deck.pad", &pad).unwrap().produce(Some(1), press),
            Some(ControlAction::Deck {
                deck: 1,
                action: DeckAction::Pad {
                    index: 2,
                    pressed: true,
                    velocity: 127
                }
            })
        );
        use crate::feedback::{DeckElement, FeedbackTarget};
        assert_eq!(
            crate::mapping::parse_target("deck.pad_mode", Some(1), &mode).unwrap(),
            FeedbackTarget::Deck {
                deck: 1,
                element: DeckElement::PadMode(PadMode::Melody)
            }
        );
        let mut led = mode.clone();
        led.insert("index".into(), Value::Integer(7));
        assert_eq!(
            crate::mapping::parse_target("deck.pad", Some(1), &led).unwrap(),
            FeedbackTarget::Deck {
                deck: 1,
                element: DeckElement::Pad {
                    mode: PadMode::Melody,
                    index: 7
                }
            }
        );
    }

    /// [60] [61] Stem solo (held) and keep-only, FX panic and the bar-locked
    /// build-up.
    #[test]
    fn stem_and_fx_actions_map() {
        let press = InputValue::Button {
            pressed: true,
            velocity: 127,
        };
        let release = InputValue::Button {
            pressed: false,
            velocity: 0,
        };
        let mut vocals = Table::new();
        vocals.insert("stem".into(), Value::String("vocals".into()));
        let solo = parse_action("deck.stem_solo", &vocals).unwrap();
        assert!(solo.needs_deck);
        assert_eq!(
            solo.produce(Some(1), press),
            Some(ControlAction::Deck { deck: 1, action: DeckAction::StemSolo { stem: StemPart::Vocals, on: true } })
        );
        assert_eq!(
            solo.produce(Some(1), release),
            Some(ControlAction::Deck { deck: 1, action: DeckAction::StemSolo { stem: StemPart::Vocals, on: false } })
        );
        let keep = parse_action("deck.stem_keep", &vocals).unwrap();
        assert_eq!(
            keep.produce(Some(0), press),
            Some(ControlAction::Deck { deck: 0, action: DeckAction::StemKeepOnly { stem: StemPart::Vocals } })
        );
        assert!(parse_action("deck.stem_solo", &Table::new()).is_err());
        let cue = parse_action("deck.stem_cue", &vocals).unwrap();
        assert_eq!(
            cue.produce(Some(0), press),
            Some(ControlAction::Deck { deck: 0, action: DeckAction::StemCue { stem: StemPart::Vocals } })
        );
        let panic = parse_action("fx_panic", &Table::new()).unwrap();
        assert_eq!(panic.produce(None, press), Some(ControlAction::FxPanic));
        let mut bars = Table::new();
        bars.insert("bars".into(), Value::Integer(32));
        bars.insert("unit".into(), Value::Integer(2));
        let up = parse_action("tempo_fx.build_up", &bars).unwrap();
        assert_eq!(
            up.produce(None, press),
            Some(ControlAction::TempoFx { unit: 2, action: TempoFxAction::BuildUp(32) })
        );
        bars.insert("bars".into(), Value::Integer(12));
        assert!(parse_action("tempo_fx.build_up", &bars).is_err());
    }

    #[test]
    fn lighting_controls_map() {
        let mut look = Table::new();
        look.insert("look".into(), Value::Integer(3));
        let t = parse_action("lighting.look", &look).unwrap();
        assert_eq!(
            t.produce(
                None,
                InputValue::Button {
                    pressed: true,
                    velocity: 127
                }
            ),
            Some(ControlAction::Lighting(LightingAction::Look(3)))
        );
        let t = parse_action("lighting.strobe", &Table::new()).unwrap();
        assert_eq!(
            t.produce(
                None,
                InputValue::Button {
                    pressed: false,
                    velocity: 0
                }
            ),
            Some(ControlAction::Lighting(LightingAction::Strobe(false)))
        );
        let mut bad = Table::new();
        bad.insert("mode".into(), Value::String("disco".into()));
        assert!(parse_action("lighting.mode", &bad).is_err());
        // Own pads: held, 1-based in the file, 0-based in the action.
        let mut pad = Table::new();
        pad.insert("pad".into(), Value::Integer(3));
        let t = parse_action("lighting.pad", &pad).unwrap();
        let press = |pressed| InputValue::Button {
            pressed,
            velocity: if pressed { 127 } else { 0 },
        };
        assert_eq!(
            t.produce(None, press(false)),
            Some(ControlAction::Lighting(LightingAction::Pad {
                pad: 2,
                pressed: false
            }))
        );
        pad.insert("pad".into(), Value::Integer(9));
        assert!(parse_action("lighting.pad", &pad).is_err());
        let mut group = Table::new();
        group.insert("group".into(), Value::Integer(2));
        let t = parse_action("lighting.group_master", &group).unwrap();
        assert_eq!(
            t.produce(None, InputValue::Absolute(0.5)),
            Some(ControlAction::Lighting(LightingAction::GroupMaster {
                group: 1,
                level: 0.5
            }))
        );
        let t = parse_action("lighting.release", &Table::new()).unwrap();
        assert_eq!(
            t.produce(None, press(true)),
            Some(ControlAction::Lighting(LightingAction::Release))
        );
        assert_eq!(t.produce(None, press(false)), None);
        for (name, arg, _) in NUMBERED_ACTIONS {
            assert!(ACTION_NAMES.contains(&name), "{name}");
            let mut t = Table::new();
            t.insert(arg.into(), Value::Integer(1));
            parse_action(name, &t).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
}
