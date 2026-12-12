//! Decoding: symphonia first, Media Foundation for the formats it cannot
//! read. Both backends hand out interleaved f32 frames at the file's own
//! sample rate, so the engine's resampler, gapless hand-over, crossfade, EQ
//! and ReplayGain stages work the same whichever one produced the sound.

use crate::audio::mf::MfDecoder;
use crate::audio::opus::OpusFile;
use std::path::Path;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardTagKey};
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

#[derive(Clone)]
pub struct TrackInfo {
    pub sample_rate: u32,
    pub channels: usize,
    pub duration: f64,
    /// ReplayGain track and album gain in dB, when the file carries them.
    pub rg_track: Option<f64>,
    pub rg_album: Option<f64>,
}

/// What one decoded chunk brought, for the outer Decoder's bookkeeping.
struct ChunkInfo {
    frames: u64,
    rate: u32,
    channels: usize,
}

enum Backend {
    Symphonia(SymDecoder),
    Mf(MfDecoder),
    Opus(OpusFile),
}

/// The one decoder the engine and the self-check use. Open tries symphonia,
/// then Media Foundation, and only fails when neither can read the file.
pub struct Decoder {
    backend: Backend,
    pub info: TrackInfo,
    /// Where playback is in the track, in frames: counts up from the seek
    /// point, so the crossfade knows how much of the song is left.
    pub frames_out: u64,
}

impl Decoder {
    pub fn open(path: &Path) -> Result<Decoder, String> {
        match SymDecoder::open(path) {
            Ok(s) => {
                let info = s.info.clone();
                Ok(Decoder { backend: Backend::Symphonia(s), info, frames_out: 0 })
            }
            Err(sym_err) => match MfDecoder::open(path) {
                Ok(m) => {
                    let info = TrackInfo {
                        sample_rate: m.sample_rate(),
                        channels: m.channels(),
                        duration: m.duration(),
                        rg_track: None,
                        rg_album: None,
                    };
                    Ok(Decoder { backend: Backend::Mf(m), info, frames_out: 0 })
                }
                Err(mf_err) => match OpusFile::open(path) {
                    Ok(o) => {
                        let info = TrackInfo {
                            sample_rate: o.sample_rate(),
                            channels: o.channels(),
                            duration: o.duration(),
                            rg_track: None,
                            rg_album: None,
                        };
                        Ok(Decoder { backend: Backend::Opus(o), info, frames_out: 0 })
                    }
                    Err(op_err) => Err(format!(
                        "{}: {sym_err}; {mf_err}; {op_err}",
                        path.display()
                    )),
                },
            },
        }
    }

    /// Which decoder reads this file: "symphonia" or "mediafoundation".
    pub fn backend_name(&self) -> &'static str {
        match &self.backend {
            Backend::Symphonia(_) => "symphonia",
            Backend::Mf(_) => "mediafoundation",
            Backend::Opus(_) => "opus",
        }
    }

    /// Seek to a time in seconds, to the sample: the reader lands on the
    /// packet holding that time and the frames before it are dropped as
    /// they decode, so a seek, a speed change or a device switch carries on
    /// from exactly where the ear was.
    pub fn seek(&mut self, seconds: f64) -> Result<(), String> {
        let seconds = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
        match &mut self.backend {
            Backend::Symphonia(s) => s.seek(seconds)?,
            Backend::Mf(m) => m.seek(seconds)?,
            Backend::Opus(o) => o.seek(seconds)?,
        }
        self.frames_out = (seconds * self.info.sample_rate as f64) as u64;
        Ok(())
    }

    /// Next chunk of interleaved f32 frames appended to out. Returns false
    /// at the end of the stream. Damaged packets are skipped, not fatal.
    pub fn next_chunk(&mut self, out: &mut Vec<f32>) -> bool {
        match &mut self.backend {
            Backend::Symphonia(s) => match s.next_chunk(out) {
                Some(c) => {
                    if c.rate > 0 {
                        self.info.sample_rate = c.rate;
                    }
                    if c.channels > 0 {
                        self.info.channels = c.channels;
                    }
                    self.frames_out += c.frames;
                    true
                }
                None => false,
            },
            Backend::Mf(m) => {
                let frames = m.next_chunk(out);
                if frames > 0 {
                    self.info.sample_rate = m.sample_rate();
                    self.info.channels = m.channels();
                    self.frames_out += frames;
                    true
                } else {
                    false
                }
            }
            Backend::Opus(o) => {
                let frames = o.next_chunk(out);
                if frames > 0 {
                    self.info.sample_rate = o.sample_rate();
                    self.info.channels = o.channels();
                    self.frames_out += frames;
                    true
                } else {
                    false
                }
            }
        }
    }
}

