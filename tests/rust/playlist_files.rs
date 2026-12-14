//! Playlist FILE cases (adopted from the hub's qa/opus-playlist-files): what
//! an edit keeps of an annotated .m3u/.m3u8 (#EXTINF, headers, comments,
//! duplicates, relative lines, BOM, CRLF, encoding), and that a selection
//! taken from a stale page never removes or moves the wrong song. Synthetic
//! files in the rig's scratch data folder only; nothing real.
//!
//!   must_*  the contract: an edit keeps the file's data, and a page's edit
//!           by line number names the file it read (`playlistRevision`).
//!   keeps_* behaviour that held before and must keep holding.
//!
//! Each case calls the same Library methods the IPC commands call
//! (playlists.tracks/add/remove/reorder), with the revision the page got from
//! playlists.tracks. With PF_EVIDENCE set, every file state is also written
//! to $PF_EVIDENCE/<case>/<stage>.m3u.
use super::case_rig::DataDir;
use super::*;

struct Pf {
    lib: Library,
    data: DataDir,
    tag: &'static str,
}

fn pf(tag: &'static str) -> Pf {
    let data = DataDir::new(&format!("pf-{tag}"));
    let lib = Library::open(&data.root.join("t.db"), crate::Events::new()).unwrap();
    std::fs::create_dir_all(data.root.join("Playlists").join("sub")).unwrap();
    let p = Pf { lib, data, tag };
    for id in [11i64, 22, 33, 44, 55] {
        p.insert(id, &p.song(id));
    }
    p
}

impl Pf {
    /// 44 lives under the Playlists folder so its relative line resolves.
    fn song(&self, id: i64) -> String {
        if id == 44 {
            return self.data.root.join("Playlists").join("sub").join("44.flac").to_string_lossy().to_string();
        }
        self.data.root.join("Music").join(format!("{id}.flac")).to_string_lossy().to_string()
    }
    fn music(&self, name: &str) -> String {
        self.data.root.join("Music").join(name).to_string_lossy().to_string()
    }
    fn insert(&self, id: i64, path: &str) {
        self.lib
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO tracks (id, path, title, duration) VALUES (?1, ?2, ?3, 205.0)",
                params![id, path, format!("Song {id}")],
            )
            .unwrap();
    }
    fn put(&self, name: &str, bytes: &[u8]) -> String {
        let f = self.data.root.join("Playlists").join(name);
        std::fs::write(&f, bytes).unwrap();
        self.evidence("0-before", bytes);
        f.to_string_lossy().to_string()
    }
    /// Another program rewrites the file while the page is open.
    fn external(&self, path: &str, bytes: &[u8]) {
        std::fs::write(path, bytes).unwrap();
        self.evidence("1-external", bytes);
    }
    fn after(&self, path: &str, stage: &str) -> Vec<u8> {
        let b = std::fs::read(path).unwrap();
        self.evidence(stage, &b);
        b
    }
    fn evidence(&self, stage: &str, bytes: &[u8]) {
        if let Ok(d) = std::env::var("PF_EVIDENCE") {
            let dir = Path::new(&d).join(self.tag);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{stage}.m3u")), bytes).unwrap();
        }
    }
    fn ids(&self, path: &str) -> Vec<i64> {
        self.lib.playlist_ids(path).unwrap()
    }
    /// What the page holds after playlists.tracks: (song id, entry line),
    /// and the revision it sends back with an edit.
    fn page(&self, path: &str) -> (Vec<(i64, usize)>, String) {
        let v = self.lib.playlist_tracks(path);
        assert!(v["error"].is_null(), "read failed: {v:?}");
        let rows = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| (t["id"].as_i64().unwrap(), t["entry"].as_u64().unwrap() as usize))
            .collect();
        (rows, v["playlistRevision"].as_str().expect("a revision").to_string())
    }
    /// The revision a page reading the file now would get.
    fn rev(&self, path: &str) -> String {
        self.page(path).1
    }
    fn plain(&self, ids: &[i64]) -> Vec<u8> {
        let lines: Vec<String> = ids.iter().map(|&i| self.song(i)).collect();
        logic::write_m3u(&lines).into_bytes()
    }
    /// The annotated playlist: header, a free comment, #EXTINF per entry, a
    /// VLC option, a missing song, a duplicate path with its own title, and a
    /// relative line.
    fn annotated_model(&self) -> (Vec<String>, Vec<Entry>) {
        let header = vec![
            "#EXTM3U".to_string(),
            "#PLAYLIST:Road Trip".to_string(),
            "# exported by another player; keep this comment".to_string(),
        ];
        let e = |ann: &[&str], path: String| Entry { ann: ann.iter().map(|s| s.to_string()).collect(), path };
        let entries = vec![
            e(&["#EXTINF:205,Artist A - Song 11"], self.song(11)),
            e(&["#EXTINF:181,Artist B - Song 22 (album version)"], self.song(22)),
            e(&["#EXTINF:-1,Gone Artist - Not On This PC"], self.music("99-missing.flac")),
            e(&["#EXTVLCOPT:start-time=30", "#EXTINF:240,Artist C - Song 33"], self.song(33)),
            e(&["#EXTINF:182,Artist B - Song 22 (live, same path)"], self.song(22)),
            e(&["#EXTINF:150,Artist D - Song 44 (relative)"], "sub/44.flac".to_string()),
        ];
        (header, entries)
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    ann: Vec<String>,
    path: String,
}

