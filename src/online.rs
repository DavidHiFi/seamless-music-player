//! Online: slskd REST search + peer race + hidden yt-dlp downloads, ported
//! from Dopamine's music-search.service.ts behaviour line for line. Results
//! stream out as online.results events; job progress as download.progress.
//! Played songs live in a cache folder outside the library, so streaming
//! never adds to it; only an explicit download copies into the watched
//! Downloads folder. The slskd login is read from its own config at run
//! time and never copied anywhere.

use crate::library::{Library, WatcherCmd};
use crate::net;
use crate::settings::SettingsFile;
use crate::Events;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// Timing, from the original service.
const STALL_MS: u128 = 20_000;
const REMOTE_QUEUE_MS: u128 = 25_000;
const MIN_QUERY_LEN: usize = 3;
const POLL_MS: u64 = 1000;
const CACHE_LIFE_MS: u128 = 14 * 24 * 60 * 60 * 1000;
const YT_STALL_MS: u128 = 45_000;
const SL_TRANSFER_MIN_STEP: u64 = 256 * 1024;

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

// Album songs: tries for each one, and the pause before the same one is asked again.
const FILE_TRIES: u32 = 3;
const FILE_RETRY_MS: u128 = 10_000;
// Names spelled out in the message; the rest are counted.
const MISSING_NAMED: usize = 5;
const MOVE_PROBLEM: &str = "The file could not be moved into the Downloads folder";

struct Attempt {
    source: Value,
    file: Option<usize>, // which album song this is for
    skip: Vec<String>,   // transfers of earlier failed tries
    id: Option<String>,
    last_bytes: u64,
    last_move_at: u128,
    big_bytes: u64,
    big_at: u128,
    requested_at: u128,
    percent: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum FileState {
    Waiting,
    Arrived,
    GivenUp,
}

/// One song of an album job, followed on its own.
struct AlbumFile {
    source: Value,
    state: FileState,
    tries: u32,
    retry_at: u128,
    path: Option<PathBuf>,
    problem: String,
    old_ids: Vec<String>, // transfers of failed tries, never read as the new one
}

impl AlbumFile {
    fn new(source: Value) -> Self {
        AlbumFile {
            source,
            state: FileState::Waiting,
            tries: 0,
            retry_at: 0,
            path: None,
            problem: String::new(),
            old_ids: Vec::new(),
        }
    }

    fn name(&self) -> String {
        let filename = self.source["filename"].as_str().unwrap_or("");
        let title = net::parse_name(filename).1;
        if title.is_empty() { filename.rsplit('\\').next().unwrap_or(filename).to_string() } else { title }
    }

    /// One try went wrong: pause before the next, or give the song up.
    fn fail(&mut self, why: &str, old_id: Option<String>, now: u128) {
        self.tries += 1;
        self.problem = why.to_string();
        self.old_ids.extend(old_id);
        match retry_at(self.tries, now) {
            Some(at) => self.retry_at = at,
            None => self.state = FileState::GivenUp,
        }
    }
}

/// When a song that failed `tries` times may be asked for again. None: no more.
fn retry_at(tries: u32, now: u128) -> Option<u128> {
    (tries < FILE_TRIES).then_some(now + FILE_RETRY_MS)
}

#[derive(Debug, PartialEq)]
enum NextFile {
    Ask(usize),
    Pause,
    Done,
}

/// The next album song to ask for: the least tried one whose pause is over.
fn next_file(files: &[AlbumFile], now: u128) -> NextFile {
    if !files.iter().any(|f| f.state == FileState::Waiting) {
        return NextFile::Done;
    }
    files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.state == FileState::Waiting && f.retry_at <= now)
        .min_by_key(|(_, f)| f.tries)
        .map_or(NextFile::Pause, |(i, _)| NextFile::Ask(i))
}

/// Album progress: settled songs count whole, the current one by its percent.
fn album_percent(files: &[AlbumFile], current: i64) -> i64 {
    let settled = files.iter().filter(|f| f.state != FileState::Waiting).count() as i64;
    ((settled * 100 + current) / files.len().max(1) as i64).clamp(0, 99)
}

#[derive(Debug, PartialEq)]
enum AlbumEnd {
    AllGood,
    SomeMissing(String),
    Nothing(String),
}

/// How an album job ended, with the words for the page.
fn album_end(files: &[AlbumFile], mode: &str) -> AlbumEnd {
    let total = files.len();
    let saved = files.iter().filter(|f| f.state == FileState::Arrived).count();
    if saved == total {
        return AlbumEnd::AllGood;
    }
    if saved == 0 {
        let why = files.iter().map(|f| f.problem.as_str()).find(|p| !p.is_empty()).unwrap_or("");
        return AlbumEnd::Nothing(format!("None of the {total} songs arrived. {why}").trim().to_string());
    }
    let names = missing_names(files);
    let mut list = names.iter().take(MISSING_NAMED).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > MISSING_NAMED {
        list.push_str(&format!(" and {} more", names.len() - MISSING_NAMED));
    }
    let verb = if mode == "play" { "ready" } else { "saved" };
    AlbumEnd::SomeMissing(format!("{saved} of {total} songs {verb}. Missing: {list}"))
}

fn missing_names(files: &[AlbumFile]) -> Vec<String> {
    files.iter().filter(|f| f.state == FileState::GivenUp).map(|f| f.name()).collect()
}

/// Why a peer transfer was dropped, from its last slskd state.
fn problem_text(state: &str) -> &'static str {
    if state.contains("Succeeded") {
        "The finished file could not be found."
    } else if state.contains("Rejected") {
        "The sender refused the download."
    } else if state.contains("Completed") {
        "The download broke off."
    } else if state.contains("Queued") {
        "The sender kept the download waiting too long."
    } else {
        "The sender stopped answering."
    }
}

struct Job {
    key: String,
    title: String,
    song_key: String,
    label: String,
    percent: i64,
    active: bool,
    failed: bool,
    paths: Vec<String>,
    mode: String, // play | queue | next | keep
    query: String,
    sources: Vec<Value>,
    next_source: usize,
    tries: Vec<Attempt>,
    youtube_url: Option<String>,
    youtube_started: bool,
    #[allow(dead_code)]
    youtube_failed: bool,
    youtube_percent: i64,
    #[allow(dead_code)]
    gen: u64,
    last_progress_at: u128,
    queue_kind: String, // now | queue | next
    /// What it was fetched for before the user asked to play it now. Playing
    /// something else puts it back, so a queued song is never lost.
    queued_as: Option<String>,
    /// The player's `picks` when it was asked for.
    picks: u64,
    #[allow(dead_code)]
    started_at: u128,
    tags: Option<SongTags>, // from the Soulseek result, for a YouTube copy
    files: Vec<AlbumFile>,
    requested_at: u128,
    #[allow(dead_code)]
    last_move_at: u128,
    child: Option<Arc<Mutex<std::process::Child>>>,
    lines: Arc<Mutex<Vec<String>>>,
    youtube_reader: Option<std::thread::JoinHandle<()>>,
    youtube_err_reader: Option<std::thread::JoinHandle<()>>,
    youtube_path: Option<String>,
    youtube_error: Option<String>,
    /// This job's own folder in the play cache. yt-dlp works only in here, so
    /// it can never write over a song that is open in the player.
    folder: Option<PathBuf>,
    /// A fresh play copy of the same video: a download copies it.
    ready: Option<PathBuf>,
    target: Option<PathBuf>,
}

impl Job {
    fn to_json(&self) -> Value {
        let mut v = json!({
            "jobId": self.key,
            "key": self.key,
            "title": self.title,
            "label": self.label,
            "pct": if self.active { self.percent } else { 100 },
            "percent": self.percent,
            "state": if self.failed { "error" } else if self.active { "running" } else { "done" },
            "active": self.active,
            "failed": self.failed,
            "mode": self.mode,
            "queueKind": use_for(self, player_picks()), // null: nothing plays when it is here
            "paths": self.paths,
        });
        // Albums only: how many songs made it and which did not.
        if !self.files.is_empty() {
            v["total"] = json!(self.files.len());
            v["saved"] = json!(self.files.iter().filter(|f| f.state == FileState::Arrived).count());
            v["missing"] = json!(missing_names(&self.files));
        }
        v
    }
}

struct Results {
    query: String,
    sources: (bool, bool), // Soulseek and YouTube, as they were for this search
    songs: Vec<Value>,
    albums: Vec<Value>,
    videos: Vec<Value>,
    searching_peers: bool,
    searching_youtube: bool,
    peers_problem: String,
}

pub struct Online {
    events: Arc<Events>,
    settings: Arc<SettingsFile>,
    slskd: net::Slskd,
    inner: Arc<Mutex<Inner>>,
    run: Arc<AtomicU64>,
    poller: Arc<AtomicBool>,
    lib: Arc<Library>,
    watcher: Mutex<std::sync::mpsc::Sender<WatcherCmd>>,
}

struct Inner {
    results: Results,
    by_key: HashMap<String, Value>, // every result (songs, albums, videos) by resultId
    jobs: HashMap<String, Job>,
    cached: HashMap<String, (String, u128)>, // resultId -> (path, finished at ms)
}

