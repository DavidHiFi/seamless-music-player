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
const YOUTUBE_AFTER_MS: u128 = 12_000;
const STALL_MS: u128 = 20_000;
const REMOTE_QUEUE_MS: u128 = 25_000;
const MIN_QUERY_LEN: usize = 3;
const POLL_MS: u64 = 1000;
const CACHE_LIFE_MS: u128 = 14 * 24 * 60 * 60 * 1000;
const YT_STALL_MS: u128 = 45_000;
const SLTransfer_MIN_STEP: u64 = 256 * 1024;

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

struct Attempt {
    source: Value,
    id: Option<String>,
    last_bytes: u64,
    last_move_at: u128,
    big_bytes: u64,
    big_at: u128,
    requested_at: u128,
    percent: i64,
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
    youtube_failed: bool,
    youtube_percent: i64,
    gen: u64,
    last_progress_at: u128,
    queue_kind: String, // now | queue | next
    started_at: u128,
    tags: Option<Value>,
    files: Vec<Value>,
    file_done: Vec<bool>,
    next_to_hand: usize,
    requested_at: u128,
    last_move_at: u128,
    child: Option<Arc<Mutex<std::process::Child>>>,
    lines: Arc<Mutex<Vec<String>>>,
    youtube_reader: Option<std::thread::JoinHandle<()>>,
    youtube_err_reader: Option<std::thread::JoinHandle<()>>,
    youtube_path: Option<String>,
    youtube_error: Option<String>,
    youtube_id: Option<String>,
    target: Option<PathBuf>,
}

impl Job {
    fn to_json(&self) -> Value {
        json!({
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
            "paths": self.paths,
        })
    }
}