/// The pure-Rust path: opens a file, seeks, and hands out interleaved f32
/// frames. Also pulls ReplayGain tags at open so the dsp stage does not have
/// to touch the file again.
struct SymDecoder {
    format: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::Decoder>,
    track_id: u32,
    info: TrackInfo,
    sample_buf: Option<SampleBuffer<f32>>,
    /// Frames still to throw away after a seek so the sound starts on the
    /// exact spot asked for, not the start of the packet holding it.
    skip: u64,
    time_base: Option<symphonia::core::units::TimeBase>,
}

fn parse_gain(raw: &str) -> Option<f64> {
    let s = raw.trim().trim_end_matches("dB").trim_end_matches("db").trim();
    s.parse::<f64>().ok()
}

impl SymDecoder {
    fn open(path: &Path) -> Result<SymDecoder, String> {
        let src = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mss = MediaSourceStream::new(Box::new(src), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let mut probed = symphonia::default::get_probe()
            .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
            .map_err(|e| format!("symphonia: {e}"))?;

        let track = probed
            .format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| "symphonia: no audio stream".to_string())?
            .clone();
        let track_id = track.id;
        let cp = &track.codec_params;
        let sample_rate = cp.sample_rate.unwrap_or(44100);
        let channels = match &cp.channels {
            Some(c) => c.count(),
            None => 2,
        };
        let duration = cp
            .n_frames
            .map(|n| n as f64 / sample_rate as f64)
            .unwrap_or(0.0);

        let mut rg_track = None;
        let mut rg_album = None;
        let mut probe_meta = probed.metadata.get();
        if let Some(rev) = probe_meta.as_mut().and_then(|m| m.current()) {
            for tag in rev.tags() {
                let db = parse_gain(&tag.value.to_string());
                match tag.std_key {
                    Some(StandardTagKey::ReplayGainTrackGain) => rg_track = db,
                    Some(StandardTagKey::ReplayGainAlbumGain) => rg_album = db,
                    _ => {
                        // Some writers use plain keys without a standard one.
                        let k = tag.key.to_ascii_uppercase();
                        if k == "REPLAYGAIN_TRACK_GAIN" {
                            rg_track = db;
                        } else if k == "REPLAYGAIN_ALBUM_GAIN" {
                            rg_album = db;
                        } else if k == "R128_TRACK_GAIN" {
                            // R128 measures against -23 LUFS; ReplayGain
                            // against -18, so the same tag is 5 dB higher.
                            rg_track = db.map(|v| v + 5.0);
                        }
                    }
                }
            }
        }

        let decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| format!("symphonia: codec {e}"))?;

        Ok(SymDecoder {
            format: probed.format,
            decoder,
            track_id,
            info: TrackInfo {
                sample_rate,
                channels: channels.max(1),
                duration,
                rg_track,
                rg_album,
            },
            sample_buf: None,
            skip: 0,
            time_base: track.codec_params.time_base,
        })
    }

    fn seek(&mut self, seconds: f64) -> Result<(), String> {
        let to = SeekTo::Time { time: Time::from(seconds), track_id: Some(self.track_id) };
        let seeked = self.format.seek(SeekMode::Accurate, to).map_err(|e| format!("seek: {e}"))?;
        // The decoder holds state from before the jump; start it clean.
        self.decoder.reset();
        let gap = seeked.required_ts.saturating_sub(seeked.actual_ts);
        self.skip = match self.time_base {
            Some(tb) if gap > 0 => {
                let t = tb.calc_time(gap);
                ((t.seconds as f64 + t.frac) * self.info.sample_rate as f64).round() as u64
            }
            _ => 0,
        };
        Ok(())
    }

    fn next_chunk(&mut self, out: &mut Vec<f32>) -> Option<ChunkInfo> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(Error::IoError(ref e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof
                        || e.kind() == std::io::ErrorKind::Other =>
                {
                    return None
                }
                Err(Error::ResetRequired) => return None,
                Err(_) => return None,
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue,
                Err(_) => return None,
            };
            if decoded.frames() == 0 {
                continue;
            }
            let spec = *decoded.spec();
            let ch = spec.channels.count().max(1);
            self.info.channels = ch;
            if spec.rate > 0 {
                self.info.sample_rate = spec.rate;
            }
            let need = decoded.capacity() as usize;
            let reuse = self
                .sample_buf
                .as_ref()
                .map(|b| b.capacity() >= need)
                .unwrap_or(false);
            if !reuse {
                self.sample_buf = Some(SampleBuffer::<f32>::new(
                    decoded.capacity() as u64,
                    spec,
                ));
            }
            let buf = self.sample_buf.as_mut().unwrap();
            buf.copy_interleaved_ref(decoded);
            let samples = buf.samples();
            let frames = (samples.len() / ch) as u64;
            if self.skip >= frames {
                // Still before the seek point: drop the whole packet.
                self.skip -= frames;
                continue;
            }
            let from = (self.skip as usize) * ch;
            self.skip = 0;
            out.extend_from_slice(&samples[from..]);
            let kept = frames - (from / ch) as u64;
            return Some(ChunkInfo { frames: kept, rate: spec.rate, channels: ch });
        }
    }
}
