//! Seamless Music Player: the window shell. One tao window with the page in
//! a wry webview, a tray icon with a native menu, the smp:// protocol that
//! serves the embedded UI and artwork, the IPC dispatch that carries commands
//! to the backend modules, and the one-time Dopamine import.

#![windows_subsystem = "windows"]

mod audio;
mod discord;
mod update;
mod filetypes;
mod instance;
mod library;
mod logic;
mod lyrics;
mod migrate;
mod net;
mod online;
mod player;
mod playlist_text;
mod popup;
mod scrobble;
mod selftest;
mod settings;
mod smtc;
mod startup;
mod winanim;
mod worker;
mod dropped;

use library::Library;
use online::Online;
use player::Player;
use scrobble::Scrobbler;
use serde_json::{json, Value};
use settings::{app_dir, SettingsFile};
use smtc::Smtc;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Icon, Window, WindowBuilder};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::core::{w, PCSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, WAIT_OBJECT_0};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, OpenEventW, SetEvent, WaitForSingleObject,
    EVENT_MODIFY_STATE,
};
use wry::http::{Request, Response};
use wry::{WebView, WebViewBuilder, WebViewBuilderExtWindows};

/// Every UI write goes through here as a prepared script, so worker threads
/// never touch the webview directly.
pub enum UserEvent {
    Ipc(String),
    PopupIpc(String),
    ToastIpc(String),
    Emit(String),
    /// The same, for the pop-up window's page.
    PopupEmit(String),
    /// A setting changed: zoom, glass and the title bar may need to follow.
    LookChanged,
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    Loaded,
    Show,
    /// Files to open, from the first launch or from a second one.
    OpenFiles(Vec<PathBuf>),
    /// Files and folders dragged onto the window from Explorer.
    DroppedFiles(Vec<PathBuf>),
    Quit,
    /// A main-window open (true) or close finished its move.
    WinAnimDone(u64, bool),
}

pub struct Events {
    proxy: Mutex<Option<tao::event_loop::EventLoopProxy<UserEvent>>>,
    player_state_sink: Mutex<Option<Arc<dyn Fn(&str, &Value) + Send + Sync>>>,
}

impl Events {
    pub fn new() -> Arc<Events> {
        Arc::new(Events {
            proxy: Mutex::new(None),
            player_state_sink: Mutex::new(None),
        })
    }

    pub fn set_player_state_sink(&self, sink: Arc<dyn Fn(&str, &Value) + Send + Sync>) {
        *self.player_state_sink.lock().unwrap() = Some(sink);
    }

    pub fn attach(&self, proxy: tao::event_loop::EventLoopProxy<UserEvent>) {
        *self.proxy.lock().unwrap() = Some(proxy);
    }

    pub fn send(&self, ev: UserEvent) {
        if let Ok(p) = self.proxy.lock() {
            if let Some(p) = p.as_ref() {
                let _ = p.send_event(ev);
            }
        }
    }

    pub fn eval(&self, script: String) {
        self.send(UserEvent::Emit(script));
    }

    /// Push one event to the page: window.__smp.event(name, payload).
    pub fn emit(&self, name: &str, payload: Value) {
        if matches!(name, "player.state" | "player.position") {
            let sink = self.player_state_sink.lock().ok().and_then(|s| s.clone());
            if let Some(sink) = sink {
                sink(name, &payload);
            }
        }
        let n = serde_json::to_string(name).unwrap_or_else(|_| "\"\"".into());
        let p = payload.to_string();
        self.eval(format!("try{{window.__smp.event({n},{p})}}catch(e){{}}"));
    }
}

pub struct App {
    pub settings: Arc<SettingsFile>,
    pub events: Arc<Events>,
    pub lib: Arc<Library>,
    pub player: Arc<Player>,
    pub smtc: Arc<Mutex<Smtc>>,
    pub discord: Arc<Mutex<discord::Discord>>,
    pub scrobbler: Scrobbler,
    pub online: Arc<Online>,
    pub watcher: std::sync::mpsc::Sender<library::WatcherCmd>,
}

/// The UI folder, embedded at build time. The UI helper owns its files; when
/// index.html is not there yet the protocol serves a one-line placeholder.
static UI_DIR: include_dir::Dir = include_dir::include_dir!("$CARGO_MANIFEST_DIR/ui");

const UI_PLACEHOLDER: &str =
    "<!doctype html><html><head><meta charset=\"utf-8\"><title>Seamless Music Player</title></head><body style=\"background:#1E1E2E;color:#cdd6f4;font-family:monospace;padding:2em\">Seamless Music Player: the interface is not built yet.</body></html>";

fn mime_for(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// smp://app/<path> serves the embedded ui folder; smp://art/<id> serves the
/// artwork cache from disk.
/// Navigation guard. wry rewrites custom-protocol URLs to
/// `http(s)://smp.<path>` before WebView2 sees them (`smp://app/index.html`
/// becomes `http://smp.app/index.html`), so both spellings are ours.
fn app_nav_ok(url: &str) -> bool {
    url.starts_with("smp://")
        || url.starts_with("http://smp.")
        || url.starts_with("https://smp.")
}

fn serve_uri(path: &str) -> Response<std::borrow::Cow<'static, [u8]>> {
    use std::borrow::Cow;
    let not_found = || {
        Response::builder()
            .status(404)
            .body(Cow::Borrowed(&b""[..]))
            .unwrap()
    };
    let (path, is_art) = match path.strip_prefix("/art/") {
        Some(id) => (id.trim_start_matches('/'), true),
        None => (path.strip_prefix("/app/").unwrap_or(path), false),
    };
    if is_art {
        // Artwork ids are content hashes; anything but a plain id is refused.
        if path.is_empty() || path.contains("..") || path.contains('\\') || path.contains('/') {
            return not_found();
        }
        let file = library::artwork_path(path.split('.').next().unwrap_or(path));
        match std::fs::read(&file) {
            Ok(b) => Response::builder()
                .status(200)
                .header("Content-Type", "image/jpeg")
                .header("Cache-Control", "max-age=31536000, immutable")
                .body(Cow::Owned(b))
                .unwrap(),
            Err(_) => not_found(),
        }
    } else {
        let clean = path.trim_start_matches('/');
        let target = if clean.is_empty() { "index.html" } else { clean };
        let body: Cow<'static, [u8]> = match UI_DIR.get_file(target) {
            Some(f) => Cow::Borrowed(f.contents()),
            None if target == "index.html" => Cow::Borrowed(UI_PLACEHOLDER.as_bytes()),
            None => return not_found(),
        };
        let mime = mime_for(target);
        Response::builder()
            .status(200)
            .header("Content-Type", mime)
            .header("Cache-Control", "no-cache")
            .body(body)
            .unwrap()
    }
}

fn reply(events: &Arc<Events>, id: u64, ok: bool, data: Value) {
    let d = match &data {
        Value::String(s) => serde_json::to_string(s).unwrap_or_default(),
        other => other.to_string(),
    };
    events.eval(format!("try{{window.__smp.reply({id},{ok},{d})}}catch(e){{}}"));
}

