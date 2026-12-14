//! Playlist integrity cases for the Library's playlist commands: create and
//! rename collisions, the returned path, stale paths and lines, repeated and
//! missing entries, unreadable or vanished playlists, and files outside the
//! Playlists folder. Synthetic files in a scratch folder only.
//!
//! The including module supplies `case_rig::rig(ids) -> impl PlaylistRig`: a
//! Library whose songs are exactly `ids` and whose Playlists folder is a
//! fresh, empty scratch folder. Rigs share process-wide state (the data
//! folder), so a rig must hold a lock for its lifetime.
//!
//! Prefixes as in queue_cases.rs: `must_` fails on the 13 Dec release and
//! should be fixed, `keeps_` passes and must keep passing, `proposed_` fails
//! and is a contract the lead may adopt or drop.

use super::case_rig::rig;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub trait PlaylistRig {
    fn playlists_dir(&self) -> PathBuf;
    /// A scratch folder outside the Playlists folder.
    fn outside_dir(&self) -> PathBuf;
    /// The library path of a synthetic song (no file needs to exist).
    fn song_path(&self, id: i64) -> String;
    /// `playlists.list`
    fn list(&self) -> Value;
    /// `playlists.tracks`. An implementation may report a failed read as Err
    /// or as Ok with a non-null `error` field (or `unreadable: true`).
    fn tracks(&self, path: &str) -> Result<Value, String>;
    /// The ids `player.play {playlist}` would queue.
    fn track_ids(&self, path: &str) -> Vec<i64>;
    fn create(&self, name: &str) -> Result<Value, String>;
    fn rename(&self, path: &str, name: &str) -> Result<Value, String>;
    fn delete(&self, path: &str) -> Result<Value, String>;
    fn add(&self, path: &str, ids: &[i64]) -> Result<Value, String>;
    fn remove(&self, path: &str, lines: &[usize]) -> Result<Value, String>;
    fn move_line(&self, path: &str, from: usize, to: usize) -> Result<Value, String>;
    fn reorder(&self, path: &str, order: &[usize]) -> Result<Value, String>;
}

const SONGS: &[i64] = &[11, 22, 33];

/// Write a synthetic playlist file straight to disk.
fn write_playlist(dir: &Path, file_name: &str, lines: &[String]) -> String {
    let mut body = String::from("#EXTM3U\n");
    for l in lines {
        body.push_str(l);
        body.push('\n');
    }
    let file = dir.join(file_name);
    std::fs::write(&file, body).unwrap();
    file.to_string_lossy().to_string()
}

/// The song lines of a playlist file as written (comments skipped).
fn lines_of(path: &str) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

/// (name, path) for every listed playlist.
fn listed(r: &impl PlaylistRig) -> Vec<(String, String)> {
    r.list()
        .as_array()
        .expect("playlists.list is an array")
        .iter()
        .map(|p| (p["name"].as_str().unwrap_or("").to_string(), p["path"].as_str().unwrap_or("").to_string()))
        .collect()
}

fn names(r: &impl PlaylistRig) -> Vec<String> {
    let mut n: Vec<String> = listed(r).into_iter().map(|(n, _)| n).collect();
    n.sort();
    n
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    v.sort();
    v
}

fn read_failed(r: &Result<Value, String>) -> bool {
    match r {
        Err(_) => true,
        Ok(v) => !v["error"].is_null() || v["unreadable"].as_bool() == Some(true),
    }
}

fn ids_of(v: &Value) -> Vec<i64> {
    v["items"].as_array().map(|a| a.iter().filter_map(|t| t["id"].as_i64()).collect()).unwrap_or_default()
}

// ---------------------------------------------------------------- must_

/// Evidence flow 3: an unreadable playlist must not read as an empty one, so
/// the page can offer Retry and never plays or edits on an empty answer. A
/// folder named like a playlist is unreadable as a file on every system.
#[test]
fn must_report_unreadable_playlist_apart_from_empty() {
    let r = rig(SONGS);
    let dir = r.playlists_dir();
    let empty = write_playlist(&dir, "Empty.m3u", &[]);
    let fine = r.tracks(&empty);
    assert!(!read_failed(&fine), "an empty playlist is not a failure: {fine:?}");
    assert_eq!(ids_of(fine.as_ref().unwrap()), Vec::<i64>::new());

    let broken = dir.join("Broken.m3u");
    std::fs::create_dir(&broken).unwrap();
    let got = r.tracks(&broken.to_string_lossy());
    assert!(read_failed(&got), "an unreadable playlist read as {got:?}, the same as an empty one");
}

