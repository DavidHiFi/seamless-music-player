//! A playlist file kept as its own bytes. An edit moves, drops or adds whole
//! entries: a song line together with the lines just above it (its `#EXTINF`
//! title, player options, comments). Every byte an edit does not touch (the
//! header, the other entries, the byte-order mark, line ends, the text
//! encoding) is written back exactly as it was read.
//!
//! Each line is read on its own: as UTF-8 when it is valid UTF-8, else as
//! Windows-1252 (older Windows tools), so one line in another encoding never
//! garbles the rest. A song added to a file that is not UTF-8 is written in
//! Windows-1252, or refused when its name can't be written that way.
//!
//! A UTF-16 file (Notepad's "Unicode") is read, but every edit is refused
//! and the file left as it is: its lines can't be moved as bytes.
//!
//! Entries are the lines `logic::read_m3u` reads as songs (not blank, not
//! starting with `#`), in the same order, so an entry's number is the line
//! number the page shows.

/// Tags that belong to the song line below them. Above the first song, the
/// first of these starts that song's own lines; everything before it is the
/// file's header.
const ENTRY_TAGS: [&str; 3] = ["#EXTINF", "#EXTVLCOPT", "#EXTGRP"];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Text {
    /// The whole file is UTF-8.
    Utf8,
    /// Not UTF-8, and no line holds UTF-8 beyond plain ASCII: Windows-1252.
    Ansi,
    /// Some lines UTF-8, some not (lines added by different tools).
    Mixed,
    /// UTF-16 with its byte-order mark: read only.
    Utf16,
}

#[derive(Clone, Debug)]
struct Entry {
    /// Its lines as read, each with its own line end; the song line last.
    lines: Vec<Vec<u8>>,
    /// The song line as text, without its line end.
    raw_path: String,
}

/// A playlist file split into its header, its entries and what follows the
/// last song, each line kept as bytes.
#[derive(Clone, Debug)]
pub struct PlaylistText {
    bom: bool,
    text: Text,
    /// The line end most lines use; new lines get it.
    newline: &'static [u8],
    head: Vec<Vec<u8>>,
    entries: Vec<Entry>,
    tail: Vec<Vec<u8>>,
}

/// What an edit of a UTF-16 file answers.
const UTF16_REFUSED: &str =
    "This playlist is saved as UTF-16 text, which can't be edited here, so it was left as it was";

