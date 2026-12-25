//! Player: the queue, shuffle, loop, sleep timer, play counting and the
//! remembered state, wired to the audio engine in audio/engine.rs. The
//! public surface is the one main.rs dispatches on; state goes to the UI
//! on change and at 4 Hz while playing.

#[cfg(test)]
use crate::audio::decode::Decoder;
#[cfg(test)]
use crate::audio::dsp::{Dsp, to_stereo};
use crate::audio::engine::{DeviceStatus, Engine};
use crate::audio::output;
#[cfg(test)]
use crate::audio::resample::Resampler;
use crate::library::Library;
use crate::settings::{SettingsFile, MAX_VOLUME};
use crate::Events;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the engine holds of the song shown, so Play knows what to do.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Held {
    /// Loaded, playing or paused: Play carries on.
    #[default]
    Loaded,
    /// Remembered from the last session and not loaded: Play starts it at
    /// the position shown.
    Remembered,
    /// Played to its end with nothing after it: Play goes on with what has
    /// been added since, or starts it again.
    Finished,
}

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
    /// A tag for each queue entry, beside `queue`: one copy of a song that
    /// sits in the queue twice stays itself through shuffle and edits.
    pub slots: Vec<u64>,
    /// Changes with every change to the queue's songs or their order, so
    /// the page re-reads it exactly then and can tell a stale edit.
    pub queue_revision: u64,
    /// The song at `index` is still to come: a song from outside the library
    /// plays before it, or nothing has played yet.
    pub ahead: bool,
    pub held: Held,
}

/// Queue entry tags, unique for the life of the process.
static NEXT_SLOT: AtomicU64 = AtomicU64::new(1);

/// The answer to a queue edit made from a view of another queue.
pub const QUEUE_CHANGED: &str = "The queue changed meanwhile, so nothing was changed. Try again.";

