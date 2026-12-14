//! The test rig for `playlist_cases.rs` and the playlist edit tests in
//! `src/library.rs`, which include it:
//!
//!     #[cfg(test)]
//!     #[path = "../tests/rust/playlist_rig.rs"]
//!     mod case_rig;
//!
//! Every rig is a fresh, synthetic app data folder (`SMP_DATA_DIR`): a
//! library, an empty Playlists folder and an Outside folder beside it. The
//! data folder is process-wide, so rigs take turns through one lock, and the
//! variable is left pointing at the (removed) scratch folder afterwards, so
//! a later test can never fall back to the real app data folder.

use super::playlist_cases::PlaylistRig;
use super::*;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::MutexGuard;

pub static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
static NEXT: AtomicU32 = AtomicU32::new(0);

/// A scratch app data folder, this test's alone while it lives.
pub struct DataDir {
    pub root: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

impl DataDir {
    pub fn new(tag: &str) -> Self {
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("smp-test-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Playlists")).unwrap();
        std::fs::create_dir_all(root.join("Outside")).unwrap();
        std::env::set_var("SMP_DATA_DIR", &root);
        DataDir { root, _turn: turn }
    }
}

impl Drop for DataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub struct Rig {
    lib: Option<Library>,
    data: DataDir,
}

/// A library whose songs are exactly `ids` (no audio files exist).
pub fn rig(ids: &[i64]) -> Rig {
    let data = DataDir::new("playlists");
    let lib = Library::open(&data.root.join("t.db"), crate::Events::new()).unwrap();
    {
        let conn = lib.conn.lock().unwrap();
        for id in ids {
            let path = data.root.join("Music").join(format!("{id}.flac"));
            conn.execute(
                "INSERT INTO tracks (id, path, title, duration) VALUES (?1, ?2, ?3, 205.0)",
                params![id, path.to_string_lossy(), format!("Song {id}")],
            )
            .unwrap();
        }
    }
    Rig { lib: Some(lib), data }
}

impl Rig {
    fn lib(&self) -> &Library {
        self.lib.as_ref().unwrap()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // Close the database before the folder goes.
        drop(self.lib.take());
    }
}

impl PlaylistRig for Rig {
    fn playlists_dir(&self) -> PathBuf {
        self.lib().playlists_dir()
    }
    fn outside_dir(&self) -> PathBuf {
        self.data.root.join("Outside")
    }
    fn song_path(&self, id: i64) -> String {
        self.data.root.join("Music").join(format!("{id}.flac")).to_string_lossy().to_string()
    }
    fn list(&self) -> Value {
        self.lib().playlists()
    }
    fn tracks(&self, path: &str) -> Result<Value, String> {
        Ok(self.lib().playlist_tracks(path))
    }
    fn track_ids(&self, path: &str) -> Vec<i64> {
        self.lib().playlist_track_ids(path)
    }
    fn create(&self, name: &str) -> Result<Value, String> {
        self.lib().playlist_create(name)
    }
    fn rename(&self, path: &str, name: &str) -> Result<Value, String> {
        self.lib().playlist_rename(path, name)
    }
    fn delete(&self, path: &str) -> Result<Value, String> {
        self.lib().playlist_delete(path)
    }
    fn add(&self, path: &str, ids: &[i64]) -> Result<Value, String> {
        self.lib().playlist_add(path, ids)
    }
    fn remove(&self, path: &str, lines: &[usize]) -> Result<Value, String> {
        self.lib().playlist_remove(path, lines, &self.lib().playlist_revision(path))
    }
    fn move_line(&self, path: &str, from: usize, to: usize) -> Result<Value, String> {
        self.lib().playlist_move(path, from, to, &self.lib().playlist_revision(path))
    }
    fn reorder(&self, path: &str, order: &[usize]) -> Result<Value, String> {
        self.lib().playlist_reorder(path, order, &self.lib().playlist_revision(path))
    }
}
