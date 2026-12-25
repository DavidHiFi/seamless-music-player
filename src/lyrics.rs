//! Lyrics, in this order: a .lrc file beside the song, the song's own tags,
//! then LRCLIB online (synced when it has them). A found answer is kept in the
//! library's kv table so the next play is instant and works offline. "None
//! found" online is kept for a week, then asked again. A site that did not
//! answer is not kept, so the next play asks again.

use crate::library::{now_secs, Library};
use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const MISS_TTL: i64 = 7 * 24 * 3600;
/// Bumped when the online name cleanup changes, so an old "nothing found" is asked again.
const FINDER: i64 = 2;
/// A video is often a few seconds off the album recording. Further than this is a different song.
const DURATION_SLOP: f64 = 15.0;

pub fn get(lib: &Library, path: &str, title: &str, artist: &str, album: &str, duration: f64, online: bool) -> Value {
    let key = format!("lyrics:{}", path.to_lowercase());
    if let Some(cached) = lib.kv_get(&key).and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
        let miss = cached["source"] == "none";
        // A miss from before the name cleanup is asked again. A hit is kept.
        let stale = miss && cached["v"].as_i64() != Some(FINDER);
        let fresh = now_secs() - cached["at"].as_i64().unwrap_or(0) < MISS_TTL;
        if !stale && (!miss || fresh || !online) {
            return cached;
        }
    }
    if let Some(v) = sidecar(path).or_else(|| embedded(path)) {
        return store(lib, &key, v);
    }
    if !online {
        return json!({ "synced": null, "plain": null, "source": "none" });
    }
    match ask_lrclib(title, artist, album, duration) {
        Ask::Hit(v) => store(lib, &key, v),
        Ask::Miss => store(lib, &key, json!({ "synced": null, "plain": null, "source": "none" })),
        // The site did not answer. Say nothing was found, but ask again next time.
        Ask::Down => json!({ "synced": null, "plain": null, "source": "none" }),
    }
}

fn store(lib: &Library, key: &str, mut out: Value) -> Value {
    out["at"] = json!(now_secs());
    out["v"] = json!(FINDER);
    lib.kv_set(key, &out.to_string());
    out
}

/// Forget saved lyrics for one song (or every song when `path` is None).
pub fn forget(lib: &Library, path: Option<&str>) {
    match path {
        Some(p) => lib.kv_delete(&format!("lyrics:{}", p.to_lowercase())),
        None => lib.kv_delete_prefix("lyrics:"),
    }
}

fn sidecar(path: &str) -> Option<Value> {
    let lrc = Path::new(path).with_extension("lrc");
    let bytes = std::fs::read(&lrc).ok()?;
    let text = String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_string();
    shape(&text, "Lyrics file beside the song")
}

fn embedded(path: &str) -> Option<Value> {
    let tagged = lofty::read_from_path(path).ok()?;
    for tag in tagged.tags() {
        if let Some(text) = tag.get_string(&ItemKey::Lyrics) {
            if let Some(v) = shape(text, "Song tags") {
                return Some(v);
            }
        }
    }
    None
}

enum Ask {
    Hit(Value),
    Miss,
    Down,
}

fn ask_lrclib(title: &str, artist: &str, album: &str, duration: f64) -> Ask {
    let names = lookup_names(title, artist, album);
    if names.is_empty() {
        return Ask::Miss;
    }
    let agent = ureq::AgentBuilder::new()
        // Three asks at most, each well inside the page's 20 second wait.
        .timeout_connect(Duration::from_secs(4))
        .timeout(Duration::from_secs(6))
        .user_agent(concat!(
            "SeamlessMusicPlayer/",
            env!("CARGO_PKG_VERSION"),
            " (https://github.com/DavidHiFi/seamless-music-player)"
        ))
        .build();
    let mut down = false;
    match fetch_get(&agent, &names[0], duration) {
        Ask::Hit(v) => return Ask::Hit(v),
        Ask::Down => down = true,
        Ask::Miss => {}
    }
    // No exact match: search, and take the closest length. A second name covers
    // "Artist - Title" when the first guess had the two the wrong way round.
    for (t, a, _) in names.iter().take(2) {
        match fetch_search(&agent, t, a, duration) {
            Ask::Hit(v) => return Ask::Hit(v),
            Ask::Down => down = true,
            Ask::Miss => {}
        }
    }
    if down {
        Ask::Down
    } else {
        Ask::Miss
    }
}

