use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Major,
    Minor,
}

/// A musical key: tonic pitch class (0 = C, 1 = C#/Db, …, 11 = B) and mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MusicalKey {
    pub tonic: u8,
    pub mode: Mode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyNotation {
    #[default]
    Camelot,
    OpenKey,
    Musical,
}

/// Pitch class names (0 = C), as keys and notes are spelled.
pub(crate) const NAMES: [&str; 12] = [
    "C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
];

impl MusicalKey {
    pub fn new(tonic: u8, mode: Mode) -> Self {
        Self {
            tonic: tonic % 12,
            mode,
        }
    }

    /// Camelot wheel number 1..=12 (A = minor, B = major).
    pub fn camelot_number(self) -> u8 {
        // Major keys: C=8B, G=9B, … (each fifth up is +1).
        let major_tonic = match self.mode {
            Mode::Major => self.tonic,
            Mode::Minor => (self.tonic + 3) % 12, // relative major
        };
        // Position on circle of fifths relative to C.
        let fifths = (major_tonic as u32 * 7) % 12;
        ((fifths + 7) % 12 + 1) as u8
    }

    pub fn format(self, notation: KeyNotation) -> String {
        match notation {
            KeyNotation::Camelot => format!(
                "{}{}",
                self.camelot_number(),
                if self.mode == Mode::Minor { 'A' } else { 'B' }
            ),
            KeyNotation::OpenKey => {
                // Open Key: C major = 1d, A minor = 1m.
                let n = (self.camelot_number() + 4) % 12 + 1;
                format!("{}{}", n, if self.mode == Mode::Minor { 'm' } else { 'd' })
            }
            KeyNotation::Musical => format!(
                "{}{}",
                NAMES[self.tonic as usize],
                if self.mode == Mode::Minor { "m" } else { "" }
            ),
        }
    }

    pub fn from_camelot(number: u8, minor: bool) -> Option<Self> {
        if !(1..=12).contains(&number) {
            return None;
        }
        let fifths = (number as u32 + 12 - 8) % 12; // 8B = C
        let major_tonic = ((fifths * 7) % 12) as u8;
        Some(if minor {
            Self::new((major_tonic + 9) % 12, Mode::Minor)
        } else {
            Self::new(major_tonic, Mode::Major)
        })
    }

    /// Parses Camelot ("8A"), Open Key ("1m") and musical ("Am", "F#", "Bbm",
    /// "A minor") notations.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        let lower = s.to_ascii_lowercase();
        let digits: String = lower.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            let n: u8 = digits.parse().ok()?;
            let suffix = &lower[digits.len()..];
            return match suffix {
                "a" => Self::from_camelot(n, true),
                "b" => Self::from_camelot(n, false),
                "m" | "d" if (1..=12).contains(&n) => {
                    let camelot = (n + 6) % 12 + 1;
                    Self::from_camelot(camelot, suffix == "m")
                }
                _ => None,
            };
        }
        let mut chars = s.chars();
        let letter = chars.next()?.to_ascii_uppercase();
        let base: i32 = match letter {
            'C' => 0,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => return None,
        };
        let rest: String = chars.collect();
        let (acc, rest) = if let Some(r) = rest.strip_prefix('#').or(rest.strip_prefix('♯')) {
            (1, r.to_string())
        } else if let Some(r) = rest.strip_prefix('b').or(rest.strip_prefix('♭')) {
            (-1, r.to_string())
        } else {
            (0, rest)
        };
        let rest = rest.trim().to_ascii_lowercase();
        let mode = match rest.as_str() {
            "" | "maj" | "major" => Mode::Major,
            "m" | "min" | "minor" => Mode::Minor,
            _ => return None,
        };
        Some(Self::new((base + acc).rem_euclid(12) as u8, mode))
    }

    /// Keys that mix harmonically with this one (same, ±1 on the wheel,
    /// relative major/minor).
    pub fn compatible(self) -> [MusicalKey; 4] {
        let n = self.camelot_number();
        let minor = self.mode == Mode::Minor;
        let up = n % 12 + 1;
        let down = (n + 10) % 12 + 1;
        [
            self,
            Self::from_camelot(up, minor).unwrap(),
            Self::from_camelot(down, minor).unwrap(),
            Self::from_camelot(n, !minor).unwrap(),
        ]
    }

    /// Distance on the Camelot wheel (0 = identical, 1 = adjacent or
    /// relative, larger = clashing).
    pub fn camelot_distance(self, other: MusicalKey) -> u8 {
        let a = self.camelot_number() as i32;
        let b = other.camelot_number() as i32;
        let d = (a - b).rem_euclid(12);
        let wheel = d.min(12 - d) as u8;
        wheel + u8::from(self.mode != other.mode)
    }
}