/// One IPC command, run on a worker thread (see `worker`). Returns None when the reply is sent later by a worker
/// thread; otherwise the result is sent right away.
fn dispatch(app: &App, id: u64, cmd: &str, args: &Value) -> Option<Result<Value, String>> {
    let arg = |k: &str| args.get(k).cloned().unwrap_or(Value::Null);
    match cmd {
        // ---- library ----
        "library.overview" => Some(Ok(app.lib.overview())),
        "library.loved" => {
            let sort = arg("sort").as_str().unwrap_or("artist").to_string();
            Some(Ok(app.lib.loved(&sort)))
        }
        "library.tracks" => {
            let sort = arg("sort").as_str().unwrap_or("title").to_string();
            let filter = arg("filter").as_str().map(String::from);
            let offset = arg("offset").as_i64().unwrap_or(0);
            let limit = arg("limit").as_i64().unwrap_or(200);
            if let Some(g) = arg("filter")["genre"].as_str() {
                return Some(Ok(app.lib.genre_tracks(g, &sort, offset, limit)));
            }
            Some(Ok(app.lib.tracks(&sort, filter.as_deref(), offset, limit)))
        }
        "library.albums" => {
            let sort = arg("sort").as_str().unwrap_or("artist").to_string();
            Some(Ok(app.lib.albums(&sort, arg("artist").as_str(), arg("genre").as_str())))
        }
        "library.artists" => {
            Some(Ok(app.lib.artists(arg("kind").as_str().unwrap_or("track"))))
        }
        "library.genres" => Some(Ok(app.lib.genres())),
        "library.album" => {
            let key = arg("albumKey").as_str().unwrap_or("").to_string();
            Some(Ok(app.lib.album(&key)))
        }
        "library.artist" => {
            let name = arg("name").as_str().unwrap_or("").to_string();
            Some(Ok(app.lib.artist(&name)))
        }
        "library.folders" => Some(Ok(app.lib.folders())),
        "library.folder" => {
            let path = arg("path").as_str().unwrap_or("").to_string();
            Some(Ok(app.lib.folder(&path)))
        }
        "library.addFolder" => {
            let path = match arg("path").as_str() {
                Some(p) if !p.is_empty() => p.to_string(),
                _ => {
                    // No path: the native folder picker.
                    let picked = worker::picker("Choose a folder to add to the library").pick_folder();
                    match picked {
                        Some(p) => p.to_string_lossy().to_string(),
                        None => return Some(Ok(json!({ "ok": false, "cancelled": true }))),
                    }
                }
            };
            let r = app.lib.add_folder(&path);
            if r.is_ok() {
                let _ = app.watcher.send(library::WatcherCmd::Add(path.clone()));
                library::scan_soon(&app.lib);
            }
            Some(r)
        }
        "app.pickFolder" => {
            // A plain folder pick that adds nothing to the library.
            let title = arg("title").as_str().unwrap_or("Choose a folder").to_string();
            match worker::picker(&title).pick_folder() {
                Some(p) => Some(Ok(json!({ "ok": true, "path": p.to_string_lossy() }))),
                None => Some(Ok(json!({ "ok": false, "cancelled": true }))),
            }
        }
        "library.removeFolder" => {
            let id = arg("id").as_i64().unwrap_or(0);
            let path = app
                .lib
                .folders()
                .as_array()
                .and_then(|a| a.iter().find(|f| f["id"].as_i64() == Some(id)))
                .and_then(|f| f["path"].as_str().map(String::from));
            let r = app.lib.remove_folder(id);
            if r.is_ok() {
                if let Some(p) = path {
                    let _ = app.watcher.send(library::WatcherCmd::Remove(p));
                }
            }
            Some(r)
        }
        "library.rescan" => {
            library::scan_soon(&app.lib);
            Some(Ok(json!({ "ok": true })))
        }
        "library.search" => {
            let q = arg("q").as_str().unwrap_or("").to_string();
            Some(Ok(app.lib.search(&q)))
        }

        // ---- track ----
        "track.setLove" => {
            let (id, love) = (arg("id").as_i64().unwrap_or(0), arg("love").as_bool().unwrap_or(false));
            let r = app.lib.set_love(id, love);
            if r.is_ok() {
                if let Some(t) = app.lib.track_by_id(id) {
                    app.scrobbler.love(&t, love);
                    app.events.emit("track.updated", t);
                }
            }
            Some(r)
        }
        "track.setRating" => {
            let (id, rating) = (arg("id").as_i64().unwrap_or(0), arg("rating").as_i64().unwrap_or(0));
            let r = app.lib.set_rating(id, rating);
            if r.is_ok() {
                if let Some(t) = app.lib.track_by_id(id) {
                    app.events.emit("track.updated", t);
                }
            }
            Some(r)
        }
        "track.delete" => {
            let ids: Vec<i64> = arg("ids")
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_i64()).collect())
                .unwrap_or_default();
            Some(app.lib.delete_tracks(&ids))
        }
        "track.showInFolder" => {
            let id = arg("id").as_i64().unwrap_or(0);
            match app.lib.track_by_id(id).and_then(|t| t["path"].as_str().map(String::from)) {
                Some(p) => {
                    let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{p}")).spawn();
                    Some(Ok(json!({ "ok": true })))
                }
                None => Some(Err("track not found".into())),
            }
        }

        // ---- playlists ----
        "playlists.list" => Some(Ok(app.lib.playlists())),
        "playlists.tracks" => {
            let path = arg("path").as_str().unwrap_or("").to_string();
            Some(Ok(app.lib.playlist_tracks(&path)))
        }
        "playlists.import" => {
            let picked = worker::picker("Choose a playlist to import")
                .add_filter("Playlists", &["m3u", "m3u8"])
                .pick_file();
            match picked {
                Some(f) => Some(app.lib.playlist_import(&f.to_string_lossy())),
                None => Some(Ok(json!({ "ok": false, "cancelled": true }))),
            }
        }
        "playlists.create" => {
            let name = arg("name").as_str().unwrap_or("").to_string();
            Some(app.lib.playlist_create(&name))
        }
        "playlists.rename" => {
            let (path, name) = (
                arg("path").as_str().unwrap_or("").to_string(),
                arg("name").as_str().unwrap_or("").to_string(),
            );
            Some(app.lib.playlist_rename(&path, &name))
        }
        "playlists.delete" => {
            let path = arg("path").as_str().unwrap_or("").to_string();
            Some(app.lib.playlist_delete(&path))
        }
        "playlists.add" => {
            let path = arg("path").as_str().unwrap_or("").to_string();
            let ids: Vec<i64> = arg("trackIds")
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_i64()).collect())
                .unwrap_or_default();
            Some(app.lib.playlist_add(&path, &ids))
        }
        // Edits by line number name the file the page read
        // (`playlistRevision` from playlists.tracks); without it nothing is
        // changed, since the lines may name other songs by now.
        "playlists.remove" => {
            let path = arg("path").as_str().unwrap_or("").to_string();
            let idx: Vec<usize> = arg("indexes")
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_u64().map(|n| n as usize)).collect())
                .unwrap_or_default();
            Some(match arg("playlistRevision").as_str() {
                Some(rev) => app.lib.playlist_remove(&path, &idx, rev),
                None => Err(library::PLAYLIST_CHANGED.into()),
            })
        }
        "playlists.reorder" if arg("from").is_u64() && arg("to").is_u64() => {
            let path = arg("path").as_str().unwrap_or("").to_string();
            let (from, to) = (arg("from").as_u64().unwrap_or(0) as usize, arg("to").as_u64().unwrap_or(0) as usize);
            Some(match arg("playlistRevision").as_str() {
                Some(rev) => app.lib.playlist_move(&path, from, to, rev),
                None => Err(library::PLAYLIST_CHANGED.into()),
            })
        }
        "playlists.reorder" => {
            let path = arg("path").as_str().unwrap_or("").to_string();
            Some(match (library::line_numbers(&arg("order")), arg("playlistRevision").as_str()) {
                (Some(order), Some(rev)) => app.lib.playlist_reorder(&path, &order, rev),
                (None, _) => Err("reorder needs every index once".into()),
                (_, None) => Err(library::PLAYLIST_CHANGED.into()),
            })
        }

        // ---- player ----
        "player.play" => {
            let start = arg("startIndex").as_u64().map(|n| n as usize).unwrap_or(0);
            Some(resolve_play_source(app, args).and_then(|ids| app.player.play(&ids, start)))
        }
        "player.radio" => {
            let mut ids = match resolve_play_source(app, args) {
                Ok(ids) => ids,
                Err(e) => return Some(Err(e)),
            };
            if ids.is_empty() {
                if let Some(items) = app.lib.tracks("title", None, 0, 50_000)["items"].as_array() {
                    ids = items.iter().filter_map(|t| t["id"].as_i64()).collect();
                }
            }
            if ids.is_empty() {
                Some(Ok(json!({ "ok": false })))
            } else {
                let _ = app.player.set_shuffle(true);
                let pick = (std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.subsec_nanos() as usize)
                    .unwrap_or(0))
                    % ids.len();
                Some(app.player.play(&ids, pick))
            }
        }
        "player.toggle" => Some(app.player.toggle()),
        "player.next" => Some(app.player.next()),
        "player.prev" => Some(app.player.prev()),
        "player.seek" => Some(app.player.seek(arg("seconds").as_f64().unwrap_or(0.0))),
        "player.audioStats" => {
            let (underruns, clipped) = app.player.audio_stats();
            Some(Ok(serde_json::json!({ "underruns": underruns, "clipped": clipped })))
        }
        "player.volume" => Some(app.player.set_volume(arg("value").as_f64().unwrap_or(1.0))),
        "player.shuffle" => Some(app.player.set_shuffle(arg("on").as_bool().unwrap_or(false))),
        "player.loop" => {
            let mode = arg("mode").as_str().unwrap_or("off").to_string();
            Some(app.player.set_loop(&mode))
        }
        "player.queue" => Some(Ok(app.player.queue_json())),
        "player.queueAdd" => {
            let ids: Vec<i64> = arg("trackIds")
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_i64()).collect())
                .unwrap_or_default();
            // An album, artist, genre or playlist queues all of its songs.
            let ids = if ids.is_empty() {
                match resolve_play_source(app, args) {
                    Ok(ids) => ids,
                    Err(e) => return Some(Err(e)),
                }
            } else {
                ids
            };
            if ids.is_empty() {
                return Some(Err("nothing to add".into()));
            }
            Some(app.player.queue_add(&ids, arg("next").as_bool().unwrap_or(false)))
        }
        "player.queueRemove" => {
            let idx: Vec<usize> = arg("indexes")
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_u64().map(|n| n as usize)).collect())
                .unwrap_or_default();
            // Slots name entries of the queue the drawer showed; without its
            // revision they may name others by now.
            Some(match arg("queueRevision").as_u64() {
                Some(seen) => app.player.queue_remove_seen(&idx, Some(seen)),
                None => Err(player::QUEUE_CHANGED.into()),
            })
        }
        "player.queueMove" => {
            let (Some(from), Some(to)) = (arg("from").as_u64(), arg("to").as_u64()) else {
                return Some(Err("a move needs the slots it is from and to".into()));
            };
            Some(match arg("queueRevision").as_u64() {
                Some(seen) => app.player.queue_move_seen(from as usize, to as usize, Some(seen)),
                None => Err(player::QUEUE_CHANGED.into()),
            })
        }
        "player.state" => Some(Ok(app.player.state_json())),
        "player.speed" => Some(app.player.set_speed(arg("rate").as_f64().unwrap_or(1.0))),
        "player.sleepTimer" => Some(app.player.sleep_timer(
            arg("minutes").as_f64(),
            arg("endOfSong").as_bool().unwrap_or(false),
        )),
        "eq.set" => {
            let gains: Vec<f64> = arg("gains")
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_f64()).collect())
                .unwrap_or_default();
            Some(app.player.eq_set(
                arg("enabled").as_bool().unwrap_or(false),
                arg("preset").as_str().unwrap_or("Flat"),
                &gains,
            ))
        }

        // ---- lyrics / online ----
        "lyrics.get" => {
            let track_id = arg("trackId").as_i64().unwrap_or(0);
            match app.lib.track_by_id(track_id) {
                Some(t) => {
                    let path = t["path"].as_str().unwrap_or("").to_string();
                    let title = t["title"].as_str().unwrap_or("").to_string();
                    let artist = t["artists"]
                        .as_array()
                        .and_then(|a| a.first())
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let album = t["album"].as_str().unwrap_or("").to_string();
                    let dur = t["duration"].as_f64().unwrap_or(0.0);
                    // Files and the online lookup are slow: answer from a worker
                    // so the window never waits on them.
                    let online = app.settings.settings.lock().unwrap().page_flag("behaviour", "onlineLyrics", true);
                    let lib = Arc::clone(&app.lib);
                    let events = Arc::clone(&app.events);
                    std::thread::Builder::new()
                        .name("lyrics".into())
                        .spawn(move || {
                            let v = lyrics::get(&lib, &path, &title, &artist, &album, dur, online);
                            reply(&events, id, true, v);
                        })
                        .ok();
                    None
                }
                None => Some(Err("track not found".into())),
            }
        }
        "lyrics.forget" => {
            lyrics::forget(&app.lib, arg("path").as_str());
            Some(Ok(json!({ "ok": true })))
        }
        "online.search" => {
            let q = arg("q").as_str().unwrap_or("").to_string();
            let force = arg("force").as_bool().unwrap_or(false);
            let online = app.online_clone();
            std::thread::Builder::new()
                .name("online-search".into())
                .spawn(move || online.search(&q, force))
                .ok();
            Some(Ok(json!({ "ok": true })))
        }
        "online.stream" => {
            let rid = arg("resultId").as_str().unwrap_or("").to_string();
            Some(Ok(app.online.stream(&rid)))
        }
        "online.queue" => {
            let rid = arg("resultId").as_str().unwrap_or("").to_string();
            let next = arg("next").as_bool().unwrap_or(false);
            Some(Ok(app.online.queue(&rid, next)))
        }
        "online.download" => {
            let rid = arg("resultId").as_str().unwrap_or("").to_string();
            Some(Ok(app.online.download(&rid)))
        }
        "online.cancel" => {
            let job = arg("jobId").as_str().unwrap_or("").to_string();
            app.online.cancel(&job);
            Some(Ok(json!({ "ok": true })))
        }

        // ---- settings / devices / window / app ----
        "settings.get" => {
            let mut v = app.settings.settings.lock().unwrap().to_json();
            // The shared motion switch and Windows' own, so the page can resolve "follow".
            let (global_on, global_speed) = winanim::global();
            v["_motion"] = json!({
                "globalOn": global_on,
                "globalSpeed": global_speed,
                "systemOn": winanim::system_on(),
            });
            v["_startup"] = json!(startup::is_on());
            Some(Ok(v))
        }
        "settings.set" => {
            let key = arg("key").as_str().unwrap_or("").to_string();
            let value = arg("value");
            if key.is_empty() {
                return Some(Err("settings.set needs a key".into()));
            }
            // The change applies in memory and takes effect even when the
            // file cannot be written; the page is told the save failed.
            let saved = app.settings.try_update(|s| s.set_key(&key, value.clone()));
            let now = app.settings.settings.lock().unwrap().clone();
            apply_setting_side_effects(app, &key, &now);
            match saved {
                Ok((known, _)) => Some(Ok(json!({
                    "ok": true,
                    "key": key,
                    "known": known,
                    "value": now.read_key(&key),
                }))),
                Err(e) => {
                    eprintln!("settings save failed: {e}");
                    Some(Err("It works for now, but the settings file could not be saved.".into()))
                }
            }
        }
        "app.startup" => {
            let on = arg("on").as_bool().unwrap_or(false);
            Some(startup::set(on).map(|_| json!({ "ok": true, "on": startup::is_on() })))
        }
        "devices.list" => Some(Ok(app.player.list_devices())),
        "devices.current" => Some(Ok(app.player.device_status())),
        "devices.set" => {
            let dev = arg("id").as_str().unwrap_or("").to_string();
            let name = arg("name").as_str().map(String::from);
            // Opening a device takes a moment: answer from a worker once the
            // sound really plays there, so the window never waits.
            let player = Arc::clone(&app.player);
            let events = Arc::clone(&app.events);
            let spawned = std::thread::Builder::new()
                .name("device-switch".into())
                .spawn(move || match player.set_device(&dev, name.as_deref()) {
                    Ok(v) => reply(&events, id, true, v),
                    Err(e) => reply(&events, id, false, Value::from(e)),
                });
            match spawned {
                Ok(_) => None,
                Err(e) => Some(Err(format!("The device switch could not start ({e})."))),
            }
        }
        "window.minimize" => None, // handled by the caller, needs the window
        "window.maximize" => None,
        "window.close" => None,
        "window.startDrag" => None,
        "app.notices" => Some(Ok(Value::Array(
            NOTICES.lock().map(|mut v| v.drain(..).map(|(t, b)| json!({ "title": t, "body": b })).collect()).unwrap_or_default(),
        ))),
        "app.info" => Some(Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "memoryMb": memory_mb(),
        }))),
        // ---- updates ----
        "updates.status" => Some(Ok(update::status(&app.settings.settings.lock().unwrap()))),
        "updates.check" => {
            let now = app.settings.settings.lock().unwrap().clone();
            // GitHub is asked on this worker thread; the window never waits.
            Some(Ok(update::check(&now)))
        }
        _ => Some(Err(format!("unknown command: {cmd}"))),
    }
}

