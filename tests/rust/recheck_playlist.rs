//! Recheck cases for the revised playlist code (from the hub's probe, run
//! here on the real Library and the playlist rig): the Playlists
//! folder boundary for real `.m3u` files outside it, read failures as
//! errors for Play, names (case, extension, Windows device names), and the
//! write-then-swap save. Synthetic files in the rig's scratch data folder.
use super::case_rig::DataDir;
use super::*;

struct Fx {
    lib: Library,
    data: DataDir,
}

fn fx(tag: &str) -> Fx {
    let data = DataDir::new(&format!("recheck-{tag}"));
    let lib = Library::open(&data.root.join("t.db"), crate::Events::new()).unwrap();
    for id in [11i64, 22, 33] {
        let path = data.root.join("Music").join(format!("{id}.flac"));
        lib.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO tracks (id, path, title, duration) VALUES (?1, ?2, ?3, 205.0)",
                params![id, path.to_string_lossy(), format!("Song {id}")],
            )
            .unwrap();
    }
    Fx { lib, data }
}

impl Fx {
    fn song(&self, id: i64) -> String {
        self.data.root.join("Music").join(format!("{id}.flac")).to_string_lossy().to_string()
    }
    fn write(&self, file: &Path, ids: &[i64]) -> String {
        let lines: Vec<String> = ids.iter().map(|&i| self.song(i)).collect();
        std::fs::write(file, logic::write_m3u(&lines)).unwrap();
        file.to_string_lossy().to_string()
    }
    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.lib.playlists().as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect();
        v.sort();
        v
    }
    fn files(&self, dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        v.sort();
        v
    }
    /// Every edit on `path`, each with the revision a page would have read;
    /// each must be refused.
    fn all_edits(&self, path: &str) -> Vec<(&'static str, Result<Value, String>)> {
        let rev = self.lib.playlist_revision(path);
        vec![
            ("add", self.lib.playlist_add(path, &[11])),
            ("remove", self.lib.playlist_remove(path, &[0], &rev)),
            ("move", self.lib.playlist_move(path, 0, 1, &rev)),
            ("reorder", self.lib.playlist_reorder(path, &[1, 0], &rev)),
            ("rename", self.lib.playlist_rename(path, "Taken")),
            ("delete", self.lib.playlist_delete(path)),
        ]
    }
}

/// Real two-song `.m3u` files that are NOT directly in the Playlists folder
/// (outside it, in a subfolder, reached through `..`, through a symlink,
/// relative to the working folder) and non-playlists inside it are never
/// edited, renamed or deleted. The app's own playlist, by path or by bare
/// name, is (positive control).
#[test]
fn rc_edits_stay_inside_the_playlists_folder() {
    let f = fx("fence");
    let pl = f.lib.playlists_dir();
    let out = f.data.root.join("Outside");
    std::fs::create_dir_all(pl.join("Sub")).unwrap();
    let outside = f.write(&out.join("Out.m3u"), &[11, 22]);
    let via_dots = {
        f.write(&out.join("Dots.m3u8"), &[11, 22]);
        pl.join("..").join("Outside").join("Dots.m3u8").to_string_lossy().to_string()
    };
    let inner = f.write(&pl.join("Sub").join("Inner.m3u"), &[11, 22]);
    let link_target = f.write(&out.join("Target.m3u"), &[11, 22]);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&link_target, pl.join("Link.m3u")).unwrap();
    let link = pl.join("Link.m3u").to_string_lossy().to_string();
    let blank = f.write(&pl.join(" .m3u"), &[11, 22]);
    let note = pl.join("notes.txt");
    std::fs::write(&note, logic::write_m3u(&[f.song(11), f.song(22)])).unwrap();
    let note = note.to_string_lossy().to_string();
    // Relative to the working folder: a file of the test's own, under a name
    // nobody else uses, made new here (never over an existing file) and
    // removed again however the test ends. Nothing of the caller's is touched.
    struct Owned(String);
    impl Drop for Owned {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let rel = format!(
        "smp-rc-rel-{}-{}.m3u",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    );
    let lines: Vec<String> = [11, 22].iter().map(|&i| f.song(i)).collect();
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&rel).expect("a new relative test file");
    let _owned = Owned(rel.clone());
    std::io::Write::write_all(&mut file, logic::write_m3u(&lines).as_bytes()).unwrap();
    drop(file);
    let rel_abs = std::fs::canonicalize(&rel).unwrap().to_string_lossy().to_string();

    let mut bad = Vec::new();
    for target in [&outside, &via_dots, &inner, &link, &blank, &note, &rel, &"../Outside/Out".to_string()] {
        let watched = if target == &link { link_target.clone() } else if target == &rel { rel_abs.clone() } else if target.ends_with("Out") { outside.clone() } else { target.clone() };
        let bytes = std::fs::read(&watched).unwrap();
        for (name, got) in f.all_edits(target) {
            let now = std::fs::read(&watched).ok();
            if got.is_ok() || now.as_deref() != Some(&bytes[..]) {
                bad.push(format!("{name} on {target:?}: {got:?}"));
                if let Some(_) = now {
                } else {
                    break;
                }
            }
        }
    }
    assert!(bad.is_empty(), "edits reached files that are not the app's playlists:\n{}", bad.join("\n"));
    #[cfg(unix)]
    assert!(Path::new(&link).symlink_metadata().is_ok(), "the symlink itself was removed");
    assert_eq!(f.files(&out), vec!["Dots.m3u8", "Out.m3u", "Target.m3u"]);

    // Positive control: the app's own playlist, by path and by bare name.
    let mix = f.write(&pl.join("Mix.m3u"), &[11, 22]);
    f.lib.playlist_add(&mix, &[33]).unwrap();
    f.lib.playlist_add("Mix", &[11]).unwrap();
    assert_eq!(f.lib.playlist_ids(&mix), Ok(vec![11, 22, 33, 11]));
    // A rename can't leave the folder either: separators become dashes.
    let moved = f.lib.playlist_rename(&mix, "../Outside/Evil").unwrap();
    let new_path = PathBuf::from(moved["path"].as_str().unwrap());
    assert_eq!(std::fs::canonicalize(new_path.parent().unwrap()).unwrap(), std::fs::canonicalize(&pl).unwrap());
    assert_eq!(f.files(&out), vec!["Dots.m3u8", "Out.m3u", "Target.m3u"]);
    assert_eq!(moved["name"].as_str(), new_path.file_stem().and_then(|s| s.to_str()));
}

