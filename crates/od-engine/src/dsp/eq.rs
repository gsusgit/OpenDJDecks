//! Three-band DJ equaliser.
//!
//! * **Isolator** (default): the signal is split by Linkwitz–Riley 24 dB/oct
//!   crossovers at 250 Hz and 2.5 kHz into three bands that sum back flat.
//!   Each band gain runs from full kill (−inf dB, gain exactly 0) through
//!   unity to +6 dB.
//! * **Classic**: low shelf / peaking mid / high shelf, −26 dB … +6 dB.
//!
//! Gains are smoothed per sample, so knob moves never click.

use super::biquad::{Biquad, Coeffs};
use super::smooth::Smoothed;

pub const LOW_CROSSOVER_HZ: f32 = 250.0;
pub const HIGH_CROSSOVER_HZ: f32 = 2500.0;
const BUTTERWORTH_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;
const CLASSIC_UPDATE: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EqMode {
    #[default]
    Isolator,
    Classic,
}

/// Maps a knob value in −1..=1 (0 = unity) to a linear isolator band gain.
/// −1 is a full kill (exactly 0), +1 is +6 dB.
pub fn knob_to_gain(knob: f32) -> f32 {
    let k = knob.clamp(-1.0, 1.0);
    if k <= -0.999 {
        0.0
    } else if k < 0.0 {
        // Cubic taper: −0.5 ≈ −18 dB, smoothly approaching −inf.
        let x = 1.0 + k;
        x * x * x
    } else {
        10f32.powf(k * 6.0 / 20.0)
    }
}

/// Classic EQ: −1 → −26 dB, 0 → 0 dB, +1 → +6 dB.
fn knob_to_db_classic(knob: f32) -> f32 {
    let k = knob.clamp(-1.0, 1.0);
    if k < 0.0 { k * 26.0 } else { k * 6.0 }
}

#[derive(Clone, Copy, Debug)]
struct Lr4 {
    a: Biquad,
    b: Biquad,
}

impl Lr4 {
    fn new(c: Coeffs) -> Self {
        Self {
            a: Biquad::new(c),
            b: Biquad::new(c),
        }
    }
    #[inline]
    fn process(&mut self, ch: usize, x: f32) -> f32 {
        let y = self.a.process(ch, x);
        self.b.process(ch, y)
    }
}

pub struct Eq3 {
    sr: f32,
    mode: EqMode,
    knobs: [f32; 3],
    /// Kill per band: the band is at its knob's −1 position while on, and
    /// back at the knob when released.
    kills: [bool; 3],
    gains: [Smoothed; 3],
    // isolator
    lp1: Lr4,
    hp1: Lr4,
    lp2: Lr4,
    hp2: Lr4,
    ap2: Biquad,
    // classic
    classic: [Biquad; 3],
    classic_counter: usize,
}