/// Things the page should tell the owner once it is up (a damaged file that
/// was reset, say). Drained by `app.notices`.
static NOTICES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
pub fn notice(title: &str, body: &str) {
    if let Ok(mut v) = NOTICES.lock() {
        v.push((title.to_string(), body.to_string()));
    }
}

/// A plain Windows message box for the one case the window can never open.
fn fatal_box(text: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("Seamless Music Player"), MB_OK | MB_ICONERROR);
    }
}

/// player.play sources: trackIds+startIndex, a playlist path, an albumKey or
/// an artist name all resolve to a list of track ids. A playlist that is
/// gone or can't be read is an error, never an empty list.
fn resolve_play_source(app: &App, args: &Value) -> Result<Vec<i64>, String> {
    if let Some(ids) = args["trackIds"].as_array() {
        return Ok(ids.iter().filter_map(|v| v.as_i64()).collect());
    }
    if let Some(p) = args["playlist"].as_str() {
        return app.lib.playlist_ids(p);
    }
    if let Some(k) = args["albumKey"].as_str() {
        return Ok(app.lib.album_track_ids(k));
    }
    if let Some(a) = args["artist"].as_str() {
        return Ok(app.lib.artist_track_ids(a));
    }
    if let Some(g) = args["genre"].as_str() {
        return Ok(app.lib.genre_track_ids(g));
    }
    Ok(Vec::new())
}

/// Settings changes the backend must act on right away.
fn apply_setting_side_effects(app: &App, key: &str, s: &settings::Settings) {
    match key {
        "replaygain" => app.player.engine.set_replaygain(&s.replaygain),
        "preamp_db" => app.player.engine.set_preamp(s.preamp_db),
        "loudness" => app.player.engine.set_loudness(&s.loudness),
        "full_app_volume" if s.full_app_volume => audio::session::raise_to_full(),
        // The sound follows at once: the EQ runs where the device reads.
        "eq.enabled" | "eq.gains" | "eq_enabled" | "eq_gains" => app.player.engine.set_eq(s.eq_enabled, &s.eq_gains),
        "online.slskdAddress" | "slskd_url" => net::set_api_base(&s.slskd_url),
        "yt_dlp_path" => net::set_yt_dlp_path(s.yt_dlp_path.as_deref()),
        // Player keys go through the player so its state and the page agree.
        "volume" => {
            let _ = app.player.set_volume(s.volume);
        }
        "speed" => {
            let _ = app.player.set_speed(s.speed);
        }
        "loop_mode" => {
            let _ = app.player.set_loop(&s.loop_mode);
        }
        "discord_enabled" => {
            let config = app.settings.settings.lock().unwrap().clone();
            let mut d = app.discord.lock().unwrap();
            d.configure(config.discord_enabled);
            d.update(&app.player.state_json());
        }
        _ => {}
    }
}