/// Creating a playlist with a blank name (empty, spaces or dots) made an
/// invisible `.m3u` file (the list skips it) and answered ok. Refuse it and
/// write nothing.
#[test]
fn must_refuse_blank_names_on_create() {
    let r = rig(SONGS);
    let dir = r.playlists_dir();
    write_playlist(&dir, "Mix.m3u", &[r.song_path(11)]);
    let before = files_in(&dir);
    for name in ["", "   ", "..", " . "] {
        let made = r.create(name);
        assert_eq!(files_in(&dir), before, "create({name:?}) wrote a file (answer {made:?})");
        assert!(made.is_err(), "create({name:?}) was accepted: {made:?}");
    }
}

/// Renaming to a blank name moved the playlist to `.m3u`, which the list
/// never shows: the playlist and its songs vanished from the app. Refuse it
/// and leave the playlist where it was.
#[test]
fn must_refuse_blank_names_on_rename() {
    for name in ["", "  ", "..."] {
        let r = rig(SONGS);
        let mix = write_playlist(&r.playlists_dir(), "Mix.m3u", &[r.song_path(11)]);
        let renamed = r.rename(&mix, name);
        assert_eq!(names(&r), vec!["Mix".to_string()], "rename to {name:?} hid the playlist (answer {renamed:?})");
        assert!(renamed.is_err(), "rename to {name:?} was accepted: {renamed:?}");
        assert_eq!(lines_of(&mix), vec![r.song_path(11)]);
    }
}

/// `playlists.list` shows `.m3u8` files too, but create and rename only
/// checked for `<name>.m3u`, so a second "Mix" appeared beside `Mix.m3u8`.
/// A name already in the list is a collision.
#[test]
fn must_refuse_a_name_already_listed() {
    for step in ["create", "rename"] {
        let r = rig(SONGS);
        let dir = r.playlists_dir();
        write_playlist(&dir, "Mix.m3u8", &[r.song_path(11)]);
        let jazz = write_playlist(&dir, "Jazz.m3u", &[r.song_path(22)]);
        let got = if step == "create" { r.create("Mix") } else { r.rename(&jazz, "Mix") };
        assert_eq!(names(&r), vec!["Jazz".to_string(), "Mix".to_string()], "{step} Mix beside Mix.m3u8: {got:?}");
        assert!(got.is_err(), "{step} Mix beside Mix.m3u8 was accepted: {got:?}");
        assert_eq!(lines_of(&jazz), vec![r.song_path(22)]);
    }
}

/// Playlist edits accept any existing file with an extension. A stale or
/// wrong path (a song, a text file) was rewritten as a playlist, renamed into
/// the Playlists folder or deleted. Every edit must stay inside the Playlists
/// folder and refuse other files untouched. (Not in the music evidence: found
/// while writing these cases.)
#[test]
fn must_keep_playlist_edits_inside_the_playlists_folder() {
    let r = rig(SONGS);
    let out = r.outside_dir();
    let song = out.join("Song.flac");
    let note = out.join("notes.txt");
    let bytes: &[u8] = b"synthetic bytes, not a playlist\n";
    let mut failures = Vec::new();
    for (i, file) in [&song, &note].into_iter().enumerate() {
        let path = file.to_string_lossy().to_string();
        let attempts: Vec<(&str, Box<dyn Fn() -> Result<Value, String> + '_>)> = vec![
            ("add", Box::new(|| r.add(&path, &[11]))),
            ("remove", Box::new(|| r.remove(&path, &[0]))),
            ("move", Box::new(|| r.move_line(&path, 0, 1))),
            ("reorder", Box::new(|| r.reorder(&path, &[0]))),
            ("rename", Box::new(|| r.rename(&path, &format!("Taken{i}")))),
            ("delete", Box::new(|| r.delete(&path))),
        ];
        for (name, attempt) in attempts {
            std::fs::write(file, bytes).unwrap();
            let got = attempt();
            let now = std::fs::read(file).ok();
            if got.is_ok() || now.as_deref() != Some(bytes) {
                failures.push(format!("{name} on {}: answer {got:?}, file now {:?}", file.display(), now.map(|b| String::from_utf8_lossy(&b).to_string())));
            }
        }
    }
    assert!(failures.is_empty(), "edits reached files outside the Playlists folder:\n{}", failures.join("\n"));
    assert_eq!(names(&r), Vec::<String>::new(), "a file outside was moved into the Playlists folder");
}

