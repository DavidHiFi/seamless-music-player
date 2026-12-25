//! The decode engine: one worker thread that decodes, resamples and feeds
//! the output ring. Gapless by pre-opening the next track, crossfade by
//! mixing the two streams with the equal-power curve from dsp. Sleeps
//! whenever there is nothing to do; no busy loops, no allocation in the
//! audio path.

use crate::audio::decode::Decoder;
use crate::audio::dsp::{crossfade_gains, to_stereo, Dsp, EqControl, EqSpec};
use crate::audio::output::{self, Shared};
use crate::audio::resample::Resampler;
use crate::audio::viz::{Viz, BARS};
use crate::settings::SettingsFile;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub enum Cmd {
    Play { path: PathBuf, seek: f64 },
    SetNext { path: Option<PathBuf>, plan: NextPlan },
    Pause,
    Resume,
    Seek { seconds: f64 },
    ReplayGain { mode: String },
    Viz { on: bool },
    /// Playback speed, 0.5 to 2. Tape style: pitch moves with speed.
    Speed { rate: f64 },
    /// Open the saved output device again (or the default), keeping the
    /// place in the song. The answer, when asked for, is the device in use.
    Reopen { reply: Option<Sender<DeviceStatus>> },
    Exit,
}

/// The output device in use, as the page shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceStatus {
    pub name: String,
    pub rate: u32,
    pub channels: u32,
    /// False when no device could be opened at all.
    pub ok: bool,
    /// Plays to whatever Windows uses by default, and follows it.
    pub follows_default: bool,
    /// The saved device is not there, so the Windows default plays instead.
    pub fell_back: bool,
    /// The saved device's name, when one is saved.
    pub wanted: Option<String>,
    pub error: Option<String>,
}

/// What the player preloaded as the next track: its song and queue entry,
/// handed back with the switch into it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NextPlan {
    pub id: Option<i64>,
    pub slot: Option<u64>,
}

/// Engine to player: what happened on the audio thread. `play_no` counts
/// the plays the engine had been asked for when it happened: an event from
/// before the newest play is about a track that is no longer playing.
pub enum EngineEv {
    Started { duration: f64, rate: u32, position: f64 },
    /// Seamless or crossfaded step into the preloaded next track, the one
    /// `set_next` described with `plan`.
    Switched { duration: f64, elapsed: f64, crossfaded: bool, plan: NextPlan, play_no: u64 },
    /// Track over, nothing preloaded. elapsed is the played seconds.
    Ended { elapsed: f64, natural: bool, play_no: u64 },
    /// The output device opened, changed, fell back or died.
    Device(DeviceStatus),
}

/// Position ledger: maps frames the device has consumed to seconds inside
/// the current track, surviving gapless switches and seeks.
pub struct Ledger {
    /// (frames written, seconds in the track, playback speed from there on)
    marks: VecDeque<(u64, f64, f64)>,
    speed: f64,
}

impl Ledger {
    fn new() -> Ledger {
        Ledger { marks: VecDeque::new(), speed: 1.0 }
    }
    fn mark(&mut self, written: u64, pos: f64) {
        // A new song or a seek starts the count again. Leaving the old marks
        // made the clock report the previous song's place.
        if written == 0 {
            self.marks.clear();
        }
        self.marks.push_back((written, pos, self.speed));
        while self.marks.len() > 8 {
            self.marks.pop_front();
        }
    }
    fn position(&self, consumed: u64, rate: u32) -> f64 {
        let mut best: Option<(u64, f64, f64)> = None;
        for &(w, p, sp) in &self.marks {
            if w <= consumed {
                best = Some((w, p, sp));
            }
        }
        match best {
            Some((w, p, sp)) => p + (consumed - w) as f64 / rate as f64 * sp,
            None => self.marks.front().map(|&(_, p, _)| p).unwrap_or(0.0),
        }
    }
}

pub struct EngineShared {
    pub ledger: Mutex<Ledger>,
    /// The live output's gain state. It changes whenever the device is
    /// reopened, so readers always go through here.
    pub cur: Mutex<Arc<Shared>>,
    /// Volume, f32 bits: carried over to every new output.
    pub volume: AtomicU32,
    pub bars: Mutex<[f32; BARS]>,
    pub device: Mutex<DeviceStatus>,
    /// The live EQ and preamp; every output stream reads it in its callback.
    pub eq: Arc<EqControl>,
}

pub struct Engine {
    tx: Sender<Cmd>,
    /// Plays asked for so far (the worker counts the same as it takes them).
    plays: std::sync::atomic::AtomicU64,
    pub state: Arc<EngineShared>,
    pub events: Mutex<Receiver<EngineEv>>,
}

struct Worker {
    rx: Receiver<Cmd>,
    ev: Sender<EngineEv>,
    shared: Arc<Shared>,
    state: Arc<EngineShared>,
    settings: Arc<SettingsFile>,
    dec: Option<Decoder>,
    res: Option<Resampler>,
    dsp: Dsp,
    next: Option<(PathBuf, Decoder, Resampler, Dsp)>,
    out_rate: u32,
    playing: bool,
    viz_on: bool,
    viz: Option<Viz>,
    written: u64,
    xfading: bool,
    /// The preloaded next track that the player expects to hear next.
    next_path: Option<PathBuf>,
    /// What `set_next` said the preloaded track is.
    next_plan: NextPlan,
    /// Plays taken so far.
    play_no: u64,
    chunk: Vec<f32>,
    mix_buf: Vec<f32>,
    out_buf: Vec<f32>,
    /// A command that arrived while the last track drained; run it next.
    pending: Option<Cmd>,
    /// Playback speed. 1 plays as recorded.
    speed: f64,
}

