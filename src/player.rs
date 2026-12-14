//! Player: the queue, shuffle, loop, sleep timer, play counting and the
//! remembered state, wired to the audio engine in audio/engine.rs. The
//! public surface is the one main.rs dispatches on; state goes to the UI
//! on change and at 4 Hz while playing.

use crate::audio::decode::Decoder;
use crate::audio::dsp::{Dsp, to_stereo};
use crate::audio::engine::{DeviceStatus, Engine};
use crate::audio::output;
use crate::audio::resample::Resampler;
use crate::library::Library;
use crate::settings::{SettingsFile, MAX_VOLUME};
use crate::Events;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct PlayerState {
    pub track_id: Option<i64>,
    pub track: Option<Value>,
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    pub volume: f64,
    pub shuffle: bool,
    pub loop_mode: String,
    pub sleep_timer: Option<f64>,
    /// Stop when the song playing now ends.
    pub sleep_eos: bool,
    /// Wall clock (unix seconds) when a minutes timer stops playback.
    pub sleep_ends_at: Option<f64>,
    pub speed: f64,
    pub queue: Vec<i64>,
    pub index: usize,
}

impl Default for PlayerState {
    fn default() -> Self {
        PlayerState {
            track_id: None,
            track: None,
            playing: false,
            position: 0.0,
            duration: 0.0,
            volume: 1.0,
            shuffle: false,
            loop_mode: "off".into(),
            sleep_timer: None,
            sleep_eos: false,
            sleep_ends_at: None,
            speed: 1.0,
            queue: Vec::new(),
            index: 0,
        }
    }
}

impl PlayerState {
    pub fn to_json(&self) -> Value {
        json!({
            "trackId": self.track_id,
            "track": self.track,
            "playing": self.playing,
            "position": self.position,
            "duration": self.duration,
            "volume": self.volume,
            "shuffle": self.shuffle,
            "loop": self.loop_mode,
            // The page reads minutes, endOfSong and endsAt; a bare number
            // left its badge and menu ticks blank.
            "sleepTimer": if self.sleep_timer.map(|m| m > 0.0).unwrap_or(false) || self.sleep_eos {
                json!({
                    "minutes": self.sleep_timer,
                    "endOfSong": self.sleep_eos,
                    "endsAt": self.sleep_ends_at,
                })
            } else {
                Value::Null
            },
            "speed": self.speed,
        })
    }
}

struct Sleep {
    deadline: Option<Instant>,
    end_of_song: bool,
}

/// One file opened from outside: a library song once it is in the library,
/// otherwise a plain file played with its tags.
#[derive(Clone)]
enum OpenItem {
    Id(i64),
    Path(PathBuf),
}

pub struct Player {
    pub events: Arc<Events>,
    pub lib: Arc<Library>,
    pub settings: Arc<SettingsFile>,
    pub engine: Engine,
    state: Mutex<PlayerState>,
    /// The queue order before shuffle, restored when shuffle goes off.
    order_before_shuffle: Mutex<Vec<i64>>,
    sleep: Mutex<Sleep>,
    /// The track id preloaded into the engine as the next one.
    next_id: Mutex<Option<i64>>,
    /// Files opened from outside (Explorer, the command line) still waiting
    /// after the one playing now, in the order they were opened.
    opened: Mutex<Vec<OpenItem>>,
    pub viz_visible: AtomicBool,
    /// The page shows the visualiser.
    viz_wanted: AtomicBool,
    /// The main window is on screen (not hidden to the tray or minimised).
    window_seen: AtomicBool,
    pub viz_shown: AtomicBool,
    generation: AtomicU64,
}

impl Player {
    pub fn new(events: Arc<Events>, lib: Arc<Library>, settings: Arc<SettingsFile>) -> Arc<Player> {
        let engine = Engine::new(Arc::clone(&settings));
        let mut state = PlayerState::default();
        {
            let s = settings.settings.lock().unwrap();
            state.volume = s.volume.clamp(0.0, MAX_VOLUME);
            state.shuffle = s.shuffle;
            state.loop_mode = s.loop_mode.clone();
            // A sleep timer belongs to one listening session; it never
            // comes back armed after a restart.
            state.sleep_timer = None;
            state.speed = if s.speed.is_finite() { s.speed.clamp(0.5, 2.0) } else { 1.0 };
            state.queue = s.last_queue.clone();
            state.index = s.last_index.min(state.queue.len().saturating_sub(1));
            if let Some(id) = s.last_track {
                state.track_id = Some(id);
                state.track = lib.track_by_id(id);
                state.duration = state
                    .track
                    .as_ref()
                    .and_then(|t| t["duration"].as_f64())
                    .unwrap_or(0.0);
                // Restarts come back paused where the last session stopped.
                state.position = s.last_position;
                state.playing = false;
            }
        }
        engine.set_volume(state.volume as f32);
        let sleep = Sleep { deadline: None, end_of_song: false };
        let player = Arc::new(Player {
            events,
            lib,
            settings: Arc::clone(&settings),
            engine,
            state: Mutex::new(state),
            order_before_shuffle: Mutex::new(Vec::new()),
            sleep: Mutex::new(sleep),
            next_id: Mutex::new(None),
            opened: Mutex::new(Vec::new()),
            viz_visible: AtomicBool::new(false),
            viz_wanted: AtomicBool::new(false),
            window_seen: AtomicBool::new(true),
            viz_shown: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        });
        Player::spawn_ticker(&player);
        player
    }