/// How two keys sound together, in three steps a DJ acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyRelation {
    /// Same key, a fifth apart (one step on the wheel) or relative
    /// major / minor: mixes cleanly.
    Fits,
    /// A deliberate move that changes the energy: a whole tone (two steps),
    /// a semitone (seven steps) or a fifth with the mode switched (diagonal).
    Energy,
    /// Anything else: the harmonies rub.
    Clash,
}

impl MusicalKey {
    /// The key `semitones` higher (negative: lower), mode kept.
    pub fn transpose(self, semitones: i32) -> Self {
        Self::new((self.tonic as i32 + semitones).rem_euclid(12) as u8, self.mode)
    }

    /// Fuzzy harmonic compatibility: the same Camelot number or an adjacent
    /// one (12 wraps to 1), whatever the letter (major / minor). With this
    /// rule every key can be made compatible with any other by a shift of at
    /// most two semitones.
    pub fn fuzzy_compatible(self, other: MusicalKey) -> bool {
        let d = (i32::from(self.camelot_number()) - i32::from(other.camelot_number())).rem_euclid(12);
        d.min(12 - d) <= 1
    }

    /// Key sync: the key shift (whole semitones, −2..=2) that brings this
    /// key, already moved by `offset` semitones (the current key shift, plus
    /// the tempo pitch change when keylock is off), into a key fuzzy
    /// compatible with `master`, moved by `master_offset`.
    ///
    /// `None` when the key as it sounds now is already compatible (change
    /// nothing). Otherwise the smallest shift by absolute value; between +n
    /// and −n, the one whose result keeps this key's mode equal to the
    /// master's, then the upward one.
    pub fn key_sync_shift(
        self,
        offset: f64,
        master: MusicalKey,
        master_offset: f64,
    ) -> Option<i8> {
        let master = master.transpose(master_offset.round() as i32);
        if self
            .transpose(offset.round() as i32)
            .fuzzy_compatible(master)
        {
            return None;
        }
        let mut best: Option<i8> = None;
        for s in -2..=2i8 {
            let k = self.transpose((offset + f64::from(s)).round() as i32);
            if !k.fuzzy_compatible(master) {
                continue;
            }
            let better = match best {
                None => true,
                Some(b) => {
                    let (ds, db) = (s.abs(), b.abs());
                    if ds != db {
                        ds < db
                    } else {
                        let same = |x: i8| {
                            self.transpose((offset + f64::from(x)).round() as i32)
                                .mode
                                == master.mode
                        };
                        match (same(s), same(b)) {
                            (true, false) => true,
                            (false, true) => false,
                            _ => s > b,
                        }
                    }
                }
            };
            if better {
                best = Some(s);
            }
        }
        best
    }

    /// How this key sounds against `other` ([`KeyRelation`]).
    pub fn relation(self, other: MusicalKey) -> KeyRelation {
        let a = self.camelot_number() as i32;
        let b = other.camelot_number() as i32;
        let d = (a - b).rem_euclid(12);
        let wheel = d.min(12 - d);
        let same_mode = self.mode == other.mode;
        match (same_mode, wheel) {
            (true, 0 | 1) | (false, 0) => KeyRelation::Fits,
            (true, 2 | 5) | (false, 1) => KeyRelation::Energy,
            _ => KeyRelation::Clash,
        }
    }
}

