//! cpal output: WASAPI shared mode on the chosen device, f32, with the
//! volume ramp and the short play/pause/seek fades applied right in the
//! device callback so even buffered audio fades cleanly. No allocation in
//! the callback: the ring, the scratch view and the gain state are all
//! fixed when the stream opens.

use crate::audio::dsp::{EqControl, LiveEq};
use crate::audio::ring::Ring;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

/// Gain state shared between the player (writers) and the device callback.
pub struct Shared {
    pub ring: RwLock<Arc<Ring>>,
    pub volume: AtomicU32,     // f32 bits, 0..1
    pub fade_target: AtomicU32, // f32 bits, 0 or 1
    pub fade_cur: AtomicU32,   // f32 bits, ramps toward the target
    pub fade_step: AtomicU32,  // f32 bits, per-frame gain change
    pub consumed: AtomicU64,   // frames the device has read since the swap
    pub rate: AtomicU32,
    pub channels: AtomicU32,
    pub alive: AtomicBool,
    /// Device callbacks that ran short of audio mid-song (heard as a crackle).
    pub underruns: AtomicU64,
    /// The decoder has no more audio to give: running dry is the song's end.
    pub ending: AtomicBool,
    /// Samples that left the callback above full scale (heard as distortion).
    pub clipped: AtomicU64,
}

impl Shared {
    pub fn new(rate: u32, channels: u32, ring_frames: usize) -> Arc<Shared> {
        Arc::new(Shared {
            ring: RwLock::new(Arc::new(Ring::new(ring_frames, channels as usize))),
            volume: AtomicU32::new(1.0f32.to_bits()),
            fade_target: AtomicU32::new(0.0f32.to_bits()),
            fade_cur: AtomicU32::new(0.0f32.to_bits()),
            fade_step: AtomicU32::new(1.0f32.to_bits()),
            consumed: AtomicU64::new(0),
            rate: AtomicU32::new(rate),
            channels: AtomicU32::new(channels),
            alive: AtomicBool::new(true),
            underruns: AtomicU64::new(0),
            ending: AtomicBool::new(false),
            clipped: AtomicU64::new(0),
        })
    }

    pub fn set_playback(&self, playing: bool, fade: bool) {
        let target: f32 = if playing { 1.0 } else { 0.0 };
        let step = if fade {
            1.0 / (0.05 * self.rate.load(Ordering::Relaxed).max(1) as f32)
        } else {
            1.0
        };
        self.fade_step.store(step.to_bits(), Ordering::Relaxed);
        self.fade_target.store(target.to_bits(), Ordering::Release);
    }

    /// Swap in a fresh ring and reset the consumed counter as one step, so
    /// the callback never sees a half-updated position.
    pub fn swap_ring(&self, ring: Arc<Ring>) {
        let mut g = self.ring.write().unwrap();
        self.consumed.store(0, Ordering::Release);
        *g = ring;
    }

    fn f32a(a: &AtomicU32) -> f32 {
        f32::from_bits(a.load(Ordering::Relaxed))
    }

    /// Frames the device has played since the last swap.
    pub fn played_frames(&self) -> u64 {
        self.consumed.load(Ordering::Relaxed)
    }
}

pub struct Output {
    #[allow(dead_code)]
    stream: cpal::Stream,
    pub shared: Arc<Shared>,
    pub device_name: String,
    pub rate: u32,
    pub channels: u32,
    /// The chosen device was missing or would not open, so this is the
    /// Windows default instead.
    pub fell_back: bool,
}

/// Output devices Windows has now, in its own order: (friendly name,
/// is the Windows default). The name doubles as the id: cpal has no other
/// stable handle for a device.
pub fn list_devices() -> Vec<(String, bool)> {
    let host = cpal::default_host();
    let default = host.default_output_device().and_then(|d| d.name().ok());
    let mut out = Vec::new();
    if let Ok(devs) = host.output_devices() {
        for d in devs {
            if let Ok(name) = d.name() {
                let is_default = Some(&name) == default.as_ref();
                out.push((name, is_default));
            }
        }
    }
    out
}

/// The name of the device Windows plays to by default right now. One quick
/// question to Windows, cheap enough to ask every few seconds.
pub fn default_device_name() -> Option<String> {
    cpal::default_host().default_output_device().and_then(|d| d.name().ok())
}

/// A device name with the parts Windows changes on its own taken off:
/// case, outer spaces, and the "2- " it puts in front when two devices
/// share a name or a device is plugged into another port.
fn plain_name(name: &str) -> String {
    let t = name.trim();
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    let rest = if digits > 0 && t[digits..].starts_with("- ") { &t[digits + 2..] } else { t };
    rest.trim().to_lowercase()
}

