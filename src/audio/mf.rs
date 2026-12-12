//! Media Foundation fallback decoder: Windows' own codecs for the formats
//! symphonia cannot read (Opus, WMA, AMR, AC-3 and whatever else this
//! machine's Media Foundation supports). It hands out the same interleaved
//! f32 frames as the symphonia decoder, at the file's own rate, so the
//! engine's resampler, gapless, crossfade, EQ and ReplayGain stages do not
//! notice which decoder produced the sound.

use std::path::Path;
use std::sync::OnceLock;
use windows::core::{GUID, HSTRING, PROPVARIANT};
use windows::Win32::Media::MediaFoundation::{
    MFAudioFormat_Float, MFAudioFormat_PCM, MFCreateMediaType, MFCreateSourceReaderFromURL,
    MFMediaType_Audio, MFStartup, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_DURATION,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_FIRST_AUDIO_STREAM, MFSTARTUP_FULL, MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToUInt64;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// Media Foundation starts once per process. The answer is kept so a machine
/// without it fails the same way every time instead of retrying per file.
static MF_READY: OnceLock<Result<(), String>> = OnceLock::new();

fn mf_startup() -> Result<(), String> {
    MF_READY
        .get_or_init(|| unsafe {
            // The source reader wants COM; a thread already in another
            // apartment keeps its own mode and that is not an error here.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)
                .map_err(|e| format!("Media Foundation would not start: {e}"))
        })
        .clone()
}

fn stream_index() -> u32 {
    MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32
}

pub struct MfDecoder {
    reader: windows::Win32::Media::MediaFoundation::IMFSourceReader,
    stream: u32,
    /// Samples come out as 32-bit float or 16-bit PCM; anything else is
    /// converted on the way out.
    bits: u32,
    float: bool,
    channels: usize,
    sample_rate: u32,
    duration: f64,
    eof: bool,
}

// COM interfaces are raw pointers, so the compiler cannot know this one is
// safe to move. The decoder is made and used on the audio thread only; the
// engine's worker struct needs Send because it is handed to that thread once.
unsafe impl Send for MfDecoder {}

impl MfDecoder {
    pub fn open(path: &Path) -> Result<MfDecoder, String> {
        mf_startup()?;
        let wide = HSTRING::from(path.to_string_lossy().to_string());
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&wide, None)
                .map_err(|e| format!("Media Foundation cannot open it: {e}"))?;
            let stream = stream_index();
            reader
                .SetStreamSelection(
                    MF_SOURCE_READER_ALL_STREAMS.0 as u32,
                    windows::Win32::Foundation::BOOL(0),
                )
                .map_err(|e| format!("Media Foundation stream select: {e}"))?;
            reader
                .SetStreamSelection(stream, windows::Win32::Foundation::BOOL(1))
                .map_err(|e| format!("Media Foundation stream select: {e}"))?;
            let native = reader
                .GetNativeMediaType(stream, 0)
                .map_err(|e| format!("Media Foundation has no audio stream: {e}"))?;
            let mut rate = native.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(44100);
            let mut channels = native.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2) as usize;

            // Ask for the simplest output the decoder can give: float first,
            // plain 16-bit PCM when it cannot do float.
            let mut chosen: Option<(u32, bool)> = None;
            for (subtype, bits, float) in
                [(MFAudioFormat_Float, 32u32, true), (MFAudioFormat_PCM, 16, false)]
            {
                let Ok(t) = MFCreateMediaType() else { continue };
                let set = || -> windows::core::Result<()> {
                    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    t.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
                    t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
                    t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)?;
                    t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, bits)?;
                    Ok(())
                };
                if set().is_err() {
                    continue;
                }
                if reader.SetCurrentMediaType(stream, None, &t).is_ok() {
                    chosen = Some((bits, float));
                    break;
                }
            }
            let Some((bits, float)) = chosen else {
                return Err("Media Foundation has no decoder for this sound".into());
            };
            if let Ok(cur) = reader.GetCurrentMediaType(stream) {
                rate = cur.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(rate);
                channels = cur
                    .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
                    .unwrap_or(channels as u32) as usize;
            }
            let duration = reader
                .GetPresentationAttribute(stream, &MF_PD_DURATION)
                .ok()
                .and_then(|pv| PropVariantToUInt64(&pv).ok())
                .map(|ns| ns as f64 / 10_000_000.0)
                .unwrap_or(0.0);
            Ok(MfDecoder {
                reader,
                stream,
                bits,
                float,
                channels: channels.max(1),
                sample_rate: rate.max(8000),
                duration,
                eof: false,
            })
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    pub fn seek(&mut self, seconds: f64) -> Result<(), String> {
        // 100 ns units, the unit every Media Foundation timestamp uses.
        let position = (seconds.max(0.0) * 10_000_000.0).round() as i64;
        let pv = PROPVARIANT::from(position);
        unsafe {
            self.reader
                .SetCurrentPosition(&GUID::default(), &pv)
                .map_err(|e| format!("Media Foundation seek: {e}"))?;
        }
        self.eof = false;
        Ok(())
    }

    /// Next chunk of interleaved f32 frames appended to `out`; returns how
    /// many frames it appended. Zero means the end of the stream.
    pub fn next_chunk(&mut self, out: &mut Vec<f32>) -> u64 {
        if self.eof {
            return 0;
        }
        let before = out.len();
        loop {
            let mut flags = 0u32;
            let mut sample: Option<windows::Win32::Media::MediaFoundation::IMFSample> = None;
            let mut actual = 0u32;
            let mut timestamp = 0i64;
            let read = unsafe {
                self.reader.ReadSample(
                    self.stream,
                    0,
                    Some(&mut actual as *mut u32),
                    Some(&mut flags as *mut u32),
                    Some(&mut timestamp as *mut i64),
                    Some(&mut sample as *mut Option<windows::Win32::Media::MediaFoundation::IMFSample>),
                )
            };
            if read.is_err() {
                self.eof = true;
                break;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                self.eof = true;
                break;
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                // The decoder switched format mid-file (rare): follow it.
                if let Ok(cur) = unsafe { self.reader.GetCurrentMediaType(self.stream) } {
                    let (rate, ch, bits) = unsafe {
                        (
                            cur.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(self.sample_rate),
                            cur.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
                                .unwrap_or(self.channels as u32) as usize,
                            cur.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(self.bits),
                        )
                    };
                    self.sample_rate = rate;
                    self.channels = ch.max(1);
                    self.bits = bits;
                }
            }
            let Some(sample) = sample else { continue };
            let Ok(buffer) = (unsafe { sample.ConvertToContiguousBuffer() }) else { continue };
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut len = 0u32;
            if unsafe { buffer.Lock(&mut data, None, Some(&mut len as *mut u32)) }.is_err() {
                continue;
            }
            if !data.is_null() && len > 0 {
                let bytes = unsafe { std::slice::from_raw_parts(data, len as usize) };
                append_frames(out, bytes, self.bits, self.float);
            }
            let _ = unsafe { buffer.Unlock() };
            if out.len() > before {
                break;
            }
        }
        ((out.len() - before) / self.channels.max(1)) as u64
    }
}

/// Turn one Media Foundation buffer into interleaved f32 samples.
fn append_frames(out: &mut Vec<f32>, bytes: &[u8], bits: u32, float: bool) {
    match (float, bits) {
        (true, 32) => {
            for c in bytes.chunks_exact(4) {
                out.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
            }
        }
        (false, 16) => {
            for c in bytes.chunks_exact(2) {
                out.push(i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0);
            }
        }
        (false, 24) => {
            for c in bytes.chunks_exact(3) {
                let v = i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8;
                out.push(v as f32 / 8388608.0);
            }
        }
        (false, 32) => {
            for c in bytes.chunks_exact(4) {
                out.push(i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / 2147483648.0);
            }
        }
        (false, 8) => {
            for &b in bytes {
                out.push((b as f32 - 128.0) / 128.0);
            }
        }
        _ => {}
    }
}
