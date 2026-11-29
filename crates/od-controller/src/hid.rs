//! HID input reports, I/O-free: where a control sits in a report, and what
//! changed between two reports of the same ID.
//!
//! Some controllers speak USB HID instead of MIDI. They send a few fixed
//! reports, each starting with its report ID, that hold the state of many
//! controls at once: buttons as single bits, encoders as small counters,
//! knobs and faders as 8- or 16-bit numbers, platters as 32-bit counters.
//! A mapping names a control by report ID, byte offset, size and bit mask
//! (`[[hid_input]]`, see `docs/controller-mappings.md`); the session compares
//! each new report with the previous one of the same ID and turns the
//! controls that changed into actions, like a MIDI message.
//!
//! The reading side is `hid_io` (Linux hidraw).

use crate::templates::InputValue;

/// Where one control sits in an input report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HidField {
    /// Report ID (the first byte of every report).
    pub report: u8,
    /// Offset of the first byte, counted with the report ID at 0.
    pub byte: usize,
    /// Number of bytes, read little-endian: 1, 2 or 4.
    pub size: u8,
    /// Bits of the read value that belong to the control; they must be
    /// contiguous.
    pub mask: u32,
}

impl HidField {
    pub fn new(report: u8, byte: usize, size: u8, mask: Option<u32>) -> Result<Self, String> {
        let full = match size {
            1 => 0xFF,
            2 => 0xFFFF,
            4 => u32::MAX,
            _ => return Err(format!("size {size} not supported (1, 2 or 4 bytes)")),
        };
        if byte == 0 {
            return Err("byte 0 is the report ID".into());
        }
        let mask = mask.unwrap_or(full);
        if mask == 0 || mask & !full != 0 {
            return Err(format!("mask 0x{mask:X} does not fit {size} byte(s)"));
        }
        let shifted = mask >> mask.trailing_zeros();
        if shifted.checked_add(1).is_some_and(|n| n & shifted != 0) {
            return Err(format!("mask 0x{mask:X} is not one run of bits"));
        }
        Ok(Self {
            report,
            byte,
            size,
            mask,
        })
    }

    fn shift(&self) -> u32 {
        self.mask.trailing_zeros()
    }

    /// Number of bits of the control.
    pub fn width(&self) -> u32 {
        self.mask.count_ones()
    }

    /// Largest value the control can have.
    pub fn max(&self) -> u32 {
        self.mask >> self.shift()
    }

    /// The control's value in `report`, or `None` if the report has another
    /// ID or is too short.
    pub fn read(&self, report: &[u8]) -> Option<u32> {
        if report.first() != Some(&self.report) {
            return None;
        }
        let bytes = report.get(self.byte..self.byte + self.size as usize)?;
        let v = bytes
            .iter()
            .enumerate()
            .fold(0u32, |v, (i, b)| v | (*b as u32) << (8 * i));
        Some((v & self.mask) >> self.shift())
    }

    /// Signed movement from `old` to `new` of a counter that wraps around
    /// at the control's width (encoders, platters).
    pub fn delta(&self, old: u32, new: u32) -> i32 {
        let w = self.width();
        if w >= 32 {
            return new.wrapping_sub(old) as i32;
        }
        let m = 1u32 << w;
        let d = new.wrapping_sub(old) & (m - 1);
        if d >= m / 2 {
            d as i32 - m as i32
        } else {
            d as i32
        }
    }
}

/// How the value of a field becomes an input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidDecode {
    /// Pressed while any bit of the field is set.
    Button,
    /// A position: the value divided by `range` (clamped to 0..=1).
    Absolute { range: u32 },
    /// A counter: the change since the last report, in counts.
    Relative,
}