impl Worker {
    /// Opens the saved device, or the Windows default. The caller keeps the
    /// returned stream alive: once it is dropped the device goes silent. A
    /// song that was loaded carries on from the exact spot the ear was at,
    /// playing or paused as before, at the new device's rate and channels.
    fn open_output(&mut self) -> Option<output::Output> {
        let (pref, pref_name) = {
            let s = self.settings.settings.lock().unwrap();
            (
                s.device_id.clone().filter(|d| !d.trim().is_empty()),
                s.device_name.clone().filter(|d| !d.trim().is_empty()),
            )
        };
        // Where the ear is now, read from the old stream before it goes.
        let heard = self.dec.as_ref().map(|_| {
            let r = self.shared.rate.load(Ordering::Relaxed).max(1);
            self.state.ledger.lock().unwrap().position(self.shared.played_frames(), r)
        });
        let wanted = pref_name.clone().or_else(|| pref.clone());
        match output::open(pref.as_deref(), pref_name.as_deref(), Arc::clone(&self.state.eq)) {
            Ok(o) => {
                let vol = self.state.volume.load(Ordering::Relaxed);
                o.shared.volume.store(vol, Ordering::Relaxed);
                o.shared.fade_target.store(0.0f32.to_bits(), Ordering::Relaxed);
                self.out_rate = o.rate;
                self.shared = Arc::clone(&o.shared);
                *self.state.cur.lock().unwrap() = Arc::clone(&o.shared);
                self.written = 0;
                self.stop_fade();
                if let (Some(at), Some(d)) = (heard, self.dec.as_mut()) {
                    // The old ring's unplayed audio is gone with the old
                    // stream: pick the song up again at the heard spot.
                    let _ = d.seek(at);
                    self.state.ledger.lock().unwrap().mark(0, at);
                }
                if self.dec.is_some() {
                    self.res = Some(
                        Resampler::new(eff_rate(self.cur_rate(), self.speed), o.rate, 2)
                            .unwrap_or_else(|_| Resampler::new(44100, o.rate, 2).unwrap()),
                    );
                } else {
                    self.res = None;
                }
                if let Some((_, ref nd, ref mut nres, _)) = self.next {
                    *nres = Resampler::new(eff_rate(nd.info.sample_rate, self.speed), o.rate, 2)
                        .unwrap_or_else(|_| Resampler::new(44100, o.rate, 2).unwrap());
                }
                // The bars work at the device rate too.
                if self.viz.is_some() {
                    self.viz = Some(Viz::new(o.rate));
                }
                let status = DeviceStatus {
                    name: o.device_name.clone(),
                    rate: o.rate,
                    channels: o.channels,
                    ok: true,
                    follows_default: pref.is_none(),
                    fell_back: o.fell_back,
                    wanted,
                    error: None,
                };
                *self.state.device.lock().unwrap() = status.clone();
                let _ = self.ev.send(EngineEv::Device(status));
                if self.settings.settings.lock().unwrap().full_app_volume {
                    crate::audio::session::raise_to_full();
                }
                if self.playing && self.dec.is_some() {
                    o.shared.set_playback(true, self.settings.settings.lock().unwrap().playback_fades);
                }
                Some(o)
            }
            Err(e) => {
                eprintln!("output: {e}");
                self.shared.alive.store(false, Ordering::Relaxed);
                let status = DeviceStatus {
                    follows_default: pref.is_none(),
                    wanted,
                    error: Some(e),
                    ..DeviceStatus::default()
                };
                *self.state.device.lock().unwrap() = status.clone();
                let _ = self.ev.send(EngineEv::Device(status));
                None
            }
        }
    }

    /// True when the stream should move: Windows changed its default while
    /// we follow it, or the saved device is plugged back in after a fall
    /// back. Asks Windows once or twice; called every few seconds while
    /// playing, never in a tight loop.
    fn device_moved(&self) -> bool {
        let st = self.state.device.lock().unwrap().clone();
        if !st.ok || !(st.follows_default || st.fell_back) {
            return false;
        }
        if st.fell_back {
            let (id, name) = {
                let s = self.settings.settings.lock().unwrap();
                (s.device_id.clone().unwrap_or_default(), s.device_name.clone())
            };
            let names: Vec<String> = output::list_devices().into_iter().map(|(n, _)| n).collect();
            if output::match_device(&names, &id, name.as_deref()).is_some() {
                return true;
            }
        }
        output::default_device_name().is_some_and(|n| n != st.name)
    }

    /// Seconds into the song the listener is hearing right now.
    fn heard(&self) -> f64 {
        let r = self.shared.rate.load(Ordering::Relaxed).max(1);
        self.state.ledger.lock().unwrap().position(self.shared.played_frames(), r)
    }

    /// Throw away the buffered audio and carry on from the heard spot, so a
    /// change made on the decode side is heard straight away.
    fn restart_here(&mut self) {
        if self.dec.is_some() {
            let at = self.heard();
            self.restart_at(at);
        }
    }

