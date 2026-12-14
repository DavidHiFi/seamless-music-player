//! Queue order cases for the Player: duplicates through shuffle on and off,
//! repeat and skip, move and remove, and refusing empty or stale changes.
//! Synthetic ids only; no audio, files or devices.
//!
//! The including module supplies `case_rig::rig(ids) -> impl QueueRig`, a
//! Player whose library knows exactly `ids` (each song 205 s long). The cases
//! call only the Player's own public commands (the ones main.rs dispatches)
//! plus a seed and a read of the state, so they hold for any fix that keeps
//! those commands.
//!
//! Three groups, named by prefix:
//! - `must_` : the music evidence asks for this; the 13 Dec release fails it.
//! - `keeps_`: positive controls; the release passes and a fix must too.
//! - `proposed_`: a contract the lead may adopt; the release fails it. Delete
//!   or adjust if the final design differs (field names live in SLOT_KEYS and
//!   REVISION_KEYS below).

use super::case_rig::rig;
use serde_json::Value;

/// Field names accepted for the playing queue slot in `player.state`.
pub const SLOT_KEYS: &[&str] = &["queueIndex", "index"];
/// Field names accepted for a queue revision in `player.state`.
pub const REVISION_KEYS: &[&str] = &["queueRevision"];

#[derive(Clone, Debug, PartialEq)]
pub struct Snap {
    pub queue: Vec<i64>,
    pub index: usize,
    pub track_id: Option<i64>,
    pub playing: bool,
    pub position: f64,
    pub shuffle: bool,
}

pub trait QueueRig {
    /// Put the player on `queue` at `index` with that song loaded, shuffle
    /// off and no remembered pre-shuffle order.
    fn seed(&self, queue: &[i64], index: usize, position: f64, playing: bool);
    fn snap(&self) -> Snap;
    fn play(&self, ids: &[i64], start: usize) -> Result<Value, String>;
    fn shuffle(&self, on: bool) -> Result<Value, String>;
    fn next(&self) -> Result<Value, String>;
    fn prev(&self) -> Result<Value, String>;
    fn set_loop(&self, mode: &str) -> Result<Value, String>;
    fn add(&self, ids: &[i64], next: bool) -> Result<Value, String>;
    fn remove(&self, slots: &[usize]) -> Result<Value, String>;
    fn move_slot(&self, from: usize, to: usize) -> Result<Value, String>;
    /// What `player.state` sends to the page.
    fn state_json(&self) -> Value;
    /// What `player.queue` sends to the page.
    fn queue_json(&self) -> Value;
    /// The library's skip count for a song.
    fn skip_count(&self, id: i64) -> i64;
}

const SONGS: &[i64] = &[11, 22, 33, 44];

fn sorted(mut v: Vec<i64>) -> Vec<i64> {
    v.sort_unstable();
    v
}

fn playing(r: &impl QueueRig) -> Option<i64> {
    let s = r.snap();
    assert_eq!(s.queue.get(s.index).copied(), s.track_id, "the loaded song must sit at the queue index: {s:?}");
    s.track_id
}

fn first_key<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().map(|k| &v[*k]).find(|x| !x.is_null())
}

// ---------------------------------------------------------------- must_

/// Evidence flow 2, pure Rust regression: shuffle on then off while the
/// second 11 of [11, 22, 11, 33] plays. With no edits the index must return
/// to 2 and Next must choose 33 (the release returns to the first 11, then
/// Next plays 22 again).
#[test]
fn must_unshuffle_return_to_the_same_copy() {
    for round in 0..8 {
        let r = rig(SONGS);
        r.seed(&[11, 22, 11, 33], 2, 30.0, true);
        r.shuffle(true).unwrap();
        let on = r.snap();
        assert_eq!(on.track_id, Some(11), "round {round}: shuffle must keep the playing song");
        assert_eq!(on.queue[on.index], 11, "round {round}: {on:?}");
        assert_eq!(sorted(on.queue.clone()), vec![11, 11, 22, 33], "round {round}: shuffle lost or added a copy");
        r.shuffle(false).unwrap();
        let off = r.snap();
        assert_eq!(off.queue, vec![11, 22, 11, 33], "round {round}: order not restored");
        assert_eq!(off.index, 2, "round {round}: unshuffle moved to another copy of 11: {off:?}");
        r.next().unwrap();
        assert_eq!(playing(&r), Some(33), "round {round}: Next after unshuffle");
    }
}

