//! Recheck cases for the revised Player queue (from the hub's probe, run
//! here on the detached Player): entry tags (`slots`), `queueRevision`, the
//! `*_seen` edits and `play_guard`. Synthetic ids only. The ticker cases need
//! the live engine thread and stay in the probe.
use super::case_rig::rig;
use super::queue_cases::QueueRig;
use super::*;
use std::collections::{HashMap, HashSet};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Full {
    queue: Vec<i64>,
    slots: Vec<u64>,
    index: usize,
    ahead: bool,
    track_id: Option<i64>,
    rev: u64,
    shuffle: bool,
    position: f64,
    playing: bool,
}

fn full(p: &Player) -> Full {
    let st = p.state.lock().unwrap();
    Full {
        queue: st.queue.clone(),
        slots: st.slots.clone(),
        index: st.index,
        ahead: st.ahead,
        track_id: st.track_id,
        rev: st.queue_revision,
        shuffle: st.shuffle,
        position: st.position,
        playing: st.playing,
    }
}

const IDS: &[i64] = &[11, 22, 33, 44];

/// Model-based: 400 random sequences of 30 commands over queues full of
/// repeated songs. After every command the tags line up with the songs,
/// each tag keeps its song for life, the playing copy is the one loaded,
/// the state and drawer name the current revision, every change to the
/// queue moves the revision, and shuffle off restores the remembered order
/// of the very entries (minus removed, plus added) on the same copy.
#[test]
fn rc_model_duplicate_entries_through_random_commands() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut log = Vec::new();
    for seq in 0..400 {
        let r = rig(IDS);
        let p = r.p();
        let start: Vec<i64> = (0..2 + rng.below(5)).map(|_| IDS[rng.below(2)]).collect();
        let at = rng.below(start.len());
        r.seed(&start, at, 3.0, true);
        let mut orig: Option<Vec<u64>> = None;
        let mut tag_id: HashMap<u64, i64> = HashMap::new();
        let mut stale_revs: Vec<u64> = Vec::new();
        for step in 0..30 {
            let b = full(p);
            for (i, t) in b.slots.iter().enumerate() {
                tag_id.entry(*t).or_insert(b.queue[i]);
            }
            let op = rng.below(14);
            let ctx = format!("seq {seq} step {step} op {op} before {b:?}");
            let len = b.queue.len();
            let cur_tag = b.slots.get(b.index).copied();
            let mut ids_played: Vec<i64> = Vec::new();
            let mut start_at = 0usize;
            let res: Result<Value, String> = match op {
                0 => p.set_shuffle(true),
                1 => p.set_shuffle(false),
                2 | 3 => {
                    let add: Vec<i64> = (0..1 + rng.below(2)).map(|_| IDS[rng.below(3)]).collect();
                    ids_played = add.clone();
                    p.queue_add(&add, op == 3)
                }
                4 | 5 if len > 0 => {
                    let mut set: Vec<usize> = (0..len).filter(|_| rng.below(3) == 0).collect();
                    if op == 4 {
                        set.retain(|&i| i != b.index);
                    } else if !set.contains(&b.index) {
                        set.push(b.index);
                    }
                    if set.is_empty() {
                        continue;
                    }
                    ids_played = set.iter().map(|&i| i as i64).collect();
                    p.queue_remove_seen(&set, Some(b.rev))
                }
                6 if len > 0 => {
                    let (f, t) = (rng.below(len), rng.below(len));
                    ids_played = vec![f as i64, t as i64];
                    p.queue_move_seen(f, t, Some(b.rev))
                }
                7 => p.next(),
                8 => p.prev(),
                9 => {
                    let ids: Vec<i64> = (0..1 + rng.below(5)).map(|_| IDS[rng.below(3)]).collect();
                    start_at = rng.below(ids.len());
                    ids_played = ids.clone();
                    p.play(&ids, start_at)
                }
                10 => p.set_loop(["off", "all", "one"][rng.below(3)]),
                11 | 12 if !stale_revs.is_empty() && len > 1 => {
                    let old = stale_revs[rng.below(stale_revs.len())];
                    if old == b.rev {
                        continue;
                    }
                    let got = if op == 11 { p.queue_remove_seen(&[0], Some(old)) } else { p.queue_move_seen(0, 1, Some(old)) };
                    assert!(got.is_err(), "{ctx}: edit from revision {old} accepted");
                    assert_eq!(full(p), b, "{ctx}: refused stale edit changed the player");
                    continue;
                }
                13 => {
                    let empty_play = p.play(&[], 0);
                    let past_end = p.play(&[11, 22], 2);
                    let empty_add = p.queue_add(&[], rng.below(2) == 0);
                    assert!(empty_play.is_err() && past_end.is_err() && empty_add.is_err(), "{ctx}");
                    assert_eq!(full(p), b, "{ctx}: a refused play/add changed the player");
                    continue;
                }
                _ => continue,
            };
            let a = full(p);
            let ctx = format!("{ctx}\n  after {a:?}\n  result {res:?}");
            log.push(op);
            // Tags: aligned, unique, and each tag keeps its song for life.
            assert_eq!(a.slots.len(), a.queue.len(), "{ctx}");
            assert_eq!(a.slots.iter().collect::<HashSet<_>>().len(), a.slots.len(), "{ctx}: repeated tag");
            for (i, t) in a.slots.iter().enumerate() {
                if let Some(&id) = tag_id.get(t) {
                    assert_eq!(id, a.queue[i], "{ctx}: tag {t} changed song");
                }
            }
            if !a.queue.is_empty() {
                assert!(a.index < a.queue.len(), "{ctx}");
                if a.track_id.is_some() {
                    assert_eq!(Some(a.queue[a.index]), a.track_id, "{ctx}: loaded song is not at the index");
                }
            }
            // What the page reads.
            let sj = p.state_json();
            let qj = p.queue_json();
            assert_eq!(sj["queueRevision"].as_u64(), Some(a.rev), "{ctx}");
            assert_eq!(qj["queueRevision"].as_u64(), Some(a.rev), "{ctx}");
            if a.queue.is_empty() {
                assert!(sj["queueIndex"].is_null(), "{ctx}");
            } else {
                assert_eq!(sj["queueIndex"].as_u64(), Some(a.index as u64), "{ctx}");
            }
            // Revision.
            assert!(a.rev >= b.rev, "{ctx}: revision went back");
            if (a.queue.clone(), a.slots.clone()) != (b.queue.clone(), b.slots.clone()) {
                assert_ne!(a.rev, b.rev, "{ctx}: queue changed but the revision did not");
            }
            if matches!(op, 7 | 8 | 10) {
                assert_eq!((a.rev, &a.slots), (b.rev, &b.slots), "{ctx}: next/prev/loop changed the queue or revision");
            }
            if a.rev != b.rev {
                stale_revs.push(b.rev);
            }
            assert!(res.is_ok(), "{ctx}: command refused");
            // The engine's preload follows the queue: the entry after the
            // playing one for this repeat mode (what a switch will land on).
            let mode = p.state.lock().unwrap().loop_mode.clone();
            let planned = if a.ahead { Some(a.index) } else { next_index_after(a.index, &mode, a.queue.len()) };
            let want = (planned.map(|i| a.queue[i]), planned.map(|i| a.slots[i]));
            assert_eq!((*p.next_id.lock().unwrap(), *p.next_slot.lock().unwrap()), want, "{ctx}: stale preload");
            // Per-command contracts.
            let keeps_copy = matches!(op, 0 | 1 | 2 | 3 | 4 | 6) && b.track_id.is_some() && len > 0;
            if keeps_copy {
                assert_eq!(a.slots.get(a.index).copied(), cur_tag, "{ctx}: the playing copy changed");
                assert_eq!((a.track_id, a.position), (b.track_id, b.position), "{ctx}");
            }
            match op {
                0 => {
                    assert_eq!(a.index, 0, "{ctx}");
                    assert_eq!(a.slots.iter().collect::<HashSet<_>>(), b.slots.iter().collect::<HashSet<_>>(), "{ctx}");
                    if orig.is_none() && len > 1 {
                        orig = Some(b.slots.clone());
                    }
                }
                1 => {
                    if let Some(o) = orig.take() {
                        let before: HashSet<u64> = o.iter().copied().collect();
                        let now: HashSet<u64> = b.slots.iter().copied().collect();
                        let mut want: Vec<u64> = o.iter().copied().filter(|t| now.contains(t)).collect();
                        want.extend(b.slots.iter().copied().filter(|t| !before.contains(t)));
                        assert_eq!(a.slots, want, "{ctx}: shuffle off did not restore the remembered entries");
                    } else {
                        assert_eq!(a.slots, b.slots, "{ctx}");
                    }
                }
                2 | 3 => {
                    let after = if b.ahead { b.index } else { b.index + 1 };
                    let at = if op == 3 { after.min(len) } else { len };
                    let mut want_ids = b.queue.clone();
                    want_ids.splice(at..at, ids_played.iter().copied());
                    assert_eq!(a.queue, want_ids, "{ctx}");
                    assert_eq!(&a.slots[..at], &b.slots[..at], "{ctx}");
                    assert_eq!(&a.slots[at + ids_played.len()..], &b.slots[at..], "{ctx}");
                    for t in &a.slots[at..at + ids_played.len()] {
                        assert!(!tag_id.contains_key(t), "{ctx}: an added entry reused tag {t}");
                    }
                }
                4 | 5 => {
                    let gone: HashSet<usize> = ids_played.iter().map(|&i| i as usize).collect();
                    let want: Vec<u64> = b.slots.iter().enumerate().filter(|(i, _)| !gone.contains(i)).map(|(_, &t)| t).collect();
                    assert_eq!(a.slots, want, "{ctx}");
                }
                6 => {
                    let (f, t) = (ids_played[0] as usize, ids_played[1] as usize);
                    let mut want = b.slots.clone();
                    let e = want.remove(f);
                    want.insert(t, e);
                    assert_eq!(a.slots, want, "{ctx}");
                }
                9 => {
                    for t in &a.slots {
                        assert!(!tag_id.contains_key(t), "{ctx}: play reused tag {t}");
                    }
                    let mut by_tag: Vec<(u64, i64)> = a.slots.iter().copied().zip(a.queue.iter().copied()).collect();
                    by_tag.sort();
                    assert_eq!(by_tag.iter().map(|x| x.1).collect::<Vec<_>>(), ids_played, "{ctx}: play lost the given order");
                    let chosen = by_tag[start_at].0;
                    assert_eq!(a.slots[a.index], chosen, "{ctx}: play did not start on the chosen copy");
                    if a.shuffle && ids_played.len() > 1 {
                        assert_eq!(a.index, 0, "{ctx}");
                        orig = Some(by_tag.iter().map(|x| x.0).collect());
                    } else {
                        assert_eq!((a.queue.clone(), a.index), (ids_played.clone(), start_at), "{ctx}");
                        orig = None;
                    }
                }
                _ => {}
            }
        }
    }
    let kinds: HashSet<i32> = log.iter().map(|&o| o as i32).collect();
    assert!(kinds.len() >= 11, "the random walk did not reach every command: {kinds:?}");
}