impl Online {
    pub fn new(
        events: Arc<Events>,
        settings: Arc<SettingsFile>,
        lib: Arc<Library>,
        watcher: std::sync::mpsc::Sender<WatcherCmd>,
    ) -> Self {
        Online {
            lib,
            watcher: Mutex::new(watcher),
            events,
            settings,
            slskd: net::Slskd::new(),
            inner: Arc::new(Mutex::new(Inner {
                results: Results {
                    query: String::new(),
                    sources: (false, false),
                    songs: Vec::new(),
                    albums: Vec::new(),
                    videos: Vec::new(),
                    searching_peers: false,
                    searching_youtube: false,
                    peers_problem: String::new(),
                },
                by_key: HashMap::new(),
                jobs: HashMap::new(),
                cached: HashMap::new(),
            })),
            run: Arc::new(AtomicU64::new(0)),
            poller: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Start the cover finder once the struct has its shared state.
    pub fn start_covers(&self) {
        let inner = Arc::clone(&self.inner);
        let events = Arc::clone(&self.events);
        let (tx, rx) = std::sync::mpsc::channel::<CoverAsk>();
        if COVER_TX.set(Mutex::new(tx)).is_err() {
            return;
        }
        std::thread::Builder::new().name("online-covers".into()).spawn(move || cover_loop(rx, inner, events)).ok();
    }

    fn emit_results(&self) {
        emit(&self.inner, &self.events);
    }

    /// The search box. Runs the slskd search and the YouTube search the same
    /// way the original does, results pushed as they arrive.
    pub fn search(&self, q: &str, force: bool) {
        let query = q.trim().to_string();
        let (use_peers, use_youtube) = {
            let s = self.settings.settings.lock().unwrap();
            (s.page_flag("online", "slskd", true), s.page_flag("online", "youtube", true))
        };
        let problem = if query.chars().count() < MIN_QUERY_LEN {
            "Type at least 3 letters to search online."
        } else if !use_peers && !use_youtube {
            "Both online sources are off in Settings."
        } else {
            ""
        };
        // The run number moves with the results, under one lock: an older
        // search that checks it there can never write into the newer one.
        let epoch = {
            let mut g = self.inner.lock().unwrap();
            let same = query == g.results.query && g.results.sources == (use_peers, use_youtube);
            if !force && same && !query.is_empty() {
                drop(g);
                self.emit_results();
                return;
            }
            g.by_key.clear();
            g.results = Results {
                query: query.clone(),
                sources: (use_peers, use_youtube),
                songs: Vec::new(),
                albums: Vec::new(),
                videos: Vec::new(),
                searching_peers: false,
                searching_youtube: false,
                peers_problem: problem.into(),
            };
            self.run.fetch_add(1, Ordering::SeqCst) + 1
        };
        if !problem.is_empty() {
            self.emit_results();
            return;
        }
        if use_peers {
            let inner = Arc::clone(&self.inner);
            let events = Arc::clone(&self.events);
            let slskd = net::Slskd::new();
            let run = Arc::clone(&self.run);
            let q2 = query.clone();
            std::thread::Builder::new().name("online-peers".into()).spawn(move || {
                peers_loop(inner, events, slskd, &q2, run, epoch);
            }).ok();
        }
        if use_youtube {
            let inner = Arc::clone(&self.inner);
            let events = Arc::clone(&self.events);
            let run = Arc::clone(&self.run);
            std::thread::Builder::new().name("online-yt".into()).spawn(move || {
                youtube_loop(inner, events, &query, run, epoch);
            }).ok();
        }
    }
}

// Covers for Soulseek results, found by artist and album through the free
// iTunes search and kept for the session. None means asked and not found.
struct CoverAsk {
    key: String,
    term: String,
    album: bool,
}
static COVERS: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
static COVER_TX: OnceLock<Mutex<std::sync::mpsc::Sender<CoverAsk>>> = OnceLock::new();
const COVERS_PER_LIST: usize = 30;

fn covers() -> &'static Mutex<HashMap<String, Option<String>>> {
    COVERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Give each shown result its cover when one is known, and ask for the rest.
fn attach_covers(list: &mut [Value], album: bool) {
    let Some(tx) = COVER_TX.get() else { return };
    let mut cache = covers().lock().unwrap();
    for it in list.iter_mut().take(COVERS_PER_LIST) {
        if it.get("artUrl").is_some() {
            continue;
        }
        let artist = it["artist"].as_str().unwrap_or("").trim().to_string();
        let name = if album { it["title"].as_str() } else { it["album"].as_str().filter(|a| !a.trim().is_empty()).or(it["title"].as_str()) }
            .unwrap_or("").trim().to_string();
        if name.is_empty() {
            continue;
        }
        let by_album = album || !it["album"].as_str().unwrap_or("").trim().is_empty();
        let key = format!("{}|{}|{}", by_album, net::normalize(&artist, true), net::normalize(&name, true));
        match cache.get(&key) {
            Some(Some(url)) => it["artUrl"] = json!(url),
            Some(None) => {}
            None => {
                cache.insert(key.clone(), None);
                let term = format!("{artist} {name}").trim().to_string();
                let _ = tx.lock().unwrap().send(CoverAsk { key, term, album: by_album });
            }
        }
    }
}

fn find_cover(ask: &CoverAsk) -> Option<String> {
    let v: Value = ureq::get("https://itunes.apple.com/search")
        .timeout(Duration::from_secs(8))
        .query("term", &ask.term)
        .query("media", "music")
        .query("entity", if ask.album { "album" } else { "song" })
        .query("limit", "1")
        .call()
        .ok()?
        .into_json()
        .ok()?;
    let url = v["results"][0]["artworkUrl100"].as_str()?;
    Some(url.replace("100x100bb", "200x200bb"))
}

fn cover_loop(rx: std::sync::mpsc::Receiver<CoverAsk>, inner: Arc<Mutex<Inner>>, events: Arc<Events>) {
    use std::sync::mpsc::RecvTimeoutError;
    let mut found = 0usize;
    loop {
        let next = if found > 0 { rx.recv_timeout(Duration::from_millis(250)) } else { rx.recv().map_err(|_| RecvTimeoutError::Disconnected) };
        match next {
            Ok(ask) => {
                if let Some(url) = find_cover(&ask) {
                    covers().lock().unwrap().insert(ask.key, Some(url));
                    found += 1;
                    if found >= 6 {
                        emit(&inner, &events);
                        found = 0;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                emit(&inner, &events);
                found = 0;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn emit(inner: &Mutex<Inner>, events: &Events) {
    let payload = {
        let mut g = inner.lock().unwrap();
        attach_covers(&mut g.results.songs, false);
        attach_covers(&mut g.results.albums, true);
        let r = &g.results;
        json!({
            "query": r.query,
            "soulseek": r.songs,
            "youtube": r.videos,
            "albums": r.albums,
            "searchingPeers": r.searching_peers,
            "searchingYouTube": r.searching_youtube,
            "peersProblem": r.peers_problem,
        })
    };
    events.emit("online.results", payload);
}


fn error_text(e: &str) -> String {
    if e == "401" || e == "signin" {
        "Soulseek would not sign in. Check its login in the slskd config.".into()
    } else if e.contains("refused") || e.contains("connect") {
        "Soulseek search is off. Start slskd or turn it off in settings.".into()
    } else {
        "Soulseek did not answer.".into()
    }
}

/// One yt-dlp --dump-json line into a result the UI can show.
fn youtube_song(line: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let id = v["id"].as_str()?.to_string();
    if id.is_empty() {
        return None;
    }
    let url = match v["url"].as_str() {
        Some(u) if u.starts_with("http") => u.to_string(),
        _ => format!("https://www.youtube.com/watch?v={id}"),
    };
    // strip_suffix, not trim_end_matches: that one treats the text as a set of
    // characters, so "Artist - Topic" used to come back as "Artis".
    let raw = v["channel"].as_str().or_else(|| v["uploader"].as_str()).unwrap_or("").trim();
    let channel = raw.strip_suffix("- Topic").unwrap_or(raw).trim().to_string();
    let title = v["title"].as_str().unwrap_or(&id).to_string();
    let dur = v["duration"].as_f64();
    Some(json!({
        "resultId": format!("youtube|{id}"),
        "title": title,
        "artist": channel,
        "album": "",
        "user": "",
        "duration": net::duration_text(dur),
        "bitrate": Value::Null,
        "lossless": false,
        "quality": "YouTube",
        "youtubeUrl": url,
        "artUrl": format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"),
    }))
}

/// Map slskd responses into songs and albums, ranked like the original.
fn build_results(responses: &[Value], query: &str) -> (Vec<Value>, Vec<Value>) {
    let mut songs: HashMap<String, Value> = HashMap::new();
    let mut albums: HashMap<String, Value> = HashMap::new();
    let words: Vec<String> = net::normalize(query, false)
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(|w| w.to_string())
        .collect();

    for response in responses {
        let username = response["username"].as_str().unwrap_or("");
        let free_slot = response["hasFreeUploadSlot"].as_bool().unwrap_or(false);
        let queue_len = response["queueLength"].as_i64().unwrap_or(0);
        let speed = response["uploadSpeed"].as_f64().unwrap_or(0.0);
        // One peer's files grouped by their folder, for album candidates.
        let mut folders: HashMap<String, Vec<Value>> = HashMap::new();

        for raw in response["files"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
            let filename = raw["filename"].as_str().unwrap_or("").to_string();
            let ext = match raw["extension"].as_str() {
                Some(e) => e.trim_start_matches('.').to_ascii_lowercase(),
                None => filename.rsplit('.').next().unwrap_or("").to_ascii_lowercase(),
            };
            if !net::is_audio_file(&filename) {
                continue;
            }
            let folder = filename.rsplit_once('\\').map(|(f, _)| f.to_string()).unwrap_or_default();
            let size = raw["size"].as_u64().unwrap_or(0);
            let lossless = net::is_lossless(&filename);
            let quality = net::quality_text(&ext, raw);
            let source = json!({
                "username": username,
                "filename": filename,
                "size": size,
                "folder": folder,
                "freeSlot": free_slot,
                "queueLength": queue_len,
                "speed": speed,
                "lossless": lossless,
                "quality": quality,
            });
            folders.entry(folder.clone()).or_default().push(source.clone());

            let (f_artist, f_title, f_album) = net::parse_name(&filename);
            let key = format!("{}|{}", net::normalize(&f_artist, true), net::normalize(&f_title, true));
            let dur = raw["length"].as_f64();
            let song = songs.entry(key.clone()).or_insert_with(|| json!({
                "resultId": format!("song|{key}"),
                "title": f_title,
                "artist": f_artist,
                "album": f_album,
                "user": username,
                "duration": net::duration_text(dur),
                "bitrate": raw["bitrate"].as_i64(),
                "lossless": lossless,
                "quality": quality,
                "sources": [],
            }));
            if song["duration"].as_str().unwrap_or("").is_empty() {
                song["duration"] = json!(net::duration_text(dur));
            }
            let sources = song["sources"].as_array_mut().unwrap();
            if !sources.iter().any(|s| s["username"].as_str() == Some(username)) {
                sources.push(source);
            }
        }

        // An album candidate from every folder with two or more songs.
        for (folder, mut files) in folders {
            if files.len() < 2 {
                continue;
            }
            files.sort_by(|a, b| a["filename"].as_str().unwrap_or("").cmp(b["filename"].as_str().unwrap_or("")));
            let parts: Vec<&str> = folder.split('\\').filter(|p| !p.is_empty()).collect();
            let (artist, album) = net::parse_folder(&parts);
            let key = format!("{}|{}", net::normalize(&artist, true), net::normalize(&album, true));
            let lossless = files.iter().all(|f| f["lossless"].as_bool().unwrap_or(false));
            let quality = net::most_common(
                &files.iter().filter_map(|f| f["quality"].as_str().map(|s| s.to_string())).collect::<Vec<_>>(),
            );
            let rank = album_rank(free_slot, lossless, files.len());
            let candidate = json!({
                "resultId": format!("album|{username}|{folder}"),
                "title": album,
                "artist": artist,
                "user": username,
                "freeSlot": free_slot,
                "duration": "",
                "bitrate": Value::Null,
                "lossless": lossless,
                "quality": quality,
                "folder": folder,
                "files": files,
            });
            match albums.get_mut(&key) {
                None => {
                    albums.insert(key, candidate);
                }
                Some(existing) => {
                    let copies = existing["copies"].as_i64().unwrap_or(1) + 1;
                    let old_rank = album_rank(
                        existing["freeSlot"].as_bool().unwrap_or(false),
                        existing["lossless"].as_bool().unwrap_or(false),
                        existing["files"].as_array().map(|f| f.len()).unwrap_or(0),
                    );
                    if rank > old_rank {
                        let mut candidate = candidate;
                        candidate["copies"] = json!(copies);
                        albums.insert(key, candidate);
                    } else {
                        existing["copies"] = json!(copies);
                    }
                }
            }
        }
    }

    let mut song_list: Vec<Value> = songs
        .into_values()
        .filter(|s| !s["title"].as_str().unwrap_or("").is_empty())
        .collect();
    for song in song_list.iter_mut() {
        let (best_quality, best_lossless, best_user, best_bitrate, sources_len, any_free) = {
            let sources = song["sources"].as_array_mut().unwrap();
            sources.sort_by(|a, b| source_cost(a).partial_cmp(&source_cost(b)).unwrap_or(std::cmp::Ordering::Equal));
            let first = sources.first();
            (
                first.map(|f| f["quality"].clone()).unwrap_or(Value::Null),
                first.map(|f| f["lossless"].clone()).unwrap_or(Value::Null),
                first.map(|f| f["username"].clone()).unwrap_or(Value::Null),
                first.and_then(|f| f["bitrate"].as_i64()),
                sources.len(),
                sources.iter().any(|s| s["freeSlot"].as_bool().unwrap_or(false)),
            )
        };
        song["quality"] = best_quality;
        song["lossless"] = best_lossless;
        song["user"] = best_user;
        song["bitrate"] = json!(best_bitrate);
        let own = net::normalize(&format!("{} {}", song["artist"].as_str().unwrap_or(""), song["title"].as_str().unwrap_or("")), false);
        let matched = words.iter().filter(|w| own.contains(w.as_str())).count();
        let score = if words.is_empty() { 0.0 } else { matched as f64 / words.len() as f64 } * 10.0
            + (1.0 + sources_len as f64).log2() * 3.0
            + if any_free { 2.0 } else { 0.0 };
        song["score"] = json!(score);
    }
    song_list.sort_by(|a, b| b["score"].as_f64().unwrap_or(0.0).partial_cmp(&a["score"].as_f64().unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal));
    song_list.truncate(10);

    let mut album_list: Vec<Value> = albums.into_values().collect();
    album_list.sort_by(|a, b| {
        let ca = a["copies"].as_i64().unwrap_or(1);
        let cb = b["copies"].as_i64().unwrap_or(1);
        cb.cmp(&ca).then_with(|| {
            album_rank(b["freeSlot"].as_bool().unwrap_or(false), b["lossless"].as_bool().unwrap_or(false), b["files"].as_array().map(|f| f.len()).unwrap_or(0))
                .partial_cmp(&album_rank(a["freeSlot"].as_bool().unwrap_or(false), a["lossless"].as_bool().unwrap_or(false), a["files"].as_array().map(|f| f.len()).unwrap_or(0)))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    });
    album_list.truncate(6);

    (song_list, album_list)
}

/// Rough seconds until the source is playable; a busy peer costs a long wait.
fn source_cost(s: &Value) -> f64 {
    let size = s["size"].as_f64().unwrap_or(0.0);
    let speed = s["speed"].as_f64().unwrap_or(0.0).max(50_000.0);
    let seconds = size / speed;
    let waiting = if s["freeSlot"].as_bool().unwrap_or(false) { 0.0 } else { 60.0 + s["queueLength"].as_i64().unwrap_or(0) as f64 * 20.0 };
    let bonus = if s["lossless"].as_bool().unwrap_or(false) && seconds < 15.0 { -3.0 } else { 0.0 };
    seconds + waiting + bonus
}

fn album_rank(free_slot: bool, lossless: bool, files: usize) -> f64 {
    free_slot as i32 as f64 * 100.0 + lossless as i32 as f64 * 10.0 + (files.min(30) as f64) / 10.0
}

/// Drop a search from slskd. One that is still running is stopped first and
/// given time to save itself: deleted too early, slskd logs a database error.
fn end_search(slskd: &net::Slskd, id: &str) {
    let route = format!("/searches/{id}");
    let running = || {
        slskd.api("GET", &route, None).is_ok_and(|s| !s["state"].as_str().unwrap_or("").contains("Completed"))
    };
    if running() {
        let _ = slskd.api("PUT", &route, None);
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(250));
            if !running() {
                break;
            }
        }
    }
    let _ = slskd.api("DELETE", &route, None);
}

/// The slskd peer side of a search: post it, collect responses while they
/// arrive, rank them, push them out.
fn peers_loop(
    inner: Arc<Mutex<Inner>>,
    events: Arc<Events>,
    slskd: net::Slskd,
    query: &str,
    run: Arc<AtomicU64>,
    epoch: u64,
) {
    let alive = || run.load(Ordering::SeqCst) == epoch;
    if !update_results(&inner, &events, alive, |g| g.results.searching_peers = true) {
        return;
    }
    let created = match slskd.api("POST", "/searches", Some(&json!({ "searchText": query }))) {
        Ok(v) => v["id"].as_str().unwrap_or("").to_string(),
        Err(e) => {
            update_results(&inner, &events, alive, |g| {
                g.results.peers_problem = error_text(&e);
                g.results.searching_peers = false;
            });
            return;
        }
    };
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(1500));
        if !alive() {
            break;
        }
        let responses = slskd.api("GET", &format!("/searches/{created}/responses"), None);
        let finished = match slskd.api("GET", &format!("/searches/{created}"), None) {
            Ok(s) => s["state"].as_str().unwrap_or("").contains("Completed"),
            Err(_) => false,
        };
        if let Ok(resp) = responses {
            let (songs, albums) =
                build_results(resp.as_array().map(|a| a.as_slice()).unwrap_or(&[]), query);
            let shown = update_results(&inner, &events, alive, |g| {
                for r in songs.iter().chain(albums.iter()) {
                    let rid = r["resultId"].as_str().unwrap_or("").to_string();
                    g.by_key.insert(rid, r.clone());
                }
                g.results.songs = songs;
                g.results.albums = albums;
                g.results.searching_peers = !finished;
            });
            if !shown {
                break;
            }
        }
        if finished {
            break;
        }
    }
    end_search(&slskd, &created);
    update_results(&inner, &events, alive, |g| g.results.searching_peers = false);
}

/// Change the results and show them, but only while this search is the newest.
fn update_results(
    inner: &Arc<Mutex<Inner>>,
    events: &Arc<Events>,
    alive: impl Fn() -> bool,
    change: impl FnOnce(&mut Inner),
) -> bool {
    {
        let mut g = inner.lock().unwrap();
        if !alive() {
            return false;
        }
        change(&mut g);
    }
    emit(inner, events);
    true
}

/// The YouTube side: hidden yt-dlp lists the top videos while typing.
fn youtube_loop(inner: Arc<Mutex<Inner>>, events: Arc<Events>, query: &str, run: Arc<AtomicU64>, epoch: u64) {
    let alive = || run.load(Ordering::SeqCst) == epoch;
    if !update_results(&inner, &events, alive, |g| g.results.searching_youtube = true) {
        return;
    }
    let args: Vec<String> = vec![
        "--flat-playlist".into(),
        "--dump-json".into(),
        "--no-warnings".into(),
        format!("ytsearch6:{query}"),
    ];
    let Ok(mut child) = net::spawn_hidden(&net::yt_dlp_path(), &args) else {
        update_results(&inner, &events, alive, |g| {
            g.results.searching_youtube = false;
            g.results.peers_problem = "The video search could not start: yt-dlp is missing.".into();
        });
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        update_results(&inner, &events, alive, |g| g.results.searching_youtube = false);
        return;
    };
    // Its error text is kept for the search box and drained so it never blocks.
    let err_lines = Arc::new(Mutex::new(Vec::<String>::new()));
    if let Some(err) = child.stderr.take() {
        let sink = Arc::clone(&err_lines);
        std::thread::Builder::new().name("online-yt-search-err".into()).spawn(move || {
            let mut r = BufReader::new(err);
            let mut l = String::new();
            while r.read_line(&mut l).unwrap_or(0) > 0 {
                if l.starts_with("ERROR") {
                    sink.lock().unwrap().push(l.trim().to_string());
                }
                l.clear();
            }
        }).ok();
    }
    // A newer search ends this one's yt-dlp copy instead of letting it run on.
    // The lock is let go before the slow part, and a search that was itself
    // replaced while starting ends its own copy, never the newer one.
    let (old, replaced) = {
        let mut slot = search_child().lock().unwrap();
        if alive() { (slot.replace(child), false) } else { (Some(child), true) }
    };
    if let Some(mut old) = old {
        net::end_tree(&mut old);
    }
    if replaced {
        return;
    }
    let mut out = BufReader::new(stdout);
    let mut line = String::new();
    let mut found: Vec<Value> = Vec::new();
    while out.read_line(&mut line).unwrap_or(0) > 0 {
        if !alive() {
            break;
        }
        if let Some(v) = youtube_song(&line) {
            found.push(v.clone());
            let shown = update_results(&inner, &events, alive, |g| {
                g.by_key.insert(v["resultId"].as_str().unwrap_or("").to_string(), v);
                g.results.videos = found.clone();
            });
            if !shown {
                break;
            }
        }
        line.clear();
    }
    if alive() {
        let mine = {
            let mut slot = search_child().lock().unwrap();
            if alive() { slot.take() } else { None }
        };
        let status = mine.and_then(|mut c| c.wait().ok());
        let failed = status.is_some_and(|st| !st.success());
        update_results(&inner, &events, alive, |g| {
            g.results.searching_youtube = false;
            if !failed || !g.results.videos.is_empty() {
                return;
            }
            let err = err_lines.lock().unwrap().last().cloned().unwrap_or_default();
            let err = err.strip_prefix("ERROR: ").unwrap_or(&err);
            let err: String = err.chars().take(140).collect();
            g.results.peers_problem = format!("The video search failed{}{}", if err.is_empty() { "" } else { ": " }, err);
        });
    }
}

// ---------------------------------------------------------------------
// Streaming and downloads
// ---------------------------------------------------------------------

static PLAYER: OnceLock<std::sync::Weak<crate::player::Player>> = OnceLock::new();

/// The player registers itself, so a finished play job can start at once.
pub fn register_player(p: &Arc<crate::player::Player>) {
    let _ = PLAYER.set(Arc::downgrade(p));
}

fn play_or_queue(paths: &[PathBuf], result_id: &str, kind: &str) {
    if kind == "queue" || kind == "next" {
        if let Some(p) = PLAYER.get().and_then(|w| w.upgrade()) {
            p.enqueue_paths(paths, kind == "next");
        }
        return;
    }
    play_now(paths, result_id);
}

fn player_picks() -> u64 {
    PLAYER.get().and_then(|w| w.upgrade()).map_or(0, |p| p.picks())
}

/// What a fetched song is for. A stream that comes in after the user started
/// something else does not cut it off: a queued song goes back to the queue,
/// any other one only stays in the cache.
fn use_for(j: &Job, picks: u64) -> Option<&str> {
    if is_stream(j) && j.picks != picks { j.queued_as.as_deref() } else { Some(&j.queue_kind) }
}

fn play_now(paths: &[PathBuf], result_id: &str) {
    let cover = result_id
        .strip_prefix("youtube|")
        .filter(|id| id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
        .map(|id| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));
    if let Some(p) = PLAYER.get().and_then(|w| w.upgrade()) {
        let _ = p.play_paths(paths, cover.as_deref());
    }
}

impl Online {
    /// Stream now: play the result as soon as a copy is in the cache folder.
    pub fn stream(&self, rid: &str) -> Value {
        // The kept copy and the fetch are looked for under one lock, so a
        // fetch that ends right now is not started a second time.
        let mut g = self.inner.lock().unwrap();
        if let Some(path) = fresh_copy(&g, rid) {
            let old = take_streams(&mut g, "");
            drop(g);
            play_now(&[path], rid);
            self.stop_jobs(old); // can wait on slskd, so the song starts first
            return json!({ "ok": true, "started": true });
        }
        // Already on its way for the queue: play it as soon as it is here.
        let coming = g.jobs.get_mut(rid).filter(|j| j.mode == "play").map(|j| {
            if j.queue_kind != "now" {
                j.queued_as = Some(std::mem::replace(&mut j.queue_kind, "now".into()));
            }
            j.picks = player_picks();
            j.to_json()
        });
        if let Some(j) = coming {
            let old = take_streams(&mut g, rid);
            drop(g);
            self.events.emit("download.progress", j);
            self.stop_jobs(old);
            return json!({ "ok": true, "jobId": rid });
        }
        drop(g);
        let res = match self.inner.lock().unwrap().by_key.get(rid).cloned() {
            Some(r) => r,
            None => return json!({ "ok": false, "error": "The result is gone. Search again." }),
        };
        match self.start_job(rid, &res, "play", "now") {
            Ok(job) => {
                // The page follows a stream like a download (progress, error, done).
                let (old, j) = {
                    let mut g = self.inner.lock().unwrap();
                    (take_streams(&mut g, &job), g.jobs.get(&job).map(|j| j.to_json()))
                };
                if let Some(j) = j {
                    self.events.emit("download.progress", j);
                }
                self.stop_jobs(old);
                json!({ "ok": true, "jobId": job })
            }
            Err(e) => json!({ "ok": false, "error": e }),
        }
    }

    fn stop_jobs(&self, jobs: Vec<Job>) {
        for mut j in jobs {
            stop_job(&mut j, Some(&self.slskd));
            clean_partial(&j);
        }
    }

    /// The play copy of a result, while it is still there and fresh.
    fn cached_copy(&self, rid: &str) -> Option<PathBuf> {
        fresh_copy(&self.inner.lock().unwrap(), rid)
    }

    /// Fetch a result into the cache and add it to the queue (or play it next)
    /// instead of playing it now.
    pub fn queue(&self, rid: &str, next: bool) -> Value {
        let kind = if next { "next" } else { "queue" };
        // Looked for under one lock, like `stream`.
        let mut g = self.inner.lock().unwrap();
        if let Some(path) = fresh_copy(&g, rid) {
            drop(g);
            play_or_queue(&[path], rid, kind);
            return json!({ "ok": true, "started": true });
        }
        // Already on its way: the same fetch serves the queue. One about to
        // play still does, and goes to the queue if something else is picked.
        if let Some(j) = g.jobs.get_mut(rid).filter(|j| j.mode == "play") {
            if is_stream(j) && j.picks == player_picks() {
                j.queued_as = Some(kind.into());
            } else {
                j.queue_kind = kind.into();
                j.queued_as = None;
            }
            return json!({ "ok": true, "jobId": rid });
        }
        drop(g);
        let res = match self.inner.lock().unwrap().by_key.get(rid).cloned() {
            Some(r) => r,
            None => return json!({ "ok": false, "error": "The result is gone. Search again." }),
        };
        match self.start_job(rid, &res, "play", kind) {
            Ok(job) => json!({ "ok": true, "jobId": job }),
            Err(e) => json!({ "ok": false, "error": e }),
        }
    }

    /// Download into the watched Downloads folder, like a normal download.
    pub fn download(&self, rid: &str) -> Value {
        let res = match self.inner.lock().unwrap().by_key.get(rid).cloned() {
            Some(r) => r,
            None => return json!({ "ok": false, "error": "The result is gone. Search again." }),
        };
        match self.start_job(rid, &res, "keep", "now") {
            Ok(job) => json!({ "ok": true, "jobId": job }),
            Err(e) => json!({ "ok": false, "error": e }),
        }
    }

    /// Stop a job for real: the hidden yt-dlp copy is ended and any peer
    /// transfer is withdrawn, then the page hears it is gone.
    pub fn cancel(&self, job_id: &str) {
        let job = self.inner.lock().unwrap().jobs.remove(job_id);
        let Some(mut j) = job else { return };
        stop_job(&mut j, Some(&self.slskd));
        clean_partial(&j);
        let mut out = j.to_json();
        out["state"] = json!("cancelled");
        out["active"] = json!(false);
        self.events.emit("download.progress", out);
    }

    /// Quitting ends every running download, so no yt-dlp copy is left behind.
    pub fn shutdown(&self) {
        let jobs: Vec<Job> = self.inner.lock().unwrap().jobs.drain().map(|(_, j)| j).collect();
        for mut j in jobs {
            stop_job(&mut j, Some(&self.slskd));
            clean_partial(&j);
        }
        self.run.fetch_add(1, Ordering::SeqCst);
        let search = search_child().lock().unwrap().take();
        if let Some(mut c) = search {
            net::end_tree(&mut c);
        }
    }

    fn start_job(&self, rid: &str, res: &Value, mode: &str, queue_kind: &str) -> Result<String, String> {
        let title = res["title"].as_str().unwrap_or("Online song").to_string();
        let song_key = format!(
            "{}|{}",
            net::normalize(res["artist"].as_str().unwrap_or(""), true),
            net::normalize(title.as_str(), true)
        );
        let query = [res["artist"].as_str().unwrap_or(""), title.as_str()]
            .join(" ").trim().to_string();
        let (sources, youtube_url): (Vec<Value>, Option<String>) = if let Some(u) = res["youtubeUrl"].as_str() {
            (Vec::new(), Some(u.to_string()))
        } else if res["files"].is_array() {
            (Vec::new(), None) // an album: its songs are followed in job.files
        } else {
            let mut s = res["sources"].as_array().cloned().unwrap_or_default();
            s.sort_by(|a, b| source_cost(a).partial_cmp(&source_cost(b)).unwrap_or(std::cmp::Ordering::Equal));
            (s, None)
        };
        // Refused before anything changes: no folders made for a duplicate.
        {
            let g = self.inner.lock().unwrap();
            if g.jobs.contains_key(rid) {
                return Err("This result is already being fetched".into());
            }
            // A stream of another copy does not count when this one replaces it
            // or when it came too late to play.
            let picks = player_picks();
            let replaces = |j: &Job| {
                mode == "play" && is_stream(j) && j.queued_as.is_none() && (queue_kind == "now" || j.picks != picks)
            };
            if g.jobs.values().any(|j| j.song_key == song_key && !replaces(j)) {
                return Err("That song is already being fetched".into());
            }
        }
        let target = if mode == "play" {
            Some(crate::settings::app_dir().join("cache"))
        } else {
            Some(self.downloads_target())
        };
        if let Some(t) = &target {
            let _ = std::fs::create_dir_all(t);
        }
        // Only for a YouTube pick: a YouTube stand-in for a Soulseek song is
        // fine to play, but a download still tries the real copy first.
        let ready = if mode == "keep" && youtube_url.is_some() { self.cached_copy(rid) } else { None };
        let files: Vec<AlbumFile> = res["files"]
            .as_array()
            .map(|a| a.iter().cloned().map(AlbumFile::new).collect())
            .unwrap_or_default();
        // Only a song that may fall back to YouTube needs its tags carried.
        let tags = if youtube_url.is_none() && files.is_empty() { Some(wanted_tags(res)) } else { None };
        let job = Job {
            key: rid.to_string(),
            title,
            song_key,
            label: String::new(),
            percent: 0,
            active: true,
            failed: false,
            paths: Vec::new(),
            mode: mode.to_string(),
            query,
            sources,
            next_source: 0,
            tries: Vec::new(),
            youtube_url,
            youtube_started: false,
            youtube_failed: false,
            youtube_percent: 0,
            gen: 0,
            last_progress_at: 0,
            queue_kind: queue_kind.into(),
            queued_as: None,
            picks: player_picks(),
            started_at: now_ms(),
            tags,
            files,
            requested_at: 0,
            last_move_at: 0,
            child: None,
            lines: Arc::new(Mutex::new(Vec::new())),
            youtube_reader: None,
            youtube_err_reader: None,
            youtube_path: None,
            youtube_error: None,
            folder: None,
            ready,
            target,
        };
        self.inner.lock().unwrap().jobs.insert(rid.to_string(), job);
        self.ensure_poller();
        Ok(rid.to_string())
    }

    /// Where finished downloads go: the setting, else a Downloads folder in
    /// the first library folder. The library folders live in the library
    /// database, not the settings file; reading the settings list sent every
    /// download to the app's own folder, which nothing watched, so new songs
    /// never showed (owner bug, 2026-12-10). The target is always made part
    /// of the library, or a rescan would drop the new rows again.
    fn downloads_target(&self) -> PathBuf {
        let chosen = self.settings.settings.lock().unwrap().downloads_folder.clone();
        let folders = self.lib.folders_paths();
        let target = match (chosen, folders.first()) {
            (Some(f), _) if !f.trim().is_empty() => PathBuf::from(f),
            (_, Some(first)) => Path::new(first).join("Downloads"),
            _ => crate::settings::app_dir().join("Downloads"),
        };
        let inside = folders.iter().any(|f| path_is_under(&target, Path::new(f)));
        if !inside {
            let t = target.to_string_lossy().to_string();
            let _ = std::fs::create_dir_all(&target);
            if self.lib.add_folder(&t).is_ok() {
                let _ = self.watcher.lock().unwrap().send(WatcherCmd::Add(t));
            }
        }
        target
    }

    fn ensure_poller(&self) {
        if !self.poller.swap(true, Ordering::SeqCst) {
            let inner = Arc::clone(&self.inner);
            let events = Arc::clone(&self.events);
            let slskd = net::Slskd::new();
            let poller = Arc::clone(&self.poller);
            let lib = Arc::clone(&self.lib);
            std::thread::Builder::new().name("online-jobs".into()).spawn(move || {
                job_loop(inner, events, slskd, poller, lib);
            }).ok();
        }
    }
}

fn fresh_copy(inner: &Inner, rid: &str) -> Option<PathBuf> {
    let (path, at) = inner.cached.get(rid)?;
    let path = PathBuf::from(path);
    (path.is_file() && now_ms().saturating_sub(*at) < CACHE_LIFE_MS).then_some(path)
}

/// One stream at a time: a newer pick replaces the old one, so a slow earlier
/// stream can never finish over the new song. Takes the replaced ones out for
/// `stop_jobs`. Songs fetched for the queue carry on, also one the user had
/// asked to play in the meantime.
fn take_streams(inner: &mut Inner, except: &str) -> Vec<Job> {
    let mut gone: Vec<String> = Vec::new();
    for (key, j) in inner.jobs.iter_mut().filter(|(k, j)| *k != except && is_stream(j)) {
        match j.queued_as.take() {
            Some(kind) => j.queue_kind = kind,
            None => gone.push(key.clone()),
        }
    }
    gone.iter().filter_map(|k| inner.jobs.remove(k)).collect()
}

/// A song fetched to play right away, not one meant for the queue.
fn is_stream(j: &Job) -> bool {
    j.mode == "play" && j.queue_kind == "now"
}

/// The song a failed download did fetch: only the last move went wrong. It is
/// kept as a play copy, so trying again does not fetch it a second time.
fn unmoved_copy(j: &Job) -> Option<String> {
    let fetched = j.failed && j.mode == "keep" && j.youtube_url.is_some();
    j.youtube_path.clone().filter(|p| fetched && Path::new(p).is_file())
}

/// Poll downloads on a worker until the queue empties.
fn job_loop(
    inner: Arc<Mutex<Inner>>,
    events: Arc<Events>,
    slskd: net::Slskd,
    poller: Arc<AtomicBool>,
    lib: Arc<Library>,
) {
    loop {
        std::thread::sleep(Duration::from_millis(POLL_MS));
        let mut progress: Vec<Value> = Vec::new();
        let mut kept: Vec<PathBuf> = Vec::new();
        {
            // Never hold the main lock across a peer call: cancel and new
            // downloads stay instant while a slow slskd is answered.
            let mut g = match inner.try_lock() {
                Ok(g) => g,
                Err(_) => continue,
            };
            let now = now_ms();
            let keys: Vec<String> = g.jobs.keys().cloned().collect();
            let mut done_keys: Vec<String> = Vec::new();
            for key in &keys {
                // One job that is slow to answer does not hold the rest.
                if !g.jobs.contains_key(key) {
                    continue;
                }
                let mut j = g.jobs.remove(key).unwrap();
                if j.active {
                    if let Some(ready) = j.ready.take() {
                        // Already fetched to play: copy it, the player may have it open.
                        // One that has gone is fetched again on the next tick.
                        copy_ready(&mut j, &ready);
                    } else if j.youtube_started {
                        tick_youtube(&mut j, now);
                    } else if j.sources.is_empty() && j.files.is_empty() {
                        // No peer sources at all: YouTube it is.
                        start_youtube(&mut j);
                    } else {
                        tick_slskd(&mut j, &slskd, now);
                    }
                }
                if j.active {
                    progress.push(j.to_json());
                    g.jobs.insert(key.clone(), j);
                } else {
                    // Only a play copy lives on in the job's folder.
                    if let Some(path) = unmoved_copy(&j) {
                        g.cached.insert(j.key.clone(), (path, now));
                    } else if j.mode == "keep" || j.failed {
                        remove_job_folder(&j);
                    }
                    done_keys.push(key.clone());
                    if j.mode == "keep" && !j.failed {
                        kept.extend(j.paths.iter().map(PathBuf::from));
                    }
                    if j.mode == "play" && !j.failed {
                        let cache = crate::settings::app_dir().join("cache");
                        let path = j
                            .youtube_path
                            .clone()
                            .or_else(|| j.paths.first().cloned())
                            .filter(|p| Path::new(p).is_file() && path_is_under(Path::new(p), &cache));
                        if let Some(path) = path {
                            g.cached.insert(j.key.clone(), (path, now));
                        }
                    }
                    progress.push(j.to_json());
                }
            }
            let _ = done_keys;
            // A play cache older than its life is deleted, not just forgotten.
            let cache = crate::settings::app_dir().join("cache");
            g.cached.retain(|_, (path, at)| {
                let fresh = now.saturating_sub(*at) < CACHE_LIFE_MS;
                if !fresh && Path::new(path).is_file() && path_is_under(Path::new(path), &cache) {
                    let _ = std::fs::remove_file(&*path);
                    // Its own folder goes too; one that still holds files stays.
                    if let Some(folder) = Path::new(path).parent().filter(|f| *f != youtube_cache()) {
                        let _ = std::fs::remove_dir(folder);
                    }
                }
                fresh
            });
        }
        // A kept download joins the library at once, before the page hears
        // it finished, so the song is there to like and rate straight away.
        if !kept.is_empty() {
            lib.add_files(&kept);
        }
        for p in progress {
            events.emit("download.progress", p);
        }
        let idle = {
            let g = inner.lock().unwrap();
            let idle = g.jobs.is_empty();
            if idle {
                poller.store(false, Ordering::SeqCst);
            }
            idle
        };
        if idle {
            return;
        }
    }
}

/// Delete what a stopped job left behind.
fn clean_partial(j: &Job) {
    clean_peer_partials(j);
    remove_job_folder(j);
}

fn youtube_cache() -> PathBuf {
    crate::settings::app_dir().join("cache").join("YouTube")
}

/// A new folder no other job uses. The name is short: song titles are long
/// and the whole path has a limit.
fn new_job_folder(cache: &Path) -> std::io::Result<PathBuf> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let folder = cache.join(format!("{:x}-{:x}", now_ms(), SEQ.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

/// A yt-dlp or ffmpeg copy that was just ended can hold its file a moment
/// longer, so this tries again off the calling thread.
fn remove_job_folder(j: &Job) {
    let Some(folder) = j.folder.clone() else { return };
    if std::fs::remove_dir_all(&folder).is_ok() || !folder.exists() {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(500));
            if std::fs::remove_dir_all(&folder).is_ok() || !folder.exists() {
                return;
            }
        }
    });
}

/// Clears the play cache when the app opens: half-made files from downloads
/// that never ended, and songs older than the cache keeps them. The saved
/// queue only holds library songs, so it never needs one of these.
pub fn sweep_leftovers() {
    let oldest = SystemTime::now().checked_sub(Duration::from_millis(CACHE_LIFE_MS as u64));
    sweep_folder(&youtube_cache(), true, oldest);
}

fn sweep_folder(folder: &Path, top: bool, oldest: Option<SystemTime>) {
    let Ok(rd) = std::fs::read_dir(folder) else { return };
    for e in rd.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            if top {
                sweep_folder(&e.path(), false, oldest);
                let _ = std::fs::remove_dir(e.path()); // only when empty
            }
            continue;
        }
        let name = e.file_name().to_string_lossy().to_lowercase();
        // A job folder's finished song is always .m4a; the rest is on its way there.
        let half = is_leftover(&name) || (!top && !name.ends_with(".m4a"));
        let old = || oldest.is_some_and(|t| e.metadata().and_then(|m| m.modified()).is_ok_and(|m| m < t));
        if half || old() {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn is_leftover(name: &str) -> bool {
    let name = name.to_lowercase();
    let half = name.rsplit_once('.').is_some_and(|(stem, _)| stem.ends_with(".temp"));
    half || [".part", ".ytdl", ".webp", ".jpg", ".png"].iter().any(|x| name.ends_with(x))
}

/// Delete the half-fetched peer files of a job from the slskd incomplete folder.
fn clean_peer_partials(j: &Job) {
    let (downloads, incomplete) = net::Slskd::read_folders();
    let incomplete = Path::new(&incomplete);
    // Finished songs live there too when both folders are one: leave it alone.
    if path_is_under(Path::new(&downloads), incomplete) {
        return;
    }
    for attempt in &j.tries {
        remove_partial(incomplete, &attempt.source);
    }
    for f in j.files.iter().filter(|f| f.state == FileState::GivenUp && f.path.is_none() && f.tries > 0) {
        remove_partial(incomplete, &f.source);
    }
}

/// Only a file shorter than the peer's own copy counts as half-fetched.
fn remove_partial(incomplete: &Path, source: &Value) {
    let Some((folder, name)) = local_parts(source) else { return };
    let Some(full) = source["size"].as_u64() else { return };
    let path = incomplete.join(folder).join(name);
    if std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() < full) {
        let _ = std::fs::remove_file(&path);
    }
}

/// End a job's yt-dlp copy and withdraw its peer transfer when there is one.
fn stop_job(j: &mut Job, slskd: Option<&net::Slskd>) {
    j.active = false;
    // No album song is asked for again.
    for f in j.files.iter_mut().filter(|f| f.state == FileState::Waiting) {
        f.state = FileState::GivenUp;
        f.problem = "Stopped.".into();
    }
    if let Some(c) = j.child.take() {
        net::end_tree(&mut c.lock().unwrap());
    }
    if let Some(slskd) = slskd {
        for attempt in &j.tries {
            // Stopped before the first check: its transfer still has to be found.
            let id = attempt.id.clone().or_else(|| {
                let all = slskd.api("GET", "/transfers/downloads", None).ok()?;
                let user = attempt.source["username"].as_str().unwrap_or("");
                let filename = attempt.source["filename"].as_str().unwrap_or("");
                matching_transfer(&all, user, filename, &attempt.skip).and_then(transfer_id)
            });
            if let Some(id) = id {
                let user = url_component(attempt.source["username"].as_str().unwrap_or(""));
                let id = url_component(&id);
                let _ = slskd.api("DELETE", &format!("/transfers/downloads/{user}/{id}?remove=true"), None);
            }
        }
    }
}

/// The one YouTube search running now. A new search or quitting ends it.
fn search_child() -> &'static Mutex<Option<std::process::Child>> {
    static C: OnceLock<Mutex<Option<std::process::Child>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

fn youtube_args(folder: &Path, target: String) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--no-playlist".into(),
        "--no-simulate".into(),
        "--no-warnings".into(),
        "--no-mtime".into(),
        "--encoding".into(),
        "utf-8".into(),
        "--newline".into(),
        "--progress".into(),
        "--progress-template".into(),
        "download:enh %(progress._percent_str)s".into(),
        "--print".into(),
        "after_move:enhpath %(filepath)s".into(),
        // m4a, because phones cannot play opus from the cache.
        "-f".into(),
        "bestaudio[ext=m4a]/bestaudio".into(),
        "-x".into(),
        "--audio-format".into(),
        "m4a".into(),
        "--embed-metadata".into(),
        "-P".into(),
        folder.to_string_lossy().to_string(),
        "-o".into(),
        "%(title)s.%(ext)s".into(),
        target,
    ];
    if let Some(loc) = net::ffmpeg_location() {
        args.splice(args.len() - 1..args.len() - 1, ["--ffmpeg-location".into(), loc]);
    }
    args
}

/// Start the hidden yt-dlp child for a job's YouTube fallback.
fn start_youtube(j: &mut Job) {
    j.youtube_started = true;
    j.last_progress_at = now_ms();
    j.label = if j.youtube_url.is_some() || j.sources.is_empty() {
        "Getting it from YouTube".to_string()
    } else {
        "Also trying YouTube".to_string()
    };
    let folder = match new_job_folder(&youtube_cache()) {
        Ok(f) => f,
        Err(e) => {
            log_problem(&format!("no folder for the download: {e}"));
            j.active = false;
            j.failed = true;
            j.label = "The download folder could not be made".into();
            return;
        }
    };
    j.folder = Some(folder.clone());
    let target = j.youtube_url.clone().unwrap_or_else(|| format!("ytsearch1:{}", j.query));
    let args = youtube_args(&folder, target);
    match net::spawn_hidden(&net::yt_dlp_path(), &args) {
        Ok(mut child) => {
            let lines = Arc::clone(&j.lines);
            if let Some(out) = child.stdout.take() {
                j.youtube_reader = std::thread::Builder::new().name("online-yt-read".into()).spawn(move || {
                    let mut r = BufReader::new(out);
                    let mut l = String::new();
                    while r.read_line(&mut l).unwrap_or(0) > 0 {
                        lines.lock().unwrap().push(l.trim().to_string());
                        l.clear();
                    }
                }).ok();
            }
            if let Some(err) = child.stderr.take() {
                let lines = Arc::clone(&j.lines);
                j.youtube_err_reader = std::thread::Builder::new().name("online-yt-err".into()).spawn(move || {
                    let mut r = BufReader::new(err);
                    let mut l = String::new();
                    while r.read_line(&mut l).unwrap_or(0) > 0 {
                        // Keep the real failure reason for the toast.
                        if l.starts_with("ERROR") {
                            lines.lock().unwrap().push(format!("enherr {}", l.trim()));
                        }
                        l.clear();
                    }
                }).ok();
            }
            j.child = Some(Arc::new(Mutex::new(child)));
            j.requested_at = now_ms();
        }
        Err(e) => {
            log_problem(&format!("yt-dlp did not start: {e}"));
            j.active = false;
            j.failed = true;
            j.label = "yt-dlp is missing, so nothing could be fetched".into();
        }
    }
}

/// The real reason a download went wrong, in `download.log` in the app folder.
/// The app has no console, so an error printed there is lost.
fn log_problem(text: &str) {
    if cfg!(test) {
        eprintln!("online: {text}");
        return;
    }
    let path = crate::settings::app_dir().join("download.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = std::fs::rename(&path, path.with_extension("log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = std::io::Write::write_all(&mut f, format!("{} {text}\n", now_ms() / 1000).as_bytes());
    }
}

/// yt-dlp's error in plain words. The raw line names files and codes, so it
/// only goes to the log.
fn youtube_problem(raw: &str) -> &'static str {
    let e = raw.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
    // Windows numbers its network errors like its file errors.
    let network = has(&["getaddrinfo", "timed out", "winerror 100", "winerror 110", "winerror 1231]"]);
    if has(&["no space left", "winerror 112", "not enough space"]) {
        "The disk is full, so the song could not be saved"
    } else if !network && has(&["winerror", "access is denied", "permission denied", "unable to rename"]) {
        "Windows would not let the song be saved. Try again in a moment."
    } else if has(&["ffmpeg not found", "ffprobe not found", "ffprobe and ffmpeg not found"]) {
        "ffmpeg is missing, so the song could not be saved"
    } else if has(&["not a bot", "http error 429", "http error 403"]) {
        "YouTube is refusing downloads right now. Try again later."
    } else if has(&["confirm your age", "age-restricted"]) {
        "YouTube wants a signed-in adult for this video. Pick another result."
    } else if has(&["private video", "video unavailable", "not available", "been removed", "members-only"]) {
        "This video is not available. Pick another result."
    } else if network || has(&["connection", "unable to download"]) {
        "YouTube could not be reached. Check the internet connection."
    } else {
        "YouTube could not give this song. Try again or pick another result."
    }
}

/// Read the YouTube child's progress lines; finish the job when it lands.
fn tick_youtube(j: &mut Job, now: u128) {
    let Some(child) = &j.child else { return };
    let st = child.lock().unwrap().try_wait().ok().flatten();
    let done = st.is_some();
    let ok = st.as_ref().map(|s| s.success()).unwrap_or(false);
    if done {
        if let Some(reader) = j.youtube_reader.take() {
            let _ = reader.join();
        }
        if let Some(reader) = j.youtube_err_reader.take() {
            let _ = reader.join();
        }
    }
    let lines: Vec<String> = std::mem::take(&mut *j.lines.lock().unwrap());
    for l in lines {
        if let Some(pct) = l.strip_prefix("enh ") {
            let n: String = pct.trim().trim_end_matches('%').trim().to_string();
            if let Ok(p) = n.parse::<f64>() {
                j.youtube_percent = p.round().clamp(0.0, 99.0) as i64;
                j.percent = j.youtube_percent;
                j.last_progress_at = now;
            }
        } else if let Some(path) = l.strip_prefix("enhpath ") {
            j.youtube_path = Some(path.trim().to_string());
            j.last_progress_at = now;
        } else if let Some(e) = l.strip_prefix("enherr ") {
            j.youtube_error = Some(e.trim().to_string());
        }
    }
    // No byte or percent for a long while, at any percent: a hung transfer or
    // a stuck conversion must not run forever.
    let stalled = now.saturating_sub(j.last_progress_at.max(j.requested_at)) > YT_STALL_MS;
    if done || stalled {
        j.active = false;
        if let Some(c) = &j.child {
            net::end_tree(&mut c.lock().unwrap());
        }
        if stalled {
            j.failed = true;
            j.label = "YouTube did not answer".into();
            return;
        }
        let Some(path) = j.youtube_path.clone().filter(|p| Path::new(p).exists()) else {
            j.failed = true;
            j.label = match &j.youtube_error {
                Some(e) => {
                    log_problem(&format!("yt-dlp: {e}"));
                    youtube_problem(e).into()
                }
                None if ok => "Nothing came back from YouTube".into(),
                None => "YouTube download failed".into(),
            };
            return;
        };
        let path = PathBuf::from(path);
        // A copy standing in for a Soulseek song takes that song's tags.
        if let Some(tags) = &j.tags {
            if let Err(e) = write_tags(&path, tags) {
                log_problem(&format!("could not write the tags into {}: {e}", path.display()));
            }
        }
        finish(j, path);
    }
}

/// The slskd side: enqueue the next source or album song, watch the
/// transfer, finish or move on when it stalls.
fn tick_slskd(j: &mut Job, slskd: &net::Slskd, now: u128) {
    let album = !j.files.is_empty();
    if j.tries.is_empty() {
        let (source, file, skip) = if album {
            match next_file(&j.files, now) {
                NextFile::Ask(i) => (j.files[i].source.clone(), Some(i), j.files[i].old_ids.clone()),
                NextFile::Pause => {
                    j.label = "Trying the missing songs again soon".into();
                    return;
                }
                NextFile::Done => {
                    finish_album(j);
                    return;
                }
            }
        } else {
            let Some(source) = j.sources.get(j.next_source).cloned() else {
                start_youtube(j);
                return;
            };
            j.next_source += 1;
            (source, None, Vec::new())
        };
        let user = source["username"].as_str().unwrap_or("");
        let body = json!({
            "username": user,
            "files": [{ "filename": source["filename"], "size": source["size"].as_u64().unwrap_or(0) }],
        });
        match slskd.api("POST", "/transfers/downloads/batches", Some(&body)) {
            Ok(_) => {
                j.label = format!("Asking {user}");
                j.tries.push(Attempt {
                    source, file, skip, id: None, last_bytes: 0, last_move_at: now, big_bytes: 0, big_at: now, requested_at: now, percent: 0,
                });
            }
            Err(e) => {
                j.label = error_text(&e);
                if let Some(i) = file {
                    j.files[i].fail(&j.label, None, now);
                }
            }
        }
        return;
    }

    let attempt = &mut j.tries[0];
    let user = attempt.source["username"].as_str().unwrap_or("");
    let filename = attempt.source["filename"].as_str().unwrap_or("");
    let transfers = slskd.api("GET", "/transfers/downloads", None).ok();
    let transfer = transfers.as_ref().and_then(|all| matching_transfer(all, user, filename, &attempt.skip));
    let state = transfer.and_then(|t| t["state"].as_str()).unwrap_or("");
    if let Some(t) = transfer {
        attempt.id = transfer_id(t);
        let bytes = t["bytesTransferred"].as_u64().unwrap_or(0);
        if bytes > attempt.last_bytes {
            attempt.last_bytes = bytes;
            attempt.last_move_at = now;
        }
        if bytes >= attempt.big_bytes + SL_TRANSFER_MIN_STEP {
            attempt.big_bytes = bytes;
            attempt.big_at = now;
        }
        attempt.percent = t["percentComplete"].as_f64().unwrap_or(0.0).round().clamp(0.0, 99.0) as i64;
        j.percent = if album {
            // Never backwards when a song starts over.
            j.percent.max(album_percent(&j.files, attempt.percent))
        } else {
            attempt.percent
        };
        j.label = if state.contains("InProgress") { "Downloading".into() } else { format!("Waiting for {user}") };
        if state.contains("Succeeded") {
            if let Some(path) = find_downloaded(&attempt.source) {
                let file = attempt.file;
                j.tries.clear();
                if let Some(i) = file {
                    j.paths.push(path.to_string_lossy().into_owned());
                    j.files[i].path = Some(path);
                    j.files[i].state = FileState::Arrived;
                } else {
                    j.active = false;
                    finish(j, path);
                }
                return;
            }
        }
    }

    let timed_out = if state.contains("Queued") {
        now.saturating_sub(attempt.requested_at) > REMOTE_QUEUE_MS
    } else {
        now.saturating_sub(attempt.big_at) > STALL_MS
    };
    let completed = state.contains("Completed");
    if timed_out || (completed && !state.contains("Succeeded")) {
        if !completed {
            if let Some(id) = &attempt.id {
                let user = url_component(user);
                let id = url_component(id);
                let _ = slskd.api("DELETE", &format!("/transfers/downloads/{user}/{id}?remove=true"), None);
            }
        }
        let file = attempt.file;
        let old_id = attempt.id.clone();
        j.tries.clear();
        if let Some(i) = file {
            j.files[i].fail(problem_text(state), old_id, now);
        }
    }
}

/// Every album song has arrived or run out of tries: hand over the good
/// ones, in album order, and say which are missing.
fn finish_album(j: &mut Job) {
    j.active = false;
    let paths: Vec<PathBuf> = j.files.iter().filter_map(|f| f.path.clone()).collect();
    j.paths = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    if !paths.is_empty() {
        let stuck = hand_over(j, &paths);
        for f in j.files.iter_mut() {
            if f.path.as_ref().is_some_and(|p| stuck.contains(p)) {
                f.state = FileState::GivenUp;
                f.problem = MOVE_PROBLEM.into();
            }
        }
    }
    match album_end(&j.files, &j.mode) {
        AlbumEnd::AllGood => {}
        AlbumEnd::SomeMissing(text) => j.label = text,
        AlbumEnd::Nothing(text) => {
            j.failed = true;
            j.label = text;
        }
    }
    clean_peer_partials(j);
}

fn transfer_id(t: &Value) -> Option<String> {
    t["id"].as_str().map(str::to_owned).or_else(|| t["id"].as_u64().map(|id| id.to_string()))
}

/// The newest slskd transfer of this file, leaving out the ids in `skip`.
fn matching_transfer<'a>(all: &'a Value, user: &str, filename: &str, skip: &[String]) -> Option<&'a Value> {
    all.as_array()?.iter().flat_map(|peer| {
        peer["directories"].as_array().into_iter().flatten().flat_map(move |dir| {
            dir["files"].as_array().into_iter().flatten().filter(move |file| {
                file["username"].as_str().or_else(|| peer["username"].as_str()) == Some(user)
                    && file["filename"].as_str() == Some(filename)
                    && !transfer_id(file).is_some_and(|id| skip.contains(&id))
            })
        })
    }).last()
}