/// The same through `player.play` with shuffle already on: the chosen copy
/// (slot 2) must be the one restored when shuffle goes off.
#[test]
fn must_unshuffle_after_play_keep_the_chosen_copy() {
    for round in 0..8 {
        let r = rig(SONGS);
        r.seed(&[44], 0, 0.0, false);
        r.shuffle(true).unwrap();
        r.play(&[11, 22, 11, 33], 2).unwrap();
        assert_eq!(playing(&r), Some(11));
        r.shuffle(false).unwrap();
        let off = r.snap();
        assert_eq!(off.queue, vec![11, 22, 11, 33], "round {round}");
        assert_eq!(off.index, 2, "round {round}: {off:?}");
    }
}

/// Evidence flow 3: a play request with no songs (empty playlist, all entries
/// missing, failed read) is refused before anything changes. The queue,
/// position, pause state and play counts stay as they were.
#[test]
fn must_refuse_empty_play_before_any_change() {
    let r = rig(SONGS);
    r.seed(&[11, 22, 33], 1, 42.0, false);
    let before = r.snap();
    let result = r.play(&[], 0);
    let after = r.snap();
    assert_eq!(after, before, "an empty play changed the player (result {result:?})");
    assert!(result.is_err(), "an empty play must report an error, got {result:?}");
    assert_eq!(r.skip_count(22), 0, "a refused play counted a skip for the paused song");
}

// ---------------------------------------------------------------- keeps_

#[test]
fn keeps_playing_song_on_top_with_every_copy_when_shuffling() {
    for _ in 0..16 {
        let r = rig(SONGS);
        r.seed(&[11, 22, 11, 33, 11], 3, 10.0, true);
        r.shuffle(true).unwrap();
        let s = r.snap();
        assert!(s.shuffle);
        assert_eq!((s.index, s.queue[0], s.track_id), (0, 33, Some(33)));
        assert_eq!(sorted(s.queue), vec![11, 11, 11, 22, 33]);
        assert_eq!(s.position, 10.0, "shuffle must not restart the song");
    }
}

/// Unique songs: off restores the order and the index of the playing song.
#[test]
fn keeps_order_and_slot_when_unshuffling_unique_songs() {
    let r = rig(SONGS);
    r.seed(&[11, 22, 33, 44], 2, 0.0, true);
    r.shuffle(true).unwrap();
    r.shuffle(false).unwrap();
    let s = r.snap();
    assert_eq!((s.queue.clone(), s.index, s.track_id), (vec![11, 22, 33, 44], 2, Some(33)));
    r.next().unwrap();
    assert_eq!(playing(&r), Some(44));
}

/// A song removed while shuffled stays removed after shuffle goes off; a song
/// added while shuffled is kept.
#[test]
fn keeps_edits_made_while_shuffled() {
    let r = rig(SONGS);
    r.seed(&[11, 22, 33], 0, 0.0, true);
    r.shuffle(true).unwrap();
    let s = r.snap();
    let slot22 = s.queue.iter().position(|&x| x == 22).unwrap();
    r.remove(&[slot22]).unwrap();
    r.add(&[44], false).unwrap();
    r.shuffle(false).unwrap();
    let s = r.snap();
    assert_eq!(s.queue, vec![11, 33, 44]);
    assert_eq!((s.index, s.track_id), (0, Some(11)));
}

/// Next and Previous step between adjacent copies of one song.
#[test]
fn keeps_next_and_prev_on_adjacent_copies() {
    let r = rig(SONGS);
    r.seed(&[11, 11, 33], 0, 0.0, true);
    r.next().unwrap();
    assert_eq!((r.snap().index, playing(&r)), (1, Some(11)));
    r.next().unwrap();
    assert_eq!((r.snap().index, playing(&r)), (2, Some(33)));
    r.prev().unwrap();
    assert_eq!((r.snap().index, playing(&r)), (1, Some(11)));
    r.prev().unwrap();
    assert_eq!((r.snap().index, playing(&r)), (0, Some(11)));
}

/// Repeat off stops after the last song, repeat all wraps, and a manual Next
/// with repeat one moves on (only a natural end repeats the song).
#[test]
fn keeps_repeat_modes_at_the_end_of_the_queue() {
    let r = rig(SONGS);
    r.seed(&[11, 22, 11], 2, 50.0, true);
    r.set_loop("off").unwrap();
    r.next().unwrap();
    let s = r.snap();
    assert_eq!((s.index, s.track_id, s.playing, s.position), (2, Some(11), false, 0.0));

    r.seed(&[11, 22, 11], 2, 0.0, true);
    r.set_loop("all").unwrap();
    r.next().unwrap();
    assert_eq!((r.snap().index, playing(&r), r.snap().playing), (0, Some(11), true));
    r.prev().unwrap();
    assert_eq!((r.snap().index, playing(&r)), (2, Some(11)), "Previous at the top wraps with repeat all");

    r.seed(&[11, 22, 11], 0, 0.0, true);
    r.set_loop("one").unwrap();
    r.next().unwrap();
    assert_eq!((r.snap().index, playing(&r)), (1, Some(22)));
    assert!(r.set_loop("sometimes").is_err());
}

