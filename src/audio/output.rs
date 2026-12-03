//! cpal output: WASAPI shared mode on the chosen device, f32, with the
//! volume ramp and the short play/pause/seek fades applied right in the
//! device callback so even buffered audio fades cleanly. No allocation in
//! the callback: the ring, the scratch view and the gain state are all
//! fixed when the stream opens.

use crate::audio::ring::Ring;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// Gain state shared between the player (writers) and the device callback.
pub struct Shared {
    pub ring: RwLock<Arc<Ring>>,
    pub volume: AtomicU32,     // f32 bits, 0..10
    pub fade_target: AtomicU32, // f32 bits, 0 or 1
    pub fade_cur: AtomicU32,   // f32 bits, ramps toward the target
    pub fade_step: AtomicU32,  // f32 bits, per-frame gain change
    pub consumed: AtomicU64,   // frames the device has read since the swap
    pub rate: AtomicU32,
    pub channels: AtomicU32,
    pub alive: AtomicBool,
    /// Device callbacks that ran short of audio mid-song (heard as a crackle).
    pub underruns: AtomicU64,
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
}

/// Output devices cpal can see, best first: (id = name, is_default).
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

pub fn open(preferred: Option<&str>) -> Result<Output, String> {
    let host = cpal::default_host();
    let mut last_err = String::from("no output device");
    let mut try_device = |device: cpal::Device, name: String| -> Result<Output, String> {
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
        // About 200 ms of cushion; the ring is a power of two.
        let ring_frames = (rate as usize * channels as usize / 4).next_power_of_two();
        let shared = Shared::new(rate, channels as u32, ring_frames);
        let cb_shared = Arc::clone(&shared);
        let mut scratch: Vec<f32> = Vec::new();
        let stream = device
            .build_output_stream(
                &stream_config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    fill(&cb_shared, data, &mut scratch);
                },
                {
                    let s = Arc::clone(&shared);
                    move |_e| s.alive.store(false, Ordering::Relaxed)
                },
                None,
            )
            .map_err(|e| format!("{name}: {e}"))?;
        stream.play().map_err(|e| format!("{name}: play {e}"))?;
        Ok(Output { stream, shared, device_name: name, rate, channels: channels as u32 })
    };

    if let Some(want) = preferred {
        if let Ok(devs) = host.output_devices() {
            for d in devs {
                if let Ok(name) = d.name() {
                    if name == want {
                        match try_device(d, name) {
                            Ok(o) => return Ok(o),
                            Err(e) => last_err = e,
                        }
                        break;
                    }
                }
            }
        }
    }
    // Preferred device missing or failed: the default one.
    if let Some(d) = host.default_output_device() {
        let name = d.name().unwrap_or_else(|_| "default".into());
        return try_device(d, name).map_err(|e| { let _ = &mut last_err; e });
    }
    Err(last_err)
}

/// The device callback: read the ring, zero what is missing, apply the
/// ramped fade and volume. One ring read lock per callback, nothing else.
fn fill(shared: &Shared, data: &mut [f32], _scratch: &mut Vec<f32>) {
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
    if target == 1.0 && cur == 1.0 && n < frames {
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
    if vol > 1.0 {
        let over = data[..n * ch].iter().filter(|s| s.abs() > 1.0).count();
        if over > 0 {
            shared.clipped.fetch_add(over as u64, Ordering::Relaxed);
        }
    }
    shared.fade_cur.store(cur.to_bits(), Ordering::Relaxed);
    shared.consumed.fetch_add(n as u64, Ordering::Relaxed);
}

/// Watch for a device that went away: returns true when the stream errored.
pub fn is_dead(shared: &Shared) -> bool {
    !shared.alive.load(Ordering::Relaxed)
}

/// Keep the alive flag in a box the engine can hold across rebuilds.
pub type SharedRef = Arc<Shared>;

// The engine keeps one shared state per Output; when the device changes the
// new Output brings its own. This mutex guards the rebuild.
pub type RebuildGuard = Mutex<()>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_without_fade_preserves_the_buffer() {
        let shared = Shared::new(48_000, 1, 16);
        shared.ring.read().unwrap().write(&[0.5, 0.75]);
        let mut sample = [0.0];
        let mut scratch = Vec::new();
        shared.set_playback(true, false);
        fill(&shared, &mut sample, &mut scratch);
        assert_eq!(sample, [0.5]);
        shared.set_playback(false, false);
        fill(&shared, &mut sample, &mut scratch);
        assert_eq!(sample, [0.0]);
        assert_eq!(shared.consumed.load(Ordering::Relaxed), 1);
        shared.set_playback(true, false);
        fill(&shared, &mut sample, &mut scratch);
        assert_eq!(sample, [0.75]);
    }

    #[test]
    fn volume_above_unity_reaches_output_samples() {
        let shared = Shared::new(48_000, 1, 16);
        shared.ring.read().unwrap().write(&[0.05, 0.2]);
        shared.fade_cur.store(1.0f32.to_bits(), Ordering::Relaxed);
        shared.fade_target.store(1.0f32.to_bits(), Ordering::Relaxed);
        shared.fade_step.store(0.0f32.to_bits(), Ordering::Relaxed);
        shared.volume.store(10.0f32.to_bits(), Ordering::Relaxed);

        let mut data = [0.0f32; 2];
        fill(&shared, &mut data, &mut Vec::new());
        assert_eq!(data, [0.5, 2.0]);
    }
}