impl App {
    fn online_clone(&self) -> Arc<Online> {
        Arc::clone(&self.online)
    }
}

fn memory_mb() -> u64 {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX::default();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc as *mut _ as *mut _,
            size,
        );
        if ok.is_ok() {
            pmc.PrivateUsage.max(0) as u64 / (1024 * 1024)
        } else {
            0
        }
    }
}

/// The app icon, drawn in code: a Mocha crust rounded square with a blue to
/// mauve gradient and three sound bars, the same family as Etcher's icon.
fn icon_rgba(n: u32) -> Vec<u8> {
    let s = n as f32;
    let r = s * 0.24;
    let (a, b) = ([0x89, 0xb4, 0xfa], [0xcb, 0xa6, 0xf7]);
    let bars = [(0.25, 0.48), (0.44, 0.26), (0.63, 0.38)];
    let (bw, bottom) = (0.12, 0.76);
    let mut px = vec![0u8; (n * n * 4) as usize];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let dx = (r - fx).max(fx - (s - r)).max(0.0);
            let dy = (r - fy).max(fy - (s - r)).max(0.0);
            let d = (dx * dx + dy * dy).sqrt() - r;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let t = ((fx + fy) / (2.0 * s)).clamp(0.0, 1.0);
            let mut c = [0u8; 3];
            for i in 0..3 {
                c[i] = (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t) as u8;
            }
            for (bx, top) in bars {
                let (l, rr, tp, bt) = (bx * s, (bx + bw) * s, top * s, bottom * s);
                let inside = (fx - l).min(rr - fx).min(fy - tp).min(bt - fy);
                let k = (inside + 0.5).clamp(0.0, 1.0);
                if k > 0.0 {
                    let crust = [0x11u8, 0x11, 0x1b];
                    for i in 0..3 {
                        c[i] = (c[i] as f32 * (1.0 - k) + crust[i] as f32 * k) as u8;
                    }
                }
            }
            let i = ((y * n + x) * 4) as usize;
            px[i..i + 3].copy_from_slice(&c);
            px[i + 3] = (cov * 255.0) as u8;
        }
    }
    px
}

/// Dark tray menus, through uxtheme's unnamed SetPreferredAppMode.
fn set_menu_mode(dark: bool) {
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        if let Some(f) = GetProcAddress(lib, PCSTR(135 as *const u8)) {
            let set: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set(if dark { 2 } else { 3 });
        }
        if let Some(f) = GetProcAddress(lib, PCSTR(136 as *const u8)) {
            let flush: extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}

type Proxy = tao::event_loop::EventLoopProxy<UserEvent>;

/// How long a pop-up's close animation may take before Rust hides the
/// window itself: the longest close (240 ms at "slow") plus slack.
const POPUP_HIDE_GRACE: Duration = Duration::from_millis(420);

/// Up to three toasts show at once, each in its own glass window.
const TOAST_SLOTS: usize = 3;

struct ToastSlot {
    win: Window,
    view: WebView,
    w: i32,
    h: i32,
    /// Higher is newer; the newest sits at the bottom of the stack.
    seq: u64,
    /// Bumped on every new toast, so a replaced toast's messages are ignored.
    gen: u64,
    key: String,
    live: bool,
    sized: bool,
}

/// Where each measured toast sits: centred on the main window, the newest
/// 116 px above its bottom edge, older ones stacked above with an 8 px gap.
fn toast_places(window: &Window, zoom: f64, toasts: &[ToastSlot]) -> Vec<Option<(i32, i32)>> {
    let scale = window.scale_factor() * zoom;
    let o = window.inner_position().map(|p| (p.x, p.y)).unwrap_or((0, 0));
    let s = window.inner_size();
    let mut order: Vec<usize> = (0..toasts.len()).filter(|&i| toasts[i].live && toasts[i].sized).collect();
    order.sort_by(|a, b| toasts[*b].seq.cmp(&toasts[*a].seq));
    let gap = (8.0 * scale).round() as i32;
    let mut bottom = o.1 + s.height as i32 - (116.0 * scale).round() as i32;
    let mut out = vec![None; toasts.len()];
    for i in order {
        let t = &toasts[i];
        let y = bottom - t.h;
        out[i] = Some((o.0 + (s.width as i32 - t.w) / 2, y));
        bottom = y - gap;
    }
    out
}

/// What the window itself shows from the Appearance settings: page zoom,
/// glass strength (0 to 100) and whether the native Windows title bar is on.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    zoom: f64,
    glass: u32,
    native_bar: bool,
}

fn window_look(settings: &SettingsFile) -> Look {
    let s = settings.settings.lock().unwrap();
    let ap = s.extra.get("appearance");
    let get = |k: &str| ap.and_then(|a| a.get(k));
    let zoom = get("zoom").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.5, 2.0);
    let glass = get("colors")
        .and_then(|c| c.get("glass"))
        .and_then(Value::as_f64)
        .unwrap_or(60.0)
        .clamp(20.0, 100.0) as u32;
    let native_bar = get("titleBar").and_then(Value::as_str).unwrap_or("native") != "app";
    Look { zoom, glass, native_bar }
}

fn window_motion(settings: &SettingsFile) -> Option<f32> {
    winanim::window_scale(settings.settings.lock().unwrap().extra.get("motion"))
}

/// Shows the main window with its fade and rise. The page holds a solid
/// fill while the window moves; the glass returns once it has settled.
fn show(window: &Window, webview: &WebView, settings: &SettingsFile, proxy: &Proxy) {
    let hwnd = window.hwnd();
    if window.is_minimized() {
        window.set_minimized(false);
    }
    if !window.is_visible() || winanim::level() < 1.0 {
        let _ = webview.evaluate_script("document.documentElement.classList.add('win-moving')");
        let p = proxy.clone();
        let done = move |g| {
            let _ = p.send_event(UserEvent::WinAnimDone(g, true));
        };
        if winanim::start(hwnd, true, window_motion(settings), done).is_none() {
            winanim::cancel(hwnd, true);
            let _ = webview.evaluate_script("document.documentElement.classList.remove('win-moving')");
        }
    }
    // The house glass sheet again on every show (rice defect 94).
    popup::main_glass(hwnd, window_look(settings).glass);
    window.set_visible(true);
    window.set_focus();
    let _ = webview.evaluate_script("window.__smpHidden&&window.__smpHidden(false)");
}

fn hide(window: &Window, webview: &WebView, settings: &SettingsFile, proxy: &Proxy) {
    let _ = webview.evaluate_script("window.__smpHidden&&window.__smpHidden(true)");
    if !window.is_visible() {
        return;
    }
    let hwnd = window.hwnd();
    let _ = webview.evaluate_script("document.documentElement.classList.add('win-moving')");
    let p = proxy.clone();
    let done = move |g| {
        let _ = p.send_event(UserEvent::WinAnimDone(g, false));
    };
    if winanim::start(hwnd, false, window_motion(settings), done).is_none() {
        winanim::cancel(hwnd, false);
        window.set_visible(false);
        let _ = webview.evaluate_script("document.documentElement.classList.remove('win-moving')");
    }
}

fn save_rect(settings: &SettingsFile, window: &Window) {
    if !window.is_visible() || window.is_minimized() {
        return;
    }
    if window.is_maximized() {
        settings.update(|s| {
            if let Some(r) = s.window.as_mut() {
                r.maximized = true;
            }
        });
        return;
    }
    let Ok(p) = window.outer_position() else { return };
    let sz = window.inner_size();
    let r = settings::WindowRect { x: p.x, y: p.y, w: sz.width, h: sz.height, maximized: false };
    settings.update(|s| s.window = Some(r));
}

/// One line per file a launch hands to the player, in `open.log`: a file
/// that arrives from Explorer or a second launch leaves a trace with its
/// time, and the headless open test reads it.
fn log_open(paths: &[PathBuf]) {
    use std::io::Write;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(settings::app_dir().join("open.log"))
    {
        for p in paths {
            let _ = writeln!(f, "{now} open {}", p.to_string_lossy());
        }
    }
}

/// One line per close or quit in `close.log`, with what was in front and
/// whether the owner touched anything, so an unexpected close can be traced.
fn log_close(why: &str) {
    use std::io::Write;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let (mut fg_pid, mut idle_ms) = (0u32, 0u64);
    unsafe {
        let fg = GetForegroundWindow();
        GetWindowThreadProcessId(fg, Some(&mut fg_pid));
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        if GetLastInputInfo(&mut li).as_bool() {
            idle_ms = windows::Win32::System::SystemInformation::GetTickCount().wrapping_sub(li.dwTime) as u64;
        }
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let p = app_dir().join("close.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{now} {why} front_pid={fg_pid} own_pid={} idle_ms={idle_ms}", std::process::id());
    }
}

