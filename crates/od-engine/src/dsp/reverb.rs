//! Dense stereo reverb for DJ mix: predelay, input diffusion and a
//! modulated 8-line Hadamard FDN. Wet output only.
//!
//! Shared by the Tempo FX reverb, the reverb tail and Channel FX SPACE
//! (and the reverb side of Auto). `room` keeps its old meaning: the
//! feedback of the former Freeverb combs, so every caller keeps its decay.

/// Predelay before the tank, so the dry transient stays in front.
const PREDELAY_S: f32 = 0.013;
/// Input diffusion allpasses (samples at 44.1 kHz), mutually prime.
const DIFFUSION: [usize; 4] = [149, 211, 307, 431];
const DIFFUSION_GAIN: f32 = 0.65;
/// FDN delay lines (samples at 44.1 kHz), mutually prime: ~29–72 ms.
const LINES: [usize; 8] = [1283, 1451, 1663, 1879, 2131, 2417, 2741, 3163];
/// Slow, decorrelated modulation of each line's read tap.
const LFO_HZ: [f32; 8] = [0.29, 0.37, 0.43, 0.53, 0.61, 0.67, 0.73, 0.83];
/// Modulation excursion in samples at 44.1 kHz.
const LFO_DEPTH: [f32; 8] = [7.0, 9.0, 6.0, 10.0, 8.0, 11.0, 7.0, 9.0];
/// Average length of the former Freeverb combs, in seconds: `room` is
/// turned into a decay time through it, so decays stay as before.
const REF_DELAY_S: f32 = 1409.75 / 44_100.0;
/// Gentle high-pass inside the feedback loop: no DC or sub build-up in
/// long tails, while the low-range warmth of SPACE stays.
const LOOP_HP_HZ: f32 = 65.0;
/// Upper bound of every line feedback.
const MAX_FEEDBACK: f32 = 0.994;
/// 1 / sqrt(8): orthonormal Hadamard mixing.
const HADAMARD_NORM: f32 = 0.353_553_39;
/// Input and output calibration, matched to the former Freeverb level.
const IN_GAIN: f32 = 0.5;
const OUT_GAIN: f32 = 0.450_8;
/// Below this, a state is flushed to zero (denormal safety).
const TINY: f32 = 1.0e-18;

#[inline]
fn flush(x: f32) -> f32 {
    if x.abs() < TINY { 0.0 } else { x }
}

/// Fixed delay (predelay).
struct Predelay {
    buf: Vec<f32>,
    idx: usize,
}

impl Predelay {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
        }
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let out = self.buf[self.idx];
        self.buf[self.idx] = x;
        self.idx += 1;
        if self.idx == self.buf.len() {
            self.idx = 0;
        }
        out
    }
    fn clear(&mut self) {
        self.buf.iter_mut().for_each(|v| *v = 0.0);
        self.idx = 0;
    }
}

/// Schroeder allpass for input diffusion.
struct Allpass {
    buf: Vec<f32>,
    idx: usize,
}

impl Allpass {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(2)],
            idx: 0,
        }
    }
    #[inline]
    fn process(&mut self, x: f32, g: f32) -> f32 {
        let v = self.buf[self.idx];
        let out = v - g * x;
        self.buf[self.idx] = flush(x + g * out);
        self.idx += 1;
        if self.idx == self.buf.len() {
            self.idx = 0;
        }
        out
    }
    fn clear(&mut self) {
        self.buf.iter_mut().for_each(|v| *v = 0.0);
        self.idx = 0;
    }
}

/// One FDN delay line with a modulated fractional read tap, a damping
/// low-pass and a high-pass in the loop.
struct Line {
    buf: Vec<f32>,
    idx: usize,
    /// Nominal delay in samples.
    delay: f32,
    /// Modulation excursion in samples.
    depth: f32,
    phase: f32,
    phase_inc: f32,
    lp: f32,
    hp: f32,
    gain: f32,
}