/// Find the saved device among the names Windows lists now: the exact id
/// first, then the saved display name, then either with case, spaces and a
/// "2- " prefix ignored. None when it is not plugged in.
pub fn match_device(names: &[String], want_id: &str, want_name: Option<&str>) -> Option<usize> {
    let want_id = want_id.trim();
    let want_name = want_name.map(str::trim).filter(|n| !n.is_empty());
    if want_id.is_empty() && want_name.is_none() {
        return None;
    }
    if let Some(i) = names.iter().position(|n| n == want_id) {
        return Some(i);
    }
    if let Some(w) = want_name {
        if let Some(i) = names.iter().position(|n| n == w) {
            return Some(i);
        }
    }
    for w in [Some(want_id), want_name].into_iter().flatten() {
        let w = plain_name(w);
        if w.is_empty() {
            continue;
        }
        if let Some(i) = names.iter().position(|n| plain_name(n) == w) {
            return Some(i);
        }
    }
    None
}

/// Open a stream on the saved device (by id, then by name), or on the
/// Windows default when nothing is saved or the saved one is missing. The
/// EQ control is shared so the new stream plays with the current EQ.
pub fn open(
    preferred: Option<&str>,
    preferred_name: Option<&str>,
    eq: Arc<EqControl>,
) -> Result<Output, String> {
    let host = cpal::default_host();
    let mut last_err = String::from("no output device");
    let try_device = |device: cpal::Device, name: String| -> Result<Output, String> {
        let cfg = device
            .default_output_config()
            .map_err(|e| format!("{name}: {e}"))?;
        let channels = cfg.channels();
        let rate = cfg.sample_rate().0;
        let stream_config = cpal::StreamConfig {
            channels,
            sample_rate: cpal::SampleRate(rate),
            buffer_size: cpal::BufferSize::Default,
        };
        // At least half a second of cushion; the ring is a power of two.
        let ring_frames = (rate as usize * channels as usize / 4).next_power_of_two();
        let shared = Shared::new(rate, channels as u32, ring_frames);
        let cb_shared = Arc::clone(&shared);
        let cb_eq = Arc::clone(&eq);
        let mut live = LiveEq::new(rate, channels as usize);
        live.sync(&cb_eq);
        let stream = device
            .build_output_stream(
                &stream_config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    fill(&cb_shared, data, &mut live, &cb_eq);
                },
                {
                    let s = Arc::clone(&shared);
                    move |_e| s.alive.store(false, Ordering::Relaxed)
                },
                None,
            )
            .map_err(|e| format!("{name}: {e}"))?;
        stream.play().map_err(|e| format!("{name}: play {e}"))?;
        Ok(Output { stream, shared, device_name: name, rate, channels: channels as u32, fell_back: false })
    };

    let wanted = preferred.map(str::trim).filter(|p| !p.is_empty());
    let mut fell_back = false;
    if let Some(want) = wanted {
        let mut devs: Vec<(cpal::Device, String)> = host
            .output_devices()
            .map(|it| it.filter_map(|d| d.name().ok().map(|n| (d, n))).collect())
            .unwrap_or_default();
        let names: Vec<String> = devs.iter().map(|(_, n)| n.clone()).collect();
        match match_device(&names, want, preferred_name) {
            Some(i) => {
                let (d, name) = devs.swap_remove(i);
                match try_device(d, name) {
                    Ok(o) => return Ok(o),
                    Err(e) => last_err = e,
                }
            }
            None => last_err = format!("{want} is not connected"),
        }
        fell_back = true;
    }
    // Nothing saved, or the saved device is missing or failed: the default.
    if let Some(d) = host.default_output_device() {
        let name = d.name().unwrap_or_else(|_| "default".into());
        return try_device(d, name)
            .map(|mut o| {
                o.fell_back = fell_back;
                o
            })
            .map_err(|e| if fell_back { format!("{last_err}; {e}") } else { e });
    }
    Err(last_err)
}