fn render(header: &[String], entries: &[Entry], bom: bool, crlf: bool) -> Vec<u8> {
    let nl = if crlf { "\r\n" } else { "\n" };
    let mut s = String::new();
    if bom {
        s.push('\u{feff}');
    }
    for l in header.iter().chain(entries.iter().flat_map(|e| e.ann.iter().chain(std::iter::once(&e.path)))) {
        s.push_str(l);
        s.push_str(nl);
    }
    s.into_bytes()
}

/// Header = '#' lines before the first #EXT line that belongs to an entry;
/// an entry's annotations = the #EXT lines straight above its path line.
fn parse(bytes: &[u8]) -> (Vec<String>, Vec<Entry>) {
    let text = String::from_utf8_lossy(bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut header = Vec::new();
    let mut entries = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let entry_ann = line.starts_with("#EXTINF") || line.starts_with("#EXTVLCOPT");
        if line.starts_with('#') {
            if entry_ann {
                pending.push(line.to_string());
            } else if entries.is_empty() && pending.is_empty() {
                header.push(line.to_string());
            } else {
                pending.push(line.to_string());
            }
        } else {
            entries.push(Entry { ann: std::mem::take(&mut pending), path: line.to_string() });
        }
    }
    (header, entries)
}

fn paths(entries: &[Entry]) -> Vec<String> {
    entries.iter().map(|e| e.path.clone()).collect()
}

/// Runs one edit on the annotated playlist and checks songs first (what
/// holds today), then header and per-entry annotations (the contract).
fn annotated_edit(tag: &'static str, ext: &str, edit: impl Fn(&Pf, &str) -> Result<Value, String>, expect: impl Fn(&mut Vec<Entry>, &Pf)) {
    let p = pf(tag);
    let (header, entries) = p.annotated_model();
    let path = p.put(&format!("Road Trip.{ext}"), &render(&header, &entries, false, false));
    edit(&p, &path).unwrap();
    let after = p.after(&path, "2-after");
    let mut want = entries.clone();
    expect(&mut want, &p);
    let (got_header, got) = parse(&after);
    assert_eq!(paths(&got), paths(&want), "song lines after the edit");
    let mut lost = Vec::new();
    if got_header != header {
        lost.push(format!("header {header:?} became {got_header:?}"));
    }
    let ann = |v: &[Entry]| v.iter().map(|e| e.ann.len()).sum::<usize>();
    if got != want {
        let wrong = got.iter().zip(&want).filter(|(g, w)| g.ann != w.ann).count();
        lost.push(format!(
            "{wrong} of {} song lines lost or swapped their #EXTINF/#EXTVLCOPT ({} annotation lines kept of {})",
            want.len(),
            ann(&got),
            ann(&want)
        ));
    }
    assert!(lost.is_empty(), "{}", lost.join("; "));
}

// ---- annotated files: move, reorder, remove, append -------------------------

#[test]
fn must_keep_extinf_and_header_through_a_move() {
    annotated_edit("move", "m3u8", |p, path| p.lib.playlist_move(path, 0, 3, &p.rev(path)), |w, _| {
        let e = w.remove(0);
        w.insert(3, e);
    });
}

