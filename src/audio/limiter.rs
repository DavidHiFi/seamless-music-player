//! The peak limiter, the last stage before the device. It sees a few
//! milliseconds ahead, so it turns the sound down smoothly before a peak
//! arrives instead of flattening the peak itself. That is what lets 100% be
//! loud without sounding crushed. All storage is fixed when it is made:
//! nothing is allocated in the device callback.

/// The highest level that leaves the player (a little under full scale, so
/// the device's own converter has room between samples).
pub const CEILING: f32 = 0.97;

/// How far ahead it looks, and how long it holds a lower level. The hold
/// covers half a wave of deep bass, so a bass note is not bent by the level
/// moving inside every wave.
const LOOK_MS: f32 = 5.0;
const HOLD_MS: f32 = 14.0;
const RELEASE_MS: f32 = 150.0;

pub struct Limiter {
    channels: usize,
    /// Frames looked ahead (1 means none) and frames the level is held for.
    look: usize,
    hold: usize,
    release: f32,
    /// Audio waiting for its level: `look - 1` frames.
    delay: Vec<f32>,
    delay_at: usize,
    /// The lowest wanted level over the last `hold` frames: a falling list of
    /// (frame, level), kept in a ring.
    low: Vec<(u64, f32)>,
    low_head: usize,
    low_len: usize,
    frame: u64,
    env: f32,
    /// The last `look` levels, averaged so the level moves in a slope.
    levels: Vec<f32>,
    level_at: usize,
    level_sum: f64,
    /// Silent frames in a row: once everything inside is silence it can rest.
    quiet: usize,
}

impl Limiter {
    pub fn new(rate: u32, channels: usize) -> Limiter {
        let frames = |ms: f32| ((rate.max(1) as f32 * ms / 1000.0) as usize).max(1);
        Limiter::with(rate, channels, frames(LOOK_MS), frames(HOLD_MS))
    }

    /// `look` of 1 works sample by sample with no delay.
    pub fn with(rate: u32, channels: usize, look: usize, hold: usize) -> Limiter {
        let channels = channels.max(1);
        let look = look.max(1);
        let hold = hold.max(look);
        Limiter {
            channels,
            look,
            hold,
            release: 1.0 - (-1000.0f32 / (RELEASE_MS * rate.max(1) as f32)).exp(),
            delay: vec![0.0; (look - 1) * channels],
            delay_at: 0,
            low: vec![(0, 1.0); hold],
            low_head: 0,
            low_len: 0,
            frame: 0,
            env: 1.0,
            levels: vec![1.0; look],
            level_at: 0,
            level_sum: look as f64,
            quiet: 0,
        }
    }

    /// The lowest wanted level over the last `hold` frames, `want` included.
    fn lowest(&mut self, want: f32) -> f32 {
        let cap = self.hold;
        // Anything that has left the window goes from the front.
        while self.low_len > 0 && self.low[self.low_head].0 + cap as u64 <= self.frame {
            self.low_head = (self.low_head + 1) % cap;
            self.low_len -= 1;
        }
        // Anything higher than the newcomer can never be the lowest again.
        while self.low_len > 0 {
            let last = (self.low_head + self.low_len - 1) % cap;
            if self.low[last].1 < want {
                break;
            }
            self.low_len -= 1;
        }
        let at = (self.low_head + self.low_len) % cap;
        self.low[at] = (self.frame, want);
        self.low_len += 1;
        self.frame += 1;
        self.low[self.low_head].1
    }

    /// Raise interleaved audio by `gain` and keep it under the ceiling. Every
    /// channel gets the same level, so left and right never shift. Returns
    /// the samples that still came out past full scale (it should be none).
    pub fn process(&mut self, data: &mut [f32], gain: f32) -> u64 {
        let ch = self.channels;
        let mut over = 0u64;
        for frame in data.chunks_exact_mut(ch) {
            let mut peak = 0.0f32;
            for s in frame.iter_mut() {
                // A broken file can decode to a number that is not a number.
                *s = if s.is_finite() { *s * gain } else { 0.0 };
                peak = peak.max(s.abs());
            }
            if peak == 0.0 {
                if self.quiet >= self.look {
                    continue;
                }
                self.quiet += 1;
            } else {
                self.quiet = 0;
            }
            let want = if peak > CEILING { CEILING / peak } else { 1.0 };
            let low = self.lowest(want);
            if low < self.env {
                self.env = low;
            } else {
                self.env += (low - self.env) * self.release;
            }
            let old = std::mem::replace(&mut self.levels[self.level_at], self.env);
            self.level_sum += self.env as f64 - old as f64;
            self.level_at += 1;
            if self.level_at == self.look {
                self.level_at = 0;
                // Start the running sum afresh so rounding never builds up.
                self.level_sum = self.levels.iter().map(|&v| v as f64).sum();
            }
            let level = (self.level_sum / self.look as f64) as f32;
            for (c, s) in frame.iter_mut().enumerate() {
                let x = if self.look > 1 { std::mem::replace(&mut self.delay[self.delay_at + c], *s) } else { *s };
                let y = x * level;
                if y.abs() > 1.0 {
                    over += 1;
                }
                *s = y.clamp(-1.0, 1.0);
            }
            if self.look > 1 {
                self.delay_at += ch;
                if self.delay_at == self.delay.len() {
                    self.delay_at = 0;
                }
            }
        }
        over
    }