impl fmt::Display for MusicalKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format(KeyNotation::Camelot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relations_fit_energy_and_clash() {
        let k = |s: &str| MusicalKey::parse(s).unwrap();
        use KeyRelation::*;
        assert_eq!(k("8A").relation(k("8A")), Fits);
        assert_eq!(k("8A").relation(k("9A")), Fits);
        assert_eq!(k("8A").relation(k("7A")), Fits);
        assert_eq!(k("8A").relation(k("8B")), Fits, "relative major");
        assert_eq!(k("12A").relation(k("1A")), Fits, "the wheel wraps");
        assert_eq!(k("8A").relation(k("10A")), Energy, "a whole tone up");
        assert_eq!(k("8A").relation(k("3A")), Energy, "a semitone up (seven steps)");
        assert_eq!(k("8A").relation(k("9B")), Energy, "diagonal");
        assert_eq!(k("8A").relation(k("11A")), Clash);
        assert_eq!(k("8A").relation(k("2B")), Clash);
        // Am up a semitone is Bbm.
        assert_eq!(k("Am").transpose(1), k("Bbm"));
        assert_eq!(k("C").transpose(-1), k("B"));
        // Symmetric.
        for a in 1..=12u8 {
            for b in 1..=12u8 {
                for (ma, mb) in [(true, true), (true, false), (false, false)] {
                    let x = MusicalKey::from_camelot(a, ma).unwrap();
                    let y = MusicalKey::from_camelot(b, mb).unwrap();
                    assert_eq!(x.relation(y), y.relation(x));
                }
            }
        }
    }

    #[test]
    fn camelot_reference_points() {
        assert_eq!(
            MusicalKey::new(0, Mode::Major).format(KeyNotation::Camelot),
            "8B"
        );
        assert_eq!(
            MusicalKey::new(9, Mode::Minor).format(KeyNotation::Camelot),
            "8A"
        );
        assert_eq!(
            MusicalKey::new(7, Mode::Major).format(KeyNotation::Camelot),
            "9B"
        );
        assert_eq!(
            MusicalKey::new(5, Mode::Major).format(KeyNotation::Camelot),
            "7B"
        );
        assert_eq!(
            MusicalKey::new(11, Mode::Major).format(KeyNotation::Camelot),
            "1B"
        );
        assert_eq!(
            MusicalKey::new(8, Mode::Minor).format(KeyNotation::Camelot),
            "1A"
        );
    }

    #[test]
    fn open_key_reference_points() {
        assert_eq!(
            MusicalKey::new(0, Mode::Major).format(KeyNotation::OpenKey),
            "1d"
        );
        assert_eq!(
            MusicalKey::new(9, Mode::Minor).format(KeyNotation::OpenKey),
            "1m"
        );
        assert_eq!(
            MusicalKey::new(7, Mode::Major).format(KeyNotation::OpenKey),
            "2d"
        );
    }

    #[test]
    fn parse_all_notations_roundtrip() {
        for tonic in 0..12 {
            for mode in [Mode::Major, Mode::Minor] {
                let k = MusicalKey::new(tonic, mode);
                for n in [
                    KeyNotation::Camelot,
                    KeyNotation::OpenKey,
                    KeyNotation::Musical,
                ] {
                    assert_eq!(MusicalKey::parse(&k.format(n)), Some(k), "{k:?} {n:?}");
                }
            }
        }
        assert_eq!(
            MusicalKey::parse("F# minor"),
            Some(MusicalKey::new(6, Mode::Minor))
        );
        assert_eq!(MusicalKey::parse("x"), None);
    }

    #[test]
    fn distances() {
        let am = MusicalKey::parse("8A").unwrap();
        assert_eq!(am.camelot_distance(MusicalKey::parse("9A").unwrap()), 1);
        assert_eq!(am.camelot_distance(MusicalKey::parse("8B").unwrap()), 1);
        assert_eq!(am.camelot_distance(MusicalKey::parse("2A").unwrap()), 6);
        assert!(am.compatible().contains(&MusicalKey::parse("7A").unwrap()));
    }

    #[test]
    fn fuzzy_compatibility_ignores_the_letter() {
        let k = |s: &str| MusicalKey::parse(s).unwrap();
        assert!(k("8B").fuzzy_compatible(k("8A")));
        assert!(k("8B").fuzzy_compatible(k("9A")));
        assert!(k("8B").fuzzy_compatible(k("7B")));
        assert!(k("1A").fuzzy_compatible(k("12B")), "the wheel wraps");
        assert!(!k("8B").fuzzy_compatible(k("10B")));
        assert!(!k("8B").fuzzy_compatible(k("3A")));
    }

    #[test]
    fn key_sync_takes_the_smallest_compatible_shift() {
        let k = |s: &str| MusicalKey::parse(s).unwrap();
        let m = k("8B"); // C major
        // Already compatible: same, relative, neighbours of either letter.
        for f in ["8B", "8A", "9B", "9A", "7B", "7A"] {
            assert_eq!(k(f).key_sync_shift(0.0, m, 0.0), None, "{f}");
        }
        // Otherwise at most two semitones (the old key sync moved G to C by +5).
        assert_eq!(k("10B").key_sync_shift(0.0, m, 0.0), Some(-2)); // D → C
        assert_eq!(k("3B").key_sync_shift(0.0, m, 0.0), Some(-1)); // Db → C
        assert_eq!(k("5A").key_sync_shift(0.0, m, 0.0), Some(2)); // Cm: +2 → Dm = 7A
        assert_eq!(k("2B").key_sync_shift(0.0, m, 0.0), Some(1)); // F# → G = 9B
        for f in 0..12u8 {
            for mode in [Mode::Major, Mode::Minor] {
                let s = MusicalKey::new(f, mode).key_sync_shift(0.0, m, 0.0);
                assert!(s.is_none_or(|s| s.abs() <= 2));
            }
        }
        // The current shift counts: D shifted −2 is C, compatible.
        assert_eq!(k("10B").key_sync_shift(-2.0, m, 0.0), None);
        // Without keylock the tempo pitch counts: D at about −1.9 st is ~C.
        assert_eq!(k("10B").key_sync_shift(-1.9, m, 0.0), None);
        // D at +1.01 st sounds as ~Eb (5B): +2 → ~F (7B).
        assert_eq!(k("10B").key_sync_shift(1.01, m, 0.0), Some(2));
        // ... and so does the master's.
        assert_eq!(k("8B").key_sync_shift(0.0, m, 2.0), Some(2));
    }
}