impl Eq3 {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as f32;
        let ramp = (sr * 0.01) as u32; // 10 ms
        Self {
            sr,
            mode: EqMode::Isolator,
            knobs: [0.0; 3],
            kills: [false; 3],
            gains: [Smoothed::new(1.0, ramp); 3],
            lp1: Lr4::new(Coeffs::lowpass(LOW_CROSSOVER_HZ, BUTTERWORTH_Q, sr)),
            hp1: Lr4::new(Coeffs::highpass(LOW_CROSSOVER_HZ, BUTTERWORTH_Q, sr)),
            lp2: Lr4::new(Coeffs::lowpass(HIGH_CROSSOVER_HZ, BUTTERWORTH_Q, sr)),
            hp2: Lr4::new(Coeffs::highpass(HIGH_CROSSOVER_HZ, BUTTERWORTH_Q, sr)),
            ap2: Biquad::new(Coeffs::allpass(HIGH_CROSSOVER_HZ, BUTTERWORTH_Q, sr)),
            classic: [Biquad::new(Coeffs::IDENTITY); 3],
            classic_counter: 0,
        }
    }

    pub fn set_mode(&mut self, mode: EqMode) {
        if mode != self.mode {
            self.mode = mode;
            for i in 0..3 {
                self.gains[i].reset(self.target_for(self.effective(i)));
            }
            self.classic_counter = 0;
        }
    }

    fn target_for(&self, knob: f32) -> f32 {
        match self.mode {
            EqMode::Isolator => knob_to_gain(knob),
            EqMode::Classic => knob_to_db_classic(knob),
        }
    }

    /// The knob value band `band` works at: −1 while killed.
    fn effective(&self, band: usize) -> f32 {
        if self.kills[band] { -1.0 } else { self.knobs[band] }
    }

    /// Sets band `band` (0 = low, 1 = mid, 2 = high) to a knob value −1..=1.
    pub fn set_band(&mut self, band: usize, knob: f32) {
        if band < 3 {
            self.knobs[band] = knob;
            let t = self.target_for(self.effective(band));
            self.gains[band].set(t);
        }
    }

    /// Kills band `band` (isolator: silent; classic EQ: −26 dB) or releases
    /// it back to its knob. The change is smoothed like a knob move.
    pub fn set_kill(&mut self, band: usize, on: bool) {
        if band < 3 {
            self.kills[band] = on;
            let t = self.target_for(self.effective(band));
            self.gains[band].set(t);
        }
    }

    pub fn kills(&self) -> [bool; 3] {
        self.kills
    }

    pub fn is_flat(&self) -> bool {
        // A 12-bit controller at its centre rests one step below zero
        // (1/4095). Treat that neighbourhood as centre: the isolator is an
        // allpass even at unity, and its sample peaks sit above the input.
        const CENTRE: f32 = 0.01;
        if self.kills.iter().any(|&killed| killed) {
            return false;
        }
        self.gains.iter().all(|g| g.is_settled())
            && self.knobs.iter().all(|k| k.abs() <= CENTRE)
    }

    /// Processes interleaved stereo in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        match self.mode {
            EqMode::Isolator => {
                for f in buf.as_chunks_mut::<2>().0 {
                    let gl = self.gains[0].next();
                    let gm = self.gains[1].next();
                    let gh = self.gains[2].next();
                    for (ch, s) in f.iter_mut().enumerate() {
                        let x = *s;
                        let low = self.ap2.process(ch, self.lp1.process(ch, x));
                        let rest = self.hp1.process(ch, x);
                        let mid = self.lp2.process(ch, rest);
                        let high = self.hp2.process(ch, rest);
                        *s = gl * low + gm * mid + gh * high;
                    }
                }
            }
            EqMode::Classic => {
                for f in buf.as_chunks_mut::<2>().0 {
                    if self.classic_counter == 0 {
                        let (l, m, h) = (
                            self.gains[0].current(),
                            self.gains[1].current(),
                            self.gains[2].current(),
                        );
                        self.classic[0].c = Coeffs::low_shelf(100.0, l, self.sr);
                        self.classic[1].c = Coeffs::peaking(1000.0, 0.7, m, self.sr);
                        self.classic[2].c = Coeffs::high_shelf(8000.0, h, self.sr);
                    }
                    self.classic_counter = (self.classic_counter + 1) % CLASSIC_UPDATE;
                    for g in &mut self.gains {
                        g.next();
                    }
                    for (ch, s) in f.iter_mut().enumerate() {
                        let mut x = *s;
                        for b in &mut self.classic {
                            x = b.process(ch, x);
                        }
                        *s = x;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone_gain(eq: &mut Eq3, freq: f32, sr: u32) -> f32 {
        let n = sr as usize;
        let mut buf: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = (2.0 * std::f32::consts::PI * freq * i as f32 / sr as f32).sin();
                [v, v]
            })
            .collect();
        eq.process(&mut buf);
        let tail = &buf[n..]; // second half
        let rms_out = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
        rms_out / std::f32::consts::FRAC_1_SQRT_2
    }

    #[test]
    fn centre_within_a_controller_step_is_flat() {
        let mut eq = Eq3::new(48_000);
        // MX2 centre: 12-bit 2047 of 4095, one step below zero.
        let centre = -1.0 / 4095.0;
        for band in 0..3 {
            eq.set_band(band, centre);
        }
        let mut settle = vec![0.0f32; 48_000 / 50 * 2];
        eq.process(&mut settle);
        assert!(eq.is_flat(), "controller centre should leave the EQ flat");
        eq.set_band(1, 0.05);
        assert!(!eq.is_flat(), "a moved knob is not flat");
        eq.set_band(1, centre);
        eq.set_kill(0, true);
        assert!(!eq.is_flat(), "a kill is not flat");
    }

    #[test]
    fn isolator_flat_at_unity() {
        for f in [40.0, 250.0, 1000.0, 2500.0, 8000.0] {
            let mut eq = Eq3::new(48_000);
            let g = tone_gain(&mut eq, f, 48_000);
            assert!((20.0 * g.log10()).abs() < 0.1, "f={f} gain={g}");
        }
    }

    #[test]
    fn isolator_kills() {
        // Low and high kills reach > 40 dB one band-width away from the
        // crossover. The mid band is only a decade wide, so with 24 dB/oct
        // slopes the attenuation at its centre is ~35 dB.
        for (band, f, min_db) in [
            (0usize, 50.0f32, 40.0),
            (1, 790.0, 30.0),
            (2, 12_000.0, 40.0),
        ] {
            let mut eq = Eq3::new(48_000);
            eq.set_band(band, -1.0);
            let g = tone_gain(&mut eq, f, 48_000);
            let db = 20.0 * g.log10();
            assert!(db < -min_db, "band {band} at {f} Hz only {db} dB");
        }
    }

    #[test]
    fn kill_silences_the_band_and_release_returns_to_the_knob() {
        let mut eq = Eq3::new(48_000);
        eq.set_band(0, 0.5);
        eq.set_kill(0, true);
        assert_eq!(eq.kills(), [true, false, false]);
        let killed = 20.0 * tone_gain(&mut eq, 50.0, 48_000).log10();
        assert!(killed < -40.0, "low kill only {killed} dB");
        // The other bands are untouched.
        let mid = 20.0 * tone_gain(&mut eq, 1000.0, 48_000).log10();
        assert!(mid.abs() < 0.5, "mid moved to {mid} dB");
        // Moving the knob while killed changes nothing audible ...
        eq.set_band(0, 1.0);
        let still = 20.0 * tone_gain(&mut eq, 50.0, 48_000).log10();
        assert!(still < -40.0, "kill gave way to the knob: {still} dB");
        // ... and the release goes to the knob's value (+6 dB).
        eq.set_kill(0, false);
        let back = 20.0 * tone_gain(&mut eq, 50.0, 48_000).log10();
        assert!((back - 6.0).abs() < 0.5, "released to {back} dB");
    }

    #[test]
    fn classic_kill_is_the_knobs_floor() {
        let mut eq = Eq3::new(48_000);
        eq.set_mode(EqMode::Classic);
        eq.set_kill(2, true);
        let db = 20.0 * tone_gain(&mut eq, 16_000.0, 48_000).log10();
        assert!(db < -20.0, "classic high kill only {db} dB");
    }
}