/// The input of one field between the previous report of its ID (if any)
/// and the new one, or `None` when nothing is to be sent.
///
/// The first report of an ID only sets the starting point for buttons and
/// counters (a button held while connecting is not a press, a counter has no
/// movement yet); positions are sent at once, so knobs and faders report
/// where they stand.
pub fn decode(
    field: &HidField,
    how: HidDecode,
    invert: bool,
    old: Option<&[u8]>,
    new: &[u8],
) -> Option<InputValue> {
    let now = field.read(new)?;
    let before = old.and_then(|o| field.read(o));
    if before == Some(now) {
        return None;
    }
    match how {
        HidDecode::Button => {
            before?;
            let pressed = now != 0;
            Some(InputValue::Button {
                pressed,
                velocity: if pressed { 0x7F } else { 0 },
            })
        }
        HidDecode::Absolute { range } => {
            let v = (now.min(range) as f32 / range.max(1) as f32).clamp(0.0, 1.0);
            Some(InputValue::Absolute(if invert { 1.0 - v } else { v }))
        }
        HidDecode::Relative => {
            let d = field.delta(before?, now);
            (d != 0).then_some(InputValue::Relative(if invert { -d } else { d }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(id: u8, len: usize, set: &[(usize, u8)]) -> Vec<u8> {
        let mut r = vec![0u8; len];
        r[0] = id;
        for (i, b) in set {
            r[*i] = *b;
        }
        r
    }

    #[test]
    fn masks_must_fit_and_be_one_run() {
        assert!(HidField::new(1, 1, 1, Some(0x10)).is_ok());
        assert!(HidField::new(1, 1, 1, Some(0xF0)).is_ok());
        assert!(HidField::new(1, 1, 1, Some(0x100)).is_err());
        assert!(HidField::new(1, 1, 1, Some(0x05)).is_err());
        assert!(HidField::new(1, 1, 1, Some(0)).is_err());
        assert!(HidField::new(1, 1, 3, None).is_err());
        assert!(HidField::new(1, 0, 1, None).is_err());
        assert_eq!(HidField::new(1, 1, 4, None).unwrap().width(), 32);
    }

    #[test]
    fn reads_bits_nibbles_and_little_endian_words() {
        let r = report(
            2,
            8,
            &[
                (1, 0x34),
                (2, 0x0F),
                (3, 0xA5),
                (4, 0x78),
                (5, 0x56),
                (6, 0x34),
                (7, 0x12),
            ],
        );
        assert_eq!(HidField::new(2, 1, 2, None).unwrap().read(&r), Some(0x0F34));
        assert_eq!(
            HidField::new(2, 3, 1, Some(0x0F)).unwrap().read(&r),
            Some(0x5)
        );
        assert_eq!(
            HidField::new(2, 3, 1, Some(0xF0)).unwrap().read(&r),
            Some(0xA)
        );
        assert_eq!(
            HidField::new(2, 3, 1, Some(0x20)).unwrap().read(&r),
            Some(1)
        );
        assert_eq!(
            HidField::new(2, 4, 4, None).unwrap().read(&r),
            Some(0x1234_5678)
        );
        // Other report ID, or too short.
        assert_eq!(HidField::new(1, 1, 1, None).unwrap().read(&r), None);
        assert_eq!(HidField::new(2, 6, 4, None).unwrap().read(&r), None);
    }

    #[test]
    fn counters_wrap_around_at_their_width() {
        let nibble = HidField::new(1, 1, 1, Some(0xF0)).unwrap();
        assert_eq!(nibble.delta(15, 0), 1);
        assert_eq!(nibble.delta(0, 15), -1);
        assert_eq!(nibble.delta(3, 5), 2);
        let word = HidField::new(3, 1, 4, None).unwrap();
        assert_eq!(word.delta(u32::MAX, 2), 3);
        assert_eq!(word.delta(2, u32::MAX), -3);
    }

    #[test]
    fn a_button_is_a_change_of_its_bit() {
        let f = HidField::new(1, 4, 1, Some(0x20)).unwrap();
        let up = report(1, 15, &[]);
        let down = report(1, 15, &[(4, 0x20)]);
        // First report: only the starting point, even if held.
        assert_eq!(decode(&f, HidDecode::Button, false, None, &down), None);
        assert_eq!(
            decode(&f, HidDecode::Button, false, Some(&up), &down),
            Some(InputValue::Button {
                pressed: true,
                velocity: 0x7F
            })
        );
        assert_eq!(
            decode(&f, HidDecode::Button, false, Some(&down), &down),
            None
        );
        assert_eq!(
            decode(&f, HidDecode::Button, false, Some(&down), &up),
            Some(InputValue::Button {
                pressed: false,
                velocity: 0
            })
        );
        // Another bit of the same byte changing is not this button.
        let other = report(1, 15, &[(4, 0x10)]);
        assert_eq!(
            decode(&f, HidDecode::Button, false, Some(&up), &other),
            None
        );
    }

    #[test]
    fn a_position_is_sent_at_once_and_on_change() {
        let f = HidField::new(2, 0x2B, 2, None).unwrap();
        let how = HidDecode::Absolute { range: 0x0FFF };
        let half = report(2, 53, &[(0x2B, 0x00), (0x2C, 0x08)]);
        let full = report(2, 53, &[(0x2B, 0xFF), (0x2C, 0x0F)]);
        let Some(InputValue::Absolute(v)) = decode(&f, how, false, None, &half) else {
            panic!("first report sends the position");
        };
        assert!((v - 0x800 as f32 / 0xFFF as f32).abs() < 1e-6);
        assert_eq!(decode(&f, how, false, Some(&full), &full), None);
        assert_eq!(
            decode(&f, how, false, Some(&half), &full),
            Some(InputValue::Absolute(1.0))
        );
        assert_eq!(
            decode(&f, how, true, Some(&half), &full),
            Some(InputValue::Absolute(0.0))
        );
    }

    #[test]
    fn a_counter_sends_its_movement() {
        let f = HidField::new(3, 0x08, 4, None).unwrap();
        let a = report(
            3,
            20,
            &[(0x08, 0xFE), (0x09, 0xFF), (0x0A, 0xFF), (0x0B, 0xFF)],
        );
        let b = report(3, 20, &[(0x08, 0x03)]);
        assert_eq!(decode(&f, HidDecode::Relative, false, None, &a), None);
        assert_eq!(
            decode(&f, HidDecode::Relative, false, Some(&a), &b),
            Some(InputValue::Relative(5))
        );
        assert_eq!(
            decode(&f, HidDecode::Relative, true, Some(&b), &a),
            Some(InputValue::Relative(5))
        );
    }
}
