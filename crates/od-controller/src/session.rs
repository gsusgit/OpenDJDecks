//! I/O-free controller state machine: raw MIDI or HID input reports in →
//! actions out, feedback in → MIDI out. The I/O layer (`io`) and the tests
//! drive it directly.

use crate::action::{ControlAction, DeckAction, ParamTarget};
use crate::device_module::{DeviceModule, ModuleContext, module_for};
use crate::feedback::{ControlFeedback, DeckElement};
use crate::hid_out::HidOutputEngine;
use crate::mapping::{InputMode, LayerMode, Mapping};
use crate::midi::{MidiMessage, MsgKind};
use crate::output::OutputEngine;
use crate::takeover::SoftTakeover;
use crate::templates::InputValue;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What happened to one mapping binding for an incoming message.
#[derive(Clone, Debug, PartialEq)]
pub struct MappingHit {
    pub binding: String,
    pub action: Option<ControlAction>,
    /// Why the action was not emitted, if it was not.
    pub suppressed: Option<&'static str>,
    pub verify: bool,
}

/// Result of processing one raw MIDI message.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Processed {
    pub message: Option<MidiMessage>,
    pub actions: Vec<ControlAction>,
    pub hits: Vec<MappingHit>,
}

pub struct ControllerSession {
    mapping: Arc<Mapping>,
    module: Box<dyn DeviceModule>,
    takeover: SoftTakeover,
    output: OutputEngine,
    /// Lights of a USB HID controller (`[[hid_output]]`).
    hid_output: HidOutputEngine,
    /// Pending MSB per (binding index) of 14-bit pairs.
    msb: HashMap<usize, u8>,
    /// Shift held per deck slot.
    shift: HashMap<u8, bool>,
    /// Active deck per side (from `[layers]`).
    active: HashMap<u8, u8>,
    keepalive_due: Vec<Option<Instant>>,
    /// The last deck message (status kind, number, value, side, deck, when)
    /// for [`Self::is_mirror`].
    last_deck_button: Option<(u8, u8, u8, usize, u8, Instant)>,
    /// Until when messages count as the answer to the `[[init]]` request.
    answer_until: Option<Instant>,
    /// The last HID input report per report ID.
    hid_last: HashMap<u8, Vec<u8>>,
    /// HID buttons held down: the bindings that fired when the button went
    /// down, per button (report ID, byte, size, mask). Its release goes to
    /// those same bindings even if SHIFT changed while it was held, so a
    /// held action (brake on SHIFT + PLAY) never gets stuck.
    hid_held: HashMap<(u8, usize, u8, u32), Vec<usize>>,
}

/// How long after connecting the unit's answer to the position request
/// may take (it comes within a few milliseconds).
const ANSWER_WINDOW: Duration = Duration::from_millis(300);

/// How close a copy of a button for the other deck of the same side must
/// follow to count as the hardware's mirror ([`ControllerSession::is_mirror`]).
const MIRROR_WINDOW: Duration = Duration::from_millis(15);

impl ControllerSession {
    pub fn new(mapping: Arc<Mapping>) -> Self {
        let module = module_for(mapping.device().module.as_deref());
        Self::with_module(mapping, module)
    }

    pub fn with_module(mapping: Arc<Mapping>, module: Box<dyn DeviceModule>) -> Self {
        let mut active = HashMap::new();
        if let Some(l) = &mapping.file.layers {
            for (i, side) in l.sides.iter().enumerate() {
                active.insert(i as u8 + 1, side[0]);
            }
        }
        Self {
            takeover: SoftTakeover::new(mapping.options().takeover_threshold),
            output: OutputEngine::new(mapping.clone()),
            hid_output: HidOutputEngine::new(mapping.clone()),
            keepalive_due: vec![None; mapping.file.keepalive.len()],
            mapping,
            module,
            msb: HashMap::new(),
            shift: HashMap::new(),
            active,
            last_deck_button: None,
            answer_until: None,
            hid_last: HashMap::new(),
            hid_held: HashMap::new(),
        }
    }