impl PlaylistText {
    pub fn parse(bytes: &[u8]) -> Self {
        if let Some(text) = utf16_text(bytes) {
            // Read only: the song lines for the page; the bytes stay whole.
            let entries = text
                .split('\n')
                .map(|l| l.trim_end_matches('\r'))
                .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
                .map(|l| Entry { lines: Vec::new(), raw_path: l.to_string() })
                .collect();
            return Self {
                bom: false,
                text: Text::Utf16,
                newline: b"\n",
                head: vec![bytes.to_vec()],
                entries,
                tail: Vec::new(),
            };
        }
        let (bom, body) = match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]) {
            Some(rest) => (true, rest),
            None => (false, bytes),
        };
        let lines = split_lines(body);
        let text = if std::str::from_utf8(body).is_ok() {
            Text::Utf8
        } else if bom || lines.iter().any(|l| !l.is_ascii() && std::str::from_utf8(l).is_ok()) {
            Text::Mixed
        } else {
            Text::Ansi
        };
        let crlf = lines.iter().filter(|l| l.ends_with(b"\r\n")).count();
        let lf = lines.iter().filter(|l| l.ends_with(b"\n")).count() - crlf;
        let newline: &'static [u8] = if crlf > lf { b"\r\n" } else { b"\n" };
        let mut head = Vec::new();
        let mut entries = Vec::new();
        let mut pending: Vec<Vec<u8>> = Vec::new();
        for raw in lines {
            let line = line_text(raw);
            if line.trim().is_empty() || line.starts_with('#') {
                pending.push(raw.to_vec());
                continue;
            }
            let mut block = std::mem::take(&mut pending);
            if entries.is_empty() {
                let own = split_at_entry_tag(&mut block);
                head = block;
                block = own;
            }
            block.push(raw.to_vec());
            entries.push(Entry { lines: block, raw_path: line });
        }
        // No song at all (a new or emptied playlist): its lines are still the
        // header, up to a title left without a song, which stays after any
        // song added later rather than become that song's title.
        let mut tail = pending;
        if entries.is_empty() {
            let orphans = split_at_entry_tag(&mut tail);
            head = std::mem::replace(&mut tail, orphans);
        }
        Self { bom, text, newline, head, entries, tail }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The song lines, in order, as written (relative paths stay relative).
    pub fn paths(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.raw_path.clone()).collect()
    }

    /// Drop entries, each with its own lines. Every index must be there.
    pub fn remove(&mut self, indexes: &[usize]) -> Result<(), String> {
        self.editable()?;
        let mut idx = indexes.to_vec();
        idx.sort_unstable();
        idx.dedup();
        if idx.is_empty() {
            return Err("No songs to remove".into());
        }
        if idx.last().is_some_and(|&i| i >= self.entries.len()) {
            return Err("That song is no longer in the playlist".into());
        }
        for i in idx.into_iter().rev() {
            self.entries.remove(i);
        }
        Ok(())
    }

    /// Move one entry, with its own lines, to where another sits.
    pub fn move_entry(&mut self, from: usize, to: usize) -> Result<(), String> {
        self.editable()?;
        if from >= self.entries.len() || to >= self.entries.len() {
            return Err("That song is no longer in the playlist".into());
        }
        let e = self.entries.remove(from);
        self.entries.insert(to, e);
        Ok(())
    }

    /// Put the entries in a new order: every index exactly once ([0, 0, 2]
    /// would copy the first song over the second and lose it).
    pub fn reorder(&mut self, order: &[usize]) -> Result<(), String> {
        self.editable()?;
        if order.len() != self.entries.len() {
            return Err("reorder needs every index once".into());
        }
        let mut used = vec![false; self.entries.len()];
        let mut reordered = Vec::with_capacity(self.entries.len());
        for &i in order {
            let Some(seen) = used.get_mut(i) else {
                return Err("reorder index out of range".into());
            };
            if std::mem::replace(seen, true) {
                return Err("reorder needs every index once".into());
            }
            reordered.push(self.entries[i].clone());
        }
        self.entries = reordered;
        Ok(())
    }

    /// Add a song line after the last song (before any lines that follow it,
    /// so a stray title there never sticks to the new song). A file that is
    /// not UTF-8 gets it in Windows-1252, or refuses a name that can't be
    /// written so.
    pub fn append(&mut self, path: &str) -> Result<(), String> {
        self.editable()?;
        let cannot = || {
            format!(
                "This playlist is saved in an older text format that can't hold the name \
                 \"{path}\", so it was left as it was"
            )
        };
        let mut line = if path.is_ascii() || self.text != Text::Ansi {
            path.as_bytes().to_vec()
        } else {
            path.chars().map(cp1252_byte).collect::<Option<Vec<u8>>>().ok_or_else(cannot)?
        };
        // The line must read back as this song: Windows-1252 bytes that also
        // happen to be UTF-8 ("Ã©" is "é") would name another one.
        if line_text(&line) != path || path.trim().is_empty() || path.starts_with('#') {
            return Err(cannot());
        }
        if self.head.is_empty() && self.entries.is_empty() && self.tail.is_empty() {
            let mut header = b"#EXTM3U".to_vec();
            header.extend_from_slice(self.newline);
            self.head.push(header);
        }
        line.extend_from_slice(self.newline);
        self.entries.push(Entry { lines: vec![line], raw_path: path.to_string() });
        Ok(())
    }

    fn editable(&self) -> Result<(), String> {
        if self.text == Text::Utf16 {
            return Err(UTF16_REFUSED.into());
        }
        Ok(())
    }

    /// The file's bytes. A line that ended the file without a line end gets
    /// one when something now follows it.
    pub fn to_bytes(&self) -> Vec<u8> {
        if self.text == Text::Utf16 {
            return self.head.concat();
        }
        let mut out = Vec::new();
        if self.bom {
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        }
        let lines: Vec<&Vec<u8>> = self
            .head
            .iter()
            .chain(self.entries.iter().flat_map(|e| e.lines.iter()))
            .chain(self.tail.iter())
            .collect();
        let last = lines.len().saturating_sub(1);
        for (i, line) in lines.into_iter().enumerate() {
            out.extend_from_slice(line);
            if i < last && !line.ends_with(b"\n") {
                out.extend_from_slice(self.newline);
            }
        }
        out
    }
}