fn close_requested(settings: &SettingsFile, window: &Window, webview: &WebView, proxy: &Proxy, cf: &mut ControlFlow, tray: &mut Option<TrayIcon>, player: &Arc<Player>, quit: bool) {
    if !quit && settings.settings.lock().unwrap().close_to_tray {
        hide(window, webview, settings, proxy);
        return;
    }
    player.count_at_quit();
    player.save_state();
    save_rect(settings, window);
    tray.take();
    *cf = ControlFlow::Exit;
}

/// A second launch: signal the running copy to show itself.
fn signal_running_copy() {
    let name = instance::show_event_name();
    unsafe {
        if let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, &name) {
            let _ = SetEvent(h);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--selftest") {
        {
            use std::io::Write;
            let p = std::env::temp_dir().join("smp-selftest-stages.txt");
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
                let _ = writeln!(f, "main-enter");
            }
        }
        // `--selftest --no-import` stays synthetic: it never reads a Dopamine
        // database, even where one is installed.
        let code = selftest::run(!args.iter().any(|a| a == "--no-import"));
        std::process::exit(code);
    }
    if args.iter().any(|a| a == "--import-dry-run") {
        std::process::exit(migrate::dry_run_cli());
    }
    if let Some(at) = args.iter().position(|a| a == "--decode-test") {
        let files: Vec<String> =
            args[at + 1..].iter().filter(|a| !a.starts_with("--")).cloned().collect();
        std::process::exit(selftest::decode_test(&files));
    }
    if args.iter().any(|a| a == "--register-file-types") {
        std::process::exit(filetypes::register_cli());
    }
    if args.iter().any(|a| a == "--verify-file-types") {
        std::process::exit(filetypes::verify_cli());
    }
    let hidden_arg = args.iter().any(|a| a == "--hidden");
    // Everything that is not a flag is a file to open, like Explorer's
    // "Open with" passes it.
    let files: Vec<PathBuf> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(|a| PathBuf::from(a.as_str()))
        .filter(|p| p.is_file())
        .collect();

    // One copy only: a second launch hands its files to the first, or just
    // brings it forward when there are none.
    let mutex_name = instance::mutex_name();
    unsafe {
        let m = CreateMutexW(None, true, &mutex_name);
        if m.is_ok() && GetLastError() == ERROR_ALREADY_EXISTS {
            if files.is_empty() || !instance::send_files(&files) {
                signal_running_copy();
            }
            return;
        }
        std::mem::forget(m);
    }

    library::ensure_app_dirs();
    // A checked update goes in before anything opens; the next start runs it.
    update::apply_staged_on_start();
    let settings = Arc::new(SettingsFile::load(settings::settings_path()));
    net::set_api_base(&settings.settings.lock().unwrap().slskd_url);
    net::set_yt_dlp_path(settings.settings.lock().unwrap().yt_dlp_path.as_deref());
    if !settings.settings.lock().unwrap().page_flag("behaviour", "rememberPlayback", true) {
        settings.update(|s| {
            s.last_queue.clear();
            s.last_index = 0;
            s.last_track = None;
            s.last_position = 0.0;
            s.was_playing = false;
        });
    }
    let events = Events::new();
    let lib = match Library::open_or_recover(&settings::db_path(), Arc::clone(&events)) {
        Ok((l, note)) => {
            if let Some(n) = note {
                notice("Library started fresh", &n);
            }
            Arc::new(l)
        }
        Err(e) => {
            // Nothing on disk can be opened at all: say so instead of vanishing.
            fatal_box(&format!("The music library could not be opened.\n\n{e}"));
            return;
        }
    };
    let player = Player::new(Arc::clone(&events), Arc::clone(&lib), Arc::clone(&settings));
    online::register_player(&player);
    smtc::register_player(&player);
    let smtc = Arc::new(Mutex::new(Smtc::new()));
    smtc::register_worker(&smtc);
    let discord = {
        let config = settings.settings.lock().unwrap();
        Arc::new(Mutex::new(discord::Discord::new(config.discord_enabled)))
    };
    {
        let smtc = Arc::clone(&smtc);
        let discord = Arc::clone(&discord);
        let latest = Arc::new(Mutex::new(Value::Null));
        events.set_player_state_sink(Arc::new(move |name, payload| {
            let mut state = latest.lock().unwrap();
            if name == "player.state" {
                *state = payload.clone();
            } else {
                state["position"] = payload["position"].clone();
                state["duration"] = payload["duration"].clone();
            }
            smtc.lock().unwrap().update(&state);
            discord.lock().unwrap().update(&state);
        }));
    }
    let watcher = library::Library::start_watcher(Arc::clone(&lib));
    // Songs added while the app was closed show up on their own.
    {
        let lib = Arc::clone(&lib);
        let ev = Arc::clone(&events);
        std::thread::Builder::new()
            .name("startup-rescan".into())
            .spawn(move || lib.rescan(&ev))
            .ok();
    }
    let app = Arc::new(App {
        settings: Arc::clone(&settings),
        events: Arc::clone(&events),
        lib: Arc::clone(&lib),
        player: Arc::clone(&player),
        smtc,
        discord,
        scrobbler: Scrobbler::new(Arc::clone(&settings)),
        online: Arc::new(Online::new(
            Arc::clone(&events),
            Arc::clone(&settings),
            Arc::clone(&lib),
            watcher.clone(),
        )),
        watcher,
    });
    online::sweep_leftovers();
    app.online.start_covers();

    // The one-time Dopamine import, when this library is still empty (step 3).
    {
        let app2 = Arc::clone(&app);
        std::thread::Builder::new()
            .name("import".into())
            .spawn(move || migrate::maybe_import(&app2))
            .ok();
    }

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    events.attach(event_loop.create_proxy());
    {
        let p = event_loop.create_proxy();
        TrayIconEvent::set_event_handler(Some(move |e| {
            let _ = p.send_event(UserEvent::Tray(e));
        }));
    }
    {
        let p = event_loop.create_proxy();
        MenuEvent::set_event_handler(Some(move |e| {
            let _ = p.send_event(UserEvent::Menu(e));
        }));
    }

    let start_hidden = hidden_arg || settings.settings.lock().unwrap().start_hidden;
    let dark = true;
    set_menu_mode(dark);

    let mut wb = WindowBuilder::new()
        .with_title("Seamless Music Player")
        .with_inner_size(LogicalSize::new(1200.0, 800.0))
        .with_min_inner_size(LogicalSize::new(760.0, 560.0))
        .with_transparent(true)
        .with_visible(false)
        .with_window_icon(Icon::from_rgba(icon_rgba(64), 64, 64).ok());
    if let Some(r) = settings.settings.lock().unwrap().window {
        let on_screen = event_loop.available_monitors().any(|m| {
            let (mp, ms) = (m.position(), m.size());
            let (x, y) = (r.x + 80, r.y + 16);
            x >= mp.x && x < mp.x + ms.width as i32 && y >= mp.y && y < mp.y + ms.height as i32
        });
        if on_screen && r.w >= 760 && r.h >= 560 {
            wb = wb
                .with_position(PhysicalPosition::new(r.x, r.y))
                .with_inner_size(PhysicalSize::new(r.w, r.h))
                .with_maximized(r.maximized);
        }
    }
    let mut look = window_look(&settings);
    let window = wb.with_decorations(look.native_bar).build(&event_loop).expect("window");
    popup::main_glass(window.hwnd(), look.glass);

    let data_dir = app_dir().join("WebView2");
    let mut ctx = wry::WebContext::new(Some(data_dir));
    let ipc_proxy = event_loop.create_proxy();
    let load_proxy = event_loop.create_proxy();
    let webview = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_url("smp://app/index.html")
        .with_transparent(true)
        .with_devtools(false)
        .with_default_context_menus(false)
        .with_hotkeys_zoom(false)
        .with_asynchronous_custom_protocol("smp".into(), move |_, req: Request<Vec<u8>>, out| {
            worker::serve(req.uri().path(), out);
        })
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::Ipc(req.into_body()));
        })
        .with_on_page_load_handler(move |ev, _| {
            if matches!(ev, wry::PageLoadEvent::Finished) {
                let _ = load_proxy.send_event(UserEvent::Loaded);
            }
        })
        .with_navigation_handler(move |url| app_nav_ok(&url))
        .build(&window)
        .expect("webview");
    if let Err(e) = dropped::listen(&webview, event_loop.create_proxy()) {
        eprintln!("dragging files in is off: {e}");
    }

    // The warm pop-up window: hidden, owned by the main window, no taskbar
    // entry, real acrylic. It shares the main webview's browser process.
    let popup_window = WindowBuilder::new()
        .with_title("Seamless Music Player Popup")
        .with_decorations(false)
        .with_transparent(true)
        .with_visible(false)
        .with_resizable(false)
        .with_inner_size(PhysicalSize::new(240u32, 120u32))
        .with_skip_taskbar(true)
        .with_owner_window(window.hwnd())
        // No tao shadow: with it tao keeps an 8px resize border inside the
        // window on the left, right and bottom, so the page sat 8px right of
        // the glass and lost its right and bottom edge (owner bug, 2026-12-03).
        .with_undecorated_shadow(false)
        .build(&event_loop)
        .expect("popup window");
    popup::glass(popup_window.hwnd(), popup::TINT);
    // Menus must never activate: taking focus flips Win32 focus into the
    // WebView2 child, which fires Focused(false) on this window and closed
    // every menu the instant it opened (owner bug, 2026-11-25).
    popup::make_no_activate(popup_window.hwnd());
    popup::strip_frame(popup_window.hwnd());
    let popup_ipc = event_loop.create_proxy();
    let popup_view = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_url("smp://app/index.html?popup=1")
        .with_transparent(true)
        .with_devtools(false)
        .with_default_context_menus(false)
        .with_hotkeys_zoom(false)
        .with_asynchronous_custom_protocol("smp".into(), move |_, req: Request<Vec<u8>>, out| {
            worker::serve(req.uri().path(), out);
        })
        .with_ipc_handler(move |req| {
            let _ = popup_ipc.send_event(UserEvent::PopupIpc(req.into_body()));
        })
        .with_navigation_handler(move |url| app_nav_ok(&url))
        .build(&popup_window)
        .expect("popup webview");
    let mut pending = popup::Pending::default();
    let mut popup_kind = String::new();

    // The toast windows: one glass window per toast, so nothing but the
    // toast itself is ever glass (no sheet between two stacked toasts).
    // Never takes focus; the stack sits above the playback bar in the
    // middle of the main window, newest at the bottom.
    let mut toasts: Vec<ToastSlot> = Vec::new();
    for slot in 0..TOAST_SLOTS {
        let win = WindowBuilder::new()
            .with_title("Seamless Music Player Toast")
            .with_decorations(false)
            .with_transparent(true)
            .with_visible(false)
            .with_resizable(false)
            .with_focused(false)
            .with_inner_size(PhysicalSize::new(260u32, 60u32))
            .with_skip_taskbar(true)
            .with_owner_window(window.hwnd())
            .with_undecorated_shadow(false)
            .build(&event_loop)
            .expect("toast window");
        popup::make_no_activate(win.hwnd());
        popup::glass(win.hwnd(), popup::TINT);
        popup::strip_frame(win.hwnd());
        let toast_ipc = event_loop.create_proxy();
        let view = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_url(format!("smp://app/index.html?toast=1&slot={slot}"))
            .with_transparent(true)
            .with_devtools(false)
            .with_default_context_menus(false)
            .with_hotkeys_zoom(false)
            .with_asynchronous_custom_protocol("smp".into(), move |_, req: Request<Vec<u8>>, out| {
                worker::serve(req.uri().path(), out);
            })
            .with_ipc_handler(move |req| {
                let _ = toast_ipc.send_event(UserEvent::ToastIpc(req.into_body()));
            })
            .with_navigation_handler(move |url| app_nav_ok(&url))
            .build(&win)
            .expect("toast webview");
        toasts.push(ToastSlot { win, view, w: 0, h: 0, seq: 0, gen: 0, key: String::new(), live: false, sized: false });
    }
    let mut toast_seq: u64 = 0;

    for v in [&webview, &popup_view].into_iter().chain(toasts.iter().map(|s| &s.view)) {
        let _ = v.zoom(look.zoom);
    }
    // After a resize the main window's glass is set again once the size
    // settles, so no part of it keeps the old size's sheet.
    let mut glass_at: Option<Instant> = None;
    let mut glass_size: (u32, u32) = (0, 0);

    let mut tray: Option<TrayIcon> = None;
    let item_show = MenuItem::with_id("show", "Show", true, None);
    let item_toggle = MenuItem::with_id("toggle", "Play", true, None);
    let item_next = MenuItem::with_id("next", "Next", true, None);
    let item_prev = MenuItem::with_id("prev", "Previous", true, None);
    let item_quit = MenuItem::with_id("quit", "Quit", true, None);
    let mut shown_once = false;
    let mut rect_dirty = false;
    let mut last_sync = Instant::now() - Duration::from_secs(10);

    // The show-event listener: a second launch wakes this window.
    {
        let p = event_loop.create_proxy();
        std::thread::Builder::new().name("single-instance".into()).spawn(move || unsafe {
            let name = instance::show_event_name();
            if let Ok(h) = CreateEventW(None, false, false, &name) {
                loop {
                    if WaitForSingleObject(h, 0xFFFFFFFF) == WAIT_OBJECT_0 {
                        let _ = p.send_event(UserEvent::Show);
                    }
                }
            }
        }).ok();
    }

    // The open-files listener: a second launch hands its files over here.
    {
        let p = event_loop.create_proxy();
        std::thread::Builder::new().name("open-pipe".into()).spawn(move || {
            instance::serve(move |paths| {
                let _ = p.send_event(UserEvent::OpenFiles(paths));
            });
        }).ok();
    }

    let anim_proxy = event_loop.create_proxy();
    let mut initial_files = files;
    worker::MAIN_HWND.store(window.hwnd(), std::sync::atomic::Ordering::Relaxed);
    let workers = worker::Workers::start(&app);
    event_loop.run(move |event, _, cf| {
        let now = Instant::now();
        let mut wake = now + Duration::from_millis(1000);
        if glass_at.is_some_and(|t| now >= t) {
            glass_at = None;
            if window.is_visible() && !window.is_minimized() {
                popup::main_glass(window.hwnd(), look.glass);
            }
        }
        for t in [pending.reveal_at, pending.hide_by, glass_at].into_iter().flatten() {
            wake = wake.min(t.max(now));
        }
        *cf = ControlFlow::WaitUntil(wake);
        let _keep = &ctx;
        // The pop-up page never said it painted: show it anyway.
        if pending.reveal_at.is_some_and(|t| now >= t) {
            pending.reveal_at = None;
            popup::set_alpha(popup_window.hwnd(), None);
        }
        // The page never finished its close: hide the window now, reset the
        // page and tell the main page, so no invisible menu stays behind.
        if pending.hide_by.is_some_and(|t| now >= t) {
            pending.hide_by = None;
            pending.reveal_at = None;
            pending.visible = false;
            popup::hide_window(popup_window.hwnd());
            popup::set_alpha(popup_window.hwnd(), None);
            let _ = popup_view.evaluate_script("window.__smpPopup&&window.__smpPopup.reset()");
            if pending.open {
                pending.open = false;
                events.emit("popup.closed", json!({ "token": pending.token }));
            }
        }
        // Bars are only worked out while someone can see them.
        let seen = window.is_visible() && !window.is_minimized();
        player.set_window_seen(seen);
        match event {
            Event::NewEvents(StartCause::Init) => {
                let menu = Menu::new();
                let _ = menu.append_items(&[
                    &item_show,
                    &PredefinedMenuItem::separator(),
                    &item_toggle,
                    &item_next,
                    &item_prev,
                    &PredefinedMenuItem::separator(),
                    &item_quit,
                ]);
                tray = TrayIconBuilder::new()
                    .with_menu(Box::new(menu))
                    .with_menu_on_left_click(false)
                    .with_tooltip("Seamless Music Player")
                    .with_icon(tray_icon::Icon::from_rgba(icon_rgba(32), 32, 32).expect("icon"))
                    .build()
                    .ok();
            }
            Event::UserEvent(UserEvent::Loaded) => {
                if !shown_once {
                    shown_once = true;
                    if !start_hidden {
                        show(&window, &webview, &settings, &anim_proxy);
                    } else {
                        let _ = webview.evaluate_script("window.__smpHidden&&window.__smpHidden(true)");
                    }
                }
                if !initial_files.is_empty() {
                    // Opening a file is an explicit act: show the window
                    // unless the launch said --hidden.
                    if !hidden_arg {
                        show(&window, &webview, &settings, &anim_proxy);
                    }
                    log_open(&initial_files);
                    workers.send(worker::Job::Open(std::mem::take(&mut initial_files)));
                }
            }
            Event::UserEvent(UserEvent::OpenFiles(paths)) => {
                if !hidden_arg && (!window.is_visible() || window.is_minimized()) {
                    show(&window, &webview, &settings, &anim_proxy);
                }
                log_open(&paths);
                workers.send(worker::Job::Open(paths));
            }
            Event::UserEvent(UserEvent::DroppedFiles(paths)) => workers.send(worker::Job::Dropped(paths)),
            Event::UserEvent(UserEvent::WinAnimDone(gen, opened)) => {
                let hwnd = window.hwnd();
                if winanim::finish(hwnd, gen, opened) {
                    if !opened {
                        window.set_visible(false);
                        winanim::after_hide(hwnd);
                    } else {
                        // Dropping the fade layer resets the window's blur,
                        // which left the page flat after every open.
                        popup::main_glass(hwnd, look.glass);
                    }
                    let _ = webview.evaluate_script("document.documentElement.classList.remove('win-moving')");
                }
            }
            Event::UserEvent(UserEvent::Show) => show(&window, &webview, &settings, &anim_proxy),
            Event::UserEvent(UserEvent::Quit) => {
                log_close("quit-event");
                close_requested(&settings, &window, &webview, &anim_proxy, cf, &mut tray, &player, true);
            }
            Event::UserEvent(UserEvent::Tray(TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            })) => {
                if window.is_visible() && !window.is_minimized() {
                    hide(&window, &webview, &settings, &anim_proxy);
                } else {
                    show(&window, &webview, &settings, &anim_proxy);
                }
            }
            Event::UserEvent(UserEvent::Tray(_)) => {}
            Event::UserEvent(UserEvent::Menu(e)) => match e.id.0.as_str() {
                "show" => show(&window, &webview, &settings, &anim_proxy),
                "toggle" => workers.send(worker::Job::Toggle),
                "next" => workers.send(worker::Job::Next),
                "prev" => workers.send(worker::Job::Prev),
                "quit" => {
                    log_close("tray-quit");
                    close_requested(&settings, &window, &webview, &anim_proxy, cf, &mut tray, &player, true);
                }
                _ => {}
            },
            Event::UserEvent(UserEvent::Ipc(msg)) => {
                let v: Value = serde_json::from_str(&msg).unwrap_or(Value::Null);
                let id = v["id"].as_u64().unwrap_or(0);
                let cmd = v["cmd"].as_str().unwrap_or("").to_string();
                if cmd.is_empty() {
                    // Dropped files arrive as their own message, read in dropped.rs.
                    if v.get("dropped").is_some() {
                        return;
                    }
                    reply(&events, id, false, Value::from("empty command"));
                    return;
                }
                // window.* commands need the window itself; the rest dispatch.
                match cmd.as_str() {
                    "window.minimize" => {
                        if settings.settings.lock().unwrap().minimize_to_tray {
                            hide(&window, &webview, &settings, &anim_proxy);
                        } else {
                            window.set_minimized(true);
                        }
                        reply(&events, id, true, json!({ "ok": true }));
                    }
                    "window.maximize" => {
                        window.set_maximized(!window.is_maximized());
                        reply(&events, id, true, json!({ "ok": true }));
                    }
                    "window.close" => {
                        reply(&events, id, true, json!({ "ok": true }));
                        log_close("page-close-button");
                        close_requested(&settings, &window, &webview, &anim_proxy, cf, &mut tray, &player, false);
                    }
                    "window.startDrag" => {
                        let _ = window.drag_window();
                        reply(&events, id, true, json!({ "ok": true }));
                    }
                    // The app's own title bar: resize from the page's edge strips.
                    "window.startResize" => {
                        use tao::window::ResizeDirection as R;
                        let dir = match v["args"]["dir"].as_str().unwrap_or("") {
                            "n" => Some(R::North),
                            "s" => Some(R::South),
                            "e" => Some(R::East),
                            "w" => Some(R::West),
                            "ne" => Some(R::NorthEast),
                            "nw" => Some(R::NorthWest),
                            "se" => Some(R::SouthEast),
                            "sw" => Some(R::SouthWest),
                            _ => None,
                        };
                        if let Some(d) = dir {
                            let _ = window.drag_resize_window(d);
                        }
                        reply(&events, id, true, json!({ "ok": true }));
                    }
                    "popup.open" => {
                        let args = &v["args"];
                        let origin = window.inner_position().map(|p| (p.x, p.y)).unwrap_or((0, 0));
                        if pending.open {
                            events.emit("popup.closed", json!({ "token": pending.token }));
                        }
                        let was_visible = pending.visible;
                        pending = popup::Pending {
                            token: args["token"].as_str().unwrap_or("").to_string(),
                            anchor: popup::anchor_to_screen(args, origin, window.scale_factor() * look.zoom),
                            placement: args["placement"].as_str().unwrap_or("below").to_string(),
                            open: true,
                            visible: was_visible,
                            ..Default::default()
                        };
                        popup_kind = args["kind"].as_str().unwrap_or("menu").to_string();
                        // A menu replacing an open one starts from hidden, so the
                        // old surface never shows at the new size.
                        if was_visible {
                            popup::hide_window(popup_window.hwnd());
                            pending.visible = false;
                        }
                        let mut payload = args.clone();
                        // The desktop's corner radius in the pop-up page's own CSS
                        // pixels, so the drawn edge sits on the window's rounding.
                        payload["radius"] = json!(popup::corner_radius() as f64 / look.zoom);
                        let _ = popup_view.evaluate_script(&format!(
                            "window.__smpPopup&&window.__smpPopup.render({payload})"
                        ));
                        reply(&events, id, true, json!({ "ok": true }));
                    }
                    "popup.close" => {
                        let _ = popup_view.evaluate_script("window.__smpPopup&&window.__smpPopup.hide()");
                        pending.hide_by.get_or_insert(Instant::now() + POPUP_HIDE_GRACE);
                        reply(&events, id, true, json!({ "ok": true }));
                    }
                    "popup.key" => {
                        // The pop-up never takes focus, so the main page forwards keys.
                        let key = serde_json::to_string(&v["args"]["key"])
                            .unwrap_or_else(|_| "\"\"".to_string());
                        let _ = popup_view.evaluate_script(&format!(
                            "window.__smpPopup&&window.__smpPopup.key({key})"
                        ));
                        reply(&events, id, true, json!({ "ok": true }));
                    }
                    "toast.show" => {
                        // No toast over a hidden or minimised window.
                        if window.is_visible() && !window.is_minimized() {
                            // The toast's ring sits on the window's own rounding,
                            // which is the desktop's live corner radius.
                            let mut args = v["args"].clone();
                            args["radius"] = json!(popup::corner_radius() as f64 / look.zoom);
                            // Same key: that toast is replaced in place. Else a free
                            // window, else the oldest one is reused.
                            let key = args["key"].as_str().unwrap_or("").to_string();
                            let i = toasts.iter().position(|s| s.live && !key.is_empty() && s.key == key)
                                .or_else(|| toasts.iter().position(|s| !s.live))
                                .unwrap_or_else(|| {
                                    (0..toasts.len()).min_by_key(|&i| toasts[i].seq).unwrap_or(0)
                                });
                            toast_seq += 1;
                            let s = &mut toasts[i];
                            s.seq = toast_seq;
                            s.gen += 1;
                            s.key = key;
                            s.live = true;
                            args["gen"] = json!(s.gen);
                            let _ = s.view.evaluate_script(&format!(
                                "window.__smpToast&&window.__smpToast.add({args})"
                            ));
                        }
                        reply(&events, id, true, json!({ "ok": true }));
                    }
                    _ => {
                        let args = v["args"].clone();
                        workers.send(worker::Job::Page { id, cmd, args, popup: false });
                    }
                }
            }
            Event::UserEvent(UserEvent::LookChanged) => {
                // Zoom, glass strength and the title bar act on the windows.
                let next = window_look(&settings);
                if next != look {
                    if next.zoom != look.zoom {
                        for v in [&webview, &popup_view].into_iter().chain(toasts.iter().map(|s| &s.view)) {
                            let _ = v.zoom(next.zoom);
                        }
                    }
                    if next.native_bar != look.native_bar {
                        window.set_decorations(next.native_bar);
                    }
                    if next.glass != look.glass || next.native_bar != look.native_bar {
                        popup::main_glass(window.hwnd(), next.glass);
                    }
                    look = next;
                }
            }
            Event::UserEvent(UserEvent::PopupIpc(msg)) => {
                let v: Value = serde_json::from_str(&msg).unwrap_or(Value::Null);
                let args = &v["args"];
                let token = pending.token.clone();
                match v["cmd"].as_str().unwrap_or("") {
                    // The page measured its surface: size, place, show.
                    "popup.size" if pending.open && pending.hide_by.is_none() => {
                        let scale = popup_window.scale_factor() * look.zoom;
                        let w = (args["w"].as_f64().unwrap_or(240.0) * scale).ceil() as i32;
                        let h = (args["h"].as_f64().unwrap_or(120.0) * scale).ceil() as i32;
                        let gap = (4.0 * scale).round() as i32;
                        let (x, y) = popup::place(pending.anchor, (w, h), &pending.placement, gap);
                        popup_window.set_inner_size(PhysicalSize::new(w as u32, h as u32));
                        popup_window.set_outer_position(PhysicalPosition::new(x, y));
                        let _ = popup_view.set_bounds(wry::Rect {
                            position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                            size: wry::dpi::PhysicalSize::new(w as u32, h as u32).into(),
                        });
                        if pending.visible {
                            // A drill-down sub-menu changed the size: just refit.
                            popup::show_at_no_activate(popup_window.hwnd(), x, y, w, h);
                        } else {
                            // Shown at alpha 0 until the page has painted at this
                            // size, so the edge never shows half drawn.
                            popup::glass(popup_window.hwnd(), popup::TINT);
                            popup::set_alpha(popup_window.hwnd(), Some(0));
                            if popup_kind == "dialog" {
                                popup::show_at_active(popup_window.hwnd(), x, y, w, h);
                                let _ = popup_view.focus();
                            } else {
                                popup::show_at_no_activate(popup_window.hwnd(), x, y, w, h);
                            }
                            pending.visible = true;
                            pending.reveal_at = Some(Instant::now() + Duration::from_millis(150));
                            let _ = popup_view.evaluate_script("window.__smpPopup&&window.__smpPopup.shown()");
                        }
                    }
                    "popup.painted" => {
                        if args["token"].as_str() == Some(pending.token.as_str()) && pending.reveal_at.is_some() {
                            pending.reveal_at = None;
                            popup::set_alpha(popup_window.hwnd(), None);
                        }
                    }
                    "popup.pick" => {
                        let mut out = args.clone();
                        out["token"] = Value::from(token);
                        events.emit("popup.picked", out);
                        let _ = popup_view.evaluate_script("window.__smpPopup&&window.__smpPopup.hide()");
                        pending.hide_by.get_or_insert(Instant::now() + POPUP_HIDE_GRACE);
                    }
                    "popup.close" => {
                        let _ = popup_view.evaluate_script("window.__smpPopup&&window.__smpPopup.hide()");
                        pending.hide_by.get_or_insert(Instant::now() + POPUP_HIDE_GRACE);
                    }
                    // The close animation finished.
                    "popup.hidden" => {
                        // A replaced pop-up's stale close still arrives: only hide the
                        // window when the token still names the pop-up that is open.
                        let tok = args["token"].as_str().unwrap_or("");
                        if !pending.open || tok == pending.token {
                            popup::hide_window(popup_window.hwnd());
                            popup::set_alpha(popup_window.hwnd(), None);
                            pending.visible = false;
                            pending.hide_by = None;
                            pending.reveal_at = None;
                            if pending.open {
                                pending.open = false;
                                events.emit("popup.closed", json!({ "token": token }));
                            }
                        }
                    }
                    "window.startDrag" => {
                        let _ = popup_window.drag_window();
                    }
                    cmd if !cmd.is_empty() => {
                        // A dialog asking for data: answer straight into the pop-up page.
                        let id = v["id"].as_u64().unwrap_or(0);
                        workers.send(worker::Job::Page { id, cmd: cmd.into(), args: args.clone(), popup: true });
                    }
                    _ => {}
                }
            }
            Event::UserEvent(UserEvent::ToastIpc(msg)) => {
                let v: Value = serde_json::from_str(&msg).unwrap_or(Value::Null);
                let args = &v["args"];
                let slot = args["slot"].as_u64().unwrap_or(0) as usize;
                // A message from a toast that has since been replaced is ignored.
                let current = toasts.get(slot).is_some_and(|s| args["gen"].as_u64() == Some(s.gen));
                match v["cmd"].as_str().unwrap_or("") {
                    // The toast page measured itself: take its place in the stack.
                    "toast.size" if current => {
                        let scale = window.scale_factor() * look.zoom;
                        let w = (args["w"].as_f64().unwrap_or(260.0) * scale).ceil() as i32;
                        let h = (args["h"].as_f64().unwrap_or(60.0) * scale).ceil() as i32;
                        toasts[slot].w = w;
                        toasts[slot].h = h;
                        toasts[slot].sized = true;
                        let _ = toasts[slot].view.set_bounds(wry::Rect {
                            position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                            size: wry::dpi::PhysicalSize::new(w as u32, h as u32).into(),
                        });
                        let places = toast_places(&window, look.zoom, &toasts);
                        for (i, p) in places.iter().enumerate() {
                            if let Some((x, y)) = p {
                                if i != slot && toasts[i].win.is_visible() {
                                    popup::move_no_activate(toasts[i].win.hwnd(), *x, *y);
                                }
                            }
                        }
                        let (x, y) = places[slot].unwrap_or((0, 0));
                        // The whole window fades with the words, so its glass
                        // never shows as an empty box first.
                        let open_ms = args["fade"].as_u64().unwrap_or(0) as u32;
                        let hw = toasts[slot].win.hwnd();
                        if !toasts[slot].win.is_visible() {
                            popup::glass(hw, popup::TINT);
                            popup::fade(hw, 0, 0);
                            popup::show_at_no_activate(hw, x, y, w, h);
                            popup::fade(hw, 255, open_ms);
                        } else {
                            popup::show_at_no_activate(hw, x, y, w, h);
                            if popup::fade_level(hw) < 255 {
                                popup::fade(hw, 255, open_ms);
                            }
                        }
                        let _ = toasts[slot].view.evaluate_script("window.__smpToast&&window.__smpToast.shown()");
                    }
                    // A toast's button (Undo) was pressed: the main page runs it.
                    "toast.action" => {
                        if let Some(a) = args["actionId"].as_str() {
                            events.emit("toast.action", json!({ "actionId": a }));
                        }
                    }
                    // The toast started to close: its window fades out with it.
                    "toast.fade" if current => {
                        popup::fade(toasts[slot].win.hwnd(), 0, args["ms"].as_u64().unwrap_or(0) as u32)
                    }
                    "toast.hidden" if current => {
                        let hw = toasts[slot].win.hwnd();
                        popup::hide_window(hw);
                        popup::fade(hw, 0, 0);
                        toasts[slot].live = false;
                        toasts[slot].sized = false;
                        // The toasts above slide down into the gap.
                        let places = toast_places(&window, look.zoom, &toasts);
                        for (i, p) in places.iter().enumerate() {
                            if let Some((x, y)) = p {
                                if toasts[i].win.is_visible() {
                                    popup::move_no_activate(toasts[i].win.hwnd(), *x, *y);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::UserEvent(UserEvent::Emit(script)) => {
                let _ = webview.evaluate_script(&script);
            }
            Event::UserEvent(UserEvent::PopupEmit(script)) => {
                let _ = popup_view.evaluate_script(&script);
            }
            Event::WindowEvent { window_id, event: WindowEvent::Focused(true), .. }
                if window_id == window.id() =>
            {
                // Nothing to redo: the glass holds through focus changes, and
                // rebuilding it here flashed the whole window on every click
                // into or out of the app (owner, 2026-12-12).
            }
            Event::WindowEvent { window_id, event: WindowEvent::Focused(false), .. }
                if window_id == window.id() =>
            {
                // Clicking into another app closes menus; dialogs stay.
                if pending.open && popup_kind != "dialog" {
                    let _ = popup_view.evaluate_script("window.__smpPopup&&window.__smpPopup.hide()");
                    pending.hide_by.get_or_insert(Instant::now() + POPUP_HIDE_GRACE);
                }
            }
            Event::WindowEvent { window_id, event: WindowEvent::Focused(false), .. }
                if window_id == popup_window.id() =>
            {
                // Menus and lists close when they lose focus; dialogs stay.
                if pending.open && popup_kind != "dialog" {
                    let _ = popup_view.evaluate_script("window.__smpPopup&&window.__smpPopup.hide()");
                    pending.hide_by.get_or_insert(Instant::now() + POPUP_HIDE_GRACE);
                }
            }
            Event::WindowEvent { window_id, .. } if window_id == popup_window.id() => {}
            Event::WindowEvent { window_id, .. } if toasts.iter().any(|s| s.win.id() == window_id) => {}
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                log_close("window-close-message");
                close_requested(&settings, &window, &webview, &anim_proxy, cf, &mut tray, &player, false);
            }
            Event::WindowEvent { event: WindowEvent::Moved(_), .. } => {
                rect_dirty = true;
                for s in &toasts {
                    let _ = s.view.evaluate_script("window.__smpToast&&window.__smpToast.clear()");
                }
                if pending.open && popup_kind != "dialog" {
                    let _ = popup_view.evaluate_script("window.__smpPopup&&window.__smpPopup.hide()");
                    pending.hide_by.get_or_insert(Instant::now() + POPUP_HIDE_GRACE);
                }
            }
            Event::WindowEvent { event: WindowEvent::Resized(size), .. } => {
                // The Windows bar's own minimise button: off to the tray when asked.
                if window.is_minimized() && window.is_visible() && settings.settings.lock().unwrap().minimize_to_tray {
                    let _ = webview.evaluate_script("window.__smpHidden&&window.__smpHidden(true)");
                    window.set_visible(false);
                }
                rect_dirty = true;
                // Only a real size change rebuilds the glass, so the frame
                // redraw that rebuild asks for cannot start another one.
                if glass_size != (size.width, size.height) {
                    glass_size = (size.width, size.height);
                    glass_at = Some(Instant::now() + Duration::from_millis(250));
                }
                let _ = webview.set_bounds(wry::Rect {
                    position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                    size: wry::dpi::PhysicalSize::new(size.width, size.height).into(),
                });
                let _ = size;
            }
            Event::LoopDestroyed => {
                app.online.shutdown();
                app.smtc.lock().unwrap().shutdown();
                app.discord.lock().unwrap().shutdown();
            }
            Event::MainEventsCleared => {}
            _ => {}
        }
        if last_sync.elapsed() >= Duration::from_millis(1000) {
            last_sync = Instant::now();
            if rect_dirty {
                rect_dirty = false;
                save_rect(&settings, &window);
            }
            if let Some(tr) = tray.as_ref() {
                let playing = player.state_json()["playing"].as_bool().unwrap_or(false);
                let label = if playing { "Pause" } else { "Play" };
                item_toggle.set_text(label);
                let _ = tr.set_tooltip(Some("Seamless Music Player"));
            }
        }
    });
}