    pub fn mapping(&self) -> &Arc<Mapping> {
        &self.mapping
    }

    pub fn output_mut(&mut self) -> &mut OutputEngine {
        &mut self.output
    }

    /// Deck currently active on `side` (1-based), for 4-deck layouts.
    pub fn active_deck(&self, side: u8) -> Option<u8> {
        self.active.get(&side).copied()
    }

    fn software_layers(&self) -> bool {
        self.mapping
            .file
            .layers
            .as_ref()
            .is_some_and(|l| l.mode == LayerMode::Software)
    }

    fn resolve_deck(&self, slot: Option<u8>) -> Option<u8> {
        let slot = slot?;
        if self.software_layers() {
            self.active.get(&slot).copied().or(Some(slot))
        } else {
            Some(slot)
        }
    }

    fn shift_held(&self, slot: Option<u8>) -> bool {
        match slot {
            Some(s) => self.shift.get(&s).copied().unwrap_or(false),
            None => self.shift.values().any(|v| *v),
        }
    }

    /// Messages to send right after connecting: init sequence and all
    /// outputs reset to off.
    pub fn connect_messages(&mut self) -> Vec<Vec<u8>> {
        self.output.reset();
        if !self.mapping.file.init.is_empty() {
            self.answer_until = Some(Instant::now() + ANSWER_WINDOW);
        }
        self.mapping
            .file
            .init
            .iter()
            .map(|m| m.bytes.clone())
            .collect()
    }

    /// Processes one raw MIDI message.
    pub fn handle_midi(&mut self, bytes: &[u8]) -> Processed {
        let mut res = Processed {
            message: MidiMessage::parse(bytes),
            ..Default::default()
        };
        let mapping = self.mapping.clone();
        let mut raw_actions = Vec::new();
        let ctx = ModuleContext { mapping: &mapping };
        if self.module.on_raw(&ctx, bytes, &mut raw_actions) {
            res.actions = raw_actions;
            return res;
        }
        let Some((addr, value)) = res.message.as_ref().and_then(MidiMessage::addr_value) else {
            return res;
        };
        if addr.kind == MsgKind::Note {
            self.output.touched(addr);
        }
        for &idx in mapping.inputs_at(addr) {
            let b = &mapping.inputs[idx];
            let iv = match b.mode {
                InputMode::Button => InputValue::Button {
                    pressed: value > 0,
                    velocity: value,
                },
                InputMode::Absolute => {
                    let v = value as f32 / 127.0;
                    InputValue::Absolute(if b.invert { 1.0 - v } else { v })
                }
                InputMode::Absolute14 => {
                    if addr == b.addr {
                        // MSB first; the value is emitted when the LSB arrives.
                        self.msb.insert(idx, value);
                        continue;
                    }
                    let Some(msb) = self.msb.get(&idx).copied() else {
                        continue;
                    };
                    let v = (((msb as u16) << 7) | value as u16) as f32 / 16383.0;
                    InputValue::Absolute(if b.invert { 1.0 - v } else { v })
                }
                InputMode::Relative => {
                    let d = b.encoding.decode(value);
                    InputValue::Relative(if b.invert { -d } else { d })
                }
            };
            if let Some(want) = b.shift
                && self.shift_held(b.slot) != want
            {
                continue;
            }
            if b.not_in_answer && self.answer_until.is_some_and(|t| Instant::now() < t) {
                res.hits.push(MappingHit {
                    binding: b.name.clone(),
                    action: None,
                    suppressed: Some("state in the answer to the position request"),
                    verify: b.verify,
                });
                continue;
            }
            let deck = self.resolve_deck(b.slot);
            let Some(action) = b.template.produce(deck, iv) else {
                continue;
            };
            if !matches!(action, ControlAction::Mixer { .. })
                && let Some(slot) = b.slot
                && self.is_mirror(bytes, slot)
            {
                res.hits.push(MappingHit {
                    binding: b.name.clone(),
                    action: Some(action),
                    suppressed: Some("same button on the other deck of this side"),
                    verify: b.verify,
                });
                continue;
            }
            if b.template.is_shift
                && let (Some(slot), InputValue::Button { pressed, .. }) = (b.slot, iv)
            {
                self.shift.insert(slot, pressed);
                self.show_shift(slot, pressed);
            }
            if b.takeover
                && let Some((target, v)) = action.param()
                && !self.takeover.input(target, target.to_unit(v))
            {
                res.hits.push(MappingHit {
                    binding: b.name.clone(),
                    action: Some(action),
                    suppressed: Some("soft takeover"),
                    verify: b.verify,
                });
                continue;
            }
            if let ControlAction::Deck {
                deck,
                action: DeckAction::DeckSelect,
            } = action
            {
                self.select_deck(deck);
            }
            res.hits.push(MappingHit {
                binding: b.name.clone(),
                action: Some(action.clone()),
                suppressed: None,
                verify: b.verify,
            });
            raw_actions.push(action);
        }
        for a in raw_actions {
            self.module.on_action(&ctx, a, &mut res.actions);
        }
        res
    }