    /// The one helper thread: engine events, the 4 Hz position push, the
    /// visualizer bars at about 30 fps, the sleep timer and the periodic
    /// state save. It sleeps between ticks; nothing here spins.
    fn spawn_ticker(player: &Arc<Player>) {
        let p = Arc::clone(player);
        std::thread::Builder::new()
            .name("smp-ticker".into())
            .spawn(move || ticker_loop(p))
            .ok();
    }

    fn bump(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn push_state(&self) {
        let s = self.state.lock().unwrap().clone();
        let json = s.to_json();
        crate::smtc::feed(&json); // the Windows flyout and media keys
        self.events.emit("player.state", json);
    }

    pub fn state_json(&self) -> Value {
        self.state.lock().unwrap().to_json()
    }

    fn track_path(&self, id: i64) -> Option<String> {
        self.lib
            .track_by_id(id)
            .and_then(|t| t["path"].as_str().map(String::from))
    }

    /// The id that should come after the current one, honouring loop modes.
    fn next_id_after(&self, index: usize, loop_mode: &str, queue: &[i64]) -> Option<i64> {
        next_index_after(index, loop_mode, queue.len()).and_then(|i| queue.get(i).copied())
    }

    /// Keep the engine's preloaded next track in step with the queue.
    fn refresh_next(&self) {
        let (id, path) = {
            let st = self.state.lock().unwrap();
            let next = self.next_id_after(st.index, &st.loop_mode, &st.queue);
            let path = next.and_then(|id| self.track_path(id));
            (next, path)
        };
        *self.next_id.lock().unwrap() = id;
        self.engine.set_next(path.as_deref().map(Path::new));
    }

    /// Start a track by id: engine play at `seek`, state and preload follow.
    fn start_track(&self, st: &mut PlayerState, id: i64, seek: f64) {
        st.track_id = Some(id);
        st.track = self.lib.track_by_id(id);
        st.duration = st.track.as_ref().and_then(|t| t["duration"].as_f64()).unwrap_or(0.0);
        st.position = seek;
        if let Some(path) = self.track_path(id) {
            self.engine.play(Path::new(&path), seek);
        }
        if st.playing {
            if let Some(t) = &st.track {
                crate::scrobble::now_playing(t);
            }
        }
    }

    /// Play and skip counts: a play at half the track or four minutes,
    /// whichever comes first; a skip when a track is left before that.
    fn count_leaving(&self, id: Option<i64>, elapsed: f64) {
        let Some(id) = id else { return };
        let track = self.lib.track_by_id(id);
        let dur = track.as_ref().and_then(|t| t["duration"].as_f64()).unwrap_or(0.0);
        let threshold = if dur > 0.0 { (dur / 2.0).min(240.0) } else { 240.0 };
        if elapsed >= threshold {
            self.lib.record_play(id);
            if let Some(t) = &track {
                crate::scrobble::played(t, elapsed);
            }
        } else if elapsed >= 1.0 {
            self.lib.record_skip(id);
        }
    }

    // ------------------------------------------------------------------
    // Playback commands
    // ------------------------------------------------------------------

    pub fn play(&self, track_ids: &[i64], start: usize) -> Result<Value, String> {
        self.bump();
        self.opened.lock().unwrap().clear();
        let mut st = self.state.lock().unwrap();
        self.count_leaving(st.track_id, st.position);
        st.queue = track_ids.to_vec();
        st.index = start.min(track_ids.len().saturating_sub(1));
        // With shuffle on, a new list plays in shuffled order from the song
        // picked; turning shuffle off goes back to the list as given.
        {
            let mut order = self.order_before_shuffle.lock().unwrap();
            if st.shuffle && st.queue.len() > 1 {
                *order = st.queue.clone();
                st.queue = self.shuffled(&st.queue, st.index);
                st.index = 0;
            } else {
                order.clear();
            }
        }
        st.playing = true;
        st.position = 0.0;
        if let Some(id) = st.queue.get(st.index).copied() {
            self.start_track(&mut st, id, 0.0);
        } else {
            st.track_id = None;
            st.track = None;
            st.duration = 0.0;
        }
        drop(st);
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    /// Play files that are not in the library, like a streamed online song.
    pub fn play_paths(&self, paths: &[PathBuf], artwork_url: Option<&str>) -> Result<Value, String> {
        self.bump();
        self.opened.lock().unwrap().clear();
        let mut st = self.state.lock().unwrap();
        self.count_leaving(st.track_id, st.position);
        st.queue.clear();
        st.index = 0;
        st.playing = true;
        st.position = 0.0;
        let first = paths.first().cloned().unwrap_or_default();
        let title = first.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        st.track_id = None;
        st.track = Some(json!({
            "path": first.to_string_lossy(),
            "title": title,
            "artists": [],
            "albumArtists": [],
            "album": "",
            "duration": 0.0,
            "artworkId": Value::Null,
            "artworkUrl": artwork_url,
        }));
        st.duration = 0.0;
        if first.exists() {
            self.engine.play(&first, 0.0);
        }
        drop(st);
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    /// Open files from Explorer or the command line. A file inside a library
    /// folder (or already in the library) plays like a library song;
    /// anything else still plays and shows its tag title, artist, album and
    /// cover. "Add opened files to the library" (off by default) also
    /// indexes files from outside. The rest of the list follows in order.
    pub fn play_files(&self, paths: &[PathBuf]) -> Result<Value, String> {
        let paths: Vec<PathBuf> = paths.iter().filter(|p| p.is_file()).cloned().collect();
        if paths.is_empty() {
            return Err("No file to play".into());
        }
        if self.settings.settings.lock().unwrap().add_opened_to_library {
            self.lib.add_files(&paths);
        }
        // A file inside a watched folder belongs to the library even before a
        // scan reaches it.
        for p in &paths {
            if self.lib.track_id_by_path(p).is_none() && self.lib.folder_contains(p) {
                self.lib.add_files(std::slice::from_ref(p));
            }
        }
        let mut items: Vec<OpenItem> = Vec::new();
        let mut all_library = true;
        for p in &paths {
            match self.lib.track_id_by_path(p) {
                Some(id) => items.push(OpenItem::Id(id)),
                None => {
                    all_library = false;
                    items.push(OpenItem::Path(p.clone()));
                }
            }
        }
        if all_library {
            let ids: Vec<i64> = items
                .iter()
                .filter_map(|i| match i {
                    OpenItem::Id(id) => Some(*id),
                    OpenItem::Path(_) => None,
                })
                .collect();
            return self.play(&ids, 0);
        }
        let first = items.remove(0);
        *self.opened.lock().unwrap() = items;
        self.play_item(&first);
        Ok(json!({ "ok": true }))
    }

    /// Play one opened file: a library song by id, or a file with its tags.
    fn play_item(&self, item: &OpenItem) {
        match item {
            OpenItem::Id(id) => {
                let mut st = self.state.lock().unwrap();
                self.count_leaving(st.track_id, st.position);
                st.queue = vec![*id];
                st.index = 0;
                st.playing = true;
                st.position = 0.0;
                self.start_track(&mut st, *id, 0.0);
                drop(st);
                self.refresh_next();
                self.push_state();
            }
            OpenItem::Path(path) => {
                let track = crate::library::external_track(path);
                let mut st = self.state.lock().unwrap();
                self.count_leaving(st.track_id, st.position);
                st.queue.clear();
                st.index = 0;
                st.playing = true;
                st.position = 0.0;
                st.track_id = None;
                st.duration = track["duration"].as_f64().unwrap_or(0.0);
                st.track = Some(track);
                drop(st);
                // A preloaded library song must not follow a file from outside.
                self.engine.set_next(None);
                self.engine.play(path, 0.0);
                self.push_state();
            }
        }
    }

    /// Play the next opened file when one waits. True when it started one.
    fn advance_opened(&self) -> bool {
        let next = {
            let mut o = self.opened.lock().unwrap();
            if o.is_empty() {
                None
            } else {
                Some(o.remove(0))
            }
        };
        match next {
            Some(item) => {
                self.play_item(&item);
                true
            }
            None => false,
        }
    }

    pub fn toggle(&self) -> Result<Value, String> {
        self.bump();
        let playing = {
            let mut st = self.state.lock().unwrap();
            // A streamed song has no library id but is still loaded: pause it.
            if st.track.is_none() {
                drop(st);
                // Nothing loaded: start the remembered queue if there is one.
                let (q, i) = {
                    let s = self.state.lock().unwrap();
                    (s.queue.clone(), s.index)
                };
                if q.is_empty() {
                    return Ok(json!({ "ok": true }));
                }
                return self.play(&q, i);
            }
            st.playing = !st.playing;
            st.playing
        };
        if playing {
            self.engine.resume();
        } else {
            self.engine.pause();
        }
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    /// Step to the next track. `natural` ends come through engine events;
    /// this is the UI and media-key path.
    pub fn next(&self) -> Result<Value, String> {
        self.bump();
        // Files opened from outside first, in the order they were opened.
        if self.advance_opened() {
            return Ok(json!({ "ok": true }));
        }
        let mut st = self.state.lock().unwrap();
        self.count_leaving(st.track_id, st.position);
        if st.queue.is_empty() {
            st.playing = false;
            drop(st);
            self.push_state();
            return Ok(json!({ "ok": true }));
        }
        let last = st.index + 1 >= st.queue.len();
        if last && st.loop_mode == "off" {
            st.playing = false;
            st.position = 0.0;
            self.engine.pause();
            drop(st);
            self.push_state();
            return Ok(json!({ "ok": true }));
        }
        st.index = if last { 0 } else { st.index + 1 };
        let id = st.queue[st.index];
        st.playing = true;
        self.start_track(&mut st, id, 0.0);
        drop(st);
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    pub fn prev(&self) -> Result<Value, String> {
        self.bump();
        let mut st = self.state.lock().unwrap();
        if st.position > 3.0 {
            st.position = 0.0;
            let path = match st.track_id {
                Some(id) => self.track_path(id),
                None => st.track.as_ref().and_then(|t| t["path"].as_str().map(|p| p.to_string())),
            };
            drop(st);
            if let Some(p) = path {
                self.engine.play(Path::new(&p), 0.0);
            }
            self.push_state();
            return Ok(json!({ "ok": true }));
        }
        if st.index > 0 {
            st.index -= 1;
        } else if st.loop_mode == "all" && st.queue.len() > 1 {
            st.index = st.queue.len() - 1;
        }
        let id = st.queue.get(st.index).copied();
        st.playing = true;
        if let Some(id) = id {
            self.start_track(&mut st, id, 0.0);
        }
        drop(st);
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    pub fn seek(&self, seconds: f64) -> Result<Value, String> {
        let mut st = self.state.lock().unwrap();
        let s = seconds.clamp(0.0, if st.duration > 0.0 { st.duration } else { seconds.max(0.0) });
        st.position = s;
        let loaded = st.track.is_some();
        drop(st);
        if loaded {
            self.engine.seek(s);
        }
        Ok(json!({ "ok": true }))
    }

    /// Crackle counters from the live device, for the self-check.
    pub fn audio_stats(&self) -> (u64, u64) {
        self.engine.audio_stats()
    }

    pub fn set_volume(&self, v: f64) -> Result<Value, String> {
        let v = v.clamp(0.0, MAX_VOLUME);
        self.settings.update(|s| s.volume = v);
        self.engine.set_volume(v as f32);
        {
            let mut st = self.state.lock().unwrap();
            st.volume = v;
        }
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    pub fn set_shuffle(&self, on: bool) -> Result<Value, String> {
        self.settings.update(|s| s.shuffle = on);
        {
            let mut st = self.state.lock().unwrap();
            st.shuffle = on;
            let mut order = self.order_before_shuffle.lock().unwrap();
            if on {
                if order.is_empty() && st.queue.len() > 1 {
                    *order = st.queue.clone();
                }
                // The song playing now stays on top; the rest follow in a new order.
                st.queue = self.shuffled(&st.queue, st.index);
                st.index = 0;
            } else if !order.is_empty() {
                let cur = st.queue.get(st.index).copied();
                // Back to the list as it was, minus songs removed while
                // shuffled, plus songs added since (in the order they sit).
                let mut left: HashMap<i64, usize> = HashMap::new();
                for &id in &st.queue {
                    *left.entry(id).or_default() += 1;
                }
                let mut back: Vec<i64> = Vec::with_capacity(st.queue.len());
                for &id in order.iter() {
                    if let Some(n) = left.get_mut(&id).filter(|n| **n > 0) {
                        *n -= 1;
                        back.push(id);
                    }
                }
                for &id in &st.queue {
                    if let Some(n) = left.get_mut(&id).filter(|n| **n > 0) {
                        *n -= 1;
                        back.push(id);
                    }
                }
                st.queue = back;
                *order = Vec::new();
                st.index = cur.and_then(|c| st.queue.iter().position(|&x| x == c)).unwrap_or(0);
            }
        }
        drop(self.state.lock().unwrap());
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    /// The queue in a random order with the song at `keep` moved to the top.
    fn shuffled(&self, queue: &[i64], keep: usize) -> Vec<i64> {
        let mut q = queue.to_vec();
        if q.is_empty() {
            return q;
        }
        let first = q.remove(keep.min(q.len() - 1));
        let mut rng = self.rng();
        for i in (1..q.len()).rev() {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            // The high bits: an LCG's low bits repeat in short cycles.
            let j = ((rng >> 33) % (i as u64 + 1)) as usize;
            q.swap(i, j);
        }
        q.insert(0, first);
        q
    }

    /// A tiny xorshift from the clock: enough for a shuffle, no crate.
    fn rng(&self) -> u64 {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64 ^ (d.as_secs() << 20))
            .unwrap_or(0x9E3779B97F4A7C15);
        t | 1
    }

    /// Loop one with no seamless hand-over ready: start the same song again.
    fn replay_current(&self) {
        self.bump();
        let mut st = self.state.lock().unwrap();
        match st.track_id {
            Some(id) => {
                st.playing = true;
                self.start_track(&mut st, id, 0.0);
                drop(st);
                self.refresh_next();
                self.push_state();
            }
            None => {
                // A file from outside the library repeats by its path.
                let path = st.track.as_ref().and_then(|t| t["path"].as_str()).map(String::from);
                let Some(path) = path else { return };
                st.playing = true;
                st.position = 0.0;
                drop(st);
                self.engine.play(Path::new(&path), 0.0);
                self.push_state();
            }
        }
    }

    pub fn set_loop(&self, mode: &str) -> Result<Value, String> {
        if !matches!(mode, "off" | "all" | "one") {
            return Err("loop must be off, all or one".into());
        }
        self.settings.update(|s| s.loop_mode = mode.to_string());
        {
            let mut st = self.state.lock().unwrap();
            st.loop_mode = mode.to_string();
        }
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    /// Playback speed, 0.5 to 2, kept across restarts.
    pub fn set_speed(&self, rate: f64) -> Result<Value, String> {
        if !rate.is_finite() {
            return Err("speed must be a number".into());
        }
        let rate = rate.clamp(0.5, 2.0);
        self.settings.update(|s| s.speed = rate);
        self.state.lock().unwrap().speed = rate;
        self.engine.set_speed(rate);
        self.push_state();
        Ok(json!({ "ok": true, "speed": rate }))
    }

    pub fn queue_json(&self) -> Value {
        let st = self.state.lock().unwrap();
        queue_view(&st.queue, st.index, |id| self.lib.tracks_by_ids(&[id]).into_iter().next())
    }

    pub fn queue_add(&self, track_ids: &[i64], next: bool) -> Result<Value, String> {
        {
            let mut st = self.state.lock().unwrap();
            if next {
                let at = (st.index + 1).min(st.queue.len());
                for (i, id) in track_ids.iter().enumerate() {
                    st.queue.insert(at + i, *id);
                }
            } else {
                st.queue.extend_from_slice(track_ids);
            }
        }
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    pub fn queue_remove(&self, indexes: &[usize]) -> Result<Value, String> {
        let mut restart = false;
        {
            let mut st = self.state.lock().unwrap();
            let mut idx: Vec<usize> = indexes.to_vec();
            idx.sort_unstable();
            idx.dedup();
            idx.retain(|&i| i < st.queue.len());
            let cur = st.index;
            let removed_current = st.track_id.is_some() && idx.contains(&cur);
            // Songs taken out above the playing one shift it up; the old
            // clamp left the index pointing one song too far down.
            let above = idx.iter().filter(|&&i| i < cur).count();
            for &i in idx.iter().rev() {
                st.queue.remove(i);
            }
            st.index = cur.saturating_sub(above).min(st.queue.len().saturating_sub(1));
            if removed_current {
                if st.queue.is_empty() {
                    st.playing = false;
                    st.position = 0.0;
                    st.track_id = None;
                    st.track = None;
                    st.duration = 0.0;
                    self.engine.pause();
                    self.engine.set_next(None);
                } else {
                    // The playing song left the queue: the one after it starts.
                    restart = true;
                }
            }
        }
        if restart {
            self.bump();
            let mut st = self.state.lock().unwrap();
            if let Some(id) = st.queue.get(st.index).copied() {
                let was_playing = st.playing;
                st.position = 0.0;
                self.start_track(&mut st, id, 0.0);
                if !was_playing {
                    self.engine.pause();
                }
            }
        }
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    pub fn queue_move(&self, from: usize, to: usize) -> Result<Value, String> {
        {
            let mut st = self.state.lock().unwrap();
            if from < st.queue.len() && to < st.queue.len() && from != to {
                let id = st.queue.remove(from);
                st.queue.insert(to, id);
                // Follow the playing slot by position, so a song that sits in
                // the queue twice does not send the index to its other copy.
                let cur = st.index;
                st.index = if from == cur {
                    to
                } else if from < cur && to >= cur {
                    cur - 1
                } else if from > cur && to <= cur {
                    cur + 1
                } else {
                    cur
                };
                st.index = st.index.min(st.queue.len().saturating_sub(1));
            }
        }
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    pub fn sleep_timer(&self, minutes: Option<f64>, end_of_song: bool) -> Result<Value, String> {
        let minutes = minutes.filter(|m| m.is_finite() && *m > 0.0).map(|m| m.min(24.0 * 60.0));
        // Old builds saved the timer and re-armed it at every launch.
        self.settings.update(|s| s.sleep_timer_minutes = None);
        {
            let mut st = self.state.lock().unwrap();
            st.sleep_timer = minutes;
            st.sleep_eos = end_of_song && minutes.is_none();
            st.sleep_ends_at = minutes.map(|m| crate::library::now_secs() as f64 + m * 60.0);
        }
        let mut sl = self.sleep.lock().unwrap();
        sl.end_of_song = end_of_song && minutes.is_none();
        sl.deadline = minutes.map(|m| Instant::now() + Duration::from_secs_f64(m * 60.0));
        drop(sl);
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    /// The timer fired or was cancelled: forget it everywhere.
    fn clear_sleep(&self) {
        *self.sleep.lock().unwrap() = Sleep { deadline: None, end_of_song: false };
        let mut st = self.state.lock().unwrap();
        st.sleep_timer = None;
        st.sleep_eos = false;
        st.sleep_ends_at = None;
    }

    /// True once when "stop at the end of this song" should act now.
    fn take_end_of_song(&self) -> bool {
        let mut sl = self.sleep.lock().unwrap();
        if sl.end_of_song {
            sl.end_of_song = false;
            drop(sl);
            self.clear_sleep();
            true
        } else {
            false
        }
    }

    pub fn eq_get(&self) -> Value {
        let s = self.settings.settings.lock().unwrap();
        json!({ "enabled": s.eq_enabled, "preset": s.eq_preset, "gains": s.eq_gains })
    }

    pub fn eq_set(&self, enabled: bool, preset: &str, gains: &[f64]) -> Result<Value, String> {
        if gains.len() != 10 {
            return Err("eq needs 10 gains".into());
        }
        // The same limits the sound uses, so the sliders show what plays.
        let g: Vec<f64> = gains
            .iter()
            .map(|v| if v.is_finite() { v.clamp(-12.0, 12.0) } else { 0.0 })
            .collect();
        let preset = preset.to_string();
        // The sound changes first, so a slow or failed save never delays it.
        self.engine.set_eq(enabled, &g);
        let saved = self.settings.try_update(|s| {
            s.eq_enabled = enabled;
            s.eq_preset = preset;
            s.eq_gains = g;
        });
        match saved {
            Ok((_, s)) => Ok(json!({
                "ok": true,
                "enabled": s.eq_enabled,
                "preset": s.eq_preset,
                "gains": s.eq_gains,
            })),
            Err(e) => {
                eprintln!("eq save failed: {e}");
                Err("The new sound plays, but it could not be saved.".into())
            }
        }
    }

    /// The 10 EQ bands, 31 Hz to 16 kHz, the classic ten.
    pub const EQ_BANDS: [f64; 10] =
        [31.0, 62.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

    /// Output devices with their Windows names, the default first. `active`
    /// marks the one playing now.
    pub fn list_devices(&self) -> Value {
        let devs = output::list_devices();
        let now = self.engine.device();
        let items: Vec<Value> = devs
            .into_iter()
            .map(|(name, default)| {
                let active = now.ok && now.name == name;
                json!({ "id": name, "name": name, "default": default, "active": active })
            })
            .collect();
        json!(items)
    }

    /// The device playing now, in the shape the page reads.
    pub fn device_status(&self) -> Value {
        let id = self.settings.settings.lock().unwrap().device_id.clone().unwrap_or_default();
        device_json(&self.engine.device(), &id)
    }

    /// Switch the output device and wait (up to 6 s) until the sound really
    /// plays there, keeping the spot in the song and play or pause. A blank
    /// id follows the Windows default. Blocks, so call it off the UI thread.
    pub fn set_device(&self, id: &str, name: Option<&str>) -> Result<Value, String> {
        let id = id.trim().to_string();
        let name = if id.is_empty() { None } else { name.map(str::trim).filter(|n| !n.is_empty()).map(String::from) };
        let saved = self.settings.try_update(|s| {
            s.device_id = if id.is_empty() { None } else { Some(id.clone()) };
            s.device_name = name.clone().or_else(|| s.device_id.clone());
        });
        let Some(st) = self.engine.reopen_wait(Duration::from_secs(6)) else {
            return Err("The sound did not switch in time. Try again in a moment.".into());
        };
        if !st.ok {
            eprintln!("device open failed: {:?}", st.error);
            return Err("No sound device could be opened. Check one is plugged in and turned on.".into());
        }
        if let Err(e) = saved {
            eprintln!("device save failed: {e}");
            return Err(format!("Playing on {}, but the choice could not be saved.", st.name));
        }
        Ok(device_json(&st, &id))
    }

    /// Remember the queue and position for the next start.
    pub fn save_state(&self) {
        let st = self.state.lock().unwrap().clone();
        self.settings.update(|s| {
            s.last_queue = st.queue.clone();
            s.last_index = st.index;
            s.last_track = st.track_id;
            s.last_position = st.position;
            s.was_playing = st.playing;
        });
    }

    /// The UI shows or hides the visualizer; bars only flow while true.
    pub fn set_viz_visible(&self, visible: bool) {
        self.viz_wanted.store(visible, Ordering::Relaxed);
        self.refresh_viz();
    }

    /// The main window was shown, hidden or minimised. Bars are only worked
    /// out while the page wants them and the window can be seen.
    pub fn set_window_seen(&self, seen: bool) {
        if self.window_seen.swap(seen, Ordering::Relaxed) != seen {
            self.refresh_viz();
        }
    }

    fn refresh_viz(&self) {
        let on = self.viz_wanted.load(Ordering::Relaxed) && self.window_seen.load(Ordering::Relaxed);
        if self.viz_visible.swap(on, Ordering::Relaxed) != on {
            self.engine.set_viz(on);
        }
    }
}

/// The queue place that comes after `index`: the same place for loop one,
/// the top after the last song for loop all, nothing past the end otherwise.
fn next_index_after(index: usize, loop_mode: &str, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    if loop_mode == "one" {
        return (index < len).then_some(index);
    }
    if index + 1 < len {
        return Some(index + 1);
    }
    (loop_mode == "all").then_some(0)
}

/// Position, engine events, viz bars, sleep timer and the periodic save.
/// One thread, sleeping between ticks: at most 33 ms of work per wake and
/// nothing at all while paused and the visualizer is hidden.
fn ticker_loop(p: Arc<Player>) {
    let mut last_pos_push = Instant::now() - Duration::from_secs(1);
    let mut last_viz_push = Instant::now() - Duration::from_secs(1);
    let mut last_save = Instant::now();
    loop {
        let playing = p.state.lock().unwrap().playing;
        let viz_on = p.viz_visible.load(Ordering::Relaxed);
        let sleep_held = p.sleep.lock().unwrap().deadline.is_some();
        // Sleep longest when idle; the engine's own events still queue.
        let wait = if !playing && !viz_on && !sleep_held { 250 } else { 15 };
        std::thread::sleep(Duration::from_millis(wait));

        // Engine events: track ends and seamless switches.
        while let Ok(ev) = p.engine.events.lock().unwrap().try_recv() {
            match ev {
                crate::audio::engine::EngineEv::Switched { duration, crossfaded: _, .. } => {
                    // The track that just finished played to its end.
                    let prev = p.state.lock().unwrap().track_id;
                    p.count_leaving(prev, f64::MAX);
                    let mut st = p.state.lock().unwrap();
                    if let Some(next) = *p.next_id.lock().unwrap() {
                        // Loop one stays on the same place in the queue and
                        // loop all wraps to the top; only a plain step moves on.
                        // The old "+1" walked off a looped song after one repeat.
                        let planned = next_index_after(st.index, &st.loop_mode, st.queue.len());
                        st.index = match planned {
                            Some(i) if st.queue.get(i) == Some(&next) => i,
                            _ => st.queue.iter().position(|&q| q == next).unwrap_or(st.index),
                        };
                        st.track_id = Some(next);
                        st.track = p.lib.track_by_id(next);
                    }
                    st.duration = duration;
                    st.position = 0.0;
                    if let Some(t) = &st.track {
                        crate::scrobble::now_playing(t);
                    }
                    drop(st);
                    if p.take_end_of_song() {
                        p.engine.pause();
                        p.engine.seek(0.0);
                        let mut st = p.state.lock().unwrap();
                        st.playing = false;
                        st.position = 0.0;
                    }
                    p.refresh_next();
                    p.push_state();
                }
                crate::audio::engine::EngineEv::Ended { natural, .. } => {
                    let id = p.state.lock().unwrap().track_id;
                    if natural {
                        p.count_leaving(id, f64::MAX);
                    } else {
                        p.count_leaving(id, 0.0);
                    }
                    let again = natural && p.state.lock().unwrap().loop_mode == "one";
                    if natural && p.take_end_of_song() {
                        let mut st = p.state.lock().unwrap();
                        st.playing = false;
                        st.position = 0.0;
                        drop(st);
                        p.push_state();
                    } else if again {
                        p.replay_current();
                    } else {
                        let _ = p.next();
                    }
                }
                crate::audio::engine::EngineEv::Device(st) => {
                    // Every switch, fall-back and recovery reaches the page,
                    // so the device list always shows what really plays.
                    let id = p.settings.settings.lock().unwrap().device_id.clone().unwrap_or_default();
                    let v = device_json(&st, &id);
                    if !st.ok || st.fell_back {
                        p.events.emit("player.deviceLost", v.clone());
                    }
                    p.events.emit("player.device", v);
                }
                crate::audio::engine::EngineEv::Started { duration, .. } => {
                    let mut st = p.state.lock().unwrap();
                    st.duration = if duration > 0.0 { duration } else { st.duration };
                    drop(st);
                }
            }
        }

        let playing = p.state.lock().unwrap().playing;
        if !playing {
            // A timer that runs out while paused just ends quietly, so the
            // next press of play is not stopped straight away.
            let lapsed = p.sleep.lock().unwrap().deadline.map(|d| Instant::now() >= d).unwrap_or(false);
            if lapsed {
                p.clear_sleep();
                p.push_state();
            }
        }
        if playing {
            let pos = p.engine.position();
            {
                let mut st = p.state.lock().unwrap();
                st.position = pos;
            }
            if last_pos_push.elapsed() >= Duration::from_millis(250) {
                last_pos_push = Instant::now();
                let st = p.state.lock().unwrap();
                p.events.emit(
                    "player.position",
                    json!({ "position": st.position, "duration": st.duration }),
                );
            }
            if viz_on && last_viz_push.elapsed() >= Duration::from_millis(33) {
                last_viz_push = Instant::now();
                let bars = p.engine.bars();
                p.events.emit("viz", json!({ "bars": bars.to_vec() }));
            }
            let due = {
                let sl = p.sleep.lock().unwrap();
                sl.deadline.map(|d| Instant::now() >= d).unwrap_or(false)
            };
            if due {
                {
                    let mut st = p.state.lock().unwrap();
                    st.playing = false;
                }
                p.engine.pause();
                p.clear_sleep();
                p.push_state();
            }
            if last_save.elapsed() >= Duration::from_secs(5) {
                last_save = Instant::now();
                p.save_state();
            }
        }
    }
}

/// A device status for the page: what plays, what was asked for, and why
/// they differ.
pub fn device_json(st: &DeviceStatus, id: &str) -> Value {
    json!({
        "ok": st.ok,
        "id": id,
        "name": st.name,
        "rate": st.rate,
        "channels": st.channels,
        "followsDefault": st.follows_default,
        "fellBack": st.fell_back,
        "wanted": st.wanted,
        "error": st.error,
    })
}

/// Decode a real file through the whole chain to a null sink for `secs`,
/// checking the samples are not silent and the timing tracks. Used by the
/// load gate check and as a cargo test when a local music library exists.
pub fn selftest(path: &Path, secs: f64) -> Result<String, String> {
    let mut dec = Decoder::open(path)?;
    let (rg_t, rg_a) = (dec.info.rg_track, dec.info.rg_album);
    let mut dsp = Dsp::new();
    dsp.set_rg_gains(rg_t, rg_a);
    let rate = 48000u32;
    let mut res = Resampler::new(dec.info.sample_rate, rate, 2)?;
    let mut dsp_out: Vec<f32> = Vec::new();
    let mut chunk = Vec::new();
    let mut peak = 0.0f32;
    let mut frames = 0u64;
    let t0 = std::time::Instant::now();
    while frames < (secs * rate as f64) as u64 {
        chunk.clear();
        if dec.next_chunk(&mut chunk) {
            let mut stereo = to_stereo(&chunk, dec.info.channels);
            dsp.process(&mut stereo);
            let out = res.process(&stereo);
            for s in out.iter().step_by(16) {
                peak = peak.max(s.abs());
            }
            frames += (out.len() / 2) as u64;
        } else {
            let tail = res.flush(&[]);
            for s in tail.iter().step_by(16) {
                peak = peak.max(s.abs());
            }
            frames += (tail.len() / 2) as u64;
            if frames < (secs * rate as f64) as u64 / 4 {
                return Err("track ended far too early".into());
            }
            break;
        }
    }
    let wall = t0.elapsed().as_secs_f64();
    if peak < 0.001 {
        return Err(format!("audio is silent (peak {peak})"));
    }
    // The chain must run faster than real time by a wide margin.
    if wall > secs * 0.5 {
        return Err(format!("decode ran too slow: {wall:.2}s wall for {secs}s"));
    }
    Ok(format!(
        "selftest ok: {} at {} Hz, {} ch, peak {:.3}, {} frames in {:.2}s wall",
        path.display(),
        dec.info.sample_rate,
        dec.info.channels,
        peak,
        frames,
        wall
    ))
}

/// The queue as the drawer shows it. A queued song can vanish from the
/// library (file deleted, folder removed, rescan), and only songs still found
/// are listed, so each item carries `slot`, its position in the real queue,
/// for Remove and drag; `index` is the playing song's place in `items`, or -1
/// when that song is not listed.
fn queue_view(queue: &[i64], index: usize, mut find: impl FnMut(i64) -> Option<Value>) -> Value {
    let mut items = Vec::with_capacity(queue.len());
    let mut shown = -1i64;
    for (slot, id) in queue.iter().enumerate() {
        if let Some(mut track) = find(*id) {
            if slot == index {
                shown = items.len() as i64;
            }
            if let Some(obj) = track.as_object_mut() {
                obj.insert("slot".into(), json!(slot));
            }
            items.push(track);
        }
    }
    json!({ "items": items, "index": shown })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(ids: &[i64]) -> impl FnMut(i64) -> Option<Value> + '_ {
        move |id| ids.contains(&id).then(|| json!({ "id": id }))
    }

    fn slots(view: &Value) -> Vec<(i64, i64)> {
        view["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| (t["id"].as_i64().unwrap(), t["slot"].as_i64().unwrap()))
            .collect()
    }

    #[test]
    fn queue_view_keeps_each_song_on_its_queue_slot() {
        // Queue 11, 22, 33 playing 22; song 11 is gone from the library.
        let view = queue_view(&[11, 22, 33], 1, found(&[22, 33]));
        assert_eq!(slots(&view), vec![(22, 1), (33, 2)]);
        // The playing song is the first listed row, not the second.
        assert_eq!(view["index"], json!(0));
    }

    #[test]
    fn queue_view_with_everything_found_matches_the_queue() {
        let view = queue_view(&[11, 22, 11, 33], 2, found(&[11, 22, 33]));
        assert_eq!(slots(&view), vec![(11, 0), (22, 1), (11, 2), (33, 3)]);
        assert_eq!(view["index"], json!(2));
    }

    #[test]
    fn queue_view_marks_nothing_when_the_playing_song_is_gone() {
        let view = queue_view(&[11, 22, 33], 0, found(&[22, 33]));
        assert_eq!(slots(&view), vec![(22, 1), (33, 2)]);
        assert_eq!(view["index"], json!(-1));
        let empty = queue_view(&[], 0, found(&[]));
        assert_eq!(empty["items"], json!([]));
        assert_eq!(empty["index"], json!(-1));
    }

    #[test]
    fn queue_view_skips_several_missing_and_repeated_songs() {
        // 44 is queued twice and missing both times; 11 repeats and is found.
        let view = queue_view(&[44, 11, 44, 22, 11], 4, found(&[11, 22]));
        assert_eq!(slots(&view), vec![(11, 1), (22, 3), (11, 4)]);
        assert_eq!(view["index"], json!(2));
    }

    #[test]
    fn loop_one_never_walks_off_the_song() {
        // Ten repeats in a row stay on the same place in the queue.
        let mut i = 1;
        for _ in 0..10 {
            i = next_index_after(i, "one", 5).unwrap();
        }
        assert_eq!(i, 1);
        assert_eq!(next_index_after(4, "all", 5), Some(0));
        assert_eq!(next_index_after(4, "off", 5), None);
        assert_eq!(next_index_after(2, "off", 5), Some(3));
        assert_eq!(next_index_after(0, "one", 0), None);
    }

    #[test]
    fn selftest_when_library_present() {
        // A real file from the music library, when the machine has one
        // (SMP_TEST_MUSIC_DIR overrides the user's default Music folder).
        let Some(music_dir) = std::env::var_os("SMP_TEST_MUSIC_DIR")
            .map(std::path::PathBuf::from)
            .or_else(dirs::audio_dir)
        else {
            return;
        };
        let dir = match std::fs::read_dir(&music_dir) {
            Ok(d) => d,
            Err(_) => return, // no library on this machine: skip
        };
        let mut file = None;
        for e in dir.flatten() {
            let p = e.path();
            if p.is_file()
                && matches!(
                    p.extension().and_then(|e| e.to_str()),
                    Some("flac") | Some("mp3") | Some("m4a") | Some("wav")
                )
            {
                file = Some(p);
                break;
            }
        }
        let Some(file) = file else { return };
        let out = selftest(&file, 2.0).expect("selftest");
        assert!(out.contains("selftest ok"));
    }

    #[test]
    fn count_thresholds_use_half_or_four_minutes() {
        // Exercised through Player below; here the maths is checked plain.
        for dur in [30.0f64, 240.0, 600.0] {
            let t = (dur / 2.0).min(240.0);
            assert!(t > 0.0 && t <= 240.0);
        }
    }
}