fn url_component(text: &str) -> String {
    text.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
        _ => format!("%{b:02X}"),
    }).collect()
}

/// The folder and file name slskd gives a peer file on this disk. None when
/// either could point outside its folder.
fn local_parts(source: &Value) -> Option<(&str, &str)> {
    let mut parts = source["filename"].as_str()?.rsplit('\\');
    let name = parts.next()?;
    let folder = parts.next().unwrap_or("");
    let normal = |part: &str| {
        matches!(Path::new(part).components().next(), Some(std::path::Component::Normal(_)))
            && !part.contains(['/', ':'])
    };
    if !normal(name) || (!folder.is_empty() && !normal(folder)) {
        return None;
    }
    Some((folder, name))
}

/// A completed slskd transfer lands in its downloads folder; find it.
fn find_downloaded(source: &Value) -> Option<PathBuf> {
    let (downloads, _) = net::Slskd::read_folders();
    let (folder, name) = local_parts(source)?;
    let base = Path::new(&downloads);
    // No size in the source: a file with the right name is still it.
    let expected_size = source["size"].as_u64();
    for dir in [base.join(folder), base.to_path_buf()] {
        let path = dir.join(name);
        if std::fs::metadata(&path).is_ok_and(|m| m.is_file() && expected_size.map_or(true, |s| m.len() == s)) {
            return Some(path);
        }
    }
    // slskd laid it out somewhere else: any file with the right name and size.
    fn walk(dir: &Path, name: &str, size: Option<u64>, depth: usize) -> Option<PathBuf> {
        if depth > 6 {
            return None;
        }
        for e in std::fs::read_dir(dir).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(hit) = walk(&p, name, size, depth + 1) {
                    return Some(hit);
                }
            } else if p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name))
                && std::fs::metadata(&p).is_ok_and(|m| m.is_file() && size.map_or(true, |s| m.len() == s))
            {
                return Some(p);
            }
        }
        None
    }
    walk(base, name, expected_size, 0)
}