    /// Processes one HID input report (report ID first, as read from the
    /// device). Controls that changed since the previous report of the same
    /// ID go through the same steps as a MIDI input: shift condition, soft
    /// takeover, deck selection and the device module.
    pub fn handle_hid_report(&mut self, report: &[u8]) -> Processed {
        let mut res = Processed::default();
        let Some(&id) = report.first() else {
            return res;
        };
        let old = self.hid_last.insert(id, report.to_vec());
        let mapping = self.mapping.clone();
        let ctx = ModuleContext { mapping: &mapping };
        let mut raw_actions = Vec::new();
        for &idx in mapping.hid_inputs_in(id) {
            let b = &mapping.hid_inputs[idx];
            let Some(iv) = crate::hid::decode(&b.field, b.decode, b.invert, old.as_deref(), report)
            else {
                continue;
            };
            let button = (b.decode == crate::hid::HidDecode::Button)
                .then(|| (b.field.report, b.field.byte, b.field.size, b.field.mask));
            // A button going down remembers the bindings that fire for it.
            let held = match (button, iv) {
                (Some(key), InputValue::Button { pressed: false, .. }) => self.hid_held.get(&key),
                _ => None,
            };
            if let Some(held) = held {
                if !held.contains(&idx) {
                    continue;
                }
            } else if let Some(want) = b.shift
                && self.shift_held(b.slot) != want
            {
                continue;
            }
            let deck = self.resolve_deck(b.slot);
            let Some(action) = b.template.produce(deck, iv) else {
                continue;
            };
            if b.template.is_shift
                && let (Some(slot), InputValue::Button { pressed, .. }) = (b.slot, iv)
            {
                self.shift.insert(slot, pressed);
                self.show_shift(slot, pressed);
            }
            if b.takeover
                && let Some((target, v)) = action.param()
                && !self.takeover.input(target, target.to_unit(v))
            {
                res.hits.push(MappingHit {
                    binding: b.name.clone(),
                    action: Some(action),
                    suppressed: Some("soft takeover"),
                    verify: b.verify,
                });
                continue;
            }
            if let ControlAction::Deck {
                deck,
                action: DeckAction::DeckSelect,
            } = action
            {
                self.select_deck(deck);
            }
            res.hits.push(MappingHit {
                binding: b.name.clone(),
                action: Some(action.clone()),
                suppressed: None,
                verify: b.verify,
            });
            raw_actions.push(action);
            if let (Some(key), InputValue::Button { pressed: true, .. }) = (button, iv) {
                self.hid_held.entry(key).or_default().push(idx);
            }
        }
        // Buttons of this report that went up are no longer held.
        self.hid_held.retain(|&(r, byte, size, mask), _| {
            r != id
                || !matches!(
                    crate::hid::decode(
                        &crate::hid::HidField {
                            report: r,
                            byte,
                            size,
                            mask,
                        },
                        crate::hid::HidDecode::Button,
                        false,
                        old.as_deref(),
                        report,
                    ),
                    Some(InputValue::Button { pressed: false, .. })
                )
        });
        for a in raw_actions {
            self.module.on_action(&ctx, a, &mut res.actions);
        }
        res
    }

