//! Lyrics, in this order: a .lrc file beside the song, the song's own tags,
//! then LRCLIB online (synced when it has them). A found answer is kept in the
//! library's kv table so the next play is instant and works offline. "None
//! found" online is kept for a week, then asked again.

use crate::library::{now_secs, Library};
use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const MISS_TTL: i64 = 7 * 24 * 3600;

pub fn get(lib: &Library, path: &str, title: &str, artist: &str, album: &str, duration: f64, online: bool) -> Value {
    let key = format!("lyrics:{}", path.to_lowercase());
    if let Some(cached) = lib.kv_get(&key).and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
        let miss = cached["source"] == "none";
        let fresh = now_secs() - cached["at"].as_i64().unwrap_or(0) < MISS_TTL;
        if !miss || fresh || !online {
            return cached;
        }
    }
    let found = sidecar(path).or_else(|| embedded(path)).or_else(|| {
        if online {
            lrclib(title, artist, album, duration)
        } else {
            None
        }
    });
    let mut out = found.unwrap_or_else(|| json!({ "synced": null, "plain": null, "source": "none" }));
    out["at"] = json!(now_secs());
    // A miss with online lookups off is not cached: turning them on should ask.
    if out["source"] != "none" || online {
        lib.kv_set(&key, &out.to_string());
    }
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

fn lrclib(title: &str, artist: &str, album: &str, duration: f64) -> Option<Value> {
    if title.trim().is_empty() {
        return None;
    }
    let agent = ureq::AgentBuilder::new()
        // Two asks at most, each well inside the page's 20 second wait.
        .timeout_connect(Duration::from_secs(4))
        .timeout(Duration::from_secs(7))
        .user_agent(concat!("SeamlessMusicPlayer/", env!("CARGO_PKG_VERSION"), " (https://github.com/DavidHiFi/seamless-music-player)"))
        .build();
    let mut req = agent.get("https://lrclib.net/api/get").query("track_name", title).query("artist_name", artist);
    if !album.is_empty() {
        req = req.query("album_name", album);
    }
    if duration > 0.0 {
        req = req.query("duration", &format!("{}", duration.round() as i64));
    }
    let exact: Option<Value> = req.call().ok().and_then(|r| r.into_json().ok());
    let hit = exact.or_else(|| {
        // No exact match: search, and take the closest length within 3 seconds.
        let list: Value = agent
            .get("https://lrclib.net/api/search")
            .query("track_name", title)
            .query("artist_name", artist)
            .call()
            .ok()?
            .into_json()
            .ok()?;
        list.as_array()?
            .iter()
            .filter(|v| duration <= 0.0 || (v["duration"].as_f64().unwrap_or(0.0) - duration).abs() <= 3.0)
            .find(|v| v["syncedLyrics"].is_string() || v["plainLyrics"].is_string())
            .cloned()
    })?;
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
}