impl Line {
    fn new(k: usize, sample_rate: u32) -> Self {
        let scale = sample_rate as f32 / 44_100.0;
        let delay = (LINES[k] as f32 * scale).max(4.0);
        let depth = LFO_DEPTH[k] * scale;
        // Room for the longest modulated read plus the interpolation tap.
        let len = (delay + depth).ceil() as usize + 4;
        Self {
            buf: vec![0.0; len],
            idx: 0,
            delay,
            depth,
            phase: k as f32 * 0.785_398_2,
            phase_inc: std::f32::consts::TAU * LFO_HZ[k] / sample_rate.max(1) as f32,
            lp: 0.0,
            hp: 0.0,
            gain: 0.8,
        }
    }

    /// Reads the modulated tap (linear interpolation), then filters it.
    #[inline]
    fn read(&mut self, damp: f32, hp_coeff: f32) -> f32 {
        self.phase += self.phase_inc;
        if self.phase >= std::f32::consts::TAU {
            self.phase -= std::f32::consts::TAU;
        }
        let len = self.buf.len();
        let d = (self.delay + self.depth * self.phase.sin()).clamp(1.0, (len - 2) as f32);
        let mut rp = self.idx as f32 - d;
        if rp < 0.0 {
            rp += len as f32;
        }
        let i0 = (rp as usize).min(len - 1);
        let frac = rp - i0 as f32;
        let i1 = if i0 + 1 == len { 0 } else { i0 + 1 };
        let y = self.buf[i0] + (self.buf[i1] - self.buf[i0]) * frac;
        // Damping low-pass: highs decay faster than mids.
        self.lp = flush(y * (1.0 - damp) + self.lp * damp);
        // High-pass: one-pole low-pass subtracted.
        self.hp = flush(self.hp + hp_coeff * (self.lp - self.hp));
        self.lp - self.hp
    }

    #[inline]
    fn write(&mut self, x: f32) {
        self.buf[self.idx] = flush(x);
        self.idx += 1;
        if self.idx == self.buf.len() {
            self.idx = 0;
        }
    }

    fn clear(&mut self) {
        self.buf.iter_mut().for_each(|v| *v = 0.0);
        self.idx = 0;
        self.lp = 0.0;
        self.hp = 0.0;
    }
}

/// In-place Fast Walsh-Hadamard transform on 8 values, orthonormal.
#[inline]
fn hadamard8(v: &mut [f32; 8]) {
    let mut h = 1;
    while h < 8 {
        let mut i = 0;
        while i < 8 {
            for j in i..i + h {
                let a = v[j];
                let b = v[j + h];
                v[j] = a + b;
                v[j + h] = a - b;
            }
            i += h * 2;
        }
        h *= 2;
    }
    for x in v.iter_mut() {
        *x *= HADAMARD_NORM;
    }
}

pub struct Reverb {
    predelay: [Predelay; 2],
    diffusion: [Vec<Allpass>; 2],
    lines: Vec<Line>,
    hp_coeff: f32,
    /// `room` the line gains were computed for.
    gain_room: f32,
    /// Feedback of the former comb tank, 0.55 .. 0.99 (decay / room size).
    pub room: f32,
    /// High-frequency damping 0..1.
    pub damp: f32,
}