fn fetch_get(agent: &ureq::Agent, name: &(String, String, String), duration: f64) -> Ask {
    let mut req = agent
        .get("https://lrclib.net/api/get")
        .query("track_name", &name.0)
        .query("artist_name", &name.1);
    if !name.2.is_empty() {
        req = req.query("album_name", &name.2);
    }
    if duration > 0.0 {
        req = req.query("duration", &format!("{}", duration.round() as i64));
    }
    match req.call() {
        Ok(r) => match r.into_json::<Value>() {
            Ok(hit) => accept(&hit, duration).map(Ask::Hit).unwrap_or(Ask::Miss),
            Err(_) => Ask::Down,
        },
        Err(ureq::Error::Status(404, _)) => Ask::Miss,
        Err(_) => Ask::Down,
    }
}

fn fetch_search(agent: &ureq::Agent, title: &str, artist: &str, duration: f64) -> Ask {
    match agent
        .get("https://lrclib.net/api/search")
        .query("track_name", title)
        .query("artist_name", artist)
        .call()
    {
        Ok(r) => match r.into_json::<Value>() {
            Ok(list) => {
                let Some(arr) = list.as_array() else {
                    return Ask::Miss;
                };
                match choose(arr, duration) {
                    Some(hit) => accept(&hit, 0.0).map(Ask::Hit).unwrap_or(Ask::Miss),
                    None => Ask::Miss,
                }
            }
            Err(_) => Ask::Down,
        },
        Err(ureq::Error::Status(404, _)) => Ask::Miss,
        Err(_) => Ask::Down,
    }
}

fn accept(hit: &Value, duration: f64) -> Option<Value> {
    if duration > 0.0 {
        if let Some(d) = hit["duration"].as_f64() {
            if (d - duration).abs() > DURATION_SLOP {
                return None;
            }
        }
    }
    if hit["instrumental"].as_bool() == Some(true) {
        return Some(json!({ "synced": null, "plain": "This song has no words.", "source": "LRCLIB" }));
    }
    if let Some(s) = hit["syncedLyrics"].as_str() {
        if let Some(v) = shape(s, "LRCLIB") {
            return Some(v);
        }
    }
    hit["plainLyrics"].as_str().and_then(|p| shape(p, "LRCLIB"))
}

/// The closest recording that has words, within 15 seconds when a length is known.
/// An instrumental recording is used only when nothing with words is that close.
fn choose(list: &[Value], duration: f64) -> Option<Value> {
    let mut best_words: Option<(f64, usize)> = None;
    let mut best_any: Option<(f64, usize)> = None;
    for (i, v) in list.iter().enumerate() {
        let words = v["syncedLyrics"].as_str().is_some_and(|s| !s.trim().is_empty())
            || v["plainLyrics"].as_str().is_some_and(|s| !s.trim().is_empty());
        let instrumental = v["instrumental"].as_bool() == Some(true);
        if !words && !instrumental {
            continue;
        }
        let score = if duration <= 0.0 {
            i as f64
        } else {
            let d = (v["duration"].as_f64().unwrap_or(0.0) - duration).abs();
            if d > DURATION_SLOP {
                continue;
            }
            d
        };
        if words && best_words.map(|(s, _)| score < s).unwrap_or(true) {
            best_words = Some((score, i));
        }
        if best_any.map(|(s, _)| score < s).unwrap_or(true) {
            best_any = Some((score, i));
        }
    }
    best_words.or(best_any).map(|(_, i)| list[i].clone())
}

