//! SMTC: Windows System Media Transport Controls. Media keys and the
//! Windows flyout show title, artist, album and artwork, and their play,
//! pause, next and previous buttons drive the player. The worker thread
//! owns the WinRT objects; Smtc itself only carries the latest state, so
//! it stays safe inside main.rs's Mutex. main.rs registers the player before
//! creating the SMTC worker.

use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use windows::core::HSTRING;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::StorageFile;

/// The player hands itself over here; smtc.rs owns this registry so the
/// button handler can reach the player without touching main.rs.
static PLAYER: OnceLock<Weak<crate::player::Player>> = OnceLock::new();

pub fn register_player(p: &Arc<crate::player::Player>) {
    let _ = PLAYER.set(Arc::downgrade(p));
}

/// main.rs hands the live Smtc over here, so the player can feed state
/// without knowing about main.rs's App (nothing else called update, which
/// left the flyout blank and media keys dead, 2026-11-25).
static WORKER: OnceLock<Weak<Mutex<Smtc>>> = OnceLock::new();

pub fn register_worker(s: &Arc<Mutex<Smtc>>) {
    let _ = WORKER.set(Arc::downgrade(s));
}

/// The player calls this with every state push.
pub fn feed(state: &Value) {
    if let Some(s) = WORKER.get().and_then(|w| w.upgrade()) {
        s.lock().unwrap().update(state);
    }
}

/// Latest state from the player plus the stop flag.
struct Latest {
    state: Mutex<Option<Value>>,
}

pub struct Smtc {
    latest: Arc<Latest>,
    stop: Arc<AtomicBool>,
}

impl Smtc {
    pub fn new() -> Smtc {
        let latest = Arc::new(Latest { state: Mutex::new(None) });
        let stop = Arc::new(AtomicBool::new(false));
        let w = Worker {
            latest: Arc::clone(&latest),
            stop: Arc::clone(&stop),
        };
        std::thread::Builder::new()
            .name("smp-smtc".into())
            .spawn(move || worker(w))
            .ok();
        Smtc { latest, stop }
    }