/// What Play queues for a playlist: a gone, unreadable or non-playlist path
/// is an error (with the page's code), never an empty list; an empty file
/// is an empty list, which play_guard then refuses; repeats stay in order
/// and missing songs are skipped.
#[test]
fn rc_play_source_read_failures_are_errors() {
    let f = fx("reads");
    let pl = f.lib.playlists_dir();
    let gone = pl.join("Gone.m3u").to_string_lossy().to_string();
    let folder = pl.join("Folder.m3u");
    std::fs::create_dir(&folder).unwrap();
    let folder = folder.to_string_lossy().to_string();
    let txt = pl.join("list.txt");
    std::fs::write(&txt, f.song(11)).unwrap();
    let txt = txt.to_string_lossy().to_string();
    for (path, code) in [(&gone, "gone"), (&folder, "unreadable"), (&txt, "notPlaylist"), (&String::new(), "gone"), (&"Nope".to_string(), "gone")] {
        let read = f.lib.playlist_tracks(path);
        assert_eq!(read["error"].as_str(), Some(code), "{path:?}: {read:?}");
        assert!(read["message"].as_str().is_some_and(|m| !m.is_empty()), "{path:?}");
        assert!(f.lib.playlist_ids(path).is_err(), "{path:?} gave Play a list");
    }
    let empty = f.write(&pl.join("Empty.m3u"), &[]);
    assert_eq!(f.lib.playlist_ids(&empty), Ok(vec![]));
    assert!(crate::player::play_guard(&f.lib.playlist_ids(&empty).unwrap(), 0).is_err(), "an empty playlist must not play");
    let mut lines = vec![f.song(11), f.song(99), f.song(22), f.song(11)];
    lines.insert(0, "#EXTINF:1,x".into());
    std::fs::write(pl.join("Dup.m3u"), lines.join("\r\n")).unwrap();
    let dup = pl.join("Dup.m3u").to_string_lossy().to_string();
    assert_eq!(f.lib.playlist_ids(&dup), Ok(vec![11, 22, 11]));
    assert_eq!(f.lib.playlist_ids("Dup"), Ok(vec![11, 22, 11]), "bare name");
    assert!(crate::player::play_guard(&[11, 22, 11], 2).is_ok());
}