    fn restart_at(&mut self, at: f64) {
        let Some(d) = self.dec.as_mut() else { return };
        let sr = d.info.sample_rate;
        let _ = d.seek(at);
        let ch = self.shared.channels.load(Ordering::Relaxed).max(1) as usize;
        self.shared.swap_ring(Arc::new(crate::audio::ring::Ring::new(self.out_rate as usize * ch / 4, ch)));
        self.written = 0;
        self.state.ledger.lock().unwrap().mark(0, at);
        self.stop_fade();
        self.res = Some(
            Resampler::new(eff_rate(sr, self.speed), self.out_rate, 2)
                .unwrap_or_else(|_| Resampler::new(44100, self.out_rate, 2).unwrap()),
        );
        if let Some((_, nd, nres, _)) = self.next.as_mut() {
            *nres = Resampler::new(eff_rate(nd.info.sample_rate, self.speed), self.out_rate, 2)
                .unwrap_or_else(|_| Resampler::new(44100, self.out_rate, 2).unwrap());
        }
    }

    fn cur_rate(&self) -> u32 {
        self.dec.as_ref().map(|d| d.info.sample_rate).unwrap_or(44100)
    }

    fn load(&mut self, path: &Path, seek: f64) {
        self.xfading = false;
        self.next = None;
        match Decoder::open(path) {
            Ok(mut d) => {
                let dur = d.info.duration;
                // A remembered place past the audio used to seek off the end:
                // the song ended at once, and a failed seek was ignored while
                // the clock still claimed to be there, so the bar and the sound
                // disagreed until a different song was played.
                let want = if seek.is_finite() && seek > 0.05 && dur > 0.5 {
                    seek.min((dur - 0.25).max(0.0))
                } else {
                    0.0
                };
                let at = if want > 0.05 {
                    match d.seek(want) {
                        Ok(()) => want,
                        Err(_) => 0.0,
                    }
                } else {
                    0.0
                };
                let (rg_t, rg_a) = (d.info.rg_track, d.info.rg_album);
                self.dsp.set_rg_gains(rg_t, rg_a);
                self.mix_buf.clear();
                self.res = Some(
                    Resampler::new(eff_rate(d.info.sample_rate, self.speed), self.out_rate, 2)
                        .unwrap_or_else(|_| Resampler::new(44100, self.out_rate, 2).unwrap()),
                );
                self.dec = Some(d);
                // Fresh ring: the callback stops reading the old track at
                // once and the ledger restarts at the seek point.
                let ch = self.shared.channels.load(Ordering::Relaxed).max(1) as usize;
                self.shared.swap_ring(Arc::new(crate::audio::ring::Ring::new(
                    self.out_rate as usize * ch / 4,
                    ch,
                )));
                self.written = 0;
                self.state.ledger.lock().unwrap().mark(0, at);
                let _ = self.ev.send(EngineEv::Started { duration: dur, rate: self.out_rate, position: at });
            }
            Err(e) => {
                eprintln!("decode: {e}");
                self.dec = None;
                let _ = self.ev.send(EngineEv::Ended { elapsed: 0.0, natural: false, play_no: self.play_no });
            }
        }
    }

    /// Leave a crossfade that is under way: the song playing carries on and
    /// the next one, already partly mixed in, starts from its top later.
    fn stop_fade(&mut self) {
        if !std::mem::take(&mut self.xfading) {
            return;
        }
        self.mix_buf.clear();
        if let Some((_, nd, nres, _)) = self.next.as_mut() {
            let _ = nd.seek(0.0);
            nres.reset();
        }
    }

    fn preload(&mut self, path: Option<PathBuf>, plan: NextPlan) {
        // Asked again for the song already fading in: let it carry on.
        if self.xfading && self.next.is_some() && path.is_some() && path == self.next_path {
            self.next_plan = plan;
            return;
        }
        // A fade into a song no longer next would wait for it for good.
        self.stop_fade();
        self.next_path = path.clone();
        self.next_plan = plan;
        match path {
            Some(p) => match Decoder::open(&p) {
                Ok(d) => {
                    let res = Resampler::new(eff_rate(d.info.sample_rate, self.speed), self.out_rate, 2)
                        .unwrap_or_else(|_| Resampler::new(44100, self.out_rate, 2).unwrap());
                    let mut nd = Dsp::new();
                    nd.set_replaygain(&self.settings.settings.lock().unwrap().replaygain);
                    nd.set_rg_gains(d.info.rg_track, d.info.rg_album);
                    self.next = Some((p, d, res, nd));
                }
                Err(e) => {
                    eprintln!("preload: {e}");
                    self.next = None;
                }
            },
            None => self.next = None,
        }
    }

