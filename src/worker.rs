//! Page requests run here, never on the window's own thread. A slow disk, a
//! big library or an open file picker must not stop the window from drawing
//! or moving.
//!
//! Two lanes keep each kind of request in the order it was asked: one for the
//! player, its settings and downloads, one for the library and playlists. A
//! file picker gets its own thread, since it stays open as long as it likes.

use crate::{dispatch, reply, serve_uri, App, UserEvent};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};

/// The main window, so a file picker opens in front of it and holds it.
pub static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static PICKER_OPEN: AtomicBool = AtomicBool::new(false);

pub enum Job {
    /// One request from a page. `popup` answers go to the pop-up's own page.
    Page { id: u64, cmd: String, args: Value, popup: bool },
    /// Files handed over by Explorer or a second launch.
    Open(Vec<PathBuf>),
    /// Files and folders dragged onto the window, to add to the library.
    Dropped(Vec<PathBuf>),
    Toggle,
    Next,
    Prev,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Lane {
    Player,
    Library,
    Picker,
}

fn lane_for(cmd: &str, args: &Value) -> Lane {
    match cmd {
        "app.pickFolder" | "playlists.import" => Lane::Picker,
        "library.addFolder" if args["path"].as_str().unwrap_or("").is_empty() => Lane::Picker,
        _ if ["library.", "playlists.", "track."].iter().any(|p| cmd.starts_with(p)) => Lane::Library,
        _ => Lane::Player,
    }
}

pub struct Workers {
    app: Arc<App>,
    player: Sender<Job>,
    library: Sender<Job>,
}

impl Workers {
    pub fn start(app: &Arc<App>) -> Workers {
        let lane = |name: &str| {
            let (tx, rx) = channel::<Job>();
            let app = Arc::clone(app);
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    for job in rx {
                        run(&app, job);
                    }
                })
                .expect("a worker thread starts");
            tx
        };
        Workers { app: Arc::clone(app), player: lane("page-player"), library: lane("page-library") }
    }

    pub fn send(&self, job: Job) {
        // A dropped folder can hold thousands of songs: it waits for nobody
        // and nobody waits for it.
        if matches!(job, Job::Dropped(_)) {
            let app = Arc::clone(&self.app);
            let _ = std::thread::Builder::new().name("dropped-files".into()).spawn(move || run(&app, job));
            return;
        }
        let lane = match &job {
            Job::Page { cmd, args, .. } => lane_for(cmd, args),
            _ => Lane::Player,
        };
        match lane {
            Lane::Player => drop(self.player.send(job)),
            Lane::Library => drop(self.library.send(job)),
            Lane::Picker => self.pick(job),
        }
    }

    fn pick(&self, job: Job) {
        let Job::Page { id, popup, .. } = &job else { return };
        let (id, popup) = (*id, *popup);
        // One picker at a time: a second click while it is open does nothing.
        if PICKER_OPEN.swap(true, Ordering::AcqRel) {
            answer(&self.app, id, popup, true, json!({ "ok": false, "cancelled": true }));
            return;
        }
        let app = Arc::clone(&self.app);
        let started = std::thread::Builder::new().name("file-picker".into()).spawn(move || {
            run(&app, job);
            PICKER_OPEN.store(false, Ordering::Release);
        });
        if let Err(e) = started {
            PICKER_OPEN.store(false, Ordering::Release);
            answer(&self.app, id, popup, false, Value::from(format!("The file picker could not open ({e}).")));
        }
    }
}

fn run(app: &Arc<App>, job: Job) {
    match job {
        Job::Page { id, cmd, args, popup } => {
            let result = dispatch(app, id, &cmd, &args);
            // Zoom, glass strength and the title bar act on the windows, which
            // only their own thread may touch.
            if cmd == "settings.set" {
                app.events.send(UserEvent::LookChanged);
            }
            match result {
                Some(Ok(data)) => answer(app, id, popup, true, data),
                Some(Err(e)) => answer(app, id, popup, false, Value::from(e)),
                None if popup => answer(app, id, true, true, Value::Null),
                None => {} // a worker thread replies when done
            }
        }
        Job::Open(paths) => {
            if let Err(e) = app.player.play_files(&paths) {
                eprintln!("open files: {e}");
            }
        }
        Job::Dropped(paths) => {
            let (said, folders) = app.lib.add_dropped(&paths);
            app.events.emit("library.dropped", said);
            for f in folders {
                let _ = app.watcher.send(crate::library::WatcherCmd::Add(f));
            }
            crate::library::scan_soon(&app.lib);
        }
        Job::Toggle => {
            let _ = app.player.toggle();
            app.player.push_state();
        }
        Job::Next => drop(app.player.next()),
        Job::Prev => drop(app.player.prev()),
    }
}

fn answer(app: &App, id: u64, popup: bool, ok: bool, data: Value) {
    if popup {
        app.events.send(UserEvent::PopupEmit(format!("window.__smp&&window.__smp.reply({id},{ok},{data})")));
    } else {
        reply(&app.events, id, ok, data);
    }
}

/// Answers one smp:// request. The interface itself is in memory; covers come
/// off the disk, so two helper threads read those.
pub fn serve(path: &str, out: wry::RequestAsyncResponder) {
    type Cover = (String, wry::RequestAsyncResponder);
    static COVERS: OnceLock<Sender<Cover>> = OnceLock::new();
    if !path.starts_with("/art/") {
        out.respond(serve_uri(path));
        return;
    }
    let covers = COVERS.get_or_init(|| {
        let (tx, rx) = channel::<Cover>();
        let rx = Arc::new(Mutex::new(rx));
        for _ in 0..2 {
            let rx = Arc::clone(&rx);
            let _ = std::thread::Builder::new().name("covers".into()).spawn(move || loop {
                let next = rx.lock().unwrap().recv();
                let Ok((path, out)) = next else { return };
                out.respond(serve_uri(&path));
            });
        }
        tx
    });
    if let Err(e) = covers.send((path.to_string(), out)) {
        let (path, out) = e.0;
        out.respond(serve_uri(&path));
    }
}

/// The main window as a file picker's owner.
struct Owner(std::num::NonZeroIsize);

impl raw_window_handle::HasWindowHandle for Owner {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        let raw = raw_window_handle::Win32WindowHandle::new(self.0);
        // The main window lives as long as the program does.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw.into()) })
    }
}

/// A native file picker, in front of the main window.
pub fn picker(title: &str) -> rfd::FileDialog {
    let d = rfd::FileDialog::new().set_title(title);
    match std::num::NonZeroIsize::new(MAIN_HWND.load(Ordering::Relaxed)) {
        Some(h) => d.set_parent(&Owner(h)),
        None => d,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picker_never_holds_up_other_requests() {
        assert_eq!(lane_for("library.addFolder", &json!({})), Lane::Picker);
        assert_eq!(lane_for("library.addFolder", &json!({ "path": "" })), Lane::Picker);
        assert_eq!(lane_for("library.addFolder", &json!({ "path": "D:\\Music" })), Lane::Library);
        assert_eq!(lane_for("app.pickFolder", &json!({})), Lane::Picker);
        assert_eq!(lane_for("playlists.import", &json!({})), Lane::Picker);
    }

    #[test]
    fn a_big_library_read_never_holds_up_the_player() {
        for c in ["library.tracks", "library.search", "playlists.tracks", "track.setLove"] {
            assert_eq!(lane_for(c, &json!({})), Lane::Library);
        }
        for c in ["player.toggle", "player.play", "eq.set", "settings.set", "settings.get", "online.queue"] {
            assert_eq!(lane_for(c, &json!({})), Lane::Player);
        }
    }
}