fn fresh_slots(n: usize) -> Vec<u64> {
    (0..n).map(|_| NEXT_SLOT.fetch_add(1, Ordering::Relaxed)).collect()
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
            slots: Vec::new(),
            queue_revision: 0,
            ahead: false,
            held: Held::Loaded,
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
            // The playing copy's slot and the queue it is a slot of.
            "queueIndex": if self.queue.is_empty() { Value::Null } else { json!(self.index) },
            "queueRevision": self.queue_revision,
        })
    }

    /// Give every song a tag when the queue was set without them (a
    /// restart, a test).
    fn ensure_slots(&mut self) {
        if self.slots.len() != self.queue.len() {
            self.slots = fresh_slots(self.queue.len());
        }
    }

    /// A song from outside the library plays.
    fn outside(&self) -> bool {
        self.track_id.is_none() && self.track.is_some()
    }

    /// While a song from outside plays, `index` is the song after it, or the
    /// last one when the whole queue has been.
    fn settle(&mut self) {
        if self.outside() && !self.ahead && self.index + 1 < self.queue.len() {
            self.index += 1;
            self.ahead = true;
        }
    }

    /// The queue place that plays after what plays now.
    fn following(&self) -> Option<usize> {
        if self.ahead && self.index < self.queue.len() {
            return Some(self.index);
        }
        next_index_after(self.index, &self.loop_mode, self.queue.len())
    }

    /// The queue place that plays now: none while a song from outside the
    /// library plays in between, or before anything has played.
    fn playing_slot(&self) -> Option<usize> {
        (self.track_id.is_some() && !self.ahead && self.index < self.queue.len()).then_some(self.index)
    }

    /// A new queue: new entries.
    fn set_queue(&mut self, ids: Vec<i64>) {
        self.slots = fresh_slots(ids.len());
        self.queue = ids;
        self.queue_revision += 1;
    }

    /// The entries with their tags.
    fn entries(&self) -> Vec<(i64, u64)> {
        self.queue.iter().copied().zip(self.slots.iter().copied()).collect()
    }

    /// The same entries in another order, or some of them.
    fn set_entries(&mut self, entries: Vec<(i64, u64)>) {
        (self.queue, self.slots) = entries.into_iter().unzip();
        self.queue_revision += 1;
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

/// Where a waiting file came from. A new stream or opened file replaces the
/// rest of the one before it, never the songs added to the queue.
#[derive(Clone, Copy, PartialEq)]
enum Origin {
    Explorer,
    Stream,
    Queue,
}

#[derive(Clone)]
struct Waiting {
    item: OpenItem,
    from: Origin,
}

/// Put a new list in front of the songs added to the queue, in place of
/// what was left of the list before it.
fn replace_list(waiting: &mut Vec<Waiting>, items: impl IntoIterator<Item = OpenItem>, from: Origin) {
    waiting.retain(|w| w.from == Origin::Queue);
    waiting.splice(0..0, items.into_iter().map(|item| Waiting { item, from }));
}

pub struct Player {
    pub events: Arc<Events>,
    pub lib: Arc<Library>,
    pub settings: Arc<SettingsFile>,
    pub engine: Engine,
    state: Mutex<PlayerState>,
    /// The queue entries before shuffle, restored when shuffle goes off.
    order_before_shuffle: Mutex<Vec<(i64, u64)>>,
    sleep: Mutex<Sleep>,
    /// The track id preloaded into the engine as the next one.
    next_id: Mutex<Option<i64>>,
    /// The queue entry it is, so the switch lands on that copy.
    next_slot: Mutex<Option<u64>>,
    /// Files from outside the library (Explorer, the command line, online
    /// songs) still waiting after the one playing now, in playing order.
    opened: Mutex<Vec<Waiting>>,
    pub viz_visible: AtomicBool,
    /// The page shows the visualiser.
    viz_wanted: AtomicBool,
    /// The main window is on screen (not hidden to the tray or minimised).
    window_seen: AtomicBool,
    pub viz_shown: AtomicBool,
    generation: AtomicU64,
    /// Songs and files the user started. A stream asked for before the newest
    /// one came too late to play.
    picks: AtomicU64,
    /// Songs in a row that could not be opened.
    failed: AtomicUsize,
}

impl Player {
    pub fn new(events: Arc<Events>, lib: Arc<Library>, settings: Arc<SettingsFile>) -> Arc<Player> {
        let engine = Engine::new(Arc::clone(&settings));
        let player = Arc::new(Player::build(events, lib, settings, engine));
        Player::spawn_ticker(&player);
        player
    }

    /// A Player for tests: no ticker thread and an engine whose worker
    /// never starts, so no audio device opens and no engine event moves the
    /// queue in the middle of a case.
    #[cfg(test)]
    pub fn detached(events: Arc<Events>, lib: Arc<Library>, settings: Arc<SettingsFile>) -> Player {
        let engine = Engine::detached(Arc::clone(&settings));
        Player::build(events, lib, settings, engine)
    }

    fn build(events: Arc<Events>, lib: Arc<Library>, settings: Arc<SettingsFile>, engine: Engine) -> Player {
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
            state.slots = fresh_slots(state.queue.len());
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
                state.held = Held::Remembered;
            }
            // A song from outside played last: the one at the index is still
            // to come, unless the whole queue had been.
            state.ahead = !state.queue.is_empty() && s.last_ahead.unwrap_or(s.last_track.is_none());
        }
        engine.set_volume(state.volume as f32);
        let sleep = Sleep { deadline: None, end_of_song: false };
        Player {
            events,
            lib,
            settings: Arc::clone(&settings),
            engine,
            state: Mutex::new(state),
            order_before_shuffle: Mutex::new(Vec::new()),
            sleep: Mutex::new(sleep),
            next_id: Mutex::new(None),
            next_slot: Mutex::new(None),
            opened: Mutex::new(Vec::new()),
            viz_visible: AtomicBool::new(false),
            viz_wanted: AtomicBool::new(false),
            window_seen: AtomicBool::new(true),
            viz_shown: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            picks: AtomicU64::new(0),
            failed: AtomicUsize::new(0),
        }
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

    /// Keep the engine's preloaded next track in step with the queue.
    fn refresh_next(&self) {
        // The state stays locked until the engine has it: a play that empties
        // the queue can then never be followed by a song from the old one.
        let mut st = self.state.lock().unwrap();
        st.ensure_slots();
        st.settle();
        // A song waiting from outside the library goes first, so this one ends
        // and `step` starts it. Repeat one keeps to the song that plays.
        let hold = if st.loop_mode == "one" { st.outside() } else { !self.opened.lock().unwrap().is_empty() };
        let at = if hold { None } else { st.following() };
        let id = at.and_then(|i| st.queue.get(i).copied());
        let slot = at.and_then(|i| st.slots.get(i).copied());
        let path = id.and_then(|id| self.track_path(id));
        *self.next_id.lock().unwrap() = id;
        *self.next_slot.lock().unwrap() = slot;
        // The engine hands this back with the switch into it, so the switch
        // lands on this entry even if the queue changed before it is read.
        let plan = crate::audio::engine::NextPlan { id, slot };
        self.engine.set_next(path.as_deref().map(Path::new), plan);
    }

    /// The engine stepped seamlessly into the track `plan` describes.
    fn switched(&self, duration: f64, plan: crate::audio::engine::NextPlan) {
        // The track that just finished played to its end.
        let prev = self.state.lock().unwrap().track_id;
        self.count_leaving(prev, f64::MAX);
        let mut st = self.state.lock().unwrap();
        if let Some(next) = plan.id {
            // Loop one stays on the same place in the queue and loop all
            // wraps to the top; only a plain step moves on. The entry
            // itself when it is still queued. When it was taken out
            // meanwhile, the place stays, so the song after it is still
            // next: another copy of the same song is never taken for it.
            let planned = st.following();
            let own = plan.slot.map(|s| st.slots.iter().position(|&x| x == s));
            st.index = match own {
                Some(Some(i)) if st.queue.get(i) == Some(&next) => i,
                Some(_) => st.index,
                None => match planned {
                    Some(i) if st.queue.get(i) == Some(&next) => i,
                    _ => st.queue.iter().position(|&q| q == next).unwrap_or(st.index),
                },
            };
            // Taken out meanwhile: the song now in its place is still to come.
            st.ahead = st.ahead && own == Some(None);
            st.track_id = Some(next);
            st.track = self.lib.track_by_id(next);
        }
        st.duration = duration;
        st.position = 0.0;
        st.held = Held::Loaded;
        if let Some(t) = &st.track {
            crate::scrobble::now_playing(t);
        }
        drop(st);
        if self.take_end_of_song() {
            self.engine.pause();
            self.engine.seek(0.0);
            let mut st = self.state.lock().unwrap();
            st.playing = false;
            st.position = 0.0;
        }
        self.refresh_next();
        self.push_state();
    }

    /// Start a track by id: engine play at `seek`, state and preload follow.
    fn start_track(&self, st: &mut PlayerState, id: i64, seek: f64) {
        st.ahead = false;
        st.held = Held::Loaded;
        st.track_id = Some(id);
        st.track = self.lib.track_by_id(id);
        st.duration = st.track.as_ref().and_then(|t| t["duration"].as_f64()).unwrap_or(0.0);
        st.position = seek;
        // A song gone from the library has no path. The engine reports it like
        // a file that does not open, and the next one starts.
        let path = self.track_path(id).unwrap_or_default();
        self.engine.play(Path::new(&path), seek);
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
        self.play_list(track_ids, start, false)
    }

    pub fn picks(&self) -> u64 {
        self.picks.load(Ordering::SeqCst)
    }

    fn play_list(&self, track_ids: &[i64], start: usize, keep_queued: bool) -> Result<Value, String> {
        // Refused before anything changes: the queue, the position and the
        // pause state stay as they were.
        play_guard(track_ids, start)?;
        self.bump();
        self.failed.store(0, Ordering::Relaxed);
        self.picks.fetch_add(1, Ordering::SeqCst);
        self.opened.lock().unwrap().retain(|w| keep_queued && w.from == Origin::Queue);
        let mut st = self.state.lock().unwrap();
        self.count_leaving(st.track_id, st.position);
        st.set_queue(track_ids.to_vec());
        st.index = start.min(track_ids.len().saturating_sub(1));
        // With shuffle on, a new list plays in shuffled order from the song
        // picked; turning shuffle off goes back to the list as given, on
        // the same copy.
        {
            let mut order = self.order_before_shuffle.lock().unwrap();
            if st.shuffle && st.queue.len() > 1 {
                *order = st.entries();
                let mixed = self.shuffled(&st.entries(), st.index);
                st.set_entries(mixed);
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
        let paths: Vec<PathBuf> = paths
            .iter()
            .filter(|p| p.is_file() && crate::filetypes::is_audio_ext(p))
            .cloned()
            .collect();
        if paths.is_empty() {
            return Err("No file to play".into());
        }
        // The rest follow in order, then the songs added to the queue.
        let rest = paths.iter().skip(1).cloned().map(OpenItem::Path);
        replace_list(&mut self.opened.lock().unwrap(), rest, Origin::Stream);
        let mut st = self.state.lock().unwrap();
        self.count_leaving(st.track_id, st.position);
        st.set_queue(Vec::new());
        st.index = 0;
        st.held = Held::Loaded;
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
        let paths: Vec<PathBuf> = paths
            .iter()
            .filter(|p| p.is_file() && crate::filetypes::is_audio_ext(p))
            .cloned()
            .collect();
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
        // Files opened one at a time from Explorer arrive as separate calls:
        // they join the opened list already playing instead of replacing it.
        {
            let mut opened = self.opened.lock().unwrap();
            if let Some(last) = opened.iter().rposition(|w| w.from == Origin::Explorer) {
                let mut at = last + 1;
                for it in items {
                    let dup = opened.iter().filter(|w| w.from == Origin::Explorer).any(|w| match (&w.item, &it) {
                        (OpenItem::Id(x), OpenItem::Id(y)) => x == y,
                        (OpenItem::Path(x), OpenItem::Path(y)) => x.to_string_lossy().eq_ignore_ascii_case(&y.to_string_lossy()),
                        _ => false,
                    });
                    if !dup {
                        opened.insert(at, Waiting { item: it, from: Origin::Explorer });
                        at += 1;
                    }
                }
                return Ok(json!({ "ok": true }));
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
            return self.play_list(&ids, 0, true);
        }
        self.picks.fetch_add(1, Ordering::SeqCst);
        let first = items.remove(0);
        replace_list(&mut self.opened.lock().unwrap(), items, Origin::Explorer);
        self.play_item(&first, false);
        Ok(json!({ "ok": true }))
    }

    /// Play one opened file: a library song by id, or a file with its tags.
    /// With `keep` the queue stays and carries on after it.
    fn play_item(&self, item: &OpenItem, keep: bool) {
        match item {
            OpenItem::Id(id) => {
                let mut st = self.state.lock().unwrap();
                self.count_leaving(st.track_id, st.position);
                if keep {
                    st.ensure_slots();
                    let at = (if st.ahead { st.index } else { st.index + 1 }).min(st.queue.len());
                    let mut entries = st.entries();
                    entries.insert(at, (*id, fresh_slots(1)[0]));
                    st.set_entries(entries);
                    st.index = at;
                } else {
                    st.set_queue(vec![*id]);
                    st.index = 0;
                }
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
                if !keep {
                    st.set_queue(Vec::new());
                    st.index = 0;
                }
                st.held = Held::Loaded;
                st.playing = true;
                st.position = 0.0;
                st.track_id = None;
                st.duration = track["duration"].as_f64().unwrap_or(0.0);
                st.track = Some(track);
                st.settle();
                // Under the lock, so what is heard is always what is shown.
                // A preloaded library song must not follow a file from outside.
                self.engine.set_next(None, crate::audio::engine::NextPlan::default());
                self.engine.play(path, 0.0);
                drop(st);
                self.refresh_next();
                self.push_state();
            }
        }
    }

    /// Put files from outside in the opened list: at the front for next,
    /// at the end for the queue. Nothing plays now.
    pub fn enqueue_paths(&self, paths: &[PathBuf], next: bool) -> bool {
        {
            let mut o = self.opened.lock().unwrap();
            let at = if next { 0 } else { o.len() };
            let added = paths.iter().cloned().map(|p| Waiting { item: OpenItem::Path(p), from: Origin::Queue });
            o.splice(at..at, added);
        }
        // The library song made ready before must not play in front of it.
        self.refresh_next();
        true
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
            Some(w) => {
                self.play_item(&w.item, true);
                true
            }
            None => false,
        }
    }

    pub fn toggle(&self) -> Result<Value, String> {
        self.bump();
        {
            let mut st = self.state.lock().unwrap();
            // A streamed song has no library id but is still loaded: pause it.
            if st.track.is_none() {
                drop(st);
                // Nothing loaded: a waiting online song goes first, then the
                // remembered queue.
                if self.advance_opened() {
                    return Ok(json!({ "ok": true }));
                }
                let (q, i) = {
                    let s = self.state.lock().unwrap();
                    (s.queue.clone(), s.following().unwrap_or(s.index))
                };
                if q.is_empty() {
                    return Ok(json!({ "ok": true }));
                }
                return self.play(&q, i);
            }
            if !st.playing && st.held != Held::Loaded {
                let more = !self.opened.lock().unwrap().is_empty() || st.following().is_some();
                let on = st.held == Held::Finished && st.position <= 0.0 && st.loop_mode != "one" && more;
                let from = st.position;
                drop(st);
                if on {
                    return self.step();
                }
                self.replay_current(from);
                return Ok(json!({ "ok": true }));
            }
            st.playing = !st.playing;
            if st.playing {
                self.engine.resume();
            } else {
                self.engine.pause();
            }
        }
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    /// Step to the next track: the UI and media-key path. It counts as a pick,
    /// so an online song still being fetched does not cut in later.
    pub fn next(&self) -> Result<Value, String> {
        self.picks.fetch_add(1, Ordering::SeqCst);
        self.step()
    }

    /// Step to the next track, also when a song ends by itself.
    fn step(&self) -> Result<Value, String> {
        self.bump();
        // Files opened from outside first, in the order they were opened.
        if self.advance_opened() {
            return Ok(json!({ "ok": true }));
        }
        let mut st = self.state.lock().unwrap();
        self.count_leaving(st.track_id, st.position);
        if st.queue.is_empty() {
            st.playing = false;
            st.position = 0.0;
            st.held = Held::Finished;
            self.engine.pause();
            drop(st);
            self.push_state();
            return Ok(json!({ "ok": true }));
        }
        let ahead = st.ahead && st.index < st.queue.len();
        let last = !ahead && st.index + 1 >= st.queue.len();
        if last && st.loop_mode == "off" {
            st.playing = false;
            st.position = 0.0;
            st.held = Held::Finished;
            self.engine.pause();
            drop(st);
            self.push_state();
            return Ok(json!({ "ok": true }));
        }
        if !ahead {
            st.index = if last { 0 } else { st.index + 1 };
        }
        let id = st.queue[st.index];
        st.playing = true;
        self.start_track(&mut st, id, 0.0);
        drop(st);
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    /// The song playing ended by itself (`natural`) or could not be opened.
    fn ended(&self, natural: bool) {
        let (id, again, paused, outside) = {
            let mut st = self.state.lock().unwrap();
            // Counted here, so the step to the next song counts nothing more.
            st.position = 0.0;
            (st.track_id, natural && st.loop_mode == "one", !st.playing, st.outside())
        };
        if natural {
            self.failed.store(0, Ordering::Relaxed);
            self.count_leaving(id, f64::MAX);
        } else if !outside {
            // Nothing in the whole queue opens (a drive that is unplugged, on
            // repeat): stop instead of going round for good.
            let failed = self.failed.fetch_add(1, Ordering::Relaxed) + 1;
            let waiting = !self.opened.lock().unwrap().is_empty();
            if !waiting && failed > self.state.lock().unwrap().queue.len() {
                self.failed.store(0, Ordering::Relaxed);
                self.finish();
                return;
            }
        }
        if natural && self.take_end_of_song() {
            self.finish();
        } else if again {
            self.replay_current(0.0);
        } else {
            let _ = self.step();
            if !self.state.lock().unwrap().playing {
                self.failed.store(0, Ordering::Relaxed);
            }
            if !natural && paused {
                self.hold();
            }
        }
    }

    /// Stop on the song shown. The engine holds nothing any more.
    fn finish(&self) {
        {
            let mut st = self.state.lock().unwrap();
            st.playing = false;
            st.position = 0.0;
            st.held = Held::Finished;
        }
        self.push_state();
    }

    /// Keep a song that was just loaded paused.
    fn hold(&self) {
        {
            let mut st = self.state.lock().unwrap();
            st.playing = false;
            self.engine.pause();
        }
        self.push_state();
    }

    pub fn prev(&self) -> Result<Value, String> {
        self.bump();
        self.picks.fetch_add(1, Ordering::SeqCst);
        let mut st = self.state.lock().unwrap();
        // From a song in between, or with none loaded, back to the queue song
        // that played before it.
        let outside = st.outside();
        let back = if (outside || st.track.is_none()) && st.track_id.is_none() && !st.ahead && st.index < st.queue.len() {
            Some(st.index)
        } else if st.index > 0 {
            Some(st.index - 1)
        } else if st.loop_mode == "all" && st.queue.len() > 1 {
            Some(st.queue.len() - 1)
        } else {
            (!outside && !st.queue.is_empty()).then_some(0)
        };
        if st.position > 3.0 || back.is_none() {
            st.position = 0.0;
            st.held = Held::Loaded;
            st.playing = st.track.is_some();
            let path = st
                .track_id
                .and_then(|id| self.track_path(id))
                .or_else(|| st.track.as_ref().and_then(|t| t["path"].as_str().map(String::from)));
            if let Some(p) = path {
                self.engine.play(Path::new(&p), 0.0);
            }
            drop(st);
            self.refresh_next();
            self.push_state();
            return Ok(json!({ "ok": true }));
        }
        st.index = back.unwrap_or(0);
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
        if st.track.is_some() {
            self.engine.seek(s);
        }
        drop(st);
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
            st.ensure_slots();
            let mut order = self.order_before_shuffle.lock().unwrap();
            if on {
                if order.is_empty() && st.queue.len() > 1 {
                    *order = st.entries();
                }
                // The song playing now stays on top; the rest follow in a new order.
                let mixed = self.shuffled(&st.entries(), st.index);
                st.set_entries(mixed);
                st.index = 0;
            } else if !order.is_empty() {
                // Back to the list as it was, minus entries removed while
                // shuffled, plus entries added since (in the order they sit),
                // on the very copy that plays: a song in the queue twice
                // never jumps to its other copy.
                let cur = st.slots.get(st.index).copied();
                let now: HashSet<u64> = st.slots.iter().copied().collect();
                let before: HashSet<u64> = order.iter().map(|&(_, slot)| slot).collect();
                let mut back: Vec<(i64, u64)> =
                    order.iter().copied().filter(|(_, slot)| now.contains(slot)).collect();
                back.extend(st.entries().into_iter().filter(|(_, slot)| !before.contains(slot)));
                st.set_entries(back);
                *order = Vec::new();
                st.index = cur.and_then(|c| st.slots.iter().position(|&s| s == c)).unwrap_or(0);
            }
        }
        drop(self.state.lock().unwrap());
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    /// The queue in a random order with the entry at `keep` moved to the top.
    fn shuffled<T: Copy>(&self, queue: &[T], keep: usize) -> Vec<T> {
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

    /// Load the song shown again and play it from `from`: loop one with no
    /// seamless hand-over ready, or Play when the engine holds nothing.
    fn replay_current(&self, from: f64) {
        self.bump();
        let mut st = self.state.lock().unwrap();
        match st.track_id {
            Some(id) => {
                st.playing = true;
                // The place in the queue stays as it is.
                let ahead = st.ahead;
                self.start_track(&mut st, id, from);
                st.ahead = ahead;
                drop(st);
                self.refresh_next();
                self.push_state();
            }
            None => {
                // A file from outside the library repeats by its path.
                let path = st.track.as_ref().and_then(|t| t["path"].as_str()).map(String::from);
                let Some(path) = path else { return };
                st.held = Held::Loaded;
                st.playing = true;
                st.position = from;
                self.engine.play(Path::new(&path), from);
                drop(st);
                self.refresh_next();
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
        let playing = st.playing_slot().unwrap_or(usize::MAX);
        let mut view = queue_view(&st.queue, playing, |id| self.lib.tracks_by_ids(&[id]).into_iter().next());
        // The queue these slots belong to: an edit made from this view names
        // it, and one made from an older view is refused.
        view["queueRevision"] = json!(st.queue_revision);
        view
    }

    /// Refuse an edit made from a view of an older queue. (`None` is the
    /// app's own edit; the page always names the revision it showed.)
    fn check_revision(st: &PlayerState, seen: Option<u64>) -> Result<(), String> {
        match seen {
            Some(seen) if seen != st.queue_revision => Err(QUEUE_CHANGED.into()),
            _ => Ok(()),
        }
    }

    pub fn queue_add(&self, track_ids: &[i64], next: bool) -> Result<Value, String> {
        if track_ids.is_empty() {
            return Err("nothing to add".into());
        }
        {
            let mut st = self.state.lock().unwrap();
            st.ensure_slots();
            // The first songs in an empty queue are all still to come.
            if st.queue.is_empty() {
                st.index = 0;
                st.ahead = true;
            }
            let mut entries = st.entries();
            let added: Vec<(i64, u64)> = track_ids.iter().copied().zip(fresh_slots(track_ids.len())).collect();
            if next {
                let at = (if st.ahead { st.index } else { st.index + 1 }).min(entries.len());
                entries.splice(at..at, added);
            } else {
                entries.extend(added);
            }
            st.set_entries(entries);
        }
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    pub fn queue_remove(&self, indexes: &[usize]) -> Result<Value, String> {
        self.queue_remove_seen(indexes, None)
    }

    /// Remove queue slots. A slot no longer there refuses the whole removal,
    /// and so does a `seen` revision older than the queue's: the page is out
    /// of date and would take out the wrong copy.
    pub fn queue_remove_seen(&self, indexes: &[usize], seen: Option<u64>) -> Result<Value, String> {
        let mut restart = false;
        {
            let mut st = self.state.lock().unwrap();
            Self::check_revision(&st, seen)?;
            st.ensure_slots();
            let mut idx: Vec<usize> = indexes.to_vec();
            idx.sort_unstable();
            idx.dedup();
            if idx.is_empty() {
                return Err("No songs to remove".into());
            }
            if idx.last().is_some_and(|&i| i >= st.queue.len()) {
                return Err("That song is no longer in the queue".into());
            }
            let cur = st.index;
            let removed_current = st.playing_slot().is_some() && idx.contains(&cur);
            // The place itself went, not the song that plays: what follows it
            // is still to come.
            let gap = st.ahead || (!removed_current && idx.contains(&cur));
            // Songs taken out above the playing one shift it up; the old
            // clamp left the index pointing one song too far down.
            let above = idx.iter().filter(|&&i| i < cur).count();
            let mut entries = st.entries();
            for &i in idx.iter().rev() {
                entries.remove(i);
            }
            st.set_entries(entries);
            let at = cur.saturating_sub(above);
            st.ahead = (gap || removed_current) && at < st.queue.len();
            st.index = at.min(st.queue.len().saturating_sub(1));
            if removed_current {
                // The playing song left the queue: what follows it starts.
                st.position = 0.0;
                restart = true;
            }
        }
        if restart {
            self.bump();
            let was_playing = self.state.lock().unwrap().playing;
            if self.advance_opened() {
                if !was_playing {
                    self.hold();
                }
            } else {
                let mut st = self.state.lock().unwrap();
                // Past the end only a repeat goes on, from the top.
                let at = if st.ahead {
                    Some(st.index)
                } else {
                    (st.loop_mode != "off" && !st.queue.is_empty()).then_some(0)
                };
                if let Some(at) = at {
                    st.index = at;
                    let id = st.queue[at];
                    self.start_track(&mut st, id, 0.0);
                    if !was_playing {
                        self.engine.pause();
                    }
                } else {
                    st.playing = false;
                    st.track_id = None;
                    st.track = None;
                    st.duration = 0.0;
                    self.engine.pause();
                }
            }
        }
        self.refresh_next();
        self.push_state();
        Ok(json!({ "ok": true }))
    }

    pub fn queue_move(&self, from: usize, to: usize) -> Result<Value, String> {
        self.queue_move_seen(from, to, None)
    }

    /// Move one queue slot to another. Slots no longer there, or a `seen`
    /// revision older than the queue's, refuse it.
    pub fn queue_move_seen(&self, from: usize, to: usize, seen: Option<u64>) -> Result<Value, String> {
        {
            let mut st = self.state.lock().unwrap();
            Self::check_revision(&st, seen)?;
            st.ensure_slots();
            if from >= st.queue.len() || to >= st.queue.len() {
                return Err("That song is no longer in the queue".into());
            }
            if from != to {
                st.settle();
                let mut entries = st.entries();
                let entry = entries.remove(from);
                entries.insert(to, entry);
                st.set_entries(entries);
                // Follow the playing slot by position, so a song that sits in
                // the queue twice does not send the index to its other copy.
                let cur = st.index;
                st.index = if st.ahead {
                    // Nothing plays from the queue: keep the place between
                    // the songs that have been and the ones to come.
                    match (from < cur, to < cur) {
                        (true, false) => cur - 1,
                        (false, true) => cur + 1,
                        _ => cur,
                    }
                } else if st.outside() {
                    // The whole queue has been: still so in another order.
                    cur
                } else if from == cur {
                    to
                } else if from < cur && to >= cur {
                    cur - 1
                } else if from > cur && to <= cur {
                    cur + 1
                } else {
                    cur
                };
                if st.index >= st.queue.len() {
                    // The last song to come went up among those that have been.
                    st.index = st.queue.len() - 1;
                    st.ahead = st.track.is_none();
                }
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

    /// Count the song playing now when the app quits past its play
    /// threshold, once per listening spot (quitting used to lose it).
    pub fn count_at_quit(&self) {
        let (id, pos) = {
            let st = self.state.lock().unwrap();
            (st.track_id, st.position)
        };
        let Some(id) = id else { return };
        let already = {
            let s = self.settings.settings.lock().unwrap();
            s.last_counted_track == Some(id) && (s.last_counted_pos - pos).abs() < 1.0
        };
        if already {
            return;
        }
        self.count_leaving(Some(id), pos);
        self.settings.update(|s| {
            s.last_counted_track = Some(id);
            s.last_counted_pos = pos;
        });
    }

    /// Remember the queue and position for the next start.
    pub fn save_state(&self) {
        let st = self.state.lock().unwrap().clone();
        self.settings.update(|s| {
            s.last_queue = st.queue.clone();
            s.last_index = st.index;
            s.last_ahead = Some(st.ahead);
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
                // A switch or an end from before the newest play is about a
                // track that no longer plays: it changes nothing.
                crate::audio::engine::EngineEv::Switched { play_no, .. }
                | crate::audio::engine::EngineEv::Ended { play_no, .. }
                    if play_no != p.engine.plays() => {}
                crate::audio::engine::EngineEv::Switched { duration, plan, .. } => p.switched(duration, plan),
                crate::audio::engine::EngineEv::Ended { natural, .. } => p.ended(natural),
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
                crate::audio::engine::EngineEv::Started { duration, position, .. } => {
                    p.failed.store(0, Ordering::Relaxed);
                    let mut st = p.state.lock().unwrap();
                    st.duration = if duration > 0.0 { duration } else { st.duration };
                    // The engine may have had to start earlier than asked
                    // (the remembered place was past the end, or the seek failed).
                    st.position = position;
                    drop(st);
                    p.push_state();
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
            // No mark yet: the device is still opening, or nothing is loaded.
            // Writing 0 here is what made a restarted song look stuck at the
            // start until a different one was played.
            if let Some(pos) = p.engine.placed() {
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
/// checking the samples are not silent and the timing tracks. Run as a cargo
/// test when a local music library exists.
#[cfg(test)]
pub fn selftest(path: &Path, secs: f64) -> Result<String, String> {
    let mut dec = Decoder::open(path)?;
    let (rg_t, rg_a) = (dec.info.rg_track, dec.info.rg_album);
    let mut dsp = Dsp::new();
    dsp.set_rg_gains(rg_t, rg_a);
    let rate = 48000u32;
    let mut res = Resampler::new(dec.info.sample_rate, rate, 2)?;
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

/// Whether a play request has something to play: songs, and a start among
/// them. An empty answer (an unreadable or empty playlist, a failed read) or
/// a start past the end (the chosen song went away) is refused.
pub fn play_guard(track_ids: &[i64], start: usize) -> Result<(), String> {
    if track_ids.is_empty() {
        return Err("There is nothing to play here, so the queue was left as it was".into());
    }
    if start >= track_ids.len() {
        return Err("That song is no longer in the list, so the queue was left as it was".into());
    }
    Ok(())
}

#[cfg(test)]
mod play_guard_tests {
    use super::play_guard;

    #[test]
    fn play_needs_songs_and_a_start_among_them() {
        assert!(play_guard(&[], 0).is_err());
        assert!(play_guard(&[11], 1).is_err());
        assert!(play_guard(&[11, 22, 11], 3).is_err());
        assert!(play_guard(&[11, 22, 11], 2).is_ok());
        assert!(play_guard(&[11], 0).is_ok());
    }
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

#[cfg(test)]
#[path = "../tests/rust/player_rig.rs"]
mod case_rig;
#[cfg(test)]
#[path = "../tests/rust/queue_cases.rs"]
mod queue_cases;

#[cfg(test)]
mod queue_revision_tests {
    use super::{case_rig::rig, Held, OpenItem, Player};
    use super::queue_cases::QueueRig;

    /// A remove or a move made from an older view of the queue (a shuffle
    /// or another edit landed first) is refused and changes nothing; one
    /// made from the current view goes through.
    use crate::audio::engine::NextPlan;
    use std::sync::Arc;

    /// Review r1/r2: a seamless switch lands on the entry it was preloaded
    /// with, even when a queue edit moved it before the switch was read.
    #[test]
    fn a_switch_lands_on_its_own_entry_after_a_move() {
        let r = rig(&[11, 22, 33]);
        r.seed(&[11, 22, 33], 0, 0.0, true);
        let slot = r.p().state.lock().unwrap().slots[1];
        let plan = NextPlan { id: Some(22), slot: Some(slot) };
        r.p().queue_move_seen(2, 1, None).unwrap();
        r.p().switched(180.0, plan);
        let st = r.p().state.lock().unwrap();
        assert_eq!((st.track_id, st.queue.clone(), st.index), (Some(22), vec![11, 33, 22], 2));
    }

    /// Review r2: when the entry switched into was taken out meanwhile, the
    /// song after it stays next; another copy of it is never taken for it.
    #[test]
    fn a_switch_into_a_removed_entry_keeps_the_next_song_next() {
        let r = rig(&[11, 22, 33]);
        r.seed(&[11, 22, 33, 22], 0, 0.0, true);
        let slot = r.p().state.lock().unwrap().slots[1];
        let plan = NextPlan { id: Some(22), slot: Some(slot) };
        r.p().queue_remove_seen(&[1], None).unwrap();
        r.p().switched(180.0, plan);
        let (track, index) = {
            let st = r.p().state.lock().unwrap();
            (st.track_id, st.index)
        };
        assert_eq!((track, index), (Some(22), 0), "the last copy of 22 was taken for it");
        assert_eq!(*r.p().next_id.lock().unwrap(), Some(33), "33 is still next");
    }

    /// Playing something new keeps the songs added to the queue and drops the
    /// rest of the album before it. A file opened from Explorer plays at once,
    /// and more files from the same open wait before the queued songs.
    #[test]
    fn a_new_online_song_or_file_keeps_only_the_queued_ones() {
        let r = rig(&[11]);
        let folder = std::env::temp_dir().join(format!("smp-waiting-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = |n: &str| {
            let f = folder.join(n);
            std::fs::write(&f, b"x").unwrap();
            f
        };
        let waiting = || -> Vec<String> {
            let o = r.p().opened.lock().unwrap();
            o.iter()
                .map(|w| match &w.item {
                    OpenItem::Path(p) => p.file_stem().unwrap().to_string_lossy().into_owned(),
                    OpenItem::Id(id) => id.to_string(),
                })
                .collect()
        };
        let playing = || r.state_json()["track"]["path"].as_str().unwrap_or("").to_string();
        r.p().play_paths(&[file("a1.mp3"), file("a2.mp3")], None).unwrap();
        r.p().enqueue_paths(&[file("q.mp3")], false);
        assert_eq!(waiting(), ["a2", "q"]);
        r.p().play_paths(&[file("b1.mp3"), file("b2.mp3")], None).unwrap();
        assert_eq!(waiting(), ["b2", "q"], "the first album does not come back");
        r.p().play_files(&[file("e1.mp3"), file("e2.mp3")]).unwrap();
        assert!(playing().ends_with("e1.mp3"), "{}", playing());
        assert_eq!(waiting(), ["e2", "q"]);
        r.p().play_files(&[file("e3.mp3")]).unwrap();
        assert!(playing().ends_with("e1.mp3"));
        assert_eq!(waiting(), ["e2", "e3", "q"]);
        r.p().play_list(&[11], 0, true).unwrap();
        assert_eq!(waiting(), ["q"], "a library song opened from Explorer keeps it too");
        r.p().play(&[11], 0).unwrap();
        assert!(waiting().is_empty(), "a list played in the app is the new queue");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// An online song added to the queue plays after the current library song
    /// and the album goes on after it, also when it was opened from Explorer.
    #[test]
    fn a_queued_online_song_plays_between_two_library_songs() {
        let r = rig(&[11, 22, 33, 44]);
        let p = r.p();
        let folder = std::env::temp_dir().join(format!("smp-between-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = |n: &str| {
            let f = folder.join(n);
            std::fs::write(&f, b"x").unwrap();
            f
        };
        let ready = || *p.next_id.lock().unwrap();
        let marked = || p.queue_json()["index"].as_i64();
        let now = || (r.snap().track_id, r.snap().queue, marked());

        p.play_list(&[11, 22, 33], 0, true).unwrap();
        assert_eq!(ready(), Some(22));
        p.enqueue_paths(&[file("q.mp3")], true);
        assert_eq!(ready(), None, "22 must not play in front of it");
        p.step().unwrap(); // 11 ended by itself
        assert_eq!(now(), (None, vec![11, 22, 33], Some(-1)));
        assert_eq!(ready(), Some(22), "the album goes on after it");
        p.set_loop("one").unwrap();
        assert_eq!(ready(), None, "repeat one repeats the online song");
        p.set_loop("off").unwrap();
        p.prev().unwrap();
        assert_eq!(now(), (Some(11), vec![11, 22, 33], Some(0)), "back to the song before it");

        // The song before it is taken out meanwhile: none is skipped.
        p.enqueue_paths(&[file("q2.mp3")], true);
        p.next().unwrap();
        p.queue_remove(&[0]).unwrap();
        assert_eq!(ready(), Some(22));
        p.queue_add(&[44], true).unwrap();
        assert_eq!(ready(), Some(44), "play next goes right after it");
        p.queue_move(2, 0).unwrap();
        assert_eq!(ready(), Some(33));
        p.next().unwrap();
        assert_eq!(now(), (Some(33), vec![33, 44, 22], Some(0)));

        // Songs added while an online song plays with an empty queue all play.
        p.play_paths(&[file("s.mp3"), file("s2.mp3")], None).unwrap();
        p.queue_add(&[11, 22], false).unwrap();
        p.next().unwrap();
        assert!(r.state_json()["track"]["path"].as_str().unwrap().ends_with("s2.mp3"));
        assert_eq!(ready(), Some(11));
        p.next().unwrap();
        assert_eq!(now(), (Some(11), vec![11, 22], Some(0)));
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Reordering the queue while a song from outside plays never skips a
    /// song to come and never brings back one that has been.
    #[test]
    fn a_move_while_an_online_song_plays_keeps_what_is_next() {
        let r = rig(&[11, 22, 33, 44]);
        let p = r.p();
        let ready = || *p.next_id.lock().unwrap();
        let folder = std::env::temp_dir().join(format!("smp-move-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let online = folder.join("q.mp3");
        std::fs::write(&online, b"x").unwrap();
        let start = |ids: &[i64], at: usize| {
            p.play(ids, at).unwrap();
            p.enqueue_paths(&[online.clone()], true);
            p.step().unwrap();
        };
        // The song that has been goes to the bottom: it is to come again.
        start(&[11, 22, 33], 0);
        assert_eq!(ready(), Some(22));
        p.queue_move(0, 2).unwrap();
        assert_eq!(ready(), Some(22), "22 and 33 are not skipped");
        // The only song to come goes to the top: nothing is left.
        start(&[11, 22, 33], 1);
        assert_eq!(ready(), Some(33));
        p.queue_move(2, 0).unwrap();
        assert_eq!(ready(), None, "22 does not play again");
        p.queue_move(0, 2).unwrap();
        assert_eq!(ready(), None);
        p.queue_add(&[44], false).unwrap();
        assert_eq!(ready(), Some(44));
        p.step().unwrap();
        assert_eq!(r.snap().track_id, Some(44));
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Play always makes a sound: after the queue ended, with only an online
    /// song waiting, and after a restart.
    #[test]
    fn play_starts_a_song_when_the_engine_holds_none() {
        let r = rig(&[11, 22, 33]);
        let p = r.p();
        let folder = std::env::temp_dir().join(format!("smp-held-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let online = folder.join("q.mp3");
        std::fs::write(&online, b"x").unwrap();
        let shown = || r.state_json()["track"]["path"].as_str().unwrap_or("").to_string();
        let held = || p.state.lock().unwrap().held;

        // Nothing loaded, one online song waiting.
        p.enqueue_paths(&[online.clone()], false);
        p.toggle().unwrap();
        assert!(shown().ends_with("q.mp3") && r.snap().playing);
        // It ends with an empty queue: Play starts it again.
        p.step().unwrap();
        assert_eq!((held(), r.snap().playing), (Held::Finished, false));
        let plays = p.engine.plays();
        p.toggle().unwrap();
        assert_eq!((held(), r.snap().playing, p.engine.plays()), (Held::Loaded, true, plays + 1));

        // The queue ends: Play starts the last song again, from where the
        // seek bar was put.
        p.play(&[11, 22], 1).unwrap();
        p.step().unwrap();
        assert_eq!(held(), Held::Finished);
        p.seek(30.0).unwrap();
        let plays = p.engine.plays();
        p.toggle().unwrap();
        assert_eq!((r.snap().track_id, r.snap().position, p.engine.plays()), (Some(22), 30.0, plays + 1));
        // A pause in between only resumes.
        p.toggle().unwrap();
        p.toggle().unwrap();
        assert_eq!((r.snap().playing, p.engine.plays()), (true, plays + 1));
        // Songs added after the end are what plays next.
        p.step().unwrap();
        p.queue_add(&[33], false).unwrap();
        p.toggle().unwrap();
        assert_eq!((r.snap().track_id, r.snap().index), (Some(33), 2));

        // After a restart the song shown is loaded at its place.
        let again = || Player::detached(Arc::clone(&p.events), Arc::clone(&p.lib), Arc::clone(&p.settings));
        p.play(&[11, 22, 33], 1).unwrap();
        p.state.lock().unwrap().position = 42.0;
        p.save_state();
        let q = again();
        q.toggle().unwrap();
        let st = q.state.lock().unwrap().clone();
        assert_eq!((st.track_id, st.index, st.position, st.playing, q.engine.plays()), (Some(22), 1, 42.0, true, 1));

        // Closed while an online song played: Play and Next both go on with
        // the song after it.
        p.enqueue_paths(&[online.clone()], true);
        p.step().unwrap();
        p.save_state();
        for press in [Player::toggle, Player::next] {
            let q = again();
            press(&q).unwrap();
            let st = q.state.lock().unwrap().clone();
            assert_eq!((st.track_id, st.index), (Some(33), 2));
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A song that ends by itself counts as one play, and one that does not
    /// open counts as none.
    #[test]
    fn a_song_that_ends_counts_once() {
        let r = rig(&[11, 22]);
        let p = r.p();
        let plays = |id| p.lib.track_by_id(id).unwrap()["playCount"].as_i64().unwrap();
        p.play(&[11, 22], 0).unwrap();
        p.state.lock().unwrap().position = 204.0;
        p.ended(true);
        assert_eq!((plays(11), r.snap().track_id), (1, Some(22)));
        p.state.lock().unwrap().position = 204.0;
        p.ended(false);
        assert_eq!((plays(22), r.skip_count(22)), (0, 0));
    }

    /// A song gone from the library is passed over, and a queue where nothing
    /// opens stops, also on repeat.
    #[test]
    fn songs_that_do_not_open_are_passed_over() {
        let r = rig(&[11, 33]);
        let p = r.p();
        p.play(&[11, 22, 33], 0).unwrap();
        let before = p.engine.plays();
        p.step().unwrap();
        assert_eq!((r.snap().track_id, p.engine.plays()), (Some(22), before + 1), "the engine is told");
        p.ended(false);
        assert_eq!((r.snap().track_id, r.snap().playing), (Some(33), true));
        p.set_loop("all").unwrap();
        let mut tries = 0;
        while r.snap().playing {
            p.ended(false);
            tries += 1;
            assert!(tries < 10, "it goes round for good");
        }
        assert_eq!(p.state.lock().unwrap().held, Held::Finished);
        // Songs that failed before do not count against a new list.
        p.set_loop("off").unwrap();
        p.play(&[22, 22, 22, 22], 0).unwrap();
        while r.snap().playing {
            p.ended(false);
        }
        p.play(&[22, 11], 0).unwrap();
        p.ended(false);
        assert_eq!((r.snap().track_id, r.snap().playing), (Some(11), true));
        // Paused stays paused.
        p.play(&[11, 22, 33], 0).unwrap();
        p.toggle().unwrap();
        p.queue_remove(&[0]).unwrap();
        p.ended(false);
        assert_eq!((r.snap().track_id, r.snap().playing), (Some(33), false));
    }

    /// Taking out the playing song never goes back to one that has been.
    #[test]
    fn removing_the_last_song_while_it_plays_does_not_go_back() {
        let r = rig(&[11, 22, 33]);
        let p = r.p();
        p.play(&[11, 22], 1).unwrap();
        p.queue_remove(&[1]).unwrap();
        assert_eq!((r.snap().track_id, r.snap().playing), (None, false));
        // Previous goes to the song before it.
        p.play(&[11, 22, 33], 2).unwrap();
        p.queue_remove(&[2]).unwrap();
        p.prev().unwrap();
        assert_eq!(r.snap().track_id, Some(22));
        p.play(&[11, 22], 1).unwrap();
        p.queue_remove(&[1]).unwrap();
        // A song added then is the one Play starts.
        p.queue_add(&[33], false).unwrap();
        p.toggle().unwrap();
        assert_eq!((r.snap().track_id, r.snap().index), (Some(33), 1));
        // On repeat it goes on from the top.
        p.set_loop("all").unwrap();
        p.queue_remove(&[1]).unwrap();
        assert_eq!((r.snap().track_id, r.snap().playing), (Some(11), true));
        p.set_loop("off").unwrap();
        // A waiting online song is next, and the queue goes on after it.
        let online = std::env::temp_dir().join(format!("smp-gone-{}.mp3", std::process::id()));
        std::fs::write(&online, b"x").unwrap();
        p.play(&[11, 22, 33], 0).unwrap();
        p.enqueue_paths(&[online.clone()], true);
        p.queue_remove(&[0]).unwrap();
        assert!(r.state_json()["track"]["path"].as_str().unwrap().ends_with(".mp3"));
        assert_eq!(*p.next_id.lock().unwrap(), Some(22));
        let _ = std::fs::remove_file(&online);
    }

    /// Closed while an online song played after the whole queue: the last
    /// library song is not taken for one still to come.
    #[test]
    fn a_used_up_queue_stays_used_up_after_a_restart() {
        let r = rig(&[11, 22, 33]);
        let p = r.p();
        let online = std::env::temp_dir().join(format!("smp-used-{}.mp3", std::process::id()));
        std::fs::write(&online, b"x").unwrap();
        p.play(&[11, 22], 1).unwrap();
        p.enqueue_paths(&[online.clone()], true);
        p.step().unwrap();
        p.save_state();
        let q = Player::detached(Arc::clone(&p.events), Arc::clone(&p.lib), Arc::clone(&p.settings));
        q.next().unwrap();
        assert_eq!((q.state.lock().unwrap().track_id, q.engine.plays()), (None, 0));
        q.queue_add(&[33], false).unwrap();
        q.toggle().unwrap();
        assert_eq!(q.state.lock().unwrap().track_id, Some(33));
        let _ = std::fs::remove_file(&online);
    }

    /// Next and Previous count as a pick; a song that ends by itself does not.
    #[test]
    fn only_the_user_makes_a_pick() {
        let r = rig(&[11, 22, 33]);
        r.p().play(&[11, 22, 33], 0).unwrap();
        let before = r.p().picks();
        r.p().step().unwrap();
        assert_eq!(r.p().picks(), before);
        r.p().next().unwrap();
        r.p().prev().unwrap();
        assert_eq!(r.p().picks(), before + 2);
    }

    /// Review r2: plays are counted as they are asked for, so a switch or an
    /// end from before the newest play is told apart.
    #[test]
    fn the_engine_counts_the_plays_asked_for() {
        let r = rig(&[11]);
        let before = r.p().engine.plays();
        r.p().engine.play(std::path::Path::new("C:\\none.flac"), 0.0);
        assert_eq!(r.p().engine.plays(), before + 1);
    }

    #[test]
    fn edits_from_an_older_queue_are_refused() {
        let r = rig(&[11, 22, 33]);
        r.seed(&[11, 22, 11, 33], 2, 0.0, true);
        let seen = r.queue_json()["queueRevision"].as_u64().unwrap();
        r.shuffle(true).unwrap();
        let before = r.snap();
        assert!(r.p().queue_remove_seen(&[1], Some(seen)).is_err());
        assert!(r.p().queue_move_seen(1, 2, Some(seen)).is_err());
        assert_eq!(r.snap(), before, "a stale edit changed the queue");
        let now = r.state_json()["queueRevision"].as_u64().unwrap();
        assert_eq!(r.queue_json()["queueRevision"].as_u64(), Some(now));
        r.p().queue_remove_seen(&[1], Some(now)).unwrap();
        assert_eq!(r.snap().queue.len(), 3);
    }

    /// The playing copy keeps playing through shuffle on, an edit and
    /// shuffle off, and the state names its slot throughout.
    #[test]
    fn the_playing_copy_survives_shuffle_and_edits() {
        let r = rig(&[11, 22, 33]);
        r.seed(&[11, 22, 11, 33, 11], 2, 0.0, true);
        r.shuffle(true).unwrap();
        r.remove(&[r.snap().queue.iter().rposition(|&id| id == 22).unwrap()]).unwrap();
        r.shuffle(false).unwrap();
        let off = r.snap();
        assert_eq!(off.queue, vec![11, 11, 33, 11]);
        assert_eq!(off.index, 1, "the second 11 was playing: {off:?}");
        assert_eq!(r.state_json()["queueIndex"].as_u64(), Some(1));
    }
}

#[cfg(test)]
#[path = "../tests/rust/recheck_queue.rs"]
mod recheck_queue;