/// Names: any case and either extension collide (as Windows file names do);
/// a rename keeps the file's own extension; a rename to the same name is a
/// no-op; a case-only rename goes through; Windows device names are refused
/// and write nothing.
#[test]
fn rc_names_case_extension_and_device_names() {
    let f = fx("names");
    let pl = f.lib.playlists_dir();
    let up = f.write(&pl.join("Up.M3U8"), &[11]);
    let jazz = f.lib.playlist_rename(&up, "Jazz").unwrap();
    assert!(jazz["path"].as_str().unwrap().ends_with("Jazz.M3U8"), "{jazz:?}");
    let mix = f.write(&pl.join("Mix.m3u"), &[22]);
    assert!(f.lib.playlist_create("mix").is_err());
    assert!(f.lib.playlist_create("MIX ").is_err());
    assert!(f.lib.playlist_rename(jazz["path"].as_str().unwrap(), "mIx").is_err());
    let before = std::fs::read(&mix).unwrap();
    let same = f.lib.playlist_rename(&mix, "Mix").unwrap();
    assert_eq!((same["path"].as_str(), std::fs::read(&mix).unwrap()), (Some(mix.as_str()), before));
    let lower = f.lib.playlist_rename(&mix, "mix").expect("case-only rename");
    assert_eq!(f.names(), vec!["Jazz".to_string(), "mix".to_string()]);
    assert_eq!(f.lib.playlist_ids(lower["path"].as_str().unwrap()), Ok(vec![22]));

    let files = f.files(&pl);
    for name in ["CON", "con.txt", "Com1", "LPT9", "nul ", "AUX.m3u", " prn"] {
        assert!(f.lib.playlist_create(name).is_err(), "create({name:?}) accepted");
        assert!(f.lib.playlist_rename(lower["path"].as_str().unwrap(), name).is_err(), "rename to {name:?} accepted");
    }
    assert_eq!(f.files(&pl), files, "a refused name wrote something");
    for name in ["Console", "COM10", "LPT", "Comedy", "nulls"] {
        f.lib.playlist_create(name).unwrap_or_else(|e| panic!("create({name:?}) refused: {e}"));
    }
}

/// A save that fails (here: the folder can't take the new file) leaves the
/// old songs and no temporary file; a save that works leaves no temporary
/// file either.
#[cfg(unix)]
#[test]
fn rc_failed_save_keeps_the_old_songs() {
    use std::os::unix::fs::PermissionsExt;
    let f = fx("save");
    let pl = f.lib.playlists_dir();
    let mix = f.write(&pl.join("Mix.m3u"), &[11, 22, 11]);
    f.lib.playlist_move(&mix, 0, 1, &f.lib.playlist_revision(&mix)).unwrap();
    f.lib.playlist_add(&mix, &[33]).unwrap();
    assert_eq!(f.files(&pl), vec!["Mix.m3u"], "a temporary file was left");
    let before = std::fs::read(&mix).unwrap();
    std::fs::set_permissions(&pl, std::fs::Permissions::from_mode(0o555)).unwrap();
    let probe_write = std::fs::write(pl.join("x"), b"");
    if probe_write.is_ok() {
        let _ = std::fs::remove_file(pl.join("x"));
        std::fs::set_permissions(&pl, std::fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("SKIPPED: running with rights that ignore folder permissions");
        return;
    }
    let rev = f.lib.playlist_revision(&mix);
    let got = [
        ("add", f.lib.playlist_add(&mix, &[22])),
        ("remove", f.lib.playlist_remove(&mix, &[0], &rev)),
        ("move", f.lib.playlist_move(&mix, 0, 2, &rev)),
        ("reorder", f.lib.playlist_reorder(&mix, &[3, 2, 1, 0], &rev)),
    ];
    std::fs::set_permissions(&pl, std::fs::Permissions::from_mode(0o755)).unwrap();
    for (name, res) in &got {
        assert!(res.as_ref().is_err_and(|e| e.contains("left as it was")), "{name}: {res:?}");
    }
    assert_eq!(std::fs::read(&mix).unwrap(), before, "a failed save changed the songs");
    assert_eq!(f.files(&pl), vec!["Mix.m3u"], "a failed save left a temporary file");
}

/// Delete, then every edit and read on the old path reports it gone.
#[test]
fn rc_deleted_playlist_reads_as_gone() {
    let f = fx("gone");
    let mix = f.write(&f.lib.playlists_dir().join("Mix.m3u"), &[11, 22]);
    f.lib.playlist_delete(&mix).unwrap();
    assert_eq!(f.lib.playlist_tracks(&mix)["error"].as_str(), Some("gone"));
    for (name, got) in f.all_edits(&mix) {
        assert!(got.as_ref().is_err_and(|e| e.contains("no longer there")), "{name}: {got:?}");
    }
}