/// The page's edits name the revision they were drawn from. After each kind
/// of queue change the old revision is refused and changes nothing; the new
/// one and an unnamed (`None`) edit go through. Next, Previous and repeat
/// leave the revision alone, so an edit drawn before them still applies.
#[test]
fn rc_stale_revision_after_each_kind_of_change() {
    let changes: Vec<(&str, Box<dyn Fn(&Player)>)> = vec![
        ("shuffle on", Box::new(|p| drop(p.set_shuffle(true)))),
        ("add", Box::new(|p| drop(p.queue_add(&[33], false)))),
        ("play next", Box::new(|p| drop(p.queue_add(&[33], true)))),
        ("remove", Box::new(|p| drop(p.queue_remove(&[3])))),
        ("move", Box::new(|p| drop(p.queue_move(3, 0)))),
        ("play", Box::new(|p| drop(p.play(&[11, 22, 11, 33], 2)))),
    ];
    for (name, change) in changes {
        let r = rig(IDS);
        let p = r.p();
        r.seed(&[11, 22, 11, 33, 11], 2, 4.0, true);
        let seen = p.queue_json()["queueRevision"].as_u64().unwrap();
        change(p);
        let before = full(p);
        assert_ne!(before.rev, seen, "{name} did not move the revision");
        assert!(p.queue_remove_seen(&[0], Some(seen)).is_err(), "{name}: stale remove accepted");
        assert!(p.queue_move_seen(0, 1, Some(seen)).is_err(), "{name}: stale move accepted");
        assert_eq!(full(p), before, "{name}: a refused stale edit changed the player");
        p.queue_move_seen(0, 1, Some(before.rev)).unwrap_or_else(|e| panic!("{name}: current move refused: {e}"));
        let now = full(p).rev;
        p.queue_move_seen(1, 0, None).unwrap();
        assert_ne!(full(p).rev, now);
    }
    let r = rig(IDS);
    let p = r.p();
    r.seed(&[11, 22, 11, 33], 0, 0.0, true);
    let seen = p.queue_json()["queueRevision"].as_u64().unwrap();
    p.next().unwrap();
    p.set_loop("all").unwrap();
    p.prev().unwrap();
    p.queue_remove_seen(&[3], Some(seen)).expect("next/prev/loop must not make an edit stale");
}

/// A refused play (no songs, start past the end) and an empty add change
/// nothing at all: queue, tags, revision, position, pause state, the files
/// waiting from Explorer, play/skip counts, and no engine command.
#[test]
fn rc_refused_play_touches_nothing() {
    let r = rig(IDS);
    let p = r.p();
    r.seed(&[11, 22, 11], 1, 42.0, false);
    p.opened.lock().unwrap().push(Waiting { item: OpenItem::Id(44), from: Origin::Explorer });
    let before = full(p);
    let generation = p.generation.load(Ordering::Relaxed);
    for (name, got) in [("empty play", p.play(&[], 0)), ("start past end", p.play(&[11, 22], 2)), ("empty add", p.queue_add(&[], true))] {
        assert!(got.is_err(), "{name} accepted: {got:?}");
    }
    assert_eq!(full(p), before);
    assert_eq!(p.opened.lock().unwrap().len(), 1, "a refused play dropped the files waiting from Explorer");
    assert_eq!(p.generation.load(Ordering::Relaxed), generation);
    assert_eq!((r.skip_count(22), r.skip_count(11)), (0, 0));
    assert!(play_guard(&[11, 11], 1).is_ok());
}
