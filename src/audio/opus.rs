//! Opus decoder: the pure-Rust opus-pure codec for .opus files, which
//! neither symphonia nor Media Foundation can read on this Windows. It hands
//! out interleaved f32 frames at 48 kHz, the rate Opus decodes at, so the
//! engine's resampler and the rest of the chain do not notice it.

use opus_pure::{OggOpusReader, OggPacket, OpusDecoder, Trim, MAX_PACKET_SAMPLES};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const RATE: u32 = 48000;

pub struct OpusFile {
    path: PathBuf,
    reader: OggOpusReader<BufReader<File>>,
    decoder: OpusDecoder,
    trim: Trim,
    channels: usize,
    packet: OggPacket,
    /// One packet decoded, interleaved, with the encoder delay trimmed.
    pcm: Vec<f32>,
    have: usize,
    pos: usize,
    duration: f64,
    eof: bool,
}

/// The granule position on the last page is the length in 48 kHz samples.
fn last_granule(path: &Path) -> Option<i64> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let tail = len.min(65536);
    f.seek(SeekFrom::Start(len - tail)).ok()?;
    let mut buf = vec![0u8; tail as usize];
    f.read_exact(&mut buf).ok()?;
    let at = (0..buf.len().saturating_sub(27)).rev().find(|&i| &buf[i..i + 4] == b"OggS")?;
    let g: [u8; 8] = buf[at + 6..at + 14].try_into().ok()?;
    Some(i64::from_le_bytes(g))
}

impl OpusFile {
    pub fn open(path: &Path) -> Result<OpusFile, String> {
        let file =
            File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let reader = OggOpusReader::new(BufReader::new(file)).map_err(|e| format!("opus: {e}"))?;
        let head = reader.head();
        let channels = (head.channel_count as usize).max(1);
        let decoder = head.decoder(RATE as i32).map_err(|e| format!("opus: {e}"))?;
        let trim = Trim::new(head, RATE as i32, channels).map_err(|e| format!("opus: {e}"))?;
        let duration = last_granule(path)
            .filter(|g| *g > 0)
            .map(|g| g as f64 / RATE as f64)
            .unwrap_or(0.0);
        Ok(OpusFile {
            path: path.to_path_buf(),
            reader,
            decoder,
            trim,
            channels,
            packet: OggPacket::default(),
            pcm: vec![0.0; MAX_PACKET_SAMPLES * channels],
            have: 0,
            pos: 0,
            duration,
            eof: false,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        RATE
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    /// Start again and decode forward to the wanted second. Opus has no
    /// random access index here; a 20 ms packet makes the walk cheap.
    pub fn seek(&mut self, seconds: f64) -> Result<(), String> {
        let target = (seconds.max(0.0) * RATE as f64) as u64;
        let fresh = OpusFile::open(&self.path)?;
        *self = fresh;
        let mut got = 0u64;
        let mut scratch = Vec::new();
        while got < target {
            let frames = self.next_chunk(&mut scratch);
            if frames == 0 {
                break;
            }
            got += frames;
            scratch.clear();
        }
        Ok(())
    }

    /// Append the next decoded frames; returns frames appended, 0 at the end.
    pub fn next_chunk(&mut self, out: &mut Vec<f32>) -> u64 {
        let before = out.len();
        loop {
            if self.pos < self.have {
                out.extend_from_slice(&self.pcm[self.pos..self.have]);
                self.pos = self.have;
                break;
            }
            if self.eof {
                break;
            }
            match self.reader.read_packet_into(&mut self.packet) {
                Ok(true) => {}
                _ => {
                    self.eof = true;
                    break;
                }
            }
            let decoded = match self.decoder.decode(
                &self.packet.data,
                MAX_PACKET_SAMPLES,
                &mut self.pcm,
            ) {
                Ok(n) => n,
                Err(_) => continue,
            };
            let keep = self.trim.keep_range(&self.packet, decoded * self.channels);
            self.pcm.copy_within(keep.clone(), 0);
            self.have = keep.len();
            self.pos = 0;
        }
        ((out.len() - before) / self.channels.max(1)) as u64
    }
}