/// The device callback: read the ring, zero what is missing, apply the
/// ramped fade and volume. One ring read lock per callback, nothing else.
fn fill(shared: &Shared, data: &mut [f32], live: &mut LiveEq, eq: &EqControl) {
    if !shared.alive.load(Ordering::Relaxed) {
        data.fill(0.0);
        return;
    }
    let ch = shared.channels.load(Ordering::Relaxed).max(1) as usize;
    let target = f32::from_bits(shared.fade_target.load(Ordering::Acquire));
    let step = Shared::f32a(&shared.fade_step);
    let mut cur = if step >= 1.0 { target } else { Shared::f32a(&shared.fade_cur) };
    let frames = if target == 0.0 {
        if cur == 0.0 { 0 } else { (data.len() / ch).min((cur / step).ceil() as usize) }
    } else {
        data.len() / ch
    };
    let n = if frames == 0 {
        0
    } else {
        shared.ring.read().unwrap().read(&mut data[..frames * ch])
    };
    data[n * ch..].fill(0.0);
    // The EQ and preamp: a new setting lands on this very buffer.
    live.sync(eq);
    live.process(&mut data[..n * ch]);
    // Only a song that had started and is not at its end can run short: a
    // fresh ring is empty for a moment after every play and seek.
    let started = shared.consumed.load(Ordering::Relaxed) > 0;
    if target == 1.0 && cur == 1.0 && n < frames && started && !shared.ending.load(Ordering::Relaxed) {
        shared.underruns.fetch_add(1, Ordering::Relaxed);
    }
    let vol = Shared::f32a(&shared.volume);
    if cur == target {
        if vol != 1.0 {
            for sample in &mut data[..n * ch] {
                *sample *= vol;
            }
        }
    } else {
        for frame in data[..n * ch].chunks_exact_mut(ch) {
            cur += (target - cur).clamp(-step, step);
            for sample in frame {
                *sample *= cur * vol;
            }
        }
        // A pause still reaches silence if the buffered tail runs out.
        if target == 0.0 && n < frames {
            cur = 0.0;
        }
    }
    // Loudness, then the limiter. It runs over the silence after short or
    // paused audio too, so the few milliseconds it holds always play out.
    let over = live.limiter.process(data, eq.makeup());
    if over > 0 {
        shared.clipped.fetch_add(over, Ordering::Relaxed);
    }
    shared.fade_cur.store(cur.to_bits(), Ordering::Relaxed);
    shared.consumed.fetch_add(n as u64, Ordering::Relaxed);
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::dsp::{makeup_gain, EqSpec};
    use crate::audio::limiter::Limiter;

    fn flat() -> (LiveEq, EqControl) {
        let ctl = EqControl::new(EqSpec::new(false, &[0.0; 10], 0.0));
        // No look-ahead, so each sample comes out in the buffer it went in.
        let mut live = LiveEq::new(48_000, 1);
        live.limiter = Limiter::with(48_000, 1, 1, 1);
        ctl.set_loudness("normal");
        (live, ctl)
    }

    #[test]
    fn pause_without_fade_preserves_the_buffer() {
        let shared = Shared::new(48_000, 1, 16);
        shared.ring.read().unwrap().write(&[0.5, 0.6]);
        let mut sample = [0.0];
        let (mut live, ctl) = flat();
        shared.set_playback(true, false);
        fill(&shared, &mut sample, &mut live, &ctl);
        assert!((sample[0] - 0.5 * makeup_gain("normal")).abs() < 1e-6, "got {sample:?}");
        shared.set_playback(false, false);
        fill(&shared, &mut sample, &mut live, &ctl);
        assert_eq!(sample, [0.0]);
        assert_eq!(shared.consumed.load(Ordering::Relaxed), 1);
        shared.set_playback(true, false);
        fill(&shared, &mut sample, &mut live, &ctl);
        assert!((sample[0] - 0.6 * makeup_gain("normal")).abs() < 1e-6, "got {sample:?}");
    }

    #[test]
    fn volume_scales_output_samples() {
        let shared = Shared::new(48_000, 1, 16);
        shared.ring.read().unwrap().write(&[0.05, 0.2]);
        shared.fade_cur.store(1.0f32.to_bits(), Ordering::Relaxed);
        shared.fade_target.store(1.0f32.to_bits(), Ordering::Relaxed);
        shared.fade_step.store(0.0f32.to_bits(), Ordering::Relaxed);
        shared.volume.store(0.5f32.to_bits(), Ordering::Relaxed);

        let mut data = [0.0f32; 2];
        let (mut live, ctl) = flat();
        fill(&shared, &mut data, &mut live, &ctl);
        let up = makeup_gain("normal");
        assert!((data[0] - 0.025 * up).abs() < 1e-6 && (data[1] - 0.1 * up).abs() < 1e-6, "got {data:?}");
    }

    #[test]
    fn an_eq_change_reaches_audio_already_buffered() {
        // Audio sitting in the ring is shaped by the EQ that is current when
        // it is played, not when it was decoded.
        let shared = Shared::new(48_000, 1, 16);
        shared.ring.read().unwrap().write(&[0.5, 0.5]);
        shared.set_playback(true, false);
        let (mut live, ctl) = flat();
        let mut s = [0.0f32];
        fill(&shared, &mut s, &mut live, &ctl);
        assert!((s[0] - 0.5 * makeup_gain("normal")).abs() < 1e-6, "got {}", s[0]);
        ctl.set(EqSpec::new(true, &[0.0; 10], -6.0));
        fill(&shared, &mut s, &mut live, &ctl);
        assert!((s[0] - 0.5 * 0.501_187 * makeup_gain("normal")).abs() < 1e-4, "got {}", s[0]);
    }

    #[test]
    fn a_boosted_song_never_clips_on_the_way_out() {
        // The whole path at its loudest: the boost slider at the top and
        // "Louder" on, a full-level song, buffers of the usual size.
        let shared = Shared::new(48_000, 2, 4096);
        shared.set_playback(true, false);
        let ctl = EqControl::new(EqSpec::new(false, &[0.0; 10], 15.0));
        ctl.set_loudness("loud");
        let mut live = LiveEq::new(48_000, 2);
        let mut top = 0.0f32;
        for block in 0..100 {
            let song: Vec<f32> = (0..480)
                .flat_map(|i| {
                    let t = (block * 480 + i) as f32 / 48_000.0;
                    [(t * 440.0 * 6.283).sin(), (t * 60.0 * 6.283).sin()]
                })
                .collect();
            shared.ring.read().unwrap().write(&song);
            let mut data = [0.0f32; 960];
            fill(&shared, &mut data, &mut live, &ctl);
            top = data.iter().fold(top, |m, s| m.max(s.abs()));
        }
        assert!(top <= 0.9701 && top > 0.9, "top level was {top}");
        assert_eq!(shared.clipped.load(Ordering::Relaxed), 0);
        assert_eq!(shared.underruns.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn only_a_gap_inside_a_song_counts_as_a_dropout() {
        let shared = Shared::new(48_000, 1, 16);
        let (mut live, ctl) = flat();
        let mut data = [0.0f32; 4];
        let count = || shared.underruns.load(Ordering::Relaxed);
        shared.set_playback(true, false);
        fill(&shared, &mut data, &mut live, &ctl);
        assert_eq!(count(), 0, "a song that has not started is not a dropout");
        shared.ring.read().unwrap().write(&[0.1; 6]);
        fill(&shared, &mut data, &mut live, &ctl);
        fill(&shared, &mut data, &mut live, &ctl);
        assert_eq!(count(), 1, "running short mid-song is");
        shared.ending.store(true, Ordering::Relaxed);
        fill(&shared, &mut data, &mut live, &ctl);
        assert_eq!(count(), 1, "the end of a song is not");
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn device_matches_by_exact_id_first() {
        let n = names(&["Speakers (Realtek(R) Audio)", "Headphones (Arctis 7)"]);
        assert_eq!(match_device(&n, "Headphones (Arctis 7)", None), Some(1));
        assert_eq!(match_device(&n, "Speakers (Realtek(R) Audio)", Some("whatever")), Some(0));
    }

    #[test]
    fn device_matches_by_saved_name_when_the_id_changed() {
        let n = names(&["Speakers (Realtek(R) Audio)", "Headphones (Arctis 7)"]);
        assert_eq!(match_device(&n, "old-id-123", Some("Headphones (Arctis 7)")), Some(1));
    }

    #[test]
    fn device_matches_through_the_windows_number_prefix() {
        // Windows renames a device "2- Name" after a port change.
        let n = names(&["Speakers (Realtek(R) Audio)", "2- Headphones (Arctis 7)"]);
        assert_eq!(match_device(&n, "Headphones (Arctis 7)", None), Some(1));
        let n = names(&["Headphones (arctis 7) "]);
        assert_eq!(match_device(&n, "3- HEADPHONES (Arctis 7)", None), Some(0));
    }

    #[test]
    fn device_missing_or_blank_finds_nothing() {
        let n = names(&["Speakers (Realtek(R) Audio)"]);
        assert_eq!(match_device(&n, "Headphones (Arctis 7)", Some("Headphones (Arctis 7)")), None);
        assert_eq!(match_device(&n, "", None), None);
        assert_eq!(match_device(&n, "  ", Some("")), None);
        assert_eq!(match_device(&[], "Speakers", None), None);
    }

    #[test]
    fn plain_name_only_strips_a_real_prefix() {
        assert_eq!(plain_name("2- Speakers"), "speakers");
        assert_eq!(plain_name("12- Speakers"), "speakers");
        // A name that merely starts with a number keeps it.
        assert_eq!(plain_name("5.1 Speakers"), "5.1 speakers");
        assert_eq!(plain_name("2-Speakers"), "2-speakers");
    }
}