/// A single song is on disk: play it or move it into place.
fn finish(j: &mut Job, path: PathBuf) {
    if !hand_over(j, &[path]).is_empty() {
        j.failed = true;
        j.label = MOVE_PROBLEM.into();
    }
}

/// Play the files or move them into the target folder. Returns the ones that
/// could not be moved; one stuck file never holds back the rest.
fn hand_over(j: &mut Job, paths: &[PathBuf]) -> Vec<PathBuf> {
    j.percent = 100;
    if j.mode == "play" {
        if let Some(kind) = use_for(j, player_picks()) {
            play_or_queue(paths, &j.key, kind);
        }
        return Vec::new();
    }
    let Some(target) = j.target.clone() else { return paths.to_vec() };
    let _ = std::fs::create_dir_all(&target);
    let mut moved: Vec<String> = Vec::new();
    let mut stuck: Vec<PathBuf> = Vec::new();
    for src in paths {
        match move_into(src, &target) {
            Some(dest) => moved.push(dest.to_string_lossy().into_owned()),
            None => stuck.push(src.clone()),
        }
    }
    j.paths = moved;
    stuck
}

/// Move one file into a folder and say where it landed. None when it could not be.
fn move_into(src: &Path, target: &Path) -> Option<PathBuf> {
    let name = src.file_name()?;
    if src == target.join(name) {
        return Some(src.to_path_buf());
    }
    let dest = free_name(name, target)?;
    if std::fs::rename(src, &dest).is_err() {
        copy_whole(src, &dest)?;
        let _ = std::fs::remove_file(src);
    }
    Some(dest)
}

