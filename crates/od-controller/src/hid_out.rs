//! Feedback → HID output reports (`[[hid_output]]`): one byte per light in
//! a report that is always written whole.
//!
//! The application pushes [`ControlFeedback`] as for MIDI; nothing is sent
//! at once. [`HidOutputEngine::poll`] builds each output report from the
//! last values and returns it only when a byte changed since it was last
//! written, and not more often than [`MIN_INTERVAL`] (a change in between
//! goes out at the next poll after it). Blinking is done here, from the
//! mapping's `blink_ms`, unless a light has a hardware `blink` value.
//! [`HidOutputEngine::all_off`] gives the all-zero reports written when the
//! controller is let go.
//!
//! Several lights may share a byte (REV shows censor or reverse): the byte
//! is lit when any of them is, else it shows the last one's dark value.
//!
//! Pad lights (`deck.pad`) follow the deck's pad mode: an entry shows only
//! while its deck is in the entry's mode (from the `deck.pad_mode`
//! feedback), so each mode can light the same pad bytes its own way. A pad
//! byte no shown entry names is `0x00`.

use crate::action::PadMode;
use crate::feedback::{ControlFeedback, DeckElement, FeedbackTarget, FeedbackValue, LedState};
use crate::mapping::{HidOutputBinding, Mapping};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Shortest time between two writes of the same report.
pub const MIN_INTERVAL: Duration = Duration::from_millis(20);

struct Report {
    id: u8,
    size: usize,
    sent: Option<Vec<u8>>,
    sent_at: Option<Instant>,
}

pub struct HidOutputEngine {
    mapping: Arc<Mapping>,
    /// Last value per light.
    values: Vec<Option<FeedbackValue>>,
    reports: Vec<Report>,
    epoch: Instant,
    /// Current pad mode per deck (from `deck.pad_mode` feedback).
    pad_modes: HashMap<u8, PadMode>,
}

impl HidOutputEngine {
    pub fn new(mapping: Arc<Mapping>) -> Self {
        let reports = mapping
            .hid_output_reports
            .iter()
            .map(|&(id, size)| Report {
                id,
                size,
                sent: None,
                sent_at: None,
            })
            .collect();
        Self {
            values: vec![None; mapping.hid_outputs.len()],
            mapping,
            reports,
            epoch: Instant::now(),
            pad_modes: HashMap::new(),
        }
    }

    /// Whether the mapping has any HID lights.
    pub fn is_empty(&self) -> bool {
        self.mapping.hid_outputs.is_empty()
    }

    /// Software blinking starts from here (tests).
    pub fn set_epoch(&mut self, t: Instant) {
        self.epoch = t;
    }

    /// Applies one feedback message.
    pub fn apply(&mut self, fb: &ControlFeedback) {
        match fb {
            ControlFeedback::Set { target, value } => {
                if let FeedbackTarget::Deck {
                    deck,
                    element: DeckElement::PadMode(m),
                } = target
                {
                    let lit = match value {
                        FeedbackValue::Led(s) => *s != LedState::Off,
                        FeedbackValue::Level(l) => *l >= 0.5,
                        FeedbackValue::Number(n) => *n != 0,
                        FeedbackValue::Color { color, state } => {
                            color.is_some() && *state != LedState::Off
                        }
                    };
                    if lit {
                        self.pad_modes.insert(*deck, *m);
                    } else if self.pad_modes.get(deck) == Some(m) {
                        self.pad_modes.remove(deck);
                    }
                }
                for &i in self.mapping.hid_outputs_for(target) {
                    self.values[i] = Some(*value);
                }
            }
            ControlFeedback::Parameter { .. } => {}
            ControlFeedback::ResendAll => {
                for r in &mut self.reports {
                    r.sent = None;
                    r.sent_at = None;
                }
            }
            ControlFeedback::AllOff => {
                for v in &mut self.values {
                    *v = None;
                }
                self.pad_modes.clear();
            }
        }
    }

    /// Whether a light is shown now: pad lights only in their deck's mode.
    fn shown(&self, b: &HidOutputBinding) -> bool {
        match b.target {
            FeedbackTarget::Deck {
                deck,
                element: DeckElement::Pad { mode, .. },
            } => self.pad_modes.get(&deck) == Some(&mode),
            _ => true,
        }
    }

    /// The byte of a light, and whether it is lit (anything but off).
    fn byte(&self, b: &HidOutputBinding, v: Option<FeedbackValue>, now: Instant) -> (u8, bool) {
        let opts = self.mapping.options();
        let state = match v {
            None => LedState::Off,
            Some(FeedbackValue::Led(s)) => s,
            Some(FeedbackValue::Level(l)) => LedState::from_bool(l >= 0.5),
            Some(FeedbackValue::Color { color, state }) => {
                if color.is_some() {
                    state
                } else {
                    LedState::Off
                }
            }
            Some(FeedbackValue::Number(n)) => LedState::from_bool(n != 0),
        };
        let state = match (b.invert, state) {
            (false, s) => s,
            (true, LedState::Off) => LedState::On,
            (true, _) => LedState::Off,
        };
        let lit = state != LedState::Off;
        let byte = match state {
            LedState::Off => b.off,
            LedState::On => b.on,
            LedState::Dim => b.dim.unwrap_or(b.off),
            LedState::Blink | LedState::BlinkFast => match b.blink {
                Some(hw) => hw,
                None => {
                    let period = if state == LedState::Blink {
                        opts.blink_ms
                    } else {
                        opts.blink_fast_ms
                    }
                    .max(1) as u128;
                    let t = now.saturating_duration_since(self.epoch).as_millis();
                    if (t / period) % 2 == 0 { b.on } else { b.off }
                }
            },
        };
        (byte, lit)
    }

    /// The report `id` as it should look now.
    fn render(&self, id: u8, size: usize, now: Instant) -> Vec<u8> {
        let mut buf = vec![0u8; size];
        buf[0] = id;
        let mut lit = vec![false; size];
        for (i, b) in self.mapping.hid_outputs.iter().enumerate() {
            if b.report == id && b.offset < size && self.shown(b) {
                let (byte, on) = self.byte(b, self.values[i], now);
                if on || !lit[b.offset] {
                    buf[b.offset] = byte;
                    lit[b.offset] |= on;
                }
            }
        }
        buf
    }

    /// Reports to write now: those that changed, at most every
    /// [`MIN_INTERVAL`] each. The first poll writes every report.
    pub fn poll(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for k in 0..self.reports.len() {
            let (id, size) = (self.reports[k].id, self.reports[k].size);
            let buf = self.render(id, size, now);
            let r = &mut self.reports[k];
            if r.sent.as_ref() == Some(&buf) {
                continue;
            }
            if r.sent_at.is_some_and(|t| now.saturating_duration_since(t) < MIN_INTERVAL) {
                continue;
            }
            r.sent = Some(buf.clone());
            r.sent_at = Some(now);
            out.push(buf);
        }
        out
    }

    /// Every output report with all lights off (report ID, then zeros).
    pub fn all_off(&self) -> Vec<Vec<u8>> {
        self.reports
            .iter()
            .map(|r| {
                let mut buf = vec![0u8; r.size];
                buf[0] = r.id;
                buf
            })
            .collect()
    }
}