impl Reverb {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(1);
        let scale = sr as f32 / 44_100.0;
        let pre = ((PREDELAY_S * sr as f32) as usize).max(1);
        let diffusion = |spread: usize| -> Vec<Allpass> {
            DIFFUSION
                .iter()
                .map(|&t| Allpass::new(((t + spread) as f32 * scale) as usize))
                .collect()
        };
        let mut r = Self {
            predelay: [Predelay::new(pre), Predelay::new(pre + 3)],
            diffusion: [diffusion(0), diffusion(7)],
            lines: (0..8).map(|k| Line::new(k, sr)).collect(),
            hp_coeff: (1.0 - (-std::f32::consts::TAU * LOOP_HP_HZ / sr as f32).exp()).clamp(0.0, 1.0),
            gain_room: f32::NAN,
            room: 0.82,
            damp: 0.42,
        };
        r.update_gains();
        r
    }

    /// Line feedbacks so every line decays at the rate `room` gave the
    /// former combs: g = room^(delay / reference delay).
    fn update_gains(&mut self) {
        let room = if self.room.is_finite() {
            self.room.clamp(0.05, 0.9935)
        } else {
            0.82
        };
        if room == self.gain_room {
            return;
        }
        self.gain_room = room;
        for (k, line) in self.lines.iter_mut().enumerate() {
            // Ratio of delays is independent of the sample rate.
            let ratio = LINES[k] as f32 / (REF_DELAY_S * 44_100.0);
            line.gain = room.powf(ratio).min(MAX_FEEDBACK);
        }
    }

    /// Returns the wet signal for one input frame.
    #[inline]
    pub fn process(&mut self, frame: [f32; 2]) -> [f32; 2] {
        self.update_gains();
        let damp = if self.damp.is_finite() {
            self.damp.clamp(0.0, 0.95)
        } else {
            0.42
        };
        let mut xin = [0.0f32; 2];
        for ch in 0..2 {
            let mut v = self.predelay[ch].process(frame[ch]);
            for ap in &mut self.diffusion[ch] {
                v = ap.process(v, DIFFUSION_GAIN);
            }
            xin[ch] = v * IN_GAIN;
        }
        let mut taps = [0.0f32; 8];
        for (k, line) in self.lines.iter_mut().enumerate() {
            taps[k] = line.read(damp, self.hp_coeff);
        }
        let mut mixed = [0.0f32; 8];
        for k in 0..8 {
            mixed[k] = taps[k] * self.lines[k].gain;
        }
        hadamard8(&mut mixed);
        for (k, line) in self.lines.iter_mut().enumerate() {
            // Left feeds the even lines, right the odd ones, with sign
            // flips so the two channels excite different tank modes.
            let mut inj = if k % 2 == 0 { xin[0] } else { xin[1] };
            if matches!(k, 2 | 3 | 6 | 7) {
                inj = -inj;
            }
            line.write(inj + mixed[k]);
        }
        // Orthogonal sign patterns for left and right.
        let l = taps[0] - taps[1] + taps[2] - taps[3] + taps[4] - taps[5] + taps[6] - taps[7];
        let r = taps[0] + taps[1] - taps[2] - taps[3] - taps[4] - taps[5] + taps[6] + taps[7];
        [l * OUT_GAIN, r * OUT_GAIN]
    }

    pub fn clear(&mut self) {
        for p in &mut self.predelay {
            p.clear();
        }
        for ch in &mut self.diffusion {
            for ap in ch {
                ap.clear();
            }
        }
        for line in &mut self.lines {
            line.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_tail_is_finite_and_decays() {
        let mut reverb = Reverb::new(48_000);
        reverb.room = 0.95;
        let mut peak = 0.0f32;
        let mut late = 0.0f32;
        for i in 0..48_000 * 12 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let y = reverb.process([x, x]);
            assert!(y[0].is_finite() && y[1].is_finite());
            peak = peak.max(y[0].abs());
            if i > 48_000 * 10 {
                late = late.max(y[0].abs());
            }
        }
        assert!(peak > 0.01, "the tank produced a tail");
        assert!(late < peak * 0.01, "the tail decayed: {late} vs {peak}");
    }

    #[test]
    fn high_sample_rate_and_extreme_room_stay_bounded() {
        for sr in [44_100, 96_000, 192_000] {
            let mut reverb = Reverb::new(sr);
            reverb.room = 1.5;
            reverb.damp = 0.0;
            for i in 0..sr as usize {
                let x = if i % 4800 == 0 { 0.9 } else { 0.0 };
                let y = reverb.process([x, -x]);
                assert!(y[0].is_finite() && y[0].abs() < 8.0);
            }
        }
    }
}