    /// The level it is holding right now: 1 when it is doing nothing.
    #[cfg(test)]
    pub fn level(&self) -> f32 {
        self.env
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, amp: f64, frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let v = (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / 48_000.0).sin()) as f32;
                [v, v]
            })
            .collect()
    }

    /// How much of a tone is not the tone any more, 0 to 1.
    fn distortion(s: &[f32], freq: f64) -> f64 {
        let x: Vec<f64> = s.chunks(2).map(|f| f[0] as f64).collect();
        let w = 2.0 * std::f64::consts::PI * freq / 48_000.0;
        let n = x.len() as f64;
        let a = x.iter().enumerate().map(|(i, v)| v * (w * i as f64).sin()).sum::<f64>() * 2.0 / n;
        let b = x.iter().enumerate().map(|(i, v)| v * (w * i as f64).cos()).sum::<f64>() * 2.0 / n;
        let rest = x
            .iter()
            .enumerate()
            .map(|(i, v)| (v - a * (w * i as f64).sin() - b * (w * i as f64).cos()).powi(2))
            .sum::<f64>();
        (rest / x.iter().map(|v| v * v).sum::<f64>()).sqrt()
    }

    #[test]
    fn quiet_audio_is_only_raised_and_delayed() {
        let mut l = Limiter::new(48_000, 2);
        let d = (l.look - 1) * 2;
        let src = tone(440.0, 0.3, 4800);
        let mut s = src.clone();
        assert_eq!(l.process(&mut s, 1.5), 0);
        for i in d..s.len() {
            assert!((s[i] - src[i - d] * 1.5).abs() < 1e-5, "sample {i}: {} for {}", s[i], src[i - d]);
        }
    }

    #[test]
    fn no_peak_gets_past_the_ceiling() {
        // Sudden full-level hits out of near silence, boosted hard, fed in
        // the odd sizes a device asks for.
        let mut l = Limiter::new(48_000, 2);
        let mut seed = 7u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        for block in 0..400 {
            let frames = 1 + (rnd() * 700.0) as usize;
            let amp = if block % 5 == 0 { 1.4 } else { 0.05 };
            let mut s: Vec<f32> = (0..frames * 2).map(|_| (rnd() * 2.0 - 1.0) * amp).collect();
            assert_eq!(l.process(&mut s, 5.6), 0);
            assert!(s.iter().all(|v| v.abs() <= CEILING + 1e-4), "a peak got through in block {block}");
        }
    }

    #[test]
    fn a_boosted_tone_stays_clean() {
        // The old guards bent this; the level should now hold still instead.
        for freq in [50.0, 100.0, 1000.0] {
            let mut l = Limiter::new(48_000, 2);
            let mut s = tone(freq, 0.9, 96_000);
            l.process(&mut s, 5.6);
            let d = distortion(&s[96_000..], freq);
            assert!(d < 0.005, "{freq} Hz is {:.2}% distorted", d * 100.0);
        }
    }

    #[test]
    fn the_level_comes_back_after_a_loud_moment() {
        let mut l = Limiter::new(48_000, 2);
        l.process(&mut tone(1000.0, 1.0, 2400), 4.0);
        let held = l.level();
        assert!(held < 0.3);
        l.process(&mut tone(1000.0, 0.01, 48_000), 4.0);
        assert!(l.level() > 0.99, "stuck at {}", l.level());
    }

    #[test]
    fn silence_flushes_the_tail_then_rests() {
        let mut l = Limiter::new(48_000, 2);
        let mut s = vec![0.5f32; 20];
        l.process(&mut s, 1.0);
        assert!(s.iter().all(|&v| v == 0.0), "the first frames wait their turn");
        let mut z = vec![0.0f32; 2 * l.look];
        l.process(&mut z, 1.0);
        assert_eq!(z.iter().filter(|&&v| v == 0.5).count(), 20, "the tail was lost");
        let mut more = vec![0.0f32; 2 * l.look];
        l.process(&mut more, 1.0);
        assert!(more.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn a_broken_sample_does_not_stick() {
        let mut l = Limiter::new(48_000, 1);
        l.process(&mut [f32::NAN, f32::INFINITY, 0.2], 1.0);
        let mut s = vec![0.2f32; 2000];
        l.process(&mut s, 1.0);
        assert!((s[1999] - 0.2).abs() < 1e-6);
    }
}