struct Results {
    query: String,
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
        {
            let mut g = self.inner.lock().unwrap();
            if !force && query == g.results.query && !query.is_empty() {
                drop(g);
                self.emit_results();
                return;
            }
            g.by_key.clear();
            g.results = Results {
                query: query.clone(),
                songs: Vec::new(),
                albums: Vec::new(),
                videos: Vec::new(),
                searching_peers: false,
                searching_youtube: false,
                peers_problem: String::new(),
            };
        }
        let epoch = self.run.fetch_add(1, Ordering::SeqCst) + 1;
        if query.chars().count() < MIN_QUERY_LEN {
            let mut g = self.inner.lock().unwrap();
            g.results.peers_problem = "Type at least 3 letters to search online.".into();
            drop(g);
            self.emit_results();
            return;
        }
        let (use_peers, use_youtube) = {
            let s = self.settings.settings.lock().unwrap();
            (s.page_flag("online", "slskd", true), s.page_flag("online", "youtube", true))
        };
        if !use_peers && !use_youtube {
            let mut g = self.inner.lock().unwrap();
            g.results.peers_problem = "Both online sources are off in Settings.".into();
            drop(g);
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
    let channel = v["channel"]
        .as_str()
        .or_else(|| v["uploader"].as_str())
        .unwrap_or("")
        .trim_end_matches("- Topic")
        .trim()
        .to_string();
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
    {
        let mut g = inner.lock().unwrap();
        g.results.searching_peers = true;
    }
    emit(&inner, &events);
    let created = match slskd.api("POST", "/searches", Some(&json!({ "searchText": query }))) {
        Ok(v) => v["id"].as_str().unwrap_or("").to_string(),
        Err(e) => {
            if alive() {
                let mut g = inner.lock().unwrap();
                g.results.peers_problem = error_text(&e);
                g.results.searching_peers = false;
                drop(g);
                emit(&inner, &events);
            }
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
            let (mut songs, mut albums) =
                build_results(resp.as_array().map(|a| a.as_slice()).unwrap_or(&[]), query);
            if !alive() {
                break;
            }
            let mut g = inner.lock().unwrap();
            for s in songs.iter_mut() {
                let rid = s["resultId"].as_str().unwrap_or("").to_string();
                g.by_key.insert(rid, s.clone());
            }
            for a in albums.iter_mut() {
                let rid = a["resultId"].as_str().unwrap_or("").to_string();
                g.by_key.insert(rid, a.clone());
            }
            g.results.songs = songs;
            g.results.albums = albums;
            g.results.searching_peers = !finished;
            drop(g);
            emit(&inner, &events);
        }
        if finished {
            break;
        }
    }
    let _ = slskd.api("DELETE", &format!("/searches/{created}"), None);
    if alive() {
        let mut g = inner.lock().unwrap();
        g.results.searching_peers = false;
        drop(g);
        emit(&inner, &events);
    }
}

/// The YouTube side: hidden yt-dlp lists the top videos while typing.
fn youtube_loop(inner: Arc<Mutex<Inner>>, events: Arc<Events>, query: &str, run: Arc<AtomicU64>, epoch: u64) {
    let alive = || run.load(Ordering::SeqCst) == epoch;
    {
        let mut g = inner.lock().unwrap();
        g.results.searching_youtube = true;
    }
    emit(&inner, &events);
    let args: Vec<String> = vec![
        "--flat-playlist".into(),
        "--dump-json".into(),
        "--no-warnings".into(),
        format!("ytsearch6:{query}"),
    ];
    let Ok(mut child) = net::spawn_hidden(&net::yt_dlp_path(), &args) else {
        let mut g = inner.lock().unwrap();
        g.results.searching_youtube = false;
        g.results.peers_problem = "The video search could not start: yt-dlp is missing.".into();
        drop(g);
        emit(&inner, &events);
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        let mut g = inner.lock().unwrap();
        g.results.searching_youtube = false;
        drop(g);
        emit(&inner, &events);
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
    if let Some(mut old) = search_child().lock().unwrap().replace(child) {
        let _ = old.kill();
        let _ = old.wait();
    }
    let mut out = BufReader::new(stdout);
    let mut line = String::new();
    let mut found: Vec<Value> = Vec::new();
    while out.read_line(&mut line).unwrap_or(0) > 0 {
        if !alive() {
            break;
        }
        if let Some(mut v) = youtube_song(&line) {
            let rid = v["resultId"].as_str().unwrap_or("").to_string();
            {
                let mut g = inner.lock().unwrap();
                g.by_key.insert(rid, v.clone());
            }
            found.push(std::mem::take(&mut v));
            let mut g = inner.lock().unwrap();
            g.results.videos = found.clone();
            drop(g);
            emit(&inner, &events);
        }
        line.clear();
    }
    if alive() {
        let status = search_child().lock().unwrap().take().and_then(|mut c| c.wait().ok());
        let failed = status.is_some_and(|st| !st.success());
        let mut g = inner.lock().unwrap();
        g.results.searching_youtube = false;
        if failed && g.results.videos.is_empty() {
            let err = err_lines.lock().unwrap().last().cloned().unwrap_or_default();
            let err = err.strip_prefix("ERROR: ").unwrap_or(&err);
            let err: String = err.chars().take(140).collect();
            g.results.peers_problem = format!("The video search failed{}{}", if err.is_empty() { "" } else { ": " }, err);
        }
        drop(g);
        emit(&inner, &events);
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
        let cached = self.inner.lock().unwrap().cached.get(rid).cloned();
        if let Some((path, at)) = cached {
            let path = PathBuf::from(path);
            if path.exists() && now_ms().saturating_sub(at) < CACHE_LIFE_MS {
                play_now(&[path], rid);
                return json!({ "ok": true, "started": true });
            }
        }
        let res = match self.inner.lock().unwrap().by_key.get(rid).cloned() {
            Some(r) => r,
            None => return json!({ "ok": false, "error": "The result is gone. Search again." }),
        };
        match self.start_job(rid, &res, "play") {
            Ok(job) => {
                // One stream at a time: a newer pick replaces the old one, so
                // a slow earlier stream can never finish over the new song.
                let old: Vec<Job> = {
                    let mut g = self.inner.lock().unwrap();
                    let keys: Vec<String> = g
                        .jobs
                        .iter()
                        .filter(|(k, j)| j.mode == "play" && *k != &job)
                        .map(|(k, _)| k.clone())
                        .collect();
                    keys.iter().filter_map(|k| g.jobs.remove(k)).collect()
                };
                for mut j in old {
                    stop_job(&mut j, Some(&self.slskd));
                    clean_partial(&j);
                }
                // The page follows a stream like a download (progress, error, done).
                let j = self.inner.lock().unwrap().jobs.get(&job).map(|j| j.to_json());
                if let Some(j) = j {
                    self.events.emit("download.progress", j);
                }
                json!({ "ok": true, "jobId": job })
            }
            Err(e) => json!({ "ok": false, "error": e }),
        }
    }

    /// Fetch a result into the cache and add it to the queue (or play it next)
    /// instead of playing it now.
    pub fn queue(&self, rid: &str, next: bool) -> Value {
        let res = match self.inner.lock().unwrap().by_key.get(rid).cloned() {
            Some(r) => r,
            None => return json!({ "ok": false, "error": "The result is gone. Search again." }),
        };
        match self.start_job(rid, &res, "play") {
            Ok(job) => {
                let mut g = self.inner.lock().unwrap();
                if let Some(j) = g.jobs.get_mut(&job) {
                    j.queue_kind = if next { "next".to_string() } else { "queue".to_string() };
                }
                json!({ "ok": true, "jobId": job })
            }
            Err(e) => json!({ "ok": false, "error": e }),
        }
    }

    /// Download into the watched Downloads folder, like a normal download.
    pub fn download(&self, rid: &str) -> Value {
        let res = match self.inner.lock().unwrap().by_key.get(rid).cloned() {
            Some(r) => r,
            None => return json!({ "ok": false, "error": "The result is gone. Search again." }),
        };
        match self.start_job(rid, &res, "keep") {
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
        if let Some(c) = search_child().lock().unwrap().take() {
            let mut c = c;
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn start_job(&self, rid: &str, res: &Value, mode: &str) -> Result<String, String> {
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
        } else if let Some(files) = res["files"].as_array() {
            (files.clone(), None)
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
            if g.jobs.values().any(|j| j.song_key == song_key) {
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
        let files = res["files"].as_array().cloned().unwrap_or_default();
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
            queue_kind: "now".into(),
            started_at: now_ms(),
            tags: None,
            files,
            file_done: Vec::new(),
            next_to_hand: 0,
            requested_at: 0,
            last_move_at: 0,
            child: None,
            lines: Arc::new(Mutex::new(Vec::new())),
            youtube_reader: None,
            youtube_err_reader: None,
            youtube_path: None,
            youtube_error: None,
            youtube_id: None,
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
                    if j.youtube_started {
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
                    let _ = std::fs::remove_file(path);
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

/// Delete what a stopped job left behind: its partial media file and
/// thumbnail in the slskd incomplete folder, matched by the job title.
fn clean_partial(j: &Job) {
    let (_, incomplete) = net::Slskd::read_folders();
    let wanted = j.title.to_lowercase();
    let vid = j.youtube_id.clone().unwrap_or_default();
    if wanted.is_empty() && vid.is_empty() {
        return;
    }
    if let Ok(rd) = std::fs::read_dir(&incomplete) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            let ours = (!wanted.is_empty() && name.starts_with(&wanted))
                || (!vid.is_empty() && name.contains(&vid));
            let junk = [".part", ".ytdl", ".webp", ".jpg", ".m4a", ".opus", ".webm"]
                .iter()
                .any(|x| name.ends_with(x));
            if ours && junk {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// End a job's yt-dlp copy and withdraw its peer transfer when there is one.
fn stop_job(j: &mut Job, slskd: Option<&net::Slskd>) {
    j.active = false;
    if let Some(c) = j.child.take() {
        let mut c = c.lock().unwrap();
        let _ = c.kill();
        let _ = c.wait();
    }
    if let Some(slskd) = slskd {
        for attempt in &j.tries {
            if let Some(id) = &attempt.id {
                let user = url_component(attempt.source["username"].as_str().unwrap_or(""));
                let id = url_component(id);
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

/// Start the hidden yt-dlp child for a job's YouTube fallback.
fn start_youtube(j: &mut Job) {
    j.youtube_started = true;
    j.last_progress_at = now_ms();
    j.label = if j.youtube_url.is_some() || j.sources.is_empty() {
        "Getting it from YouTube".to_string()
    } else {
        "Also trying YouTube".to_string()
    };
    let cache = crate::settings::app_dir().join("cache").join("YouTube");
    let _ = std::fs::create_dir_all(&cache);
    let folders = net::Slskd::read_folders();
    let incomplete = folders.1;
    let target = j.youtube_url.clone().unwrap_or_else(|| format!("ytsearch1:{}", j.query));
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
        "--print".into(),
        "before_dl:enhid %(id)s".into(),
        // m4a, because phones cannot play opus from the cache.
        "-f".into(),
        "bestaudio[ext=m4a]/bestaudio".into(),
        "-x".into(),
        "--audio-format".into(),
        "m4a".into(),
        "--embed-metadata".into(),
        "-P".into(),
        cache.to_string_lossy().to_string(),
        "-P".into(),
        format!("temp:{incomplete}"),
        "-o".into(),
        "%(title)s.%(ext)s".into(),
        target,
    ];
    if let Some(loc) = net::ffmpeg_location() {
        args.splice(args.len() - 1..args.len() - 1, ["--ffmpeg-location".into(), loc]);
    }
    if let Some(tags) = &j.tags {
        args.splice(args.len() - 1..args.len() - 1, net::tag_args(tags));
    }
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
        Err(_) => {
            j.active = false;
            j.failed = true;
            j.label = "yt-dlp is missing, so nothing could be fetched".into();
        }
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
        } else if let Some(id) = l.strip_prefix("enhid ") {
            j.youtube_id = Some(id.trim().to_string());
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
            let _ = c.lock().unwrap().kill();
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
                    let e = e.strip_prefix("ERROR: ").unwrap_or(e);
                    let e: String = e.chars().take(160).collect();
                    format!("YouTube: {e}")
                }
                None if ok => "Nothing came back from YouTube".into(),
                None => "YouTube download failed".into(),
            };
            return;
        };
        finish(j, &[PathBuf::from(path)]);
    }
}

/// The slskd side: enqueue the next source, watch the transfer, finish or
/// move on when it stalls.
fn tick_slskd(j: &mut Job, slskd: &net::Slskd, now: u128) {
    let album = !j.files.is_empty();
    if j.tries.is_empty() {
        let Some(source) = j.sources.get(j.next_source).cloned() else {
            if album {
                j.active = false;
                let paths: Vec<_> = j.paths.iter().map(PathBuf::from).collect();
                if paths.len() == j.files.len() {
                    finish(j, &paths);
                } else {
                    j.failed = true;
                    j.label = "The sender could not deliver the whole album".into();
                }
            } else {
                start_youtube(j);
            }
            return;
        };
        j.next_source += 1;
        let user = source["username"].as_str().unwrap_or("");
        let body = json!({
            "username": user,
            "files": [{ "filename": source["filename"], "size": source["size"].as_u64().unwrap_or(0) }],
        });
        match slskd.api("POST", "/transfers/downloads/batches", Some(&body)) {
            Ok(_) => {
                j.label = format!("Asking {user}");
                j.tries.push(Attempt {
                    source, id: None, last_bytes: 0, last_move_at: now, big_bytes: 0, big_at: now, requested_at: now, percent: 0,
                });
            }
            Err(e) => j.label = error_text(&e),
        }
        return;
    }

    let attempt = &mut j.tries[0];
    let user = attempt.source["username"].as_str().unwrap_or("");
    let filename = attempt.source["filename"].as_str().unwrap_or("");
    let transfers = slskd.api("GET", "/transfers/downloads", None).ok();
    let transfer = transfers.as_ref().and_then(|all| matching_transfer(all, user, filename));
    let state = transfer.and_then(|t| t["state"].as_str()).unwrap_or("");
    if let Some(t) = transfer {
        attempt.id = t["id"].as_str().map(str::to_owned).or_else(|| t["id"].as_u64().map(|id| id.to_string()));
        let bytes = t["bytesTransferred"].as_u64().unwrap_or(0);
        if bytes > attempt.last_bytes {
            attempt.last_bytes = bytes;
            attempt.last_move_at = now;
        }
        if bytes >= attempt.big_bytes + SLTransfer_MIN_STEP {
            attempt.big_bytes = bytes;
            attempt.big_at = now;
        }
        attempt.percent = t["percentComplete"].as_f64().unwrap_or(0.0).round().clamp(0.0, 99.0) as i64;
        j.percent = if album {
            (j.paths.len() as i64 * 100 + attempt.percent) / j.files.len() as i64
        } else {
            attempt.percent
        };
        j.label = if state.contains("InProgress") { "Downloading".into() } else { format!("Waiting for {user}") };
        if state.contains("Succeeded") {
            if let Some(path) = find_downloaded(&attempt.source) {
                j.tries.clear();
                if album {
                    j.paths.push(path.to_string_lossy().into_owned());
                } else {
                    j.active = false;
                    finish(j, &[path]);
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
        j.tries.clear();
    }
}

fn matching_transfer<'a>(all: &'a Value, user: &str, filename: &str) -> Option<&'a Value> {
    all.as_array()?.iter().flat_map(|peer| {
        peer["directories"].as_array().into_iter().flatten().flat_map(move |dir| {
            dir["files"].as_array().into_iter().flatten().filter(move |file| {
                file["username"].as_str().or_else(|| peer["username"].as_str()) == Some(user)
                    && file["filename"].as_str() == Some(filename)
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

/// A completed slskd transfer lands in its downloads folder; find it.
fn find_downloaded(source: &Value) -> Option<PathBuf> {
    let (downloads, _) = net::Slskd::read_folders();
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

/// A job finished with files on disk: play them or move them into place.
fn finish(j: &mut Job, paths: &[PathBuf]) {
    j.percent = 100;
    if j.mode == "play" {
        play_or_queue(paths, &j.key, &j.queue_kind);
        return;
    }
    let Some(target) = j.target.clone() else {
        j.failed = true;
        return;
    };
    let _ = std::fs::create_dir_all(&target);
    let mut moved: Vec<String> = Vec::new();
    for src in paths {
        let Some(name) = src.file_name() else { continue };
        // Never overwrite an existing library file: song (2).m4a instead.
        let mut dest = target.join(name);
        if src != &dest && dest.exists() {
            let stem = Path::new(name).file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
            let ext = Path::new(name).extension().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
            for n in 2..100 {
                let cand = target.join(if ext.is_empty() { format!("{stem} ({n})") } else { format!("{stem} ({n}).{ext}") });
                if !cand.exists() {
                    dest = cand;
                    break;
                }
            }
        }
        if src == &dest {
            moved.push(dest.to_string_lossy().into_owned());
            continue;
        }
        if std::fs::rename(src, &dest).is_err() {
            if std::fs::copy(src, &dest).is_ok() {
                let _ = std::fs::remove_file(src);
            } else {
                j.failed = true;
                j.label = "The file could not be moved into the Downloads folder".into();
                // The ones already moved are still imported.
                j.paths = moved;
                return;
            }
        }
        moved.push(dest.to_string_lossy().to_string());
    }
    j.paths = moved;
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