#[test]
fn must_keep_extinf_and_header_through_a_reorder() {
    annotated_edit("reorder", "m3u8", |p, path| p.lib.playlist_reorder(path, &[5, 4, 3, 2, 1, 0], &p.rev(path)), |w, _| w.reverse());
}

#[test]
fn must_drop_only_the_removed_duplicates_extinf() {
    // Remove the second copy of song 22 (file line 4); the first copy keeps
    // its "(album version)" title.
    annotated_edit("remove-dup", "m3u", |p, path| p.lib.playlist_remove(path, &[4], &p.rev(path)), |w, _| {
        w.remove(4);
    });
}

#[test]
fn must_keep_extinf_and_header_through_an_append() {
    annotated_edit("append", "m3u8", |p, path| p.lib.playlist_add(path, &[55]), |w, p| {
        w.push(Entry { ann: vec![], path: p.song(55) });
    });
}

#[test]
fn keeps_songs_duplicates_missing_and_relative_lines_through_every_edit() {
    // Only song lines are compared: what an edit keeps today.
    let p = pf("songs-kept");
    let (header, entries) = p.annotated_model();
    let path = p.put("Road Trip.m3u8", &render(&header, &entries, true, true));
    assert_eq!(p.ids(&path), vec![11, 22, 33, 22, 44], "read before any edit");
    let mut want = paths(&entries);
    p.lib.playlist_move(&path, 0, 3, &p.rev(&path)).unwrap();
    let e = want.remove(0);
    want.insert(3, e);
    p.lib.playlist_reorder(&path, &[5, 4, 3, 2, 1, 0], &p.rev(&path)).unwrap();
    want.reverse();
    // Remove the copy of 22 that now sits on line 1 (the "live" copy).
    p.lib.playlist_remove(&path, &[1], &p.rev(&path)).unwrap();
    want.remove(1);
    p.lib.playlist_add(&path, &[55]).unwrap();
    want.push(p.song(55));
    let after = p.after(&path, "2-after-4-edits");
    assert_eq!(paths(&parse(&after).1), want);
    assert!(want.contains(&"sub/44.flac".to_string()), "relative line stays relative");
    assert!(want.contains(&p.music("99-missing.flac")), "missing song's line stays");
    // Lines now: [sub/44.flac, 11, 33, missing, 22 (first copy), 55].
    assert_eq!(p.ids(&path), vec![44, 11, 33, 22, 55]);
}

#[test]
fn must_keep_bom_and_crlf_of_an_untouched_file_style() {
    let p = pf("bom-crlf");
    let (header, entries) = p.annotated_model();
    let path = p.put("Road Trip.m3u8", &render(&header, &entries, true, true));
    p.lib.playlist_move(&path, 1, 0, &p.rev(&path)).unwrap();
    let after = p.after(&path, "2-after");
    let bom = after.starts_with(&[0xEF, 0xBB, 0xBF]);
    let lf = after.iter().filter(|&&b| b == b'\n').count();
    let crlf = after.windows(2).filter(|w| w == b"\r\n").count();
    assert!(bom && crlf == lf, "byte-order mark kept: {bom}; CRLF line ends kept: {crlf} of {lf}");
}

// ---- encodings ---------------------------------------------------------------

#[test]
fn must_not_mangle_utf8_paths_when_one_line_is_not_utf8() {
    // A UTF-8 playlist with one line another tool appended in ANSI. The
    // whole file is then read as cp1252: the UTF-8 name reads as mojibake
    // (shown missing), and any edit writes the mojibake back for good.
    let p = pf("mixed-encoding");
    let beyonce = p.music("Beyonc\u{e9} - Halo.flac");
    p.insert(66, &beyonce);
    let mut body = Vec::new();
    body.extend_from_slice(b"#EXTM3U\n");
    body.extend_from_slice(beyonce.as_bytes());
    body.push(b'\n');
    body.extend_from_slice(p.song(11).as_bytes());
    body.push(b'\n');
    body.extend_from_slice(p.music("Caf").as_bytes());
    body.extend_from_slice(b"\xE9 Ansi.flac\n");
    let path = p.put("Mixed.m3u8", &body);
    let before_ids = p.ids(&path);
    p.lib.playlist_add(&path, &[22]).unwrap();
    let after = p.after(&path, "2-after-add");
    let kept = after.windows(beyonce.len()).any(|w| w == beyonce.as_bytes());
    assert!(
        kept,
        "the untouched UTF-8 line must keep its bytes (read before edit: {before_ids:?}, after: {:?})",
        p.ids(&path)
    );
}