    /// Push the current player state. Position changes are throttled by
    /// the worker, so this can be called as often as player.state fires.
    pub fn update(&self, state: &Value) {
        *self.latest.state.lock().unwrap() = Some(state.clone());
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Worker {
    latest: Arc<Latest>,
    stop: Arc<AtomicBool>,
}

fn worker(w: Worker) {
    // Everything WinRT happens on this one thread, in the MTA.
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
    }

    let Some((smtc, _player)) = attach() else { return };

    // Media keys and flyout buttons drive the player through the registry.
    let handler = {
        TypedEventHandler::new(move |_: &Option<SystemMediaTransportControls>,
                                    args: &Option<SystemMediaTransportControlsButtonPressedEventArgs>|
              -> windows::core::Result<()> {
            let Some(args) = args else { return Ok(()) };
            let button = match args.Button() {
                Ok(b) => b,
                Err(_) => return Ok(()),
            };
            if let Some(p) = PLAYER.get().and_then(|w| w.upgrade()) {
                match button {
                    windows::Media::SystemMediaTransportControlsButton::Play => {
                        if !p.state_json()["playing"].as_bool().unwrap_or(false) {
                            let _ = p.toggle();
                        }
                    }
                    windows::Media::SystemMediaTransportControlsButton::Pause => {
                        if p.state_json()["playing"].as_bool().unwrap_or(false) {
                            let _ = p.toggle();
                        }
                    }
                    windows::Media::SystemMediaTransportControlsButton::Next => {
                        let _ = p.next();
                    }
                    windows::Media::SystemMediaTransportControlsButton::Previous => {
                        let _ = p.prev();
                    }
                    _ => {}
                }
                p.push_state();
            }
            Ok(())
        })
    };
    let _ = smtc.ButtonPressed(&handler);
    // Controls taken for a window start switched off: without this Windows
    // never lists the player, so media keys and the flyout ignore it.
    let _ = smtc.SetIsEnabled(true);
    let _ = smtc.SetIsPlayEnabled(true);
    let _ = smtc.SetIsPauseEnabled(true);
    let _ = smtc.SetIsNextEnabled(true);
    let _ = smtc.SetIsPreviousEnabled(true);

    // Push loop: metadata on change, position every second while playing.
    let mut last_key = String::new();
    let mut last_push = std::time::Instant::now() - Duration::from_secs(2);
    loop {
        if w.stop.load(Ordering::Relaxed) {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
        let state = w.latest.state.lock().unwrap().clone();
        let Some(state) = state else { continue };
        let playing = state["playing"].as_bool().unwrap_or(false);
        let title = state["track"]["title"].as_str().unwrap_or("");
        // The track JSON carries `artists` as an array; older code read a
        // singular `artist` that never exists, so the flyout showed no artist.
        let artist = state["track"]["artists"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(", "))
            .filter(|s| !s.is_empty())
            .or_else(|| state["track"]["artist"].as_str().map(String::from))
            .unwrap_or_default();
        let album = state["track"]["album"].as_str().unwrap_or("");
        let art = state["track"]["artworkId"].as_str().unwrap_or("");
        let pos = state["position"].as_f64().unwrap_or(0.0);
        let dur = state["duration"].as_f64().unwrap_or(0.0);

        let key = format!("{title}|{artist}|{album}|{art}|{playing}");
        if key != last_key {
            last_key = key.clone();
            if push_metadata(&smtc, title, &artist, album, art, playing).is_err() {
                break; // the control is gone (window closed); stop pushing
            }
            last_push = std::time::Instant::now() - Duration::from_secs(2);
        } else if playing && last_push.elapsed() >= Duration::from_secs(1) {
            last_push = std::time::Instant::now();
            let _ = push_timeline(&smtc, pos, dur);
        }
    }
    // Leave the flyout in a stopped state on the way out.
    let _ = smtc.SetPlaybackStatus(MediaPlaybackStatus::Stopped);
}

/// The SMTC control for the main window, or from a hidden media player
/// when the window was not found.
/// The control surface: a hidden media player whose SMTC is ours. This
/// Windows build refuses the direct GetForWindow route for our window
/// (0x80004002, 2026-11-25), so the flyout binds to the hidden player
/// instead: it carries our metadata and its buttons drive our player.
fn attach() -> Option<(SystemMediaTransportControls, windows::Media::Playback::MediaPlayer)> {
    // The player object must outlive the session: the worker keeps it.
    if let Ok(player) = windows::Media::Playback::MediaPlayer::new() {
        if let Ok(cm) = player.CommandManager() {
            let _ = cm.SetIsEnabled(false);
        }
        if let Ok(smtc) = player.SystemMediaTransportControls() {
            return Some((smtc, player));
        }
    }
    None
}

fn push_metadata(
    smtc: &SystemMediaTransportControls,
    title: &str,
    artist: &str,
    album: &str,
    art_id: &str,
    playing: bool,
) -> windows::core::Result<()> {
    smtc.SetPlaybackStatus(if playing {
        MediaPlaybackStatus::Playing
    } else {
        MediaPlaybackStatus::Paused
    })?;
    let updater = smtc.DisplayUpdater()?;
    updater.SetType(MediaPlaybackType::Music)?;
    let music = updater.MusicProperties()?;
    music.SetTitle(&HSTRING::from(title))?;
    music.SetArtist(&HSTRING::from(artist))?;
    music.SetAlbumArtist(&HSTRING::from(artist))?;
    music.SetAlbumTitle(&HSTRING::from(album))?;
    if !art_id.is_empty() {
        let path = crate::library::artwork_path(art_id);
        if let Ok(file) = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.to_string_lossy().as_ref()))
            .and_then(|operation| operation.get())
        {
            if let Ok(stream) = windows::Storage::Streams::RandomAccessStreamReference::CreateFromFile(&file) {
                let _ = updater.SetThumbnail(&stream);
            }
        }
    }
    updater.Update()
}

fn push_timeline(
    smtc: &SystemMediaTransportControls,
    pos: f64,
    dur: f64,
) -> windows::core::Result<()> {
    let tl = SystemMediaTransportControlsTimelineProperties::new()?;
    tl.SetPosition(TimeSpan { Duration: (pos * 10_000_000.0) as i64 })?;
    tl.SetEndTime(TimeSpan { Duration: (dur * 10_000_000.0) as i64 })?;
    tl.SetMinSeekTime(TimeSpan { Duration: 0 })?;
    tl.SetMaxSeekTime(TimeSpan { Duration: (dur * 10_000_000.0) as i64 })?;
    smtc.UpdateTimelineProperties(&tl)
}
