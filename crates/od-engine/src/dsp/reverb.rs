//! Dense stereo reverb for DJ mix: predelay, diffused tank, and a wet
//! high-pass so the tail stays out of the kick. Wet output only.

const COMB_TUNING: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS_TUNING: [usize; 4] = [556, 441, 341, 225];
const STEREO_SPREAD: usize = 23;
/// Predelay before the tank, so the dry transient stays in front.
const PREDELAY_S: f32 = 0.014;
/// Wet high-pass, keeps sub bass out of the tail.
const WET_HP_HZ: f32 = 140.0;

struct Comb {
    buf: Vec<f32>,
    idx: usize,
    filter: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
            filter: 0.0,
        }
    }
    #[inline]
    fn process(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.idx];
        // Low-pass in the feedback path: highs decay faster than mids.
        self.filter = out * (1.0 - damp) + self.filter * damp;
        self.buf[self.idx] = x + self.filter * feedback;
        self.idx += 1;
        if self.idx == self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

struct Allpass {
    buf: Vec<f32>,
    idx: usize,
}

impl Allpass {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
        }
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let b = self.buf[self.idx];
        let out = b - x;
        self.buf[self.idx] = x + b * 0.5;
        self.idx += 1;
        if self.idx == self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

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
}

/// One-pole high-pass.
struct Highpass {
    lp: f32,
    coeff: f32,
}

impl Highpass {
    fn new(freq: f32, sample_rate: u32) -> Self {
        let coeff = (1.0 - (-2.0 * std::f32::consts::PI * freq / sample_rate as f32).exp()).clamp(0.0, 1.0);
        Self { lp: 0.0, coeff }
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        self.lp += self.coeff * (x - self.lp);
        x - self.lp
    }
}

pub struct Reverb {
    combs: [Vec<Comb>; 2],
    allpasses: [Vec<Allpass>; 2],
    predelay: [Predelay; 2],
    in_hp: [Highpass; 2],
    wet_hp: [Highpass; 2],
    /// Feedback 0.7 .. 0.98 (room size).
    pub room: f32,
    /// High-frequency damping 0..1.
    pub damp: f32,
}

impl Reverb {
    pub fn new(sample_rate: u32) -> Self {
        let scale = sample_rate as f32 / 44_100.0;
        let pre = ((PREDELAY_S * sample_rate as f32) as usize).max(1);
        let mk = |spread: usize| -> (Vec<Comb>, Vec<Allpass>) {
            (
                COMB_TUNING
                    .iter()
                    .map(|&t| Comb::new(((t + spread) as f32 * scale) as usize))
                    .collect(),
                ALLPASS_TUNING
                    .iter()
                    .map(|&t| Allpass::new(((t + spread) as f32 * scale) as usize))
                    .collect(),
            )
        };
        let (cl, al) = mk(0);
        let (cr, ar) = mk(STEREO_SPREAD);
        Self {
            combs: [cl, cr],
            allpasses: [al, ar],
            predelay: [Predelay::new(pre), Predelay::new(pre + 3)],
            in_hp: [
                Highpass::new(WET_HP_HZ, sample_rate),
                Highpass::new(WET_HP_HZ, sample_rate),
            ],
            wet_hp: [
                Highpass::new(WET_HP_HZ, sample_rate),
                Highpass::new(WET_HP_HZ * 0.85, sample_rate),
            ],
            room: 0.82,
            damp: 0.42,
        }
    }

    /// Returns the wet signal for one input frame.
    #[inline]
    pub fn process(&mut self, frame: [f32; 2]) -> [f32; 2] {
        let mut delayed = [0.0f32; 2];
        for ch in 0..2 {
            let clean = self.in_hp[ch].process(frame[ch]);
            delayed[ch] = self.predelay[ch].process(clean);
        }
        // A little of the predelayed signal is the early reflection; the
        // tank supplies the later, denser tail.
        let input = (delayed[0] + delayed[1]) * 0.018;
        let mut out = [0.0f32; 2];
        for ch in 0..2 {
            let mut acc = 0.0;
            for c in &mut self.combs[ch] {
                acc += c.process(input, self.room, self.damp);
            }
            for a in &mut self.allpasses[ch] {
                acc = a.process(acc);
            }
            let wet = delayed[ch] * 0.22 + acc;
            out[ch] = self.wet_hp[ch].process(wet);
        }
        out
    }

    pub fn clear(&mut self) {
        for ch in 0..2 {
            for c in &mut self.combs[ch] {
                c.buf.iter_mut().for_each(|v| *v = 0.0);
                c.filter = 0.0;
            }
            for a in &mut self.allpasses[ch] {
                a.buf.iter_mut().for_each(|v| *v = 0.0);
            }
            self.predelay[ch].buf.iter_mut().for_each(|v| *v = 0.0);
            self.predelay[ch].idx = 0;
            self.in_hp[ch].lp = 0.0;
            self.wet_hp[ch].lp = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_tail_is_finite_and_highpassed() {
        let mut reverb = Reverb::new(48_000);
        let mut low = 0.0f32;
        let mut peak = 0.0f32;
        for i in 0..48_000 {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let y = reverb.process([x, x]);
            assert!(y[0].is_finite() && y[1].is_finite());
            peak = peak.max(y[0].abs());
            if i > 2_000 {
                // After the predelay and early tail, a running low estimate
                // of the wet signal should stay modest: the high-pass has
                // taken the sub energy out.
                low = low * 0.995 + y[0] * 0.005;
            }
        }
        assert!(peak > 0.01, "the tank produced a tail");
        assert!(low.abs() < 0.05, "wet tail kept too much low end: {low}");
    }
}