    /// One feed step: decode, dsp, resample, ring. Returns true when it fed
    /// anything. Handles the gapless swap and the crossfade mix.
    fn feed(&mut self) -> bool {
        let speed = self.speed;
        let dec = match self.dec.as_mut() {
            Some(d) => d,
            None => return false,
        };
        let in_chunk = self.res.as_ref().map(|r| r.input_chunk()).unwrap_or(2048);
        // Decode only when the ring has room for what comes out, so no
        // decoded audio is ever thrown away.
        let (room, cap) = {
            let r = self.shared.ring.read().unwrap();
            (r.free_frames(), r.capacity_frames())
        };
        let ratio = self.out_rate as f64 / dec.info.sample_rate.max(1) as f64;
        let need = (((in_chunk.max(4096) as f64) * ratio * 1.5) as usize + 256)
            .min((cap * 3 / 4).max(256));
        if room < need {
            return false;
        }
        self.chunk.clear();
        let mut eof = false;
        let stereo = if dec.next_chunk(&mut self.chunk) {
            let sr = dec.info.sample_rate;
            if self.res.as_ref().map(|r| r.from_rate()) != Some(eff_rate(sr, speed)) {
                self.res = Some(
                    Resampler::new(eff_rate(sr, speed), self.out_rate, 2)
                        .unwrap_or_else(|_| Resampler::new(44100, self.out_rate, 2).unwrap()),
                );
            }
            let mut stereo = to_stereo(&self.chunk, dec.info.channels);
            self.dsp.process(&mut stereo);
            stereo
        } else {
            eof = true;
            Vec::new()
        };

        // Crossfade: near the end, mix the next track in over the fade.
        let (fade, gapless) = {
            let s = self.settings.settings.lock().unwrap();
            (s.crossfade_seconds, s.gapless)
        };
        let pos = dec.frames_out as f64 / dec.info.sample_rate as f64;
        let remaining = dec.info.duration - pos;
        if eof && self.xfading {
            // The outgoing track ran out mid-fade: finish the switch now.
            let tail = self.res.as_mut().map(|r| r.flush(&[])).unwrap_or_default();
            let out = self.mix_crossfade(tail, fade, true);
            self.write(&out);
            return true;
        }
        // Gapless off: songs end on their own and the player starts the
        // next one, with the short pause that brings.
        if eof && !self.xfading && !gapless && fade <= 0.0 {
            self.next = None;
            self.next_path = None;
        }
        if eof && !self.xfading {
            if let Some((_, nd, nres, ndsp)) = self.next.take() {
                // Gapless step: the decoder becomes the next track; the ring
                // keeps flowing so there is no gap.
                let dur = nd.info.duration;
                self.dsp = ndsp;
                self.res = Some(nres);
                self.dec = Some(nd);
                let elapsed = pos;
                self.state.ledger.lock().unwrap().mark(self.written, 0.0);
                let _ = self
                    .ev
                    .send(EngineEv::Switched {
                        duration: dur,
                        elapsed,
                        crossfaded: false,
                        plan: self.next_plan,
                        play_no: self.play_no,
                    });
                return true;
            }
            // Nothing preloaded: flush the tail and report the end once the
            // device has drained the ring.
            let mut stereo = Vec::new();
            if let Some(r) = self.res.as_mut() {
                stereo = r.flush(&to_stereo(&self.chunk, 2));
            }
            let n = self.write(&stereo);
            self.drain_or_end(pos);
            return n > 0;
        }

        // Start a crossfade when the next track is waiting and it is time.
        if !self.xfading && fade > 0.0 && remaining > 0.0 && remaining <= fade {
            if let Some((_, ref mut nd, _, _)) = self.next {
                let _ = nd;
                self.xfading = true;
            }
        }

        if !stereo.is_empty() {
            let mut out = self.res.as_mut().map(|r| r.process(&stereo)).unwrap_or_default();
            if self.xfading {
                out = self.mix_crossfade(out, fade, false);
            }
            self.write(&out);
            // Viz bars from the device-rate stream.
            if self.viz_on {
                if let Some(v) = self.viz.as_mut() {
                    if v.feed(&out) {
                        *self.state.bars.lock().unwrap() = v.bars;
                    }
                }
            }
            true
        } else {
            false
        }
    }

    /// Mix the incoming track into the outgoing one over the crossfade
    /// window. Both are already at the device rate: `cur` came out of the
    /// current resampler, and the next track is pulled through its own
    /// resampler into `mix_buf` until it covers the same frames.
    fn mix_crossfade(&mut self, cur: Vec<f32>, fade: f64, force: bool) -> Vec<f32> {
        let dec = self.dec.as_ref().expect("xfade without a decoder");
        let remaining = (dec.info.duration - dec.frames_out as f64 / dec.info.sample_rate.max(1) as f64).max(0.0);
        let done = if fade > 0.0 { (1.0 - remaining / fade).clamp(0.0, 1.0) } else { 1.0 };
        let (g_out, g_in) = crossfade_gains(done);
        let mut next_ended = false;
        if let Some((_, nd, nres, ndsp)) = self.next.as_mut() {
            let mut raw = Vec::new();
            while self.mix_buf.len() < cur.len() {
                raw.clear();
                if !nd.next_chunk(&mut raw) {
                    next_ended = true;
                    break;
                }
                let mut ns = to_stereo(&raw, nd.info.channels);
                ndsp.process(&mut ns);
                let o = nres.process(&ns);
                self.mix_buf.extend_from_slice(&o);
            }
        }
        let mut out = cur;
        let frames = (out.len() / 2).min(self.mix_buf.len() / 2);
        for f in 0..frames {
            out[f * 2] = out[f * 2] * g_out as f32 + self.mix_buf[f * 2] * g_in as f32;
            out[f * 2 + 1] = out[f * 2 + 1] * g_out as f32 + self.mix_buf[f * 2 + 1] * g_in as f32;
        }
        self.mix_buf.drain(..frames * 2);
        if force || next_ended || done >= 1.0 {
            // The fade is over: the incoming track becomes the current one,
            // and whatever of it is already converted plays straight after.
            if let Some((_, nd, nres, ndsp)) = self.next.take() {
                let dur = nd.info.duration;
                out.extend_from_slice(&self.mix_buf);
                let queued = self.mix_buf.len() / 2;
                self.mix_buf.clear();
                let at = (nd.frames_out as f64 / nd.info.sample_rate.max(1) as f64
                    - (out.len() / 2) as f64 / self.out_rate.max(1) as f64 * self.speed)
                    .max(0.0);
                let _ = queued;
                self.dsp = ndsp;
                self.res = Some(nres);
                self.dec = Some(nd);
                self.xfading = false;
                self.state.ledger.lock().unwrap().mark(self.written, at);
                let _ = self.ev.send(EngineEv::Switched {
                    duration: dur,
                    elapsed: done * fade,
                    crossfaded: true,
                    plan: self.next_plan,
                    play_no: self.play_no,
                });
                self.next_path = None;
            }
        }
        out
    }