/// Names worth asking for, best first, at most three.
///
/// A library song keeps its own title and artist. A video title like
/// `All Eyes On Me -- Bo Burnham (from "Inside" - album out now)` with the
/// channel `boburnham` is also asked as `All Eyes On Me` by `Bo Burnham`.
pub fn lookup_names(title: &str, artist: &str, album: &str) -> Vec<(String, String, String)> {
    let title = tidy(title);
    let artist = tidy(artist);
    let album = tidy(album);
    if title.is_empty() {
        return Vec::new();
    }
    let bare = strip_wrapped(&title);
    let album_h = if album.is_empty() { album_from(&title) } else { album.clone() };
    let mut out = Vec::new();
    if let Some((left, right, title_first)) = split_dash(&bare) {
        let (song, who) = if title_first {
            (left.clone(), right.clone())
        } else {
            (right.clone(), left.clone())
        };
        let other_is_artist = same_name(&who, &artist);
        let song_is_artist = same_name(&song, &artist);
        if song_is_artist {
            // The stored artist is the side we took for the title, so swap.
            add(&mut out, &who, &song, &album_h);
        } else if channel_like(&artist) || other_is_artist {
            add(&mut out, &song, &who, &album_h);
            // A single dash is ambiguous, so the swapped pair is asked too.
            // "Title -- Artist" is not: asking it backwards returns a different song.
            if channel_like(&artist) && !title_first {
                add(&mut out, &who, &song, &album_h);
            }
        }
    }
    if let Some(plain) = channel_suffix_removed(&artist) {
        add(&mut out, &bare, &plain, &album_h);
    }
    add(&mut out, &bare, &artist, &album_h);
    if !bare.eq_ignore_ascii_case(&title) {
        add(&mut out, &title, &artist, &album);
    }
    out
}

fn add(out: &mut Vec<(String, String, String)>, title: &str, artist: &str, album: &str) {
    let title = tidy(title);
    let artist = tidy(artist);
    if title.is_empty() || out.len() >= 3 {
        return;
    }
    if out.iter().any(|(t, a, _)| t.eq_ignore_ascii_case(&title) && a.eq_ignore_ascii_case(&artist)) {
        return;
    }
    out.push((title, artist, tidy(album)));
}