/// Save a play copy as a download. The play copy itself stays where it is.
fn copy_ready(j: &mut Job, src: &Path) {
    let Some(target) = j.target.clone() else { return };
    let _ = std::fs::create_dir_all(&target);
    let dest = src.file_name().and_then(|name| free_name(name, &target)).and_then(|d| copy_whole(src, &d).map(|_| d));
    if let Some(dest) = dest {
        j.percent = 100;
        j.active = false;
        j.paths = vec![dest.to_string_lossy().into_owned()];
    } else if std::fs::File::open(src).is_ok() {
        // The song is fine, the Downloads folder is not: fetching it again
        // would end the same way.
        j.active = false;
        j.failed = true;
        j.label = MOVE_PROBLEM.into();
    }
}

/// Copy a file; a copy that breaks off leaves nothing behind.
fn copy_whole(src: &Path, dest: &Path) -> Option<()> {
    if let Err(e) = std::fs::copy(src, dest) {
        log_problem(&format!("could not copy to {}: {e}", dest.display()));
        let _ = std::fs::remove_file(dest);
        return None;
    }
    Some(())
}

/// Where a file can go in a folder without replacing one.
fn free_name(name: &std::ffi::OsStr, target: &Path) -> Option<PathBuf> {
    let mut dest = target.join(name);
    // Never overwrite an existing library file: song (2).m4a instead.
    if dest.exists() {
        let stem = Path::new(name).file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
        let ext = Path::new(name).extension().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
        dest = (2..100)
            .map(|n| target.join(if ext.is_empty() { format!("{stem} ({n})") } else { format!("{stem} ({n}).{ext}") }))
            .find(|cand| !cand.exists())?;
    }
    Some(dest)
}