/// A file's revision: the SHA-1 of its bytes, in hex. A page sends back the
/// revision it read, so an edit by line number never lands on a file that
/// changed since.
pub fn revision(bytes: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    Sha1::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Split lines above a song (or above none) at the first tag that belongs
/// to a song: `lines` keeps the header part, the rest is returned.
fn split_at_entry_tag(lines: &mut Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    let start = lines
        .iter()
        .position(|l| {
            let l = line_text(l);
            ENTRY_TAGS.iter().any(|t| l.starts_with(t))
        })
        .unwrap_or(lines.len());
    lines.split_off(start)
}

/// A UTF-16 file's text, when the file starts with a UTF-16 byte-order mark.
fn utf16_text(bytes: &[u8]) -> Option<String> {
    let (little, body) = match bytes {
        [0xFF, 0xFE, rest @ ..] => (true, rest),
        [0xFE, 0xFF, rest @ ..] => (false, rest),
        _ => return None,
    };
    let units = body.chunks(2).map(|c| {
        let pair = [c[0], *c.get(1).unwrap_or(&0)];
        if little { u16::from_le_bytes(pair) } else { u16::from_be_bytes(pair) }
    });
    Some(char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect())
}

/// The lines of a file body, each with its own line end (`\n` or `\r\n`); a
/// last line without one is a line too.
fn split_lines(body: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, &b) in body.iter().enumerate() {
        if b == b'\n' {
            out.push(&body[start..=i]);
            start = i + 1;
        }
    }
    if start < body.len() {
        out.push(&body[start..]);
    }
    out
}

/// One line as text, without its line end: UTF-8 when it is, else
/// Windows-1252.
fn line_text(raw: &[u8]) -> String {
    let bare = raw.strip_suffix(b"\n").unwrap_or(raw);
    let text = match std::str::from_utf8(bare) {
        Ok(s) => s.to_string(),
        Err(_) => bare.iter().map(|&b| cp1252(b)).collect(),
    };
    text.trim_end_matches('\r').to_string()
}

const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}', '\u{017D}', '\u{FFFD}',
    '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
];

/// One Windows-1252 byte as a character (the five bytes it leaves undefined
/// read as U+FFFD).
pub(crate) fn cp1252(b: u8) -> char {
    match b {
        0x80..=0x9F => CP1252_HIGH[(b - 0x80) as usize],
        _ => b as char,
    }
}