/// Previous after three seconds restarts the same copy.
#[test]
fn keeps_previous_restarting_the_same_copy() {
    let r = rig(SONGS);
    r.seed(&[11, 22, 11], 2, 12.0, true);
    r.prev().unwrap();
    let s = r.snap();
    assert_eq!((s.index, s.track_id, s.position), (2, Some(11), 0.0));
}

/// Every move in a queue with three copies of 11 keeps the playing copy
/// playing. The expected order comes from moving slot tags, not from the
/// Player's index arithmetic.
#[test]
fn keeps_playing_copy_through_every_move() {
    let ids = [11, 22, 11, 33, 11];
    for cur in 0..ids.len() {
        for from in 0..ids.len() {
            for to in 0..ids.len() {
                let r = rig(SONGS);
                r.seed(&ids, cur, 5.0, true);
                r.move_slot(from, to).unwrap();
                let mut tags: Vec<usize> = (0..ids.len()).collect();
                if from != to {
                    let t = tags.remove(from);
                    tags.insert(to, t);
                }
                let want: Vec<i64> = tags.iter().map(|&t| ids[t]).collect();
                let s = r.snap();
                assert_eq!(s.queue, want, "move {from}->{to} with {cur} playing");
                assert_eq!(tags[s.index], cur, "move {from}->{to}: the playing copy changed: {s:?}");
                assert_eq!(s.position, 5.0, "a move must not restart the song");
            }
        }
    }
}

/// Removing any set of other slots keeps the playing copy playing.
#[test]
fn keeps_playing_copy_through_removing_others() {
    let ids = [11, 22, 11, 33, 11];
    for cur in 0..ids.len() {
        for mask in 0u32..(1 << ids.len()) {
            if mask & (1 << cur) != 0 || mask == 0 {
                continue;
            }
            let slots: Vec<usize> = (0..ids.len()).filter(|i| mask & (1 << i) != 0).collect();
            let r = rig(SONGS);
            r.seed(&ids, cur, 5.0, false);
            r.remove(&slots).unwrap();
            let tags: Vec<usize> = (0..ids.len()).filter(|i| mask & (1 << i) == 0).collect();
            let s = r.snap();
            assert_eq!(s.queue, tags.iter().map(|&t| ids[t]).collect::<Vec<_>>(), "remove {slots:?}");
            assert_eq!(tags[s.index], cur, "remove {slots:?} with {cur} playing: {s:?}");
            assert_eq!((s.position, s.playing), (5.0, false));
        }
    }
}

/// Removing the playing copy starts the next surviving song and keeps a
/// paused player paused; removing everything unloads the song.
#[test]
fn keeps_sane_state_when_the_playing_copy_is_removed() {
    let r = rig(SONGS);
    r.seed(&[11, 22, 11, 33], 2, 40.0, false);
    r.remove(&[2]).unwrap();
    let s = r.snap();
    assert_eq!((s.queue.clone(), s.index, s.track_id), (vec![11, 22, 33], 2, Some(33)));
    assert_eq!((s.playing, s.position), (false, 0.0));

    r.remove(&[0, 1, 2]).unwrap();
    let s = r.snap();
    assert!(s.queue.is_empty());
    assert_eq!((s.track_id, s.playing), (None, false));
}

/// Play next lands right after the playing copy, not after another copy.
#[test]
fn keeps_play_next_after_the_playing_copy() {
    let r = rig(SONGS);
    r.seed(&[11, 22, 11, 33], 2, 0.0, true);
    r.add(&[44], true).unwrap();
    let s = r.snap();
    assert_eq!((s.queue.clone(), s.index), (vec![11, 22, 11, 44, 33], 2));
    r.next().unwrap();
    assert_eq!(playing(&r), Some(44));
}

/// Play keeps repeated songs in order and starts on the chosen copy.
#[test]
fn keeps_repeated_songs_in_play_order() {
    let r = rig(SONGS);
    r.seed(&[44], 0, 0.0, false);
    r.play(&[22, 11, 22], 2).unwrap();
    let s = r.snap();
    assert_eq!((s.queue.clone(), s.index, s.track_id, s.playing), (vec![22, 11, 22], 2, Some(22), true));
}

