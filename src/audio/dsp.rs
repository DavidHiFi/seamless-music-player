//! The dsp stage: ReplayGain on the decode thread, and the 10-band peaking
//! EQ with its preamp in the device callback (so every change is heard on
//! the next buffer), plus the crossfade curve. Nothing here guards against
//! peaks: boosted samples may pass full scale and the limiter, the last stage
//! before the device, brings them down as a whole.

use crate::audio::limiter::Limiter;

/// The 10 classic bands, 31 Hz to 16 kHz.
pub const EQ_BANDS: [f64; 10] =
    [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

const EQ_Q: f64 = 1.41;

/// One peaking biquad per band per channel, direct form 1 in f64.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Biquad {
    fn peaking(freq: f64, gain_db: f64, q: f64, rate: f64) -> Biquad {
        let a = 10.0f64.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f64::consts::PI * freq / rate;
        let (s, c) = w0.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        Biquad {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * c) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * c) / a0,
            a2: (1.0 - alpha / a) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    #[inline]
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// The decode-side stage: ReplayGain only. The EQ and the preamp run in
/// the device callback (`LiveEq`) so a change is heard at once.
pub struct Dsp {
    rg_mode: String,
    rg_track: Option<f64>,
    rg_album: Option<f64>,
}

impl Dsp {
    pub fn new() -> Dsp {
        Dsp { rg_mode: "off".into(), rg_track: None, rg_album: None }
    }

    pub fn set_replaygain(&mut self, mode: &str) {
        self.rg_mode = mode.to_string();
    }

    /// Per-track gains from the decoder.
    pub fn set_rg_gains(&mut self, track: Option<f64>, album: Option<f64>) {
        self.rg_track = track;
        self.rg_album = album;
    }

    fn rg_gain_db(&self) -> f64 {
        let g = match self.rg_mode.as_str() {
            "track" => self.rg_track,
            "album" => self.rg_album.or(self.rg_track),
            _ => None,
        };
        g.unwrap_or(0.0).clamp(-24.0, 24.0)
    }

    /// Process one interleaved stereo chunk in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        let rg = 10.0f64.powf(self.rg_gain_db() / 20.0);
        if (rg - 1.0).abs() <= 1e-4 {
            return;
        }
        for s in samples.iter_mut() {
            *s = (*s as f64 * rg) as f32;
        }
    }
}

/// What the EQ should do: bands on or off, the ten band gains, and the
/// preamp, which works even with the bands off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqSpec {
    pub enabled: bool,
    pub gains: [f64; 10],
    pub preamp_db: f64,
}

impl EqSpec {
    /// Clamp page values into range: bands to +-12 dB, preamp to +-15 dB.
    pub fn new(enabled: bool, gains: &[f64], preamp_db: f64) -> EqSpec {
        let mut g = [0.0f64; 10];
        for (i, v) in gains.iter().take(10).enumerate() {
            g[i] = if v.is_finite() { v.clamp(-12.0, 12.0) } else { 0.0 };
        }
        let preamp_db = if preamp_db.is_finite() { preamp_db.clamp(-15.0, 15.0) } else { 0.0 };
        EqSpec { enabled, gains: g, preamp_db }
    }
}

/// The live EQ settings shared by the player and every output stream. A
/// change bumps the version; the device callback picks it up on its next
/// buffer (a few milliseconds), without ever waiting on the lock.
pub struct EqControl {
    spec: std::sync::Mutex<EqSpec>,
    version: std::sync::atomic::AtomicU64,
    /// How far every song is raised before the limiter, f32 bits.
    makeup: std::sync::atomic::AtomicU32,
}

/// The overall loudness: "off" plays songs as they were made, "normal" adds
/// 3 dB and "loud" 6 dB.
pub fn makeup_gain(mode: &str) -> f32 {
    let db: f32 = match mode {
        "off" => 0.0,
        "loud" => 6.0,
        _ => 3.0,
    };
    10.0f32.powf(db / 20.0)
}

impl EqControl {
    pub fn new(spec: EqSpec) -> EqControl {
        EqControl {
            spec: std::sync::Mutex::new(spec),
            version: std::sync::atomic::AtomicU64::new(1),
            makeup: std::sync::atomic::AtomicU32::new(1.0f32.to_bits()),
        }
    }

    pub fn set_loudness(&self, mode: &str) {
        self.makeup.store(makeup_gain(mode).to_bits(), std::sync::atomic::Ordering::Relaxed);
    }