// ---- tags for a YouTube copy ----

/// What is known about a song. Blank or None means unknown.
#[derive(Clone, Debug, Default, PartialEq)]
struct SongTags {
    title: String,
    artist: String,
    album: String,
    album_artist: String,
    track: Option<u32>,
    year: Option<u32>,
}

/// The tags a Soulseek song result stands for. Track number, year and album
/// artist come from the peer file names, and only from copies of the same album.
fn wanted_tags(res: &Value) -> SongTags {
    let text = |key: &str| res[key].as_str().unwrap_or("").trim().to_string();
    let mut tags = SongTags {
        title: text("title"),
        artist: text("artist"),
        album: text("album"),
        ..Default::default()
    };
    let album = net::normalize(&tags.album, true);
    if album.is_empty() {
        return tags;
    }
    for source in res["sources"].as_array().into_iter().flatten() {
        let filename = source["filename"].as_str().unwrap_or("");
        let folder: Vec<&str> = filename
            .rsplit_once('\\')
            .map(|(f, _)| f.split('\\').filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();
        let (folder_artist, folder_album) = net::parse_folder(&folder);
        if net::normalize(&folder_album, true) != album {
            continue;
        }
        let (track, year) = net::parse_track_year(filename);
        tags.track = tags.track.or(track);
        tags.year = tags.year.or(year);
        // A folder name is a guess: trusted when it is the artist or a compilation.
        let guess = net::normalize(&folder_artist, true);
        let trusted = !guess.is_empty()
            && (guess == net::normalize(&tags.artist, true) || guess == "various artists");
        if tags.album_artist.is_empty() && trusted {
            tags.album_artist = folder_artist.trim().to_string();
        }
    }
    tags
}

/// Only what has to be written: known, and different from what the file has.
/// A blank never replaces a good tag.
fn tag_changes(wanted: &SongTags, have: &SongTags) -> SongTags {
    let text = |want: &str, have: &str| {
        let want = want.trim();
        if want == have.trim() { String::new() } else { want.to_string() }
    };
    let number = |want: Option<u32>, have: Option<u32>| want.filter(|n| *n > 0 && Some(*n) != have);
    SongTags {
        title: text(&wanted.title, &have.title),
        artist: text(&wanted.artist, &have.artist),
        album: text(&wanted.album, &have.album),
        album_artist: text(&wanted.album_artist, &have.album_artist),
        track: number(wanted.track, have.track),
        year: number(wanted.year, have.year),
    }
}

/// Write the wanted tags into a finished file, leaving its other tags alone.
fn write_tags(path: &Path, wanted: &SongTags) -> Result<(), String> {
    use lofty::prelude::*;
    let mut tagged = lofty::read_from_path(path).map_err(|e| e.to_string())?;
    let kind = tagged.primary_tag_type();
    if tagged.primary_tag().is_none() {
        tagged.insert_tag(lofty::tag::Tag::new(kind));
    }
    let Some(tag) = tagged.primary_tag_mut() else {
        return Err("this kind of file holds no tags".into());
    };
    let have = SongTags {
        title: tag.title().map(|s| s.to_string()).unwrap_or_default(),
        artist: tag.artist().map(|s| s.to_string()).unwrap_or_default(),
        album: tag.album().map(|s| s.to_string()).unwrap_or_default(),
        album_artist: tag.get_string(&ItemKey::AlbumArtist).unwrap_or("").to_string(),
        track: tag.track(),
        year: tag.year(),
    };
    let change = tag_changes(wanted, &have);
    if change == SongTags::default() {
        return Ok(());
    }
    if !change.title.is_empty() {
        tag.set_title(change.title);
    }
    if !change.artist.is_empty() {
        tag.set_artist(change.artist);
    }
    if !change.album.is_empty() {
        tag.set_album(change.album);
    }
    if !change.album_artist.is_empty() {
        tag.insert_text(ItemKey::AlbumArtist, change.album_artist);
    }
    if let Some(n) = change.track {
        tag.set_track(n);
    }
    if let Some(y) = change.year {
        // Whole date replaced: the upload's month and day are not the song's.
        tag.insert_text(ItemKey::RecordingDate, y.to_string());
    }
    tag.save_to_path(path, lofty::config::WriteOptions::default()).map_err(|e| e.to_string())
}

/// True when `path` is `root` or sits somewhere inside it (case-insensitive).
fn path_is_under(path: &Path, root: &Path) -> bool {
    let norm = |p: &Path| {
        let mut s = p.to_string_lossy().replace('/', "\\").to_lowercase();
        while s.ends_with('\\') {
            s.pop();
        }
        s
    };
    let (p, r) = (norm(path), norm(root));
    !r.is_empty() && (p == r || p.starts_with(&(r + "\\")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_topic_channel_keeps_the_artists_last_letters() {
        let line = r#"{"id":"abcdefghijk","title":"Song","channel":"Artist - Topic","duration":200}"#;
        let song = youtube_song(line).unwrap();
        assert_eq!(song["artist"], "Artist");
        let plain = r#"{"id":"abcdefghijk","title":"Song","uploader":"boburnham","duration":200}"#;
        assert_eq!(youtube_song(plain).unwrap()["artist"], "boburnham");
    }

    fn source(n: usize) -> Value {
        json!({ "username": "peer", "filename": format!("Music\\Artist - Album\\{n:02} - Song {n}.flac"), "size": 1000 })
    }

    fn album(count: usize) -> Vec<AlbumFile> {
        (1..=count).map(|n| AlbumFile::new(source(n))).collect()
    }

    fn arrive(f: &mut AlbumFile) {
        f.state = FileState::Arrived;
        f.path = Some(PathBuf::from("song.flac"));
    }

    fn give_up(f: &mut AlbumFile, why: &str) {
        while f.state == FileState::Waiting {
            f.fail(why, None, 0);
        }
    }

    fn album_job(files: Vec<AlbumFile>) -> Job {
        Job {
            key: "album|peer|x".into(),
            title: String::new(),
            song_key: String::new(),
            label: "Downloading".into(),
            percent: 0,
            active: true,
            failed: false,
            paths: Vec::new(),
            mode: "keep".into(),
            query: String::new(),
            sources: Vec::new(),
            next_source: 0,
            tries: Vec::new(),
            youtube_url: None,
            youtube_started: false,
            youtube_failed: false,
            youtube_percent: 0,
            gen: 0,
            last_progress_at: 0,
            queue_kind: "now".into(),
            queued_as: None,
            picks: 0,
            started_at: 0,
            tags: None,
            files,
            requested_at: 0,
            last_move_at: 0,
            child: None,
            lines: Arc::new(Mutex::new(Vec::new())),
            youtube_reader: None,
            youtube_err_reader: None,
            youtube_path: None,
            youtube_error: None,
            folder: None,
            ready: None,
            target: None,
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("smp-online-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_whole_album_ends_all_good() {
        let mut files = album(3);
        files.iter_mut().for_each(arrive);
        assert_eq!(next_file(&files, 0), NextFile::Done);
        assert_eq!(album_end(&files, "keep"), AlbumEnd::AllGood);
        assert!(missing_names(&files).is_empty());
    }

    #[test]
    fn one_missing_song_is_named_and_the_rest_are_kept() {
        let mut files = album(3);
        arrive(&mut files[0]);
        arrive(&mut files[2]);
        give_up(&mut files[1], "The download broke off.");
        assert_eq!(next_file(&files, 0), NextFile::Done);
        assert_eq!(album_end(&files, "keep"), AlbumEnd::SomeMissing("2 of 3 songs saved. Missing: Song 2".into()));
        assert_eq!(album_end(&files, "play"), AlbumEnd::SomeMissing("2 of 3 songs ready. Missing: Song 2".into()));
    }

    #[test]
    fn a_long_missing_list_is_counted() {
        let mut files = album(8);
        arrive(&mut files[0]);
        files[1..].iter_mut().for_each(|f| give_up(f, "x"));
        let want = "1 of 8 songs saved. Missing: Song 2, Song 3, Song 4, Song 5, Song 6 and 2 more";
        assert_eq!(album_end(&files, "keep"), AlbumEnd::SomeMissing(want.into()));
        assert_eq!(missing_names(&files).len(), 7);
    }

    #[test]
    fn no_songs_at_all_fails_with_the_reason() {
        let mut files = album(2);
        files.iter_mut().for_each(|f| give_up(f, problem_text("Completed, Rejected")));
        let want = "None of the 2 songs arrived. The sender refused the download.";
        assert_eq!(album_end(&files, "keep"), AlbumEnd::Nothing(want.into()));
        let mut j = album_job(files);
        finish_album(&mut j);
        let v = j.to_json();
        assert_eq!(v["state"], json!("error"));
        assert_eq!(v["label"], json!(want));
        assert_eq!(v["saved"], json!(0));
    }

    #[test]
    fn a_failed_song_waits_then_stops_at_the_limit() {
        let mut files = album(1);
        for n in 1..FILE_TRIES {
            files[0].fail("x", Some(format!("id{n}")), 1_000);
            assert_eq!(next_file(&files, 1_000), NextFile::Pause);
            assert_eq!(next_file(&files, 1_000 + FILE_RETRY_MS), NextFile::Ask(0));
        }
        files[0].fail("x", None, 1_000);
        assert_eq!(files[0].tries, FILE_TRIES);
        assert_eq!(files[0].state, FileState::GivenUp);
        assert_eq!(next_file(&files, u128::MAX), NextFile::Done);
    }

    #[test]
    fn untried_songs_go_before_retries() {
        let mut files = album(3);
        files[0].fail("x", None, 0);
        assert_eq!(next_file(&files, 0), NextFile::Ask(1));
        assert_eq!(next_file(&files, FILE_RETRY_MS), NextFile::Ask(1));
    }

    #[test]
    fn a_retry_never_reads_the_old_transfer() {
        let all = json!([{ "username": "peer", "directories": [{ "files": [
            { "id": "new", "filename": "a.flac", "state": "InProgress" },
            { "id": "old", "filename": "a.flac", "state": "Completed, Errored" },
        ]}]}]);
        let hit = matching_transfer(&all, "peer", "a.flac", &["old".to_string()]);
        assert_eq!(hit.and_then(transfer_id).as_deref(), Some("new"));
        assert!(matching_transfer(&all, "peer", "a.flac", &["old".to_string(), "new".to_string()]).is_none());
    }

    #[test]
    fn cancel_mid_album_asks_for_nothing_more() {
        let mut files = album(4);
        arrive(&mut files[0]);
        files[1].fail("x", None, 0);
        let mut j = album_job(files);
        stop_job(&mut j, None);
        assert!(!j.active);
        assert_eq!(next_file(&j.files, u128::MAX), NextFile::Done);
        assert_eq!(j.files[0].state, FileState::Arrived);
        assert!(j.files[1..].iter().all(|f| f.state == FileState::GivenUp));
    }

    #[test]
    fn a_part_album_is_moved_and_done() {
        let dir = scratch("part");
        let mut files = album(3);
        for i in [0, 2] {
            let from = dir.join(format!("song{i}.flac"));
            std::fs::write(&from, b"x").unwrap();
            files[i].state = FileState::Arrived;
            files[i].path = Some(from);
        }
        give_up(&mut files[1], "x");
        let mut j = album_job(files);
        let target = dir.join("Downloads");
        j.target = Some(target.clone());
        finish_album(&mut j);
        let v = j.to_json();
        assert_eq!(v["state"], json!("done"));
        assert_eq!(v["saved"], json!(2));
        assert_eq!(v["total"], json!(3));
        assert_eq!(v["missing"], json!(["Song 2"]));
        assert_eq!(j.paths.len(), 2);
        assert!(target.join("song0.flac").is_file() && target.join("song2.flac").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_will_not_move_counts_as_missing() {
        let dir = scratch("stuck");
        let good = dir.join("good.flac");
        std::fs::write(&good, b"x").unwrap();
        let mut files = album(2);
        for (f, p) in files.iter_mut().zip([dir.join("gone.flac"), good]) {
            f.state = FileState::Arrived;
            f.path = Some(p);
        }
        let mut j = album_job(files);
        j.target = Some(dir.join("Downloads"));
        finish_album(&mut j);
        assert!(!j.failed);
        assert_eq!(j.label, "1 of 2 songs saved. Missing: Song 1");
        assert_eq!(j.paths.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_shorter_file_is_removed_as_partial() {
        let dir = scratch("partial");
        let folder = dir.join("Artist - Album");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("01 - Song 1.flac");
        std::fs::write(&file, vec![0u8; 1000]).unwrap();
        remove_partial(&dir, &source(1));
        assert!(file.exists());
        std::fs::write(&file, vec![0u8; 10]).unwrap();
        remove_partial(&dir, &source(1));
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn album_progress_counts_settled_songs() {
        let mut files = album(4);
        arrive(&mut files[0]);
        give_up(&mut files[1], "x");
        assert_eq!(album_percent(&files, 50), 62);
        files.iter_mut().for_each(arrive);
        assert_eq!(album_percent(&files, 0), 99);
    }

    #[test]
    fn blanks_never_replace_good_tags() {
        let have = SongTags {
            title: "Song (Official Video)".into(),
            artist: "Artist".into(),
            album: "Good Album".into(),
            album_artist: "Good Artist".into(),
            track: Some(4),
            year: Some(1999),
        };
        let wanted = SongTags { title: "Song".into(), artist: " Artist ".into(), album: "  ".into(), track: Some(0), ..Default::default() };
        assert_eq!(tag_changes(&wanted, &have), SongTags { title: "Song".into(), ..Default::default() });
        assert_eq!(tag_changes(&have, &have), SongTags::default());
        assert_eq!(tag_changes(&have, &SongTags::default()), have);
    }

    #[test]
    fn tags_come_from_copies_of_the_same_album() {
        let res = json!({
            "title": "Song", "artist": "Artist", "album": "Album",
            "sources": [
                { "filename": "Music\\Big Hits (2010)\\17 - Artist - Song.mp3" },
                { "filename": "Music\\Artist - Album (1994)\\03 - Song.flac" },
            ],
        });
        let tags = wanted_tags(&res);
        assert_eq!((tags.title.as_str(), tags.artist.as_str(), tags.album.as_str()), ("Song", "Artist", "Album"));
        assert_eq!(tags.album_artist, "Artist");
        assert_eq!((tags.track, tags.year), (Some(3), Some(1994)));
        let bare = wanted_tags(&json!({ "title": "Song", "artist": "Artist", "album": "", "sources": res["sources"] }));
        assert_eq!((bare.track, bare.year), (None, None));
    }

    fn youtube_job(folder: &Path, target: &Path) -> Job {
        let mut j = album_job(Vec::new());
        j.folder = Some(folder.to_path_buf());
        j.target = Some(target.to_path_buf());
        j
    }

    #[test]
    fn a_song_that_is_playing_can_be_downloaded() {
        let dir = scratch("ready");
        let (cache, target) = (dir.join("cache"), dir.join("Downloads"));
        std::fs::create_dir_all(&cache).unwrap();
        let song = cache.join("Song.m4a");
        std::fs::write(&song, b"music").unwrap();
        let playing = std::fs::File::open(&song).unwrap();
        let mut j = youtube_job(&cache, &target);
        copy_ready(&mut j, &song);
        assert!(!j.active && !j.failed);
        assert_eq!(std::fs::read(target.join("Song.m4a")).unwrap(), b"music");
        assert!(song.is_file(), "the playing copy stays");
        // A second one never replaces the first.
        let mut j = youtube_job(&cache, &target);
        copy_ready(&mut j, &song);
        assert!(j.paths[0].ends_with("Song (2).m4a"));
        drop(playing);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_play_copy_that_went_missing_is_fetched_again() {
        let dir = scratch("gone");
        let mut j = youtube_job(&dir, &dir.join("Downloads"));
        copy_ready(&mut j, &dir.join("Gone.m4a"));
        assert!(j.active && !j.failed && j.paths.is_empty());
        assert_eq!(std::fs::read_dir(dir.join("Downloads")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_job_gets_its_own_folder_and_takes_it_along() {
        let dir = scratch("folders");
        let (a, b) = (new_job_folder(&dir).unwrap(), new_job_folder(&dir).unwrap());
        assert_ne!(a, b);
        std::fs::write(a.join("Song.temp.m4a"), b"x").unwrap();
        remove_job_folder(&youtube_job(&a, &dir));
        assert!(!a.exists() && b.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_sweep_takes_leftovers_and_keeps_songs() {
        let dir = scratch("sweep");
        let (empty, full) = (dir.join("1-0"), dir.join("1-1"));
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(&full).unwrap();
        for f in ["Song.m4a", "Song.temp.m4a", "Song.webm.part", "My temp.m4a"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        std::fs::write(empty.join("A.temp.m4a"), b"x").unwrap();
        std::fs::write(full.join("B.m4a"), b"x").unwrap();
        std::fs::write(full.join("B.webm"), b"x").unwrap();
        sweep_folder(&dir, true, None);
        assert!(dir.join("Song.m4a").is_file() && dir.join("My temp.m4a").is_file() && full.join("B.m4a").is_file());
        assert!(!dir.join("Song.temp.m4a").exists() && !dir.join("Song.webm.part").exists() && !empty.exists());
        assert!(!full.join("B.webm").exists(), "not yet a finished song");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_sweep_takes_songs_older_than_the_cache_keeps() {
        let dir = scratch("sweep-old");
        let now = SystemTime::now();
        let day = Duration::from_secs(24 * 60 * 60);
        for (folder, age) in [("old", day * 15), ("new", day * 13)] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
            let f = std::fs::File::create(dir.join(folder).join("Song.m4a")).unwrap();
            f.set_modified(now - age).unwrap();
        }
        sweep_folder(&dir, true, Some(now - day * 14));
        assert!(!dir.join("old").exists(), "its folder goes too");
        assert!(dir.join("new").join("Song.m4a").is_file());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn playing_a_song_leaves_the_ones_for_the_queue_alone() {
        let mut j = album_job(Vec::new());
        assert!(!is_stream(&j), "a download is not a stream");
        j.mode = "play".into();
        assert!(is_stream(&j));
        for kind in ["queue", "next"] {
            j.queue_kind = kind.into();
            assert!(!is_stream(&j));
        }
    }

    #[test]
    fn a_song_that_could_not_be_moved_is_kept_for_the_next_try() {
        let dir = scratch("unmoved");
        let song = dir.join("Song.m4a");
        std::fs::write(&song, b"music").unwrap();
        // A file where the Downloads folder should be: nothing can go in it.
        let blocked = dir.join("Downloads");
        std::fs::write(&blocked, b"x").unwrap();
        let mut j = youtube_job(&dir, &blocked);
        j.youtube_url = Some("https://example.invalid/x".into());
        j.youtube_path = Some(song.to_string_lossy().into_owned());
        finish(&mut j, song.clone());
        assert!(j.failed && j.label == MOVE_PROBLEM);
        assert_eq!(unmoved_copy(&j), j.youtube_path);
        // The next try copies it, and stops with the same reason.
        let mut again = youtube_job(&dir, &blocked);
        copy_ready(&mut again, &song);
        assert!(again.failed && !again.active && again.label == MOVE_PROBLEM);
        assert!(song.is_file());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_youtube_failure_reads_as_plain_words() {
        for raw in [
            "ERROR: [WinError 5] Access is denied: 'C:\\Users\\x\\Song.temp.m4a' -> 'C:\\Users\\x\\Song.m4a'",
            "ERROR: [youtube] abc: Sign in to confirm you\u{2019}re not a bot",
            "ERROR: unable to download video data: HTTP Error 403: Forbidden",
            "ERROR: [youtube] abc: Video unavailable",
            "ERROR: something new",
        ] {
            let said = youtube_problem(raw);
            assert!(!said.contains('\\') && !said.contains("Error") && !said.contains('['), "{said}");
        }
        assert!(youtube_problem("ERROR: HTTP Error 403: Forbidden").contains("refusing"));
        assert!(youtube_problem("ERROR: [WinError 5] Access is denied").contains("Windows"));
        for raw in ["[WinError 10054] An existing connection was forcibly closed", "[WinError 10061] No connection could be made", "[WinError 11001] getaddrinfo failed"] {
            assert!(youtube_problem(raw).contains("internet"), "{raw}");
        }
        for raw in ["[WinError 206] The filename or extension is too long", "[WinError 33] another process has locked a portion of the file"] {
            assert!(youtube_problem(raw).contains("Windows"), "{raw}");
        }
        assert!(youtube_problem("ERROR: Postprocessing: ffprobe and ffmpeg not found.").contains("ffmpeg"));
    }

    struct Bench {
        online: Option<Online>,
        events: Arc<Events>,
        _data: crate::library::case_rig::DataDir,
    }
    impl Drop for Bench {
        fn drop(&mut self) {
            drop(self.online.take()); // the database closes before its folder goes
        }
    }
    fn bench(name: &str) -> Bench {
        let data = crate::library::case_rig::DataDir::new(name);
        let events = Events::new();
        let lib = Arc::new(Library::open(&data.root.join("t.db"), Arc::clone(&events)).unwrap());
        let settings = Arc::new(SettingsFile::load(data.root.join("settings.json")));
        let online = Online::new(Arc::clone(&events), settings, lib, std::sync::mpsc::channel().0);
        Bench { online: Some(online), events, _data: data }
    }
    fn play_job(kind: &str) -> Job {
        let mut j = album_job(Vec::new());
        j.mode = "play".into();
        j.queue_kind = kind.into();
        j
    }

    #[test]
    fn an_older_search_never_writes_into_a_newer_one() {
        let b = bench("online-search");
        let o = b.online.as_ref().unwrap();
        let first = o.run.fetch_add(1, Ordering::SeqCst) + 1;
        let alive = || o.run.load(Ordering::SeqCst) == first;
        assert!(update_results(&o.inner, &b.events, alive, |g| g.results.searching_youtube = true));
        o.run.fetch_add(1, Ordering::SeqCst);
        assert!(!update_results(&o.inner, &b.events, alive, |g| g.results.searching_youtube = false));
        assert!(o.inner.lock().unwrap().results.searching_youtube, "the newer search still runs");
    }

    #[test]
    fn a_late_stream_does_not_cut_off_a_newer_pick() {
        let mut j = play_job("now");
        assert_eq!(use_for(&j, 0), Some("now"));
        assert_eq!(use_for(&j, 1), None);
        j.queued_as = Some("queue".into());
        assert_eq!(use_for(&j, 1), Some("queue"));
        assert_eq!(use_for(&play_job("next"), 1), Some("next"));
    }

    #[test]
    fn another_copy_replaces_a_stuck_stream_of_the_same_song() {
        let b = bench("online-copy");
        let o = b.online.as_ref().unwrap();
        // The fetching thread counts as running already, so nothing is fetched.
        o.poller.store(true, Ordering::SeqCst);
        let copy = json!({ "title": "Night Bus", "artist": "Someone", "files": [] });
        let key = format!("{}|{}", net::normalize("Someone", true), net::normalize("Night Bus", true));
        let mut stuck = play_job("now");
        stuck.song_key = key;
        o.inner.lock().unwrap().jobs.insert("stuck".into(), stuck);
        assert!(o.start_job("new", &copy, "play", "queue").is_err(), "the queue would get it twice");
        o.inner.lock().unwrap().jobs.get_mut("stuck").unwrap().picks = 99;
        assert!(o.start_job("late", &copy, "play", "queue").is_ok(), "that stream will not play any more");
        o.inner.lock().unwrap().jobs.remove("late");
        assert!(o.start_job("new", &copy, "play", "now").is_ok());
    }

    #[test]
    fn queueing_a_song_that_is_on_its_way_never_loses_it() {
        let b = bench("online-queue-coming");
        let o = b.online.as_ref().unwrap();
        o.inner.lock().unwrap().jobs.insert("a".into(), play_job("now"));
        assert_eq!(o.queue("a", false)["ok"], json!(true));
        {
            let mut g = o.inner.lock().unwrap();
            let j = g.jobs.get_mut("a").unwrap();
            assert_eq!((use_for(j, 0), use_for(j, 1)), (Some("now"), Some("queue")));
            j.queued_as = None;
            j.picks = 99; // something else was picked since
            assert_eq!(j.to_json()["queueKind"], json!(null));
        }
        assert_eq!(o.queue("a", true)["ok"], json!(true));
        assert_eq!(o.inner.lock().unwrap().jobs["a"].to_json()["queueKind"], json!("next"));
    }

    #[test]
    fn a_search_that_cannot_run_says_why_with_its_results() {
        let b = bench("online-short");
        let o = b.online.as_ref().unwrap();
        o.search("ab", false);
        let g = o.inner.lock().unwrap();
        assert_eq!(g.results.query, "ab");
        assert!(g.results.peers_problem.contains("3 letters"));
    }

    #[test]
    fn playing_a_song_on_its_way_to_the_queue_plays_that_one() {
        let b = bench("online-promote");
        let o = b.online.as_ref().unwrap();
        for (key, kind) in [("a", "queue"), ("b", "now"), ("c", "next")] {
            o.inner.lock().unwrap().jobs.insert(key.into(), play_job(kind));
        }
        assert_eq!(o.stream("a")["ok"], json!(true));
        {
            let g = o.inner.lock().unwrap();
            assert_eq!(g.jobs["a"].queue_kind, "now");
            assert!(!g.jobs.contains_key("b"), "the older stream ends");
            assert_eq!(g.jobs["c"].queue_kind, "next", "a queued song carries on");
        }
        // Another pick puts the first one back in the queue, not away.
        assert_eq!(o.stream("c")["ok"], json!(true));
        let g = o.inner.lock().unwrap();
        assert_eq!((g.jobs["a"].queue_kind.as_str(), g.jobs["c"].queue_kind.as_str()), ("queue", "now"));
    }

    #[test]
    fn playing_a_kept_copy_ends_the_older_stream() {
        let b = bench("online-kept");
        let o = b.online.as_ref().unwrap();
        let song = b._data.root.join("Song.m4a");
        std::fs::write(&song, b"x").unwrap();
        {
            let mut g = o.inner.lock().unwrap();
            g.cached.insert("kept".into(), (song.to_string_lossy().into_owned(), now_ms()));
            g.jobs.insert("slow".into(), play_job("now"));
            g.jobs.insert("later".into(), play_job("queue"));
        }
        assert_eq!(o.stream("kept")["started"], json!(true));
        let g = o.inner.lock().unwrap();
        assert!(!g.jobs.contains_key("slow") && g.jobs.contains_key("later"));
    }

    #[test]
    fn ending_a_child_ends_what_it_started() {
        // cmd starts ping, which would run for a minute and hold the pipe open.
        let args: Vec<String> = ["/c", "ping -n 60 127.0.0.1"].iter().map(|a| a.to_string()).collect();
        let mut child = net::spawn_hidden("cmd", &args).unwrap();
        let mut out = child.stdout.take().unwrap();
        std::thread::sleep(Duration::from_millis(700));
        let at = std::time::Instant::now();
        net::end_tree(&mut child);
        let mut rest = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out, &mut rest);
        assert!(at.elapsed() < Duration::from_secs(20), "the inner program kept running");
    }

    /// Runs the real yt-dlp twice against a song held open like the player
    /// does: once into the shared folder (the old way, which must fail) and
    /// once into a job folder. `cargo test --release -- --ignored open_song`
    #[test]
    #[ignore = "uses the internet and yt-dlp"]
    fn live_download_over_an_open_song() {
        let dir = scratch("live");
        let url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string();
        let run = |folder: &Path| {
            let child = net::spawn_hidden(&net::yt_dlp_path(), &youtube_args(folder, url.clone())).unwrap();
            let out = child.wait_with_output().unwrap();
            (out.status.success(), String::from_utf8_lossy(&out.stderr).to_string())
        };
        let (ok, err) = run(&dir);
        assert!(ok, "{err}");
        let song = std::fs::read_dir(&dir).unwrap().flatten().next().unwrap().path();
        let playing = std::fs::File::open(&song).unwrap();
        let (ok, err) = run(&dir);
        println!("shared folder: ok={ok} {err}");
        assert!(!ok && err.contains("WinError 5"));
        let (ok, err) = run(&new_job_folder(&dir).unwrap());
        println!("own folder: ok={ok} {err}");
        assert!(ok, "{err}");
        drop(playing);
        let _ = std::fs::remove_dir_all(dir);
    }
}