// ---------------------------------------------------------------- keeps_

/// Create answers the path the list shows, so the page can name the new
/// playlist by its path. A name that cleans up to an existing one collides.
#[test]
fn keeps_create_returning_the_listed_path() {
    let r = rig(SONGS);
    let made = r.create("Jazz").expect("create Jazz");
    let path = made["path"].as_str().expect("create answers a path").to_string();
    assert!(Path::new(&path).is_file());
    assert_eq!(listed(&r), vec![("Jazz".to_string(), path.clone())]);
    let read = r.tracks(&path);
    assert!(!read_failed(&read));
    assert_eq!(ids_of(read.as_ref().unwrap()), Vec::<i64>::new());
    for twin in ["Jazz", "Jazz.", " Jazz ", "Jazz. "] {
        assert!(r.create(twin).is_err(), "create({twin:?}) should collide with Jazz");
    }
    r.create("Mi/x").expect("create Mi/x");
    assert!(r.create("Mi-x").is_err(), "Mi/x and Mi-x share a file name");
    assert_eq!(names(&r), vec!["Jazz".to_string(), "Mi-x".to_string()]);
}

/// Evidence flow 1 backend half: a create that collides leaves the existing
/// playlist exactly as it was and still listed.
#[test]
fn keeps_original_untouched_when_create_collides() {
    let r = rig(SONGS);
    let dir = r.playlists_dir();
    let mix = write_playlist(&dir, "Mix.m3u", &[r.song_path(11), r.song_path(22)]);
    let before = std::fs::read(&mix).unwrap();
    assert!(r.create("Mix").is_err());
    assert_eq!(std::fs::read(&mix).unwrap(), before);
    let list = r.list();
    let row = &list.as_array().unwrap()[0];
    assert_eq!((row["name"].as_str(), row["trackCount"].as_i64()), (Some("Mix"), Some(2)));
}

/// Rename answers the new path; the songs follow in order; a collision
/// changes neither playlist; the old path is gone for every edit.
#[test]
fn keeps_rename_tied_to_the_returned_path() {
    let r = rig(SONGS);
    let dir = r.playlists_dir();
    let mix = write_playlist(&dir, "Mix.m3u", &[r.song_path(11), r.song_path(22), r.song_path(11)]);
    let jazz = write_playlist(&dir, "Jazz.m3u", &[r.song_path(33)]);
    assert!(r.rename(&mix, "Jazz").is_err(), "rename onto Jazz must collide");
    assert_eq!((lines_of(&mix).len(), lines_of(&jazz)), (3, vec![r.song_path(33)]));

    let moved = r.rename(&mix, "Blues").expect("rename to Blues");
    let blues = moved["path"].as_str().expect("rename answers a path").to_string();
    assert!(Path::new(&blues).is_file() && !Path::new(&mix).exists());
    assert_eq!(r.track_ids(&blues), vec![11, 22, 11]);
    assert_eq!(names(&r), vec!["Blues".to_string(), "Jazz".to_string()]);
    assert!(listed(&r).contains(&("Blues".to_string(), blues.clone())));

    // The old path is stale now: every edit on it is refused and writes nothing.
    let stale = [
        ("add", r.add(&mix, &[22])),
        ("remove", r.remove(&mix, &[0])),
        ("move", r.move_line(&mix, 0, 1)),
        ("reorder", r.reorder(&mix, &[2, 1, 0])),
        ("rename", r.rename(&mix, "Soul")),
        ("delete", r.delete(&mix)),
    ];
    for (name, got) in stale {
        assert!(got.is_err(), "{name} on the old path was accepted: {got:?}");
    }
    assert!(!Path::new(&mix).exists());
    assert_eq!(r.track_ids(&blues), vec![11, 22, 11]);
    assert_eq!(names(&r), vec!["Blues".to_string(), "Jazz".to_string()]);
}