#[test]
fn must_keep_or_refuse_an_ansi_m3u() {
    // A cp1252 .m3u (old Windows tools). An edit rewrites it as UTF-8, so
    // players reading .m3u as ANSI see "CafÃ©"; byte 0x90 (undefined in
    // cp1252, "ђ" in cp1251) becomes U+FFFD and cannot be got back.
    let p = pf("ansi");
    let mut body = Vec::new();
    body.extend_from_slice(b"#EXTM3U\r\n");
    body.extend_from_slice(p.song(11).as_bytes());
    body.extend_from_slice(b"\r\n");
    let cafe = [p.music("Caf").as_bytes(), b"\xE9.flac"].concat();
    let serb = [p.music("").as_bytes(), b"\x90or\xF0e.flac"].concat();
    for l in [&cafe, &serb] {
        body.extend_from_slice(l);
        body.extend_from_slice(b"\r\n");
    }
    let path = p.put("Old.m3u", &body);
    let edit = p.lib.playlist_add(&path, &[22]);
    let after = p.after(&path, "2-after-add");
    if edit.is_ok() {
        for l in [&cafe, &serb] {
            assert!(
                after.windows(l.len()).any(|w| w == &l[..]),
                "an edit that goes through keeps untouched ANSI lines byte for byte: {:?} missing",
                String::from_utf8_lossy(l)
            );
        }
    }
}

// ---- stale selection ---------------------------------------------------------

/// The page reads [11, 22, 33]; another program then rewrites the file with
/// the SAME number of lines; the page sends the line it saw and the revision
/// it read.
fn stale(tag: &'static str, external: &[i64], pick: i64, act: impl Fn(&Pf, &str, usize, &str) -> Result<Value, String>) -> (Pf, String, Result<Value, String>) {
    let p = pf(tag);
    let path = p.put("Mix.m3u8", &p.plain(&[11, 22, 33]));
    let (page, rev) = p.page(&path);
    let line = page.iter().find(|(id, _)| *id == pick).unwrap().1;
    p.external(&path, &p.plain(external));
    let r = act(&p, &path, line, &rev);
    p.after(&path, "2-after");
    (p, path, r)
}

#[test]
fn must_not_remove_another_song_after_a_same_length_reorder() {
    // Selected 11 (line 0); the file is now [33, 22, 11].
    let (p, path, r) = stale("stale-reorder", &[33, 22, 11], 11, |p, path, l, rev| p.lib.playlist_remove(path, &[l], rev));
    let now = p.ids(&path);
    assert!(
        r.is_err() || now == vec![33, 22],
        "Remove on song 11 must remove 11 or refuse; it answered {r:?} and left {now:?}"
    );
}

#[test]
fn must_not_remove_another_song_after_a_same_length_swap() {
    // Selected 22 (line 1); the other program replaced 22 with 55.
    let (p, path, r) = stale("stale-swap", &[11, 55, 33], 22, |p, path, l, rev| p.lib.playlist_remove(path, &[l], rev));
    let now = p.ids(&path);
    assert!(
        r.is_err() || now == vec![11, 55, 33],
        "22 is no longer there, so Remove must refuse; it answered {r:?} and left {now:?}"
    );
}

#[test]
fn must_not_move_another_song_after_a_same_length_reorder() {
    // Dragged 11 (line 0) onto 33's row (line 2); the file is now [33, 22, 11].
    let (p, path, r) = stale("stale-drag", &[33, 22, 11], 11, |p, path, l, rev| p.lib.playlist_move(path, l, 2, rev));
    let now = p.ids(&path);
    assert!(
        r.is_err() || now == vec![33, 22, 11],
        "the drag moved a song the owner never touched: {r:?}, now {now:?}"
    );
}