fn tidy(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `(Official Video)`, `(from "Inside" - album out now)`, `[feat. ...]` and the like.
fn strip_wrapped(title: &str) -> String {
    let chars: Vec<char> = title.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '(' || chars[i] == '[' {
            let close = if chars[i] == '(' { ')' } else { ']' };
            if let Some(end) = chars[i + 1..].iter().position(|c| *c == close) {
                let inner: String = chars[i + 1..i + 1 + end].iter().collect();
                if is_noise(&inner) {
                    i += end + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    tidy(&out)
}

fn is_noise(inner: &str) -> bool {
    let t = inner.to_lowercase();
    let t = t.trim();
    if t.starts_with("from ")
        || t.starts_with("feat.")
        || t.starts_with("feat ")
        || t.starts_with("ft.")
        || t.starts_with("ft ")
        || t.starts_with("featuring ")
    {
        return true;
    }
    if t.chars().count() > 60 {
        return false;
    }
    // A long run of digits in brackets is a video id, not part of the song.
    if t.chars().all(|c| c.is_ascii_digit()) && t.chars().count() >= 8 {
        return true;
    }
    const KEYS: &[&str] = &[
        "official", "video", "audio", "lyric", "visuali", "remaster", "album out now", "out now",
        "explicit", "topic", "full album", "music video", "slowed", "reverb", "nightcore", "sped up",
    ];
    if KEYS.iter().any(|k| t.contains(k)) {
        return true;
    }
    t.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| matches!(w, "hd" | "hq" | "4k" | "mv"))
}

/// ` -- ` and the long dashes are "title, then artist". A single ` - ` is "artist, then title".
fn split_dash(title: &str) -> Option<(String, String, bool)> {
    for (sep, title_first) in [(" -- ", true), (" — ", true), (" – ", true), (" - ", false)] {
        if let Some((a, b)) = title.split_once(sep) {
            let a = tidy(a);
            let b = tidy(b);
            if a.chars().count() > 1 && b.chars().count() > 1 {
                return Some((a, b, title_first));
            }
        }
    }
    None
}

fn album_from(title: &str) -> String {
    let lower = title.to_lowercase();
    // Lowercasing can change the byte length; the hint is not worth a wrong slice.
    if lower.len() != title.len() {
        return String::new();
    }
    let Some(i) = lower.find("from \"") else {
        return String::new();
    };
    let rest = &title[i + 6..];
    let Some(end) = rest.find('"') else {
        return String::new();
    };
    let name = tidy(&rest[..end]);
    if name.is_empty() || name.chars().count() > 80 {
        String::new()
    } else {
        name
    }
}

/// "RihannaVEVO" is Rihanna. The handle with the suffix taken off.
fn channel_suffix_removed(artist: &str) -> Option<String> {
    let low = artist.to_lowercase();
    for suf in ["vevo", " - topic"] {
        if low.ends_with(suf) && artist.len() > suf.len() + 1 {
            return Some(tidy(&artist[..artist.len() - suf.len()]));
        }
    }
    None
}

/// `boburnham` and `Bo Burnham` are the same person. A channel handle usually is.
fn same_name(a: &str, b: &str) -> bool {
    let fold = |s: &str| s.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>();
    let a = fold(a);
    let b = fold(b);
    !a.is_empty() && a == b
}

/// A channel handle (`boburnham`, `SomeVEVO`), not a written name (`Bo Burnham`).
fn channel_like(artist: &str) -> bool {
    let a = artist.trim();
    if a.is_empty() {
        return true;
    }
    let low = a.to_lowercase();
    if low.ends_with("vevo") || low.ends_with("topic") {
        return true;
    }
    !a.contains(' ') && a == low && a.chars().any(|c| c.is_ascii_alphabetic())
}

/// Turn lyrics text into what the page wants: timed lines when the text has
/// [mm:ss.xx] stamps, plain text otherwise.
fn shape(text: &str, source: &str) -> Option<Value> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let lines = parse_lrc(text);
    if lines.len() >= 2 {
        let plain: Vec<&str> = lines.iter().map(|(_, l)| l.as_str()).collect();
        return Some(json!({
            "synced": lines.iter().map(|(t, l)| json!({ "t": t, "text": l })).collect::<Vec<_>>(),
            "plain": plain.join("\n"),
            "source": source,
        }));
    }
    Some(json!({ "synced": null, "plain": text.replace("\r\n", "\n"), "source": source }))
}

/// [mm:ss.xx] lines, several stamps per line allowed, [offset:+/-ms] honoured.
/// Tag lines like [ar:...] are skipped. Sorted by time.
pub fn parse_lrc(text: &str) -> Vec<(f64, String)> {
    let mut offset = 0.0;
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            let inner = &stripped[..end];
            if let Some(ms) = inner.strip_prefix("offset:") {
                offset = ms.trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
            } else if let Some(t) = stamp(inner) {
                stamps.push(t);
            }
            rest = stripped[end + 1..].trim_start();
        }
        for t in stamps {
            out.push(((t - offset).max(0.0), rest.trim().to_string()));
        }
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}

fn stamp(s: &str) -> Option<f64> {
    let (m, sec) = s.split_once(':')?;
    let m: f64 = m.trim().parse().ok()?;
    let sec: f64 = sec.trim().replace(':', ".").parse().ok()?;
    (m >= 0.0 && (0.0..60.0).contains(&sec)).then_some(m * 60.0 + sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_lines_and_offset() {
        let l = parse_lrc("[ar:Someone]\n[offset:500]\n[00:01.00]One\n[00:03.50][00:10.00]Two\n");
        assert_eq!(l.len(), 3);
        assert!((l[0].0 - 0.5).abs() < 1e-9);
        assert_eq!(l[0].1, "One");
        assert_eq!(l[2].1, "Two");
    }

    #[test]
    fn plain_text_stays_plain() {
        let v = shape("Just words\nno stamps", "x").unwrap();
        assert!(v["synced"].is_null());
        assert_eq!(v["plain"], "Just words\nno stamps");
    }

    #[test]
    fn a_video_title_and_channel_become_the_song() {
        let n = lookup_names(
            r#"All Eyes On Me -- Bo Burnham (from "Inside" - album out now)"#,
            "boburnham",
            "",
        );
        assert_eq!(n[0].0, "All Eyes On Me");
        assert_eq!(n[0].1, "Bo Burnham");
        assert_eq!(n[0].2, "Inside");
        assert!(n.iter().all(|(t, a, _)| t != "Bo Burnham" || a != "All Eyes On Me"));
    }

    #[test]
    fn artist_then_title_with_a_channel() {
        let n = lookup_names("Bo Burnham - All Eyes On Me (Official Audio)", "boburnham", "");
        assert_eq!(n[0].0, "All Eyes On Me");
        assert_eq!(n[0].1, "Bo Burnham");
    }

    #[test]
    fn a_real_library_song_is_left_alone() {
        let n = lookup_names("All Eyes On Me", "Bo Burnham", "Inside");
        assert_eq!(n, vec![("All Eyes On Me".into(), "Bo Burnham".into(), "Inside".into())]);
    }

    #[test]
    fn a_vevo_channel_keeps_the_name() {
        let n = lookup_names("Song (Official Video)", "RihannaVEVO", "");
        assert_eq!(n[0].0, "Song");
        assert_eq!(n[0].1, "Rihanna");
    }

    #[test]
    fn a_slowed_suffix_drops() {
        let n = lookup_names("LUNATIC (Slowed)", "CASAP", "");
        assert_eq!(n[0].0, "LUNATIC");
        assert_eq!(n[0].1, "CASAP");
    }

    #[test]
    fn a_video_id_in_brackets_drops() {
        let n = lookup_names("Damned 6 (Modern Warfare III Zombies Theme) [1661793075]", "", "");
        assert_eq!(n[0].0, "Damned 6 (Modern Warfare III Zombies Theme)");
    }

    #[test]
    fn an_official_video_suffix_drops() {
        let n = lookup_names("Song (Official Video)", "Artist", "");
        assert_eq!(n[0].0, "Song");
        assert_eq!(n[0].1, "Artist");
    }

    #[test]
    fn the_closest_length_wins_and_a_far_one_does_not() {
        let list = json!([
            {"duration": 213.0, "plainLyrics": "short"},
            {"duration": 303.0, "syncedLyrics": "[00:01.00]x\n[00:02.00]y"},
            {"duration": 293.6, "plainLyrics": "video"}
        ]);
        let hit = choose(list.as_array().unwrap(), 294.0).unwrap();
        assert!((hit["duration"].as_f64().unwrap() - 293.6).abs() < 0.1);
        let far = json!([{"duration": 30.0, "plainLyrics": "no"}]);
        assert!(choose(far.as_array().unwrap(), 294.0).is_none());
    }

    #[test]
    fn words_beat_an_instrumental_at_the_same_length() {
        let list = json!([
            {"duration": 200.0, "instrumental": true},
            {"duration": 206.0, "plainLyrics": "words"}
        ]);
        let hit = choose(list.as_array().unwrap(), 200.0).unwrap();
        assert_eq!(hit["plainLyrics"], "words");
    }

    #[test]
    fn an_empty_lyric_does_not_beat_real_words() {
        let list = json!([
            {"duration": 200.0, "syncedLyrics": "  "},
            {"duration": 205.0, "plainLyrics": "words"}
        ]);
        let hit = choose(list.as_array().unwrap(), 200.0).unwrap();
        assert_eq!(hit["plainLyrics"], "words");
    }
}