/// One character as a Windows-1252 byte, when it has one.
fn cp1252_byte(c: char) -> Option<u8> {
    match c as u32 {
        0..=0x7F | 0xA0..=0xFF => Some(c as u32 as u8),
        _ if c == '\u{FFFD}' => None,
        _ => CP1252_HIGH.iter().position(|&h| h == c).map(|i| 0x80 + i as u8),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROAD_TRIP: &str = "#EXTM3U\r\n#PLAYLIST:Road Trip\r\n# keep me\r\n\
        #EXTINF:205,A - One\r\nC:\\M\\1.flac\r\n\
        #EXTINF:181,B - Two\r\nC:\\M\\2.flac\r\n\
        #EXTVLCOPT:start-time=30\r\n#EXTINF:240,C - Three\r\nC:\\M\\3.flac\r\n\
        #EXTINF:182,B - Two (live)\r\nC:\\M\\2.flac\r\n";

    fn bom(text: &str) -> Vec<u8> {
        [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat()
    }

    #[test]
    fn an_untouched_file_comes_back_byte_for_byte() {
        for bytes in [
            bom(ROAD_TRIP),
            ROAD_TRIP.replace("\r\n", "\n").into_bytes(),
            b"no header\nno end".to_vec(),
            b"\xEF\xBB\xBF".to_vec(),
            Vec::new(),
            b"#EXTM3U\n\nC:\\Caf\xE9.mp3\r\n# trailing\n\n".to_vec(),
        ] {
            assert_eq!(PlaylistText::parse(&bytes).to_bytes(), bytes);
        }
    }

    #[test]
    fn entries_are_the_song_lines_read_m3u_reads() {
        let body = String::from_utf8(bom(ROAD_TRIP)).unwrap();
        let dir = std::path::Path::new("C:\\M");
        let read: Vec<String> =
            crate::logic::read_m3u(&body, dir).into_iter().map(|e| e.raw_path).collect();
        assert_eq!(PlaylistText::parse(&bom(ROAD_TRIP)).paths(), read);
    }

    #[test]
    fn a_move_takes_its_titles_and_keeps_bom_crlf_and_header() {
        let mut t = PlaylistText::parse(&bom(ROAD_TRIP));
        t.move_entry(2, 0).unwrap();
        let want = "#EXTM3U\r\n#PLAYLIST:Road Trip\r\n# keep me\r\n\
            #EXTVLCOPT:start-time=30\r\n#EXTINF:240,C - Three\r\nC:\\M\\3.flac\r\n\
            #EXTINF:205,A - One\r\nC:\\M\\1.flac\r\n\
            #EXTINF:181,B - Two\r\nC:\\M\\2.flac\r\n\
            #EXTINF:182,B - Two (live)\r\nC:\\M\\2.flac\r\n";
        assert_eq!(t.to_bytes(), bom(want));
    }

    #[test]
    fn removing_one_copy_keeps_the_other_copys_title() {
        let mut t = PlaylistText::parse(ROAD_TRIP.as_bytes());
        t.remove(&[3]).unwrap();
        let out = String::from_utf8(t.to_bytes()).unwrap();
        assert!(out.contains("B - Two\r\nC:\\M\\2.flac"), "{out}");
        assert!(!out.contains("(live)"), "{out}");
        assert!(t.remove(&[3]).is_err(), "a line past the end is refused");
    }

    #[test]
    fn an_append_keeps_everything_else_and_the_line_ends() {
        let mut t = PlaylistText::parse(ROAD_TRIP.as_bytes());
        t.append("C:\\M\\5.flac").unwrap();
        assert_eq!(t.to_bytes(), format!("{ROAD_TRIP}C:\\M\\5.flac\r\n").into_bytes());
        // A last line without a line end gets one before the new song.
        let mut t = PlaylistText::parse(b"#EXTM3U\nC:\\a.mp3");
        t.append("C:\\b.mp3").unwrap();
        assert_eq!(t.to_bytes(), b"#EXTM3U\nC:\\a.mp3\nC:\\b.mp3\n");
        // An empty file starts with the usual header.
        let mut t = PlaylistText::parse(b"");
        t.append("C:\\a.mp3").unwrap();
        assert_eq!(t.to_bytes(), b"#EXTM3U\nC:\\a.mp3\n");
    }

    /// Hub r: a playlist with no song keeps its header above the first one
    /// added; a title with no song stays below it.
    #[test]
    fn the_first_song_goes_below_the_header() {
        // A new playlist, as playlist_create writes it.
        let mut t = PlaylistText::parse(b"#EXTM3U\n");
        t.append("A.flac").unwrap();
        assert_eq!(t.to_bytes(), b"#EXTM3U\nA.flac\n");
        // Header and comments, BOM and CRLF.
        let head = bom("#EXTM3U\r\n#PLAYLIST:Mix\r\n# a note\r\n\r\n");
        let mut t = PlaylistText::parse(&head);
        t.append("C:\\A.flac").unwrap();
        assert_eq!(t.to_bytes(), [&head[..], b"C:\\A.flac\r\n"].concat());
        // A header without a last line end gets one first.
        let mut t = PlaylistText::parse(b"#EXTM3U");
        t.append("A.flac").unwrap();
        assert_eq!(t.to_bytes(), b"#EXTM3U\nA.flac\n");
        // A title left without its song never becomes the new song's title.
        let mut t = PlaylistText::parse(b"#EXTM3U\n# note\n#EXTINF:5,Ghost\n");
        t.append("A.flac").unwrap();
        assert_eq!(t.to_bytes(), b"#EXTM3U\n# note\nA.flac\n#EXTINF:5,Ghost\n");
        assert_eq!(PlaylistText::parse(&t.to_bytes()).paths(), vec!["A.flac".to_string()]);
    }

    #[test]
    fn emptied_saved_and_refilled_keeps_the_header() {
        let mut t = PlaylistText::parse(&bom(ROAD_TRIP));
        t.remove(&[0, 1, 2, 3]).unwrap();
        let emptied = t.to_bytes();
        assert_eq!(emptied, bom("#EXTM3U\r\n#PLAYLIST:Road Trip\r\n# keep me\r\n"));
        let mut t = PlaylistText::parse(&emptied);
        assert!(t.paths().is_empty());
        t.append("C:\\M\\9.flac").unwrap();
        assert_eq!(t.to_bytes(), bom("#EXTM3U\r\n#PLAYLIST:Road Trip\r\n# keep me\r\nC:\\M\\9.flac\r\n"));
        t.append("C:\\M\\8.flac").unwrap();
        let again = PlaylistText::parse(&t.to_bytes());
        assert_eq!(again.paths(), vec!["C:\\M\\9.flac".to_string(), "C:\\M\\8.flac".to_string()]);
    }

    #[test]
    fn an_ansi_file_stays_ansi_or_refuses() {
        let old = b"#EXTM3U\r\nC:\\Caf\xE9.mp3\r\nC:\\\x90or\xF0e.mp3\r\n";
        let mut t = PlaylistText::parse(old);
        assert_eq!(t.paths(), vec!["C:\\Caf\u{e9}.mp3".to_string(), "C:\\\u{FFFD}or\u{f0}e.mp3".to_string()]);
        t.append("C:\\R\u{e9}sum\u{e9} \u{2013} \u{20AC}.mp3").unwrap();
        assert_eq!(t.to_bytes(), [&old[..], b"C:\\R\xE9sum\xE9 \x96 \x80.mp3\r\n"].concat());
        let before = t.to_bytes();
        assert!(t.append("C:\\\u{4E2D}.mp3").is_err(), "a name cp1252 can't hold");
        // Review r1: "Ã©" in cp1252 is C3 A9, which reads back as "é".
        assert!(t.append("C:\\\u{c3}\u{a9}.mp3").is_err(), "a name that reads back as another");
        assert_eq!(t.to_bytes(), before, "a refused add changes nothing");
    }

    #[test]
    fn one_ansi_line_never_garbles_the_utf8_ones() {
        let mixed = "#EXTM3U\nC:\\Beyonc\u{e9}.flac\n".as_bytes().iter().chain(b"C:\\Caf\xE9.flac\n").copied().collect::<Vec<u8>>();
        let mut t = PlaylistText::parse(&mixed);
        assert_eq!(t.paths(), vec!["C:\\Beyonc\u{e9}.flac".to_string(), "C:\\Caf\u{e9}.flac".to_string()]);
        t.append("C:\\Na\u{ef}ve.flac").unwrap();
        assert_eq!(t.to_bytes(), [&mixed[..], "C:\\Na\u{ef}ve.flac\n".as_bytes()].concat());
    }

    #[test]
    fn a_utf16_file_is_read_and_never_edited() {
        let text = "#EXTM3U\r\nC:\\Caf\u{e9}.mp3\r\n#EXTINF:1,x\r\nC:\\b.mp3\r\n";
        let le: Vec<u8> = [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let be: Vec<u8> = [0xFE, 0xFF].into_iter().chain(text.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        for bytes in [le, be] {
            let mut t = PlaylistText::parse(&bytes);
            assert_eq!(t.paths(), vec!["C:\\Caf\u{e9}.mp3".to_string(), "C:\\b.mp3".to_string()]);
            assert!(t.remove(&[0]).is_err());
            assert!(t.move_entry(0, 1).is_err());
            assert!(t.reorder(&[1, 0]).is_err());
            assert!(t.append("C:\\c.mp3").is_err());
            assert_eq!(t.to_bytes(), bytes, "nothing changed");
        }
    }

    #[test]
    fn reorder_takes_every_index_once() {
        let mut t = PlaylistText::parse(ROAD_TRIP.as_bytes());
        assert!(t.reorder(&[0, 0, 2, 3]).is_err());
        assert!(t.reorder(&[0, 1, 2]).is_err());
        assert!(t.reorder(&[0, 1, 2, 9]).is_err());
        t.reorder(&[3, 2, 1, 0]).unwrap();
        let p = t.paths();
        assert_eq!(p, vec!["C:\\M\\2.flac", "C:\\M\\3.flac", "C:\\M\\2.flac", "C:\\M\\1.flac"]);
        assert!(String::from_utf8(t.to_bytes()).unwrap().starts_with("#EXTM3U\r\n#PLAYLIST:Road Trip\r\n# keep me\r\n#EXTINF:182,B - Two (live)\r\n"));
    }

    #[test]
    fn the_revision_follows_the_bytes() {
        assert_eq!(revision(b"#EXTM3U\n"), revision(b"#EXTM3U\n"));
        assert_ne!(revision(b"#EXTM3U\n"), revision(b"#EXTM3U\r\n"));
        assert_eq!(revision(b"").len(), 40);
    }
}