    /// Write interleaved stereo into the ring, dropping frames that do not
    /// fit (the ring is sized to hold hundreds of ms, so this is rare).
    fn write(&mut self, stereo: &[f32]) -> usize {
        let ch = self.shared.channels.load(Ordering::Relaxed).max(1) as usize;
        // A loud master or two songs crossfading can pass full scale here;
        // the limiter in the device callback brings that down cleanly.
        self.out_buf = crate::audio::dsp::from_stereo(stereo, ch);
        self.shared.ending.store(false, Ordering::Relaxed);
        let n = self.shared.ring.read().unwrap().write(&self.out_buf);
        self.written += n as u64;
        n
    }

    fn drain_or_end(&mut self, elapsed: f64) {
        // Let the device play the last buffered frames, then end.
        self.shared.ending.store(true, Ordering::Relaxed);
        loop {
            if let Ok(cmd) = self.rx.try_recv() {
                // A new command arrived mid-drain; it takes over the end.
                self.pending = Some(cmd);
                return;
            }
            let used = self.shared.ring.read().unwrap().used_frames();
            if used == 0 {
                let _ = self.ev.send(EngineEv::Ended { elapsed, natural: true, play_no: self.play_no });
                self.dec = None;
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// The worker loop: commands first, then feed while playing. Sleeps scale
/// with how much the ring still holds, so the thread idles when paused and
/// wakes a few dozen times a second while playing.
/// One line in audio.log when the output ran dry mid-song, at most once a
/// second, so a crackle the owner hears leaves a trace with its time.
fn note_underruns(shared: &Shared, seen: &mut u64, last: &mut Option<Instant>) {
    let now = shared.underruns.load(Ordering::Relaxed);
    if now < *seen {
        *seen = now; // the device was reopened: a fresh count
    }
    if now <= *seen || last.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
        return;
    }
    use std::io::Write;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let used = shared.ring.read().map(|r| r.used_frames()).unwrap_or(0);
    let p = crate::settings::app_dir().join("audio.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{stamp} underruns +{} total={now} clipped={} ring={used}", now - *seen, shared.clipped.load(Ordering::Relaxed));
    }
    *seen = now;
    *last = Some(Instant::now());
}

/// Seconds between retries on a dead device: quick while a song plays,
/// slower while nothing does, so an empty PC costs next to nothing.
const RETRY_PLAYING: Duration = Duration::from_secs(2);
const RETRY_IDLE: Duration = Duration::from_secs(5);
/// How often a playing stream checks whether Windows moved its default.
const DEFAULT_CHECK: Duration = Duration::from_secs(3);

fn run(mut w: Worker) {
    let mut last_retry: Option<Instant> = None;
    let mut last_check = Instant::now();
    let mut seen_underruns = w.shared.underruns.load(Ordering::Relaxed);
    let mut last_note: Option<Instant> = None;
    // The stream lives on this thread for as long as the worker runs.
    let mut out = w.open_output();
    loop {
        if let Some(cmd) = w.pending.take() {
            if !handle(&mut w, cmd, &mut out) {
                return;
            }
            continue;
        }
        // Device gone (unplugged, or none at start): try again now and then,
        // playing or not, and fall back to the default when the saved one
        // stays away.
        if !w.shared.alive.load(Ordering::Relaxed) {
            let gap = if w.playing { RETRY_PLAYING } else { RETRY_IDLE };
            if last_retry.map(|t| t.elapsed() >= gap).unwrap_or(true) {
                last_retry = Some(Instant::now());
                drop(out.take());
                out = w.open_output();
            }
        } else {
            last_retry = None;
        }
        // Block when there is nothing to play; otherwise poll lightly.
        if !w.playing || w.dec.is_none() || !w.shared.alive.load(Ordering::Relaxed) {
            let wait = if w.shared.alive.load(Ordering::Relaxed) { 500 } else { 250 };
            match w.rx.recv_timeout(Duration::from_millis(wait)) {
                Ok(cmd) => {
                    if !handle(&mut w, cmd, &mut out) {
                        return;
                    }
                    continue;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
        match w.rx.try_recv() {
            Ok(cmd) => {
                if !handle(&mut w, cmd, &mut out) {
                    return;
                }
                continue;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }

        // Following the Windows default: move with it when it changes.
        if last_check.elapsed() >= DEFAULT_CHECK {
            last_check = Instant::now();
            if w.device_moved() {
                drop(out.take());
                out = w.open_output();
                continue;
            }
        }
        note_underruns(&w.shared, &mut seen_underruns, &mut last_note);

        let fed = w.feed();
        if !w.playing {
            continue;
        }
        // Sleep enough to keep the ring comfortably full without spinning.
        let used = w.shared.ring.read().unwrap().used_frames();
        let cap = w.shared.ring.read().unwrap().capacity_frames();
        let target = cap * 3 / 4;
        let ms = if !fed && used < target {
            4 // starved: poll fast until audio flows again
        } else if used < target {
            8
        } else {
            20
        };
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// Tell Windows this thread feeds audio, so a busy PC or a busy window
/// cannot starve it (the same class every music player's audio thread uses).
fn pro_audio_thread() {
    #[cfg(windows)]
    unsafe {
        use windows::core::w;
        use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
        let mut idx = 0u32;
        let _ = AvSetMmThreadCharacteristicsW(w!("Audio"), &mut idx);
    }
}

fn clamp_speed(v: f64) -> f64 {
    if v.is_finite() { v.clamp(0.5, 2.0) } else { 1.0 }
}

/// The rate the resampler reads a file at. Reading it faster than it was
/// recorded plays it faster. Kept on a 25 Hz grid so the converter's block
/// sizes stay small.
fn eff_rate(sr: u32, speed: f64) -> u32 {
    if (speed - 1.0).abs() < 1e-6 {
        return sr;
    }
    (((sr as f64 * speed) / 25.0).round() * 25.0).max(8000.0) as u32
}

/// Handle one command. Returns false when the worker should exit.
fn handle(w: &mut Worker, cmd: Cmd, out: &mut Option<output::Output>) -> bool {
    match cmd {
        Cmd::Exit => return false,
        Cmd::Play { path, seek } => {
            w.play_no += 1;
            w.playing = true;
            w.load(&path, seek);
            w.shared.fade_cur.store(0.0f32.to_bits(), Ordering::Relaxed);
            w.shared.set_playback(true, w.settings.settings.lock().unwrap().playback_fades);
        }
        Cmd::SetNext { path, plan } => w.preload(path, plan),
        Cmd::Pause => {
            w.playing = false;
            w.shared.set_playback(false, w.settings.settings.lock().unwrap().playback_fades);
        }
        Cmd::Resume => {
            w.playing = true;
            w.shared.set_playback(true, w.settings.settings.lock().unwrap().playback_fades);
        }
        Cmd::Seek { seconds } => {
            if let Some(d) = w.dec.as_mut() {
                let _ = d.seek(seconds);
                let ch = w.shared.channels.load(Ordering::Relaxed).max(1) as usize;
                w.shared.swap_ring(Arc::new(crate::audio::ring::Ring::new(
                    w.out_rate as usize * ch / 4,
                    ch,
                )));
                w.written = 0;
                w.state.ledger.lock().unwrap().mark(0, seconds);
                w.stop_fade();
                if let Some(r) = w.res.as_mut() {
                    r.reset();
                }
            }
        }
        Cmd::ReplayGain { mode } => {
            w.dsp.set_replaygain(&mode);
            if let Some((_, _, _, nd)) = w.next.as_mut() {
                nd.set_replaygain(&mode);
            }
            // Re-read the song from the heard spot so the new level is
            // heard now, not after the buffered half second.
            w.restart_here();
        }
        Cmd::Viz { on } => {
            w.viz_on = on;
            if on && w.viz.is_none() {
                w.viz = Some(Viz::new(w.out_rate));
            }
            if !on {
                *w.state.bars.lock().unwrap() = [0.0; BARS];
            }
        }
        Cmd::Speed { rate } => {
            let rate = clamp_speed(rate);
            if (rate - w.speed).abs() > 1e-6 {
                // Where the ear is now, measured at the old speed, then the
                // stream restarts there so the new speed is heard at once
                // and the clock stays exact.
                let at = w.heard();
                w.speed = rate;
                w.state.ledger.lock().unwrap().speed = rate;
                w.restart_at(at);
            }
        }
        Cmd::Reopen { reply } => {
            // Let go of the old device before taking the new one; WASAPI
            // will not always share an endpoint between two streams.
            *out = None;
            *out = w.open_output();
            if let Some(r) = reply {
                let _ = r.send(w.state.device.lock().unwrap().clone());
            }
        }
    }
    true
}

impl Engine {
    /// Starts the worker and the first output device. A missing device is
    /// not fatal: the worker keeps retrying and the player still runs.
    pub fn new(settings: Arc<SettingsFile>) -> Engine {
        let (engine, w) = Engine::parts(settings);
        std::thread::Builder::new()
            .name("smp-audio".into())
            .spawn(move || {
                pro_audio_thread();
                run(w)
            })
            .ok();
        engine
    }

    /// An engine whose worker never runs: no audio device opens, commands go
    /// nowhere and no event ever comes. For tests of what drives it.
    #[cfg(test)]
    pub fn detached(settings: Arc<SettingsFile>) -> Engine {
        Engine::parts(settings).0
    }

    fn parts(settings: Arc<SettingsFile>) -> (Engine, Worker) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (ev_tx, ev_rx) = std::sync::mpsc::channel();
        let (rate, ch) = {
            // The device opens at the track's rate; the worker reopens on
            // change. Start with the standard pair.
            let _s = settings.settings.lock().unwrap();
            (48000u32, 2u32)
        };
        let shared = Shared::new(rate, ch, rate as usize * ch as usize / 4);
        let state = Arc::new(EngineShared {
            ledger: Mutex::new(Ledger::new()),
            cur: Mutex::new(Arc::clone(&shared)),
            volume: AtomicU32::new(1.0f32.to_bits()),
            bars: Mutex::new([0.0; BARS]),
            device: Mutex::new(DeviceStatus::default()),
            eq: Arc::new({
                let s = settings.settings.lock().unwrap();
                let eq = EqControl::new(EqSpec::new(s.eq_enabled, &s.eq_gains, s.preamp_db));
                eq.set_loudness(&s.loudness);
                eq
            }),
        });
        let mut w = Worker {
            rx,
            ev: ev_tx,
            shared: Arc::clone(&shared),
            state: Arc::clone(&state),
            settings: Arc::clone(&settings),
            dec: None,
            res: None,
            dsp: Dsp::new(),
            next: None,
            out_rate: rate,
            playing: false,
            viz_on: false,
            viz: None,
            written: 0,
            xfading: false,
            next_path: None,
            next_plan: NextPlan::default(),
            play_no: 0,
            chunk: Vec::new(),
            mix_buf: Vec::new(),
            out_buf: Vec::new(),
            pending: None,
            speed: 1.0,
        };
        {
            let s = settings.settings.lock().unwrap();
            w.dsp.set_replaygain(&s.replaygain);
            w.speed = clamp_speed(s.speed);
            state.ledger.lock().unwrap().speed = w.speed;
        }
        (Engine { tx, plays: std::sync::atomic::AtomicU64::new(0), state, events: Mutex::new(ev_rx) }, w)
    }

    pub fn play(&self, path: &Path, seek: f64) {
        self.plays.fetch_add(1, Ordering::SeqCst);
        let _ = self.tx.send(Cmd::Play { path: path.to_path_buf(), seek });
    }
    /// Plays asked for so far: an event with another `play_no` is stale.
    pub fn plays(&self) -> u64 {
        self.plays.load(Ordering::SeqCst)
    }
    pub fn set_next(&self, path: Option<&Path>, plan: NextPlan) {
        let _ = self.tx.send(Cmd::SetNext { path: path.map(|p| p.to_path_buf()), plan });
    }
    pub fn pause(&self) {
        let _ = self.tx.send(Cmd::Pause);
    }
    pub fn resume(&self) {
        let _ = self.tx.send(Cmd::Resume);
    }
    pub fn seek(&self, seconds: f64) {
        let _ = self.tx.send(Cmd::Seek { seconds });
    }
    /// EQ on or off and the band gains: heard on the device's next buffer.
    pub fn set_eq(&self, enabled: bool, gains: &[f64]) {
        let preamp = self.state.eq.get().preamp_db;
        self.state.eq.set(EqSpec::new(enabled, gains, preamp));
    }
    /// The loudness boost: heard on the device's next buffer.
    pub fn set_preamp(&self, db: f64) {
        self.state.eq.set_preamp(db);
    }
    /// How loud every song plays overall: heard on the next buffer.
    pub fn set_loudness(&self, mode: &str) {
        self.state.eq.set_loudness(mode);
    }
    /// The ReplayGain mode: the song is re-read from the heard spot, so the
    /// new level is heard within a buffer.
    pub fn set_replaygain(&self, mode: &str) {
        let _ = self.tx.send(Cmd::ReplayGain { mode: mode.into() });
    }
    pub fn set_viz(&self, on: bool) {
        let _ = self.tx.send(Cmd::Viz { on });
    }
    pub fn set_speed(&self, rate: f64) {
        let _ = self.tx.send(Cmd::Speed { rate });
    }
    /// Reopen the saved device (or the default) and wait for the result:
    /// the device actually in use. None if the audio thread did not answer
    /// in time.
    pub fn reopen_wait(&self, timeout: Duration) -> Option<DeviceStatus> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.tx.send(Cmd::Reopen { reply: Some(tx) }).ok()?;
        rx.recv_timeout(timeout).ok()
    }
    pub fn exit(&self) {
        let _ = self.tx.send(Cmd::Exit);
    }

    /// Volume 0 to 1, on the live device and every later one.
    pub fn set_volume(&self, v: f32) {
        self.state.volume.store(v.to_bits(), Ordering::Relaxed);
        self.cur().volume.store(v.to_bits(), Ordering::Relaxed);
    }

    fn cur(&self) -> Arc<Shared> {
        Arc::clone(&self.state.cur.lock().unwrap())
    }

    /// Seconds into the loaded song. None until a song is actually loaded:
    /// an empty clock is not the start, and reporting 0 threw away the place
    /// remembered from the last session while the device was still opening.
    pub fn placed(&self) -> Option<f64> {
        if self.state.ledger.lock().unwrap().marks.is_empty() {
            return None;
        }
        Some(self.position())
    }

    /// Seconds inside the current track, from the device's own frame count.
    pub fn position(&self) -> f64 {
        let cur = self.cur();
        let rate = cur.rate.load(Ordering::Relaxed).max(1);
        let consumed = cur.played_frames();
        self.state.ledger.lock().unwrap().position(consumed, rate)
    }

    pub fn device(&self) -> DeviceStatus {
        self.state.device.lock().unwrap().clone()
    }

    /// Crackle counters from the live device: short callbacks mid-song and
    /// samples past full scale.
    pub fn audio_stats(&self) -> (u64, u64) {
        let cur = self.cur();
        (cur.underruns.load(Ordering::Relaxed), cur.clipped.load(Ordering::Relaxed))
    }

    pub fn bars(&self) -> [f32; BARS] {
        *self.state.bars.lock().unwrap()
    }

    /// True when the output stream has signalled an error (device gone).
    pub fn output_dead(&self) -> bool {
        !self.cur().alive.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod fade_tests {
    use super::*;

    fn wav(path: &Path, seconds: u32) {
        let data = vec![0u8; (48_000 * seconds * 4) as usize];
        let mut b = b"RIFF".to_vec();
        b.extend((36 + data.len() as u32).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(2u16.to_le_bytes());
        b.extend(48_000u32.to_le_bytes());
        b.extend((48_000u32 * 4).to_le_bytes());
        b.extend(4u16.to_le_bytes());
        b.extend(16u16.to_le_bytes());
        b.extend(b"data");
        b.extend((data.len() as u32).to_le_bytes());
        b.extend(data);
        std::fs::write(path, b).unwrap();
    }

    fn feed_until(w: &mut Worker, what: &str, mut done: impl FnMut(&Worker) -> bool) {
        let start = Instant::now();
        while !done(w) {
            assert!(start.elapsed() < Duration::from_secs(20), "never came: {what}");
            if !w.feed() {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// A song queued during a crossfade takes the next one away. The song
    /// that plays must still report its end, or the player stays silent.
    #[test]
    fn a_fade_whose_next_song_is_taken_away_still_ends() {
        let dir = std::env::temp_dir().join(format!("smp-fade-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, c) = (dir.join("a.wav"), dir.join("b.wav"), dir.join("c.wav"));
        for f in [&a, &b, &c] {
            wav(f, 4);
        }
        let settings = Arc::new(SettingsFile::load(dir.join("settings.json")));
        settings.settings.lock().unwrap().crossfade_seconds = 2.0;
        let (engine, mut w) = Engine::parts(settings);
        // Plays the ring the way a device would, only faster.
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let device = {
            let (shared, stop) = (Arc::clone(&w.shared), Arc::clone(&stop));
            std::thread::spawn(move || {
                let mut buf = vec![0f32; 4096];
                while !stop.load(Ordering::Relaxed) {
                    let ring = Arc::clone(&*shared.ring.read().unwrap());
                    ring.read(&mut buf);
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        };
        let mut out = None;
        let plan = |id| NextPlan { id: Some(id), slot: None };
        let events = |e: &Engine| -> Vec<EngineEv> { e.events.lock().unwrap().try_iter().collect() };

        // Taken away mid-fade.
        handle(&mut w, Cmd::Play { path: a.clone(), seek: 0.0 }, &mut out);
        w.preload(Some(b.clone()), plan(2));
        feed_until(&mut w, "the fade", |w| w.xfading);
        w.preload(None, NextPlan::default());
        assert!(!w.xfading && w.mix_buf.is_empty());
        feed_until(&mut w, "the end", |w| w.dec.is_none());
        let got = events(&engine);
        assert!(got.iter().any(|e| matches!(e, EngineEv::Ended { natural: true, .. })));
        assert!(!got.iter().any(|e| matches!(e, EngineEv::Switched { .. })));

        // Asked for again mid-fade: the fade goes on, with the newest plan.
        handle(&mut w, Cmd::Play { path: a.clone(), seek: 0.0 }, &mut out);
        w.preload(Some(b.clone()), plan(2));
        feed_until(&mut w, "the fade", |w| w.xfading);
        w.preload(Some(b.clone()), plan(5));
        assert!(w.xfading);

        // Another song instead: that one fades in, from its top.
        w.preload(Some(c.clone()), plan(3));
        assert!(!w.xfading);
        assert_eq!(w.next.as_ref().unwrap().1.frames_out, 0);
        feed_until(&mut w, "the switch", |w| w.next.is_none());
        let got = events(&engine);
        assert!(got.iter().any(|e| matches!(e, EngineEv::Switched { plan, .. } if plan.id == Some(3))));

        // A jump back out of the fade: the next song starts from its top.
        handle(&mut w, Cmd::Play { path: a.clone(), seek: 0.0 }, &mut out);
        w.preload(Some(b.clone()), plan(2));
        feed_until(&mut w, "some of the next song", |w| w.xfading && w.next.as_ref().is_some_and(|n| n.1.frames_out > 0));
        handle(&mut w, Cmd::Seek { seconds: 0.5 }, &mut out);
        assert!(!w.xfading && w.mix_buf.is_empty());
        assert_eq!(w.next.as_ref().unwrap().1.frames_out, 0);

        stop.store(true, Ordering::Relaxed);
        device.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A remembered place past the end of the file used to seek off the audio,
    /// so the song ended on the first read. It now lands inside the song, and
    /// an engine with nothing loaded does not pretend to be at the start.
    #[test]
    fn a_remembered_place_past_the_end_starts_in_the_song() {
        let dir = std::env::temp_dir().join(format!("smp-seek-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(SettingsFile::load(dir.join("settings.json")));
        let (engine, mut w) = Engine::parts(settings);
        assert!(engine.placed().is_none());
        let a = dir.join("a.wav");
        wav(&a, 2);
        let mut out = None;
        handle(&mut w, Cmd::Play { path: a.clone(), seek: 30.0 }, &mut out);
        let at = engine.placed().expect("the song was loaded");
        assert!(at < 1.9, "landed at {at}, past the audio");
        assert!(w.feed() || w.dec.is_some(), "the song ended on the first read");
        assert!(w.dec.is_some());
        handle(&mut w, Cmd::Play { path: a, seek: 1.0 }, &mut out);
        let mid = engine.placed().expect("reloaded");
        assert!((mid - 1.0).abs() < 0.05, "a place inside the song landed at {mid}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