    /// Whether this deck message is the copy a four-deck unit with hardware
    /// layers sends for the other deck of the same side: the DDJ-FLX10 sends
    /// SHIFT combinations, and in some states every button and jog step, on
    /// both deck channels of a side at once (captured on the owner's unit,
    /// active deck first). Only the first one counts; mixer controls are never
    /// mirrors.
    fn is_mirror(&mut self, bytes: &[u8], deck: u8) -> bool {
        let Some(layers) = &self.mapping.file.layers else {
            return false;
        };
        if layers.mode != LayerMode::Hardware || bytes.len() < 3 {
            return false;
        }
        let Some(side) = layers.sides.iter().position(|s| s.contains(&deck)) else {
            return false;
        };
        let now = Instant::now();
        let (kind, note, value) = (bytes[0] & 0xF0, bytes[1], bytes[2]);
        let mirror = self.last_deck_button.is_some_and(|(k, n, v, s, d, t)| {
            (k, n, v, s) == (kind, note, value, side)
                && d != deck
                && now.duration_since(t) <= MIRROR_WINDOW
        });
        if !mirror {
            self.last_deck_button = Some((kind, note, value, side, deck, now));
        }
        mirror
    }

    /// Makes `deck` the active deck of its side.
    pub fn select_deck(&mut self, deck: u8) {
        let Some(layers) = &self.mapping.file.layers else {
            return;
        };
        let Some(side) = layers.sides.iter().position(|s| s.contains(&deck)) else {
            return;
        };
        let side = side as u8 + 1;
        if self.active.insert(side, deck) != Some(deck) {
            // Physical controls now address another deck: pick up again.
            self.takeover.invalidate_deck(deck);
            self.msb.clear();
            if self.software_layers() {
                self.output.set_active_deck(side, deck);
            }
        }
    }

    /// Applies feedback from the application.
    pub fn feedback(&mut self, fb: &ControlFeedback) {
        if let ControlFeedback::Parameter { target, value } = fb {
            self.takeover.set_engine(*target, target.to_unit(*value));
        }
        self.output.apply(fb);
        self.hid_output.apply(fb);
    }

    /// HID SHIFT lights follow the held SHIFT keys here, without a round
    /// trip through the application.
    fn show_shift(&mut self, slot: u8, held: bool) {
        if let Some(deck) = self.resolve_deck(Some(slot)) {
            let fb = ControlFeedback::deck_led(deck, DeckElement::Shift, held);
            self.hid_output.apply(&fb);
        }
    }

    /// HID output reports due now (whole reports, report ID first).
    pub fn poll_hid_output(&mut self, now: Instant) -> Vec<Vec<u8>> {
        if self.hid_output.is_empty() {
            return Vec::new();
        }
        self.hid_output.poll(now)
    }

    /// A HID report could not be written: write every report again at the
    /// next poll.
    pub fn hid_output_retry(&mut self) {
        self.hid_output.apply(&ControlFeedback::ResendAll);
    }

    /// The HID output reports with every light off, for letting go of the
    /// controller.
    pub fn hid_all_off(&self) -> Vec<Vec<u8>> {
        if self.hid_output.is_empty() {
            return Vec::new();
        }
        self.hid_output.all_off()
    }

    /// Whether a parameter currently follows its physical control.
    pub fn is_caught(&self, target: ParamTarget) -> bool {
        self.takeover.is_caught(target)
    }

    /// Messages due now: changed LEDs/meters and keepalives.
    pub fn poll_output(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let mut out: Vec<Vec<u8>> = Vec::new();
        for (i, k) in self.mapping.file.keepalive.iter().enumerate() {
            let due = self.keepalive_due[i].is_none_or(|d| now >= d);
            if due {
                out.push(k.bytes.clone());
                self.keepalive_due[i] = Some(now + Duration::from_millis(k.interval_ms as u64));
            }
        }
        out.extend(self.output.poll(now).into_iter().map(|m| m.to_vec()));
        out
    }
}