    pub fn makeup(&self) -> f32 {
        f32::from_bits(self.makeup.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub fn set(&self, spec: EqSpec) {
        *self.spec.lock().unwrap() = spec;
        self.version.fetch_add(1, std::sync::atomic::Ordering::Release);
    }

    pub fn get(&self) -> EqSpec {
        *self.spec.lock().unwrap()
    }

    pub fn set_preamp(&self, preamp_db: f64) {
        let mut s = self.get();
        s = EqSpec::new(s.enabled, &s.gains, preamp_db);
        self.set(s);
    }
}

/// Most channels a device stream gets EQ filters for (7.1).
pub const MAX_CH: usize = 8;

/// The EQ as the device callback runs it: one peaking filter per band per
/// channel at the device's own rate, fixed storage, no allocation. A new
/// setting swaps the filter shapes but keeps their memory, so a slider move
/// is heard straight away without a click.
pub struct LiveEq {
    version: u64,
    rate: f64,
    /// Channels in the stream, and how many of them get filters (the first
    /// eight; wider layouts only carry sound on the front pair anyway).
    stride: usize,
    channels: usize,
    spec: EqSpec,
    on: bool,
    bands: [bool; 10],
    gain: f64,
    filters: [[Biquad; MAX_CH]; 10],
    pub limiter: Limiter,
}

impl LiveEq {
    pub fn new(rate: u32, channels: usize) -> LiveEq {
        LiveEq {
            version: 0,
            rate: rate.max(1) as f64,
            stride: channels.max(1),
            channels: channels.clamp(1, MAX_CH),
            spec: EqSpec::new(false, &[0.0; 10], 0.0),
            on: false,
            bands: [false; 10],
            gain: 1.0,
            filters: [[Biquad::default(); MAX_CH]; 10],
            limiter: Limiter::new(rate, channels),
        }
    }

    /// Pick up a newer setting. Never blocks: if the player is writing it
    /// right now, the next buffer tries again.
    pub fn sync(&mut self, ctl: &EqControl) {
        let v = ctl.version.load(std::sync::atomic::Ordering::Acquire);
        if v == self.version {
            return;
        }
        if let Ok(spec) = ctl.spec.try_lock() {
            let spec = *spec;
            self.version = v;
            self.apply(spec);
        }
    }

    /// Work out the filter shapes for `spec` at this stream's rate.
    pub fn apply(&mut self, spec: EqSpec) {
        let was_on = self.on;
        self.spec = spec;
        // The preamp ("loudness boost") applies whether the bands are on or not.
        self.gain = 10.0f64.powf(spec.preamp_db / 20.0);
        let nyq = self.rate / 2.0;
        for (b, &f) in EQ_BANDS.iter().enumerate() {
            // A band at or above the device's top frequency cannot be shaped.
            let live = spec.enabled && spec.gains[b].abs() > 1e-6 && f < nyq * 0.95;
            let fresh = live && !self.bands[b];
            self.bands[b] = live;
            if live {
                let shape = Biquad::peaking(f, spec.gains[b], EQ_Q, self.rate);
                for c in 0..MAX_CH {
                    let st = &mut self.filters[b][c];
                    if fresh {
                        // A band that was resting starts from silence.
                        *st = Biquad::default();
                    }
                    st.b0 = shape.b0;
                    st.b1 = shape.b1;
                    st.b2 = shape.b2;
                    st.a1 = shape.a1;
                    st.a2 = shape.a2;
                }
            }
        }
        self.on = self.bands.iter().any(|&b| b) || (self.gain - 1.0).abs() > 1e-6;
        if self.on && !was_on {
            // Switching on starts from silence in every filter: no thump
            // from old memory.
            for band in &mut self.filters {
                for st in band.iter_mut() {
                    st.x1 = 0.0;
                    st.x2 = 0.0;
                    st.y1 = 0.0;
                    st.y2 = 0.0;
                }
            }
        }
    }

    /// True when the EQ changes the sound at all.
    #[cfg(test)]
    pub fn active(&self) -> bool {
        self.on
    }

    /// Process interleaved samples in place: preamp, then the live bands.
    pub fn process(&mut self, data: &mut [f32]) {
        if !self.on {
            return;
        }
        for frame in data.chunks_exact_mut(self.stride) {
            for (c, s) in frame.iter_mut().take(self.channels).enumerate() {
                let mut x = *s as f64 * self.gain;
                for b in 0..10 {
                    if self.bands[b] {
                        x = self.filters[b][c].run(x);
                    }
                }
                *s = x as f32;
            }
        }
    }

    /// The level change, in dB, a steady tone at `freq` gets from the
    /// current shapes (preamp included).
    #[cfg(test)]
    pub fn response_db(&self, freq: f64) -> f64 {
        let w = 2.0 * std::f64::consts::PI * freq / self.rate;
        let mut db = 20.0 * self.gain.log10();
        for b in 0..10 {
            if !self.bands[b] {
                continue;
            }
            let q = &self.filters[b][0];
            let (c1, s1) = (w.cos(), -w.sin());
            let (c2, s2) = ((2.0 * w).cos(), -(2.0 * w).sin());
            let num = (q.b0 + q.b1 * c1 + q.b2 * c2, q.b1 * s1 + q.b2 * s2);
            let den = (1.0 + q.a1 * c1 + q.a2 * c2, q.a1 * s1 + q.a2 * s2);
            let mag = ((num.0 * num.0 + num.1 * num.1) / (den.0 * den.0 + den.1 * den.1)).sqrt();
            db += 20.0 * mag.log10();
        }
        db
    }
}

/// Equal-power crossfade gains for progress t in 0..1: the outgoing track
/// fades as cos, the incoming as sin, so loudness stays even.
pub fn crossfade_gains(t: f64) -> (f64, f64) {
    let t = t.clamp(0.0, 1.0);
    let half = t * std::f64::consts::FRAC_PI_2;
    (half.cos(), half.sin())
}

/// Convert interleaved samples with `from` channels to stereo. Mono is
/// copied to both sides. Wider files follow the usual Windows order (front
/// left, front right, centre, bass, then back and side pairs): the front pair
/// goes straight through, the centre and every surround pair are added at
/// -3 dB to their own side, and the bass channel is left out, as the ITU
/// fold-down does. The sum is scaled so a full-level mix cannot clip.
pub fn to_stereo(samples: &[f32], from: usize) -> Vec<f32> {
    const HALF_POWER: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match from {
        2 => samples.to_vec(),
        1 => samples.iter().flat_map(|&s| [s, s]).collect(),
        n if n > 2 => {
            // Per channel: (left gain, right gain).
            let gains: Vec<(f32, f32)> = (0..n)
                .map(|c| match c {
                    0 => (1.0, 0.0),
                    1 => (0.0, 1.0),
                    2 => (HALF_POWER, HALF_POWER),
                    3 if n >= 6 => (0.0, 0.0),
                    c if c % 2 == 0 => (HALF_POWER, 0.0),
                    _ => (0.0, HALF_POWER),
                })
                .collect();
            let norm = 1.0 / gains.iter().map(|g| g.0).sum::<f32>().max(1.0);
            let frames = samples.len() / n;
            let mut out = Vec::with_capacity(frames * 2);
            for f in 0..frames {
                let (mut l, mut r) = (0.0f32, 0.0f32);
                for (c, g) in gains.iter().enumerate() {
                    let v = samples[f * n + c];
                    l += v * g.0;
                    r += v * g.1;
                }
                out.push(l * norm);
                out.push(r * norm);
            }
            out
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod downmix_tests {
    use super::to_stereo;

    #[test]
    fn surround_folds_to_the_right_sides() {
        // 5.1: FL FR FC LFE BL BR
        let left_only = to_stereo(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0], 6);
        assert!(left_only[0] > 0.0 && left_only[1] == 0.0);
        let centre = to_stereo(&[0.0, 0.0, 1.0, 0.0, 0.0, 0.0], 6);
        assert!((centre[0] - centre[1]).abs() < 1e-6 && centre[0] > 0.0);
        let bass = to_stereo(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], 6);
        assert_eq!(bass, vec![0.0, 0.0]);
        let back_right = to_stereo(&[0.0, 0.0, 0.0, 0.0, 0.0, 1.0], 6);
        assert!(back_right[0] == 0.0 && back_right[1] > 0.0);
        let full = to_stereo(&[1.0; 6], 6);
        assert!(full[0] <= 1.0 + 1e-6 && full[1] <= 1.0 + 1e-6);
    }
}

/// Interleave stereo into `channels` output channels: mono averages, two
/// copies through, wider layouts keep the front pair silent elsewhere.
pub fn from_stereo(samples: &[f32], channels: usize) -> Vec<f32> {
    match channels {
        1 => samples.chunks(2).map(|c| (c[0] + c.get(1).copied().unwrap_or(0.0)) * 0.5).collect(),
        2 => samples.to_vec(),
        n => {
            let frames = samples.len() / 2;
            let mut out = vec![0.0f32; frames * n];
            for f in 0..frames {
                out[f * n] = samples[f * 2];
                out[f * n + 1] = samples[f * 2 + 1];
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_tone(band: usize, gain_db: f64, freq: f64) -> f64 {
        let rate = 44100.0;
        let mut eq = LiveEq::new(44100, 2);
        eq.apply(EqSpec::new(true, &{ let mut g = [0.0; 10]; g[band] = gain_db; g }, 0.0));
        let n = 44100; // one second settles any transient
        // Interleaved stereo, the same tone on both sides.
        let mut s: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = ((2.0 * std::f64::consts::PI * freq * i as f64 / rate).sin() * 0.1) as f32;
                [v, v]
            })
            .collect();
        eq.process(&mut s);
        // Peak of the second half, past the settle.
        s[n..].iter().fold(0.0f64, |m, &v| m.max(v.abs() as f64)) * 10.0
    }

    #[test]
    fn eq_flat_is_flat() {
        let mut eq = LiveEq::new(44100, 2);
        eq.apply(EqSpec::new(true, &[0.0; 10], 0.0));
        assert!(!eq.active(), "a flat EQ should not touch the sound");
        let mut s = vec![0.25f32; 4800];
        eq.process(&mut s);
        for v in s {
            assert!((v as f64 - 0.25).abs() < 1e-6, "flat EQ changed the level");
        }
    }

    #[test]
    fn eq_band_boosts() {
        // +12 dB at 1 kHz should land near x4 (12 dB) on a 1 kHz tone.
        let peak = run_tone(5, 12.0, 1000.0);
        assert!((peak - 4.0).abs() < 0.5, "1k boost gave {peak}");
    }

    #[test]
    fn eq_band_neighbours_stay_low() {
        // A 1 kHz tone through a +12 dB boost at 31 Hz barely moves.
        let peak = run_tone(0, 12.0, 1000.0);
        assert!(peak < 1.3, "31 Hz band leaked into 1 kHz: {peak}");
    }

    #[test]
    fn eq_peak_lands_on_the_band_at_every_rate() {
        // Each band's own centre gets its full gain, whatever the device rate.
        for rate in [44_100u32, 48_000, 96_000, 192_000] {
            for (b, &f) in EQ_BANDS.iter().enumerate() {
                let mut eq = LiveEq::new(rate, 2);
                let mut g = [0.0; 10];
                g[b] = 6.0;
                eq.apply(EqSpec::new(true, &g, 0.0));
                let db = eq.response_db(f);
                assert!((db - 6.0).abs() < 0.05, "{f} Hz at {rate} Hz gave {db} dB");
            }
        }
    }

    #[test]
    fn eq_cut_is_a_mirror_of_the_boost() {
        let mut up = LiveEq::new(48_000, 2);
        let mut down = LiveEq::new(48_000, 2);
        let mut g = [0.0; 10];
        g[3] = 9.0;
        up.apply(EqSpec::new(true, &g, 0.0));
        g[3] = -9.0;
        down.apply(EqSpec::new(true, &g, 0.0));
        for f in [100.0, 250.0, 600.0, 2000.0] {
            let sum = up.response_db(f) + down.response_db(f);
            assert!(sum.abs() < 1e-6, "boost and cut at {f} Hz did not cancel: {sum}");
        }
    }

    #[test]
    fn eq_shapes_follow_a_new_device_rate() {
        // The same setting on a 44.1 kHz and a 96 kHz stream must give the
        // same curve; shapes worked out for the wrong rate land off-centre.
        let mut g = [0.0; 10];
        g[6] = 8.0;
        let spec = EqSpec::new(true, &g, 0.0);
        let mut a = LiveEq::new(44_100, 2);
        let mut b = LiveEq::new(96_000, 2);
        a.apply(spec);
        b.apply(spec);
        for f in [500.0, 2000.0, 5000.0] {
            assert!((a.response_db(f) - b.response_db(f)).abs() < 0.5, "{f} Hz differs across rates");
        }
    }

    #[test]
    fn eq_changes_apply_on_the_next_buffer() {
        let ctl = EqControl::new(EqSpec::new(false, &[0.0; 10], 0.0));
        let mut eq = LiveEq::new(48_000, 2);
        eq.sync(&ctl);
        assert!(!eq.active());
        let mut g = [0.0; 10];
        g[5] = 12.0;
        ctl.set(EqSpec::new(true, &g, 0.0));
        eq.sync(&ctl);
        assert!(eq.active(), "turning the EQ on was not picked up");
        assert!((eq.response_db(1000.0) - 12.0).abs() < 0.05);
        // Off again bypasses every band.
        ctl.set(EqSpec::new(false, &g, 0.0));
        eq.sync(&ctl);
        assert!(!eq.active());
        let mut s = vec![0.3f32; 64];
        eq.process(&mut s);
        assert!(s.iter().all(|&v| v == 0.3));
    }

    #[test]
    fn eq_preamp_scales_the_level() {
        let mut eq = LiveEq::new(48_000, 2);
        eq.apply(EqSpec::new(true, &[0.0; 10], -6.0));
        assert!(eq.active());
        let mut s = vec![0.5f32; 8];
        eq.process(&mut s);
        assert!((s[0] as f64 - 0.5 * 10f64.powf(-6.0 / 20.0)).abs() < 1e-4, "preamp gave {}", s[0]);
    }

    #[test]
    fn eq_values_are_clamped() {
        let spec = EqSpec::new(true, &[40.0, -40.0, f64::NAN, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 99.0);
        assert_eq!(spec.gains[0], 12.0);
        assert_eq!(spec.gains[1], -12.0);
        assert_eq!(spec.gains[2], 0.0);
        assert_eq!(spec.preamp_db, 15.0);
    }

    #[test]
    fn preamp_works_with_the_bands_off() {
        let mut eq = LiveEq::new(48_000, 2);
        let mut g = [0.0; 10];
        g[5] = 12.0;
        eq.apply(EqSpec::new(false, &g, 6.0));
        assert!(eq.active());
        assert!((eq.response_db(1000.0) - 6.0).abs() < 1e-6, "bands off must leave only the preamp");
    }

    #[test]
    fn eq_runs_on_every_channel() {
        let mut eq = LiveEq::new(48_000, 6);
        eq.apply(EqSpec::new(true, &[0.0; 10], 6.0));
        let mut s = vec![0.1f32; 12];
        eq.process(&mut s);
        assert!(s.iter().all(|&v| (v - 0.1 * 1.9953).abs() < 1e-3), "{s:?}");
    }

    #[test]
    fn replaygain_follows_the_mode() {
        let mut d = Dsp::new();
        d.set_rg_gains(Some(-6.0), Some(-3.0));
        let mut s = vec![0.5f32; 4];
        d.process(&mut s);
        assert_eq!(s[0], 0.5, "off must leave the level alone");
        d.set_replaygain("track");
        let mut s = vec![0.5f32; 4];
        d.process(&mut s);
        assert!((s[0] as f64 - 0.5 * 10f64.powf(-6.0 / 20.0)).abs() < 1e-4);
        d.set_replaygain("album");
        let mut s = vec![0.5f32; 4];
        d.process(&mut s);
        assert!((s[0] as f64 - 0.5 * 10f64.powf(-3.0 / 20.0)).abs() < 1e-4);
    }

    #[test]
    fn crossfade_is_equal_power() {
        let mut worst = 0.0f64;
        for i in 0..=100 {
            let t = i as f64 / 100.0;
            let (o, n) = crossfade_gains(t);
            worst = worst.max((o * o + n * n - 1.0).abs());
        }
        assert!(worst < 1e-6, "crossfade power {worst}");
        let (o, n) = crossfade_gains(0.5);
        assert!((o - 0.7071).abs() < 1e-3 && (n - 0.7071).abs() < 1e-3);
    }

    #[test]
    fn stereo_conversions() {
        let mono = vec![0.5f32];
        assert_eq!(to_stereo(&mono, 1), vec![0.5, 0.5]);
        let st = vec![0.2f32, 0.6];
        assert_eq!(from_stereo(&st, 1), vec![0.4]);
        let wide = from_stereo(&st, 6);
        assert_eq!(wide.len(), 6);
        assert_eq!(wide[0], 0.2);
        assert_eq!(wide[5], 0.0);
    }

    #[test]
    fn a_boost_keeps_the_shape_of_a_peak() {
        // Two peaks 2:1 apart stay 2:1 apart however far past full scale the
        // boost takes them; only the limiter may lower them, together.
        let mut eq = LiveEq::new(48_000, 1);
        eq.apply(EqSpec::new(false, &[0.0; 10], 12.0));
        let mut s = [0.9f32, 0.45];
        eq.process(&mut s);
        assert!(s[0] > 3.0 && (s[0] / s[1] - 2.0).abs() < 1e-5, "{s:?}");
    }

    #[test]
    fn loudness_modes_rise_in_order() {
        assert_eq!(makeup_gain("off"), 1.0);
        assert!(makeup_gain("normal") > 1.0 && makeup_gain("loud") > makeup_gain("normal"));
        assert_eq!(makeup_gain("what"), makeup_gain("normal"));
        let ctl = EqControl::new(EqSpec::new(false, &[0.0; 10], 0.0));
        ctl.set_loudness("loud");
        assert_eq!(ctl.makeup(), makeup_gain("loud"));
    }
}
