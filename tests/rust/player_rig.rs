//! The test rig for `queue_cases.rs`, included from the bottom of
//! `src/player.rs`:
//!
//!     #[cfg(test)]
//!     #[path = "../tests/rust/player_rig.rs"]
//!     mod case_rig;
//!
//! A Player with no ticker thread and an engine whose worker never starts
//! (`Player::detached`): no audio device opens, and no engine event moves
//! the queue in the middle of a case. Its library and settings live in a
//! scratch app data folder (the playlist rig's `DataDir`, which holds the
//! data-folder lock), with synthetic songs that have no files.
use super::queue_cases::{QueueRig, Snap};
use super::*;
use crate::library::case_rig::DataDir;
use crate::library::Library;
use crate::settings::SettingsFile;
use crate::Events;
use serde_json::Value;
use std::sync::Arc;

pub struct Rig {
    p: Option<Player>,
    _data: DataDir,
}

pub fn rig(ids: &[i64]) -> Rig {
    let data = DataDir::new("queue");
    let events = Events::new();
    let lib = Library::open(&data.root.join("t.db"), Arc::clone(&events)).unwrap();
    {
        let conn = lib.conn.lock().unwrap();
        for id in ids {
            conn.execute(
                "INSERT INTO tracks (id, path, title, duration) VALUES (?1, ?2, ?3, 205.0)",
                rusqlite::params![id, format!("Z:/Synthetic/{id}.flac"), format!("Song {id}")],
            )
            .unwrap();
        }
    }
    let settings = Arc::new(SettingsFile::load(data.root.join("settings.json")));
    Rig { p: Some(Player::detached(events, Arc::new(lib), settings)), _data: data }
}

impl Rig {
    pub fn p(&self) -> &Player {
        self.p.as_ref().unwrap()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // The database closes before the folder goes.
        drop(self.p.take());
    }
}

impl QueueRig for Rig {
    fn seed(&self, queue: &[i64], index: usize, position: f64, playing: bool) {
        let p = self.p();
        let mut st = p.state.lock().unwrap();
        st.queue = queue.to_vec();
        st.slots = fresh_slots(queue.len());
        st.index = index;
        st.track_id = queue.get(index).copied();
        st.track = st.track_id.and_then(|id| p.lib.track_by_id(id));
        st.duration = 205.0;
        st.position = position;
        st.playing = playing;
        st.shuffle = false;
        drop(st);
        p.order_before_shuffle.lock().unwrap().clear();
    }
    fn snap(&self) -> Snap {
        let st = self.p().state.lock().unwrap();
        Snap {
            queue: st.queue.clone(),
            index: st.index,
            track_id: st.track_id,
            playing: st.playing,
            position: st.position,
            shuffle: st.shuffle,
        }
    }
    fn play(&self, ids: &[i64], start: usize) -> Result<Value, String> {
        self.p().play(ids, start)
    }
    fn shuffle(&self, on: bool) -> Result<Value, String> {
        self.p().set_shuffle(on)
    }
    fn next(&self) -> Result<Value, String> {
        self.p().next()
    }
    fn prev(&self) -> Result<Value, String> {
        self.p().prev()
    }
    fn set_loop(&self, mode: &str) -> Result<Value, String> {
        self.p().set_loop(mode)
    }
    fn add(&self, ids: &[i64], next: bool) -> Result<Value, String> {
        self.p().queue_add(ids, next)
    }
    fn remove(&self, slots: &[usize]) -> Result<Value, String> {
        self.p().queue_remove(slots)
    }
    fn move_slot(&self, from: usize, to: usize) -> Result<Value, String> {
        self.p().queue_move(from, to)
    }
    fn state_json(&self) -> Value {
        self.p().state_json()
    }
    fn queue_json(&self) -> Value {
        self.p().queue_json()
    }
    fn skip_count(&self, id: i64) -> i64 {
        self.p().lib.track_by_id(id).and_then(|t| t["skipCount"].as_i64()).unwrap_or(0)
    }
}
