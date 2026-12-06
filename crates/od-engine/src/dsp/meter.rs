//! Peak and VU (RMS) metering.

/// Published meter values (linear, 0..1+).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MeterReading {
    /// Peak with fast attack and ~20 dB/s fall-back.
    pub peak: f32,
    /// RMS with ~300 ms VU-like integration.
    pub rms: f32,
    /// Peak hold (falls after ~1.5 s).
    pub peak_hold: f32,
    /// Set once any sample exceeded 1.0; cleared by
    /// [`crate::Command::ResetClipIndicators`], or by itself once
    /// [`CLIP_HOLD`] has passed with no over (a latch that never clears
    /// tells the DJ nothing, see TECH-03b).
    pub clipped: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Meter {
    sr: f32,
    reading: MeterReading,
    mean_sq: f32,
    hold_frames: u32,
    /// Frames left before the clip lamp clears itself.
    clip_frames: u32,
}

/// How long the clip lamp stays lit after the last sample over full scale.
pub const CLIP_HOLD: f32 = 1.5;

impl Meter {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sr: sample_rate as f32,
            reading: MeterReading::default(),
            mean_sq: 0.0,
            hold_frames: 0,
            clip_frames: 0,
        }
    }

    /// Accounts one block of interleaved stereo.
    pub fn process(&mut self, buf: &[f32]) {
        let frames = buf.len() / 2;
        if frames == 0 {
            return;
        }
        let mut peak = 0f32;
        let mut sum_sq = 0f32;
        for &s in buf {
            let a = s.abs();
            peak = peak.max(a);
            sum_sq += s * s;
        }
        self.apply(peak, sum_sq / buf.len() as f32, frames);
    }

    /// Accounts one block given its peak and mean square directly.
    pub fn apply(&mut self, peak: f32, mean_sq: f32, frames: usize) {
        let dt = frames as f32 / self.sr;
        // VU: one-pole with 300 ms time constant on mean square.
        let a = (-dt / 0.3).exp();
        self.mean_sq = self.mean_sq * a + mean_sq * (1.0 - a);
        self.reading.rms = self.mean_sq.max(0.0).sqrt();
        // Peak: instant attack, 20 dB/s release.
        let fall = 10f32.powf(-20.0 * dt / 20.0);
        self.reading.peak = peak.max(self.reading.peak * fall);
        if peak >= self.reading.peak_hold {
            self.reading.peak_hold = peak;
            self.hold_frames = (self.sr * 1.5) as u32;
        } else if self.hold_frames > frames as u32 {
            self.hold_frames -= frames as u32;
        } else {
            self.reading.peak_hold = self.reading.peak;
        }
        if peak > 1.0 {
            self.reading.clipped = true;
            self.clip_frames = (self.sr * CLIP_HOLD) as u32;
        } else if self.clip_frames > 0 {
            self.clip_frames = self.clip_frames.saturating_sub(frames as u32);
            if self.clip_frames == 0 {
                self.reading.clipped = false;
            }
        }
    }

    pub fn reading(&self) -> MeterReading {
        self.reading
    }

    pub fn reset_clip(&mut self) {
        self.reading.clipped = false;
        self.clip_frames = 0;
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn frames(secs: f32) -> usize {
        (SR * secs) as usize
    }

    #[test]
    fn the_clip_lamp_clears_itself_after_the_hold() {
        let mut m = Meter::new(SR as u32);
        // One block over full scale lights it...
        m.apply(1.5, 0.5, frames(0.01));
        assert!(m.reading().clipped);
        // ...it stays lit while the hold has not run out...
        m.apply(0.2, 0.04, frames(0.5));
        assert!(m.reading().clipped);
        // ...and clears itself once it has (1.5 s with no over).
        m.apply(0.2, 0.04, frames(1.1));
        assert!(!m.reading().clipped);
    }

    #[test]
    fn a_new_over_restarts_the_hold() {
        let mut m = Meter::new(SR as u32);
        m.apply(2.0, 1.0, frames(0.01));
        m.apply(0.2, 0.04, frames(1.0));
        assert!(m.reading().clipped);
        m.apply(1.2, 0.8, frames(0.01));
        m.apply(0.2, 0.04, frames(1.0));
        assert!(m.reading().clipped);
        m.apply(0.2, 0.04, frames(0.6));
        assert!(!m.reading().clipped);
    }

    #[test]
    fn reset_clears_it_at_once() {
        let mut m = Meter::new(SR as u32);
        m.apply(1.9, 1.0, frames(0.01));
        assert!(m.reading().clipped);
        m.reset_clip();
        assert!(!m.reading().clipped);
        // The next block without an over must not bring it back.
        m.apply(0.2, 0.04, frames(0.1));
        assert!(!m.reading().clipped);
    }
}