#[test]
fn must_not_remove_from_rows_left_stale_by_the_apps_own_remove() {
    // In-app only: the page shows [11, 22, 33, 44]; Remove on 11 goes
    // through; before the page re-renders, Remove on 33's old row (line 2).
    let p = pf("stale-in-app");
    let path = p.put("Mix.m3u8", &p.plain(&[11, 22, 33, 44]));
    let (page, rev) = p.page(&path);
    let line_of = |id| page.iter().find(|(i, _)| *i == id).unwrap().1;
    p.lib.playlist_remove(&path, &[line_of(11)], &rev).unwrap();
    p.after(&path, "1-after-first-remove");
    let r = p.lib.playlist_remove(&path, &[line_of(33)], &rev);
    p.after(&path, "2-after-second-remove");
    let now = p.ids(&path);
    assert!(
        r.is_err() || now == vec![22, 44],
        "second Remove on 33 must remove 33 or refuse; it answered {r:?} and left {now:?}"
    );
}

#[test]
fn keeps_a_stale_line_past_the_end_refused() {
    let (p, path, r) = stale("stale-shorter", &[11, 22], 33, |p, path, l, rev| p.lib.playlist_remove(path, &[l], rev));
    assert!(r.is_err(), "line 2 is gone: {r:?}");
    assert_eq!(p.ids(&path), vec![11, 22]);
}

// ---- added with the fix -------------------------------------------------------

#[test]
fn must_refuse_an_edit_naming_another_revision_and_change_nothing() {
    let p = pf("wrong-rev");
    let path = p.put("Mix.m3u8", &p.plain(&[11, 22, 33]));
    let before = std::fs::read(&path).unwrap();
    for rev in ["", "0000", "not a revision"] {
        assert!(p.lib.playlist_remove(&path, &[0], rev).is_err(), "remove with {rev:?}");
        assert!(p.lib.playlist_move(&path, 0, 2, rev).is_err(), "move with {rev:?}");
        assert!(p.lib.playlist_reorder(&path, &[2, 1, 0], rev).is_err(), "reorder with {rev:?}");
    }
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let r = p.lib.playlist_remove(&path, &[1], &p.rev(&path));
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(p.ids(&path), vec![11, 33]);
}

#[test]
fn must_keep_every_song_two_pages_add_at_once() {
    let p = pf("together");
    let path = p.put("Mix.m3u8", &p.plain(&[11]));
    std::thread::scope(|s| {
        for id in [22i64, 33] {
            let (lib, path) = (&p.lib, &path);
            s.spawn(move || {
                for _ in 0..15 {
                    lib.playlist_add(path, &[id]).unwrap();
                }
            });
        }
    });
    let ids = p.ids(&path);
    assert_eq!(ids.len(), 31, "{ids:?}");
    assert_eq!(ids.iter().filter(|&&i| i == 22).count(), 15);
    assert_eq!(ids.iter().filter(|&&i| i == 33).count(), 15);
}

#[test]
fn must_keep_the_header_of_a_new_or_emptied_playlist() {
    let p = pf("fresh");
    let made = p.lib.playlist_create("Fresh").unwrap();
    let path = made["path"].as_str().unwrap().to_string();
    let header = std::fs::read(&path).unwrap();
    assert!(header.starts_with(b"#EXTM3U"), "{:?}", String::from_utf8_lossy(&header));
    p.lib.playlist_add(&path, &[11]).unwrap();
    let one = p.after(&path, "1-after-first-add");
    assert_eq!(one, [&header[..], p.song(11).as_bytes(), b"\n"].concat());
    p.lib.playlist_remove(&path, &[0], &p.rev(&path)).unwrap();
    assert_eq!(p.after(&path, "2-emptied"), header, "removing the last song keeps the header");
    p.lib.playlist_add(&path, &[22]).unwrap();
    assert_eq!(p.after(&path, "3-refilled"), [&header[..], p.song(22).as_bytes(), b"\n"].concat());
    assert_eq!(p.ids(&path), vec![22]);
}

/// Review r1: a name of only dots and spaces, in any mix, is blank.
#[test]
fn must_refuse_names_of_only_dots_and_spaces() {
    let p = pf("dots");
    let path = p.put("Mix.m3u8", &p.plain(&[11]));
    let before = std::fs::read_dir(p.data.root.join("Playlists")).unwrap().count();
    for name in [". .", " . ", "..", ". . .", " "] {
        assert!(p.lib.playlist_create(name).is_err(), "create({name:?})");
        assert!(p.lib.playlist_rename(&path, name).is_err(), "rename to {name:?}");
    }
    assert_eq!(std::fs::read_dir(p.data.root.join("Playlists")).unwrap().count(), before);
    let made = p.lib.playlist_create(" .Road. ").unwrap();
    assert_eq!(made["name"], "Road");
}