/// Repeated and missing songs keep their own lines through every edit; the
/// page addresses songs by `entry`, the line in the file.
#[test]
fn keeps_duplicate_and_missing_entries_on_their_lines() {
    let r = rig(SONGS);
    let (s11, s22, gone) = (r.song_path(11), r.song_path(22), r.song_path(99));
    let mix = write_playlist(&r.playlists_dir(), "Mix.m3u", &[s11.clone(), gone.clone(), s22.clone(), s11.clone()]);
    let read = r.tracks(&mix).expect("read Mix");
    let rows: Vec<(i64, i64)> = read["items"].as_array().unwrap().iter().map(|t| (t["id"].as_i64().unwrap(), t["entry"].as_i64().unwrap())).collect();
    assert_eq!(rows, vec![(11, 0), (22, 2), (11, 3)]);
    assert_eq!(read["missing"].as_i64(), Some(1));
    assert_eq!(r.track_ids(&mix), vec![11, 22, 11], "Play keeps repeats in order");

    r.remove(&mix, &[2]).unwrap();
    assert_eq!(lines_of(&mix), vec![s11.clone(), gone.clone(), s11.clone()]);
    r.move_line(&mix, 2, 1).unwrap();
    assert_eq!(lines_of(&mix), vec![s11.clone(), s11.clone(), gone.clone()]);
    r.reorder(&mix, &[2, 0, 1]).unwrap();
    assert_eq!(lines_of(&mix), vec![gone.clone(), s11.clone(), s11.clone()]);
    r.add(&mix, &[22, 11]).unwrap();
    assert_eq!(lines_of(&mix), vec![gone, s11.clone(), s11.clone(), s22, s11]);
}

/// Edits on an unreadable playlist fail and leave it alone (a portable twin
/// of the Windows-only locked-file test in library.rs).
#[test]
fn keeps_unreadable_playlist_unwritten() {
    let r = rig(SONGS);
    let broken = r.playlists_dir().join("Broken.m3u");
    std::fs::create_dir(&broken).unwrap();
    let path = broken.to_string_lossy().to_string();
    let got = [
        ("add", r.add(&path, &[11])),
        ("remove", r.remove(&path, &[0])),
        ("move", r.move_line(&path, 0, 0)),
        ("reorder", r.reorder(&path, &[])),
    ];
    for (name, res) in got {
        assert!(res.is_err(), "{name} on an unreadable playlist was accepted: {res:?}");
    }
    assert!(broken.is_dir());
}

/// Line moves and full orders that name a line no longer there are refused.
#[test]
fn keeps_stale_line_moves_refused() {
    let r = rig(SONGS);
    let mix = write_playlist(&r.playlists_dir(), "Mix.m3u", &[r.song_path(11), r.song_path(22)]);
    let before = std::fs::read(&mix).unwrap();
    for (name, res) in [
        ("move from 5", r.move_line(&mix, 5, 0)),
        ("move to 2", r.move_line(&mix, 0, 2)),
        ("order too short", r.reorder(&mix, &[0])),
        ("order repeats", r.reorder(&mix, &[1, 1])),
        ("order out of range", r.reorder(&mix, &[0, 2])),
    ] {
        assert!(res.is_err(), "{name} was accepted");
    }
    assert_eq!(std::fs::read(&mix).unwrap(), before);
}

// ---------------------------------------------------------------- proposed_

/// A playlist deleted since the page listed it reads like an empty one.
/// Report it as gone so the page can refresh rather than show "empty".
#[test]
fn proposed_report_a_vanished_playlist_apart_from_empty() {
    let r = rig(SONGS);
    let gone = r.playlists_dir().join("Gone.m3u");
    let got = r.tracks(&gone.to_string_lossy());
    assert!(read_failed(&got), "a vanished playlist read as {got:?}");
}

/// Edits that would change nothing (no lines, a line no longer there, no
/// known songs) are refused like a stale move, so the page never reports a
/// change that did not happen. The release answers ok.
#[test]
fn proposed_refuse_empty_or_stale_line_edits() {
    let r = rig(SONGS);
    let mix = write_playlist(&r.playlists_dir(), "Mix.m3u", &[r.song_path(11), r.song_path(22)]);
    let before = std::fs::read(&mix).unwrap();
    let got = [
        ("remove no lines", r.remove(&mix, &[])),
        ("remove line 2 of 2", r.remove(&mix, &[2])),
        ("add no songs", r.add(&mix, &[])),
        ("add only unknown songs", r.add(&mix, &[99])),
    ];
    assert_eq!(std::fs::read(&mix).unwrap(), before);
    let accepted: Vec<&str> = got.iter().filter(|(_, res)| res.is_ok()).map(|(n, _)| *n).collect();
    assert!(accepted.is_empty(), "accepted: {accepted:?}");
}