/// The queue the drawer reads marks the playing copy and each row's real
/// slot, after shuffle and between copies.
#[test]
fn keeps_queue_view_on_the_playing_copy() {
    let r = rig(SONGS);
    r.seed(&[11, 22, 11, 33], 2, 0.0, true);
    r.shuffle(true).unwrap();
    for _ in 0..3 {
        let s = r.snap();
        let view = r.queue_json();
        let items = view["items"].as_array().expect("items");
        let rows: Vec<(i64, u64)> = items.iter().map(|t| (t["id"].as_i64().unwrap(), t["slot"].as_u64().unwrap())).collect();
        let want: Vec<(i64, u64)> = s.queue.iter().enumerate().map(|(i, &id)| (id, i as u64)).collect();
        assert_eq!(rows, want);
        assert_eq!(view["index"].as_i64(), Some(s.index as i64));
        r.next().unwrap();
    }
}

// ---------------------------------------------------------------- proposed_

/// `player.state` names the playing slot, so the page can highlight the
/// right copy and bind Remove and drag to it after a shuffle. The release
/// sends shuffle state but no slot.
#[test]
fn proposed_state_reports_the_playing_slot() {
    let r = rig(SONGS);
    r.seed(&[11, 22, 11, 33], 2, 0.0, true);
    let slot = |v: Value| first_key(&v, SLOT_KEYS).and_then(Value::as_u64);
    assert_eq!(slot(r.state_json()), Some(2), "state lacks one of {SLOT_KEYS:?}");
    r.shuffle(true).unwrap();
    assert_eq!(slot(r.state_json()), Some(r.snap().index as u64));
    r.shuffle(false).unwrap();
    assert_eq!(slot(r.state_json()), Some(r.snap().index as u64));
    r.next().unwrap();
    assert_eq!(slot(r.state_json()), Some(r.snap().index as u64));
}

/// `player.state` carries a revision that changes with every queue change
/// and stays put for changes that leave the queue alone, so the page can
/// re-read the queue exactly when needed and spot a stale reply.
#[test]
fn proposed_state_revision_follows_queue_changes() {
    let r = rig(SONGS);
    r.seed(&[11, 22, 33], 0, 0.0, true);
    let rev = |r: &dyn QueueRig| first_key(&r.state_json(), REVISION_KEYS).cloned();
    let start = rev(&r).unwrap_or_else(|| panic!("state lacks one of {REVISION_KEYS:?}"));
    let mut last = start;
    let steps: Vec<(&str, Box<dyn Fn(&dyn QueueRig)>)> = vec![
        ("shuffle on", Box::new(|r| drop(r.shuffle(true)))),
        ("shuffle off", Box::new(|r| drop(r.shuffle(false)))),
        ("move", Box::new(|r| drop(r.move_slot(2, 0)))),
        ("remove", Box::new(|r| drop(r.remove(&[1])))),
        ("add", Box::new(|r| drop(r.add(&[44], false)))),
        ("play", Box::new(|r| drop(r.play(&[33, 22], 0)))),
    ];
    for (name, step) in steps {
        step(&r);
        let now = rev(&r).unwrap();
        assert_ne!(now, last, "revision did not change after {name}");
        last = now;
    }
    r.set_loop("all").unwrap();
    assert_eq!(rev(&r).unwrap(), last, "repeat mode left the queue alone but changed the revision");
}

/// Empty or out-of-range queue edits are refused and change nothing, the
/// way `playlists.reorder` already refuses a line that is no longer there.
/// The release answers ok and does nothing, so the page reports success.
#[test]
fn proposed_refuse_empty_or_stale_queue_edits() {
    let r = rig(SONGS);
    r.seed(&[11, 22, 33], 1, 7.0, true);
    let before = r.snap();
    let results = [
        ("remove nothing", r.remove(&[])),
        ("remove slot 3 of 3", r.remove(&[3])),
        ("move from slot 5", r.move_slot(5, 0)),
        ("move to slot 3", r.move_slot(0, 3)),
    ];
    assert_eq!(r.snap(), before, "a refused edit changed the queue");
    for (name, result) in results {
        assert!(result.is_err(), "{name} was accepted: {result:?}");
    }
}

/// A start index past the end of the list is a stale target: refuse it
/// rather than silently starting the last song.
#[test]
fn proposed_refuse_play_start_past_the_end() {
    let r = rig(SONGS);
    r.seed(&[44], 0, 9.0, false);
    let before = r.snap();
    let result = r.play(&[11, 22], 2);
    assert_eq!(r.snap(), before, "result {result:?}");
    assert!(result.is_err());
}
