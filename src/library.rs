//! Library: the SQLite database, the scanner, the folder watcher and every
//! library.*, track.* and playlists.* command. The schema is ours; the
//! Dopamine import (migrate.rs) fills it from a copy of the old database.

use crate::logic;
use crate::playlist_text::{self, PlaylistText};
use crate::settings::{app_dir, art_dir};
use crate::Events;
use rusqlite::{params, Connection, Row};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub struct Library {
    pub conn: Mutex<Connection>,
    pub events: Arc<Events>,
    db_path: PathBuf,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS folders (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  path TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS tracks (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  path TEXT NOT NULL UNIQUE,
  title TEXT NOT NULL DEFAULT '',
  artists TEXT NOT NULL DEFAULT '[]',
  album_artists TEXT NOT NULL DEFAULT '[]',
  album TEXT NOT NULL DEFAULT '',
  album_key TEXT NOT NULL DEFAULT '',
  genres TEXT NOT NULL DEFAULT '[]',
  year INTEGER,
  track_no INTEGER,
  disc_no INTEGER,
  duration REAL NOT NULL DEFAULT 0,
  bitrate INTEGER NOT NULL DEFAULT 0,
  sample_rate INTEGER NOT NULL DEFAULT 0,
  rating INTEGER NOT NULL DEFAULT 0,
  love INTEGER NOT NULL DEFAULT 0,
  play_count INTEGER NOT NULL DEFAULT 0,
  skip_count INTEGER NOT NULL DEFAULT 0,
  date_added INTEGER,
  last_played INTEGER,
  artwork_id TEXT,
  mtime INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_tracks_album ON tracks(album_key);
CREATE INDEX IF NOT EXISTS idx_tracks_title ON tracks(title COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS idx_tracks_artist ON tracks(artists);
CREATE INDEX IF NOT EXISTS idx_tracks_path_nocase ON tracks(path COLLATE NOCASE);
CREATE TABLE IF NOT EXISTS playlists (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL UNIQUE,
  created INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS kv (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
";

/// Extensions the scanner accepts. Only formats this machine really decodes
/// (symphonia, opus or Media Foundation - `--decode-test` proves one): ac3,
/// wv, tta, ape and mpc have no reader here.
const AUDIO_EXTS: &[&str] = &[
    "mp3", "flac", "m4a", "m4b", "aac", "ogg", "oga", "opus", "wav", "aiff", "aif", "wma", "amr",
    "mka",
];

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Accent folding for library search ("cafe" finds "Café"): the query is
/// folded in Rust; columns are folded in SQL with a replace chain (SQLite
/// lower() is ASCII-only, so both letter cases are replaced).
const FOLD: &[(char, &str)] = &[
    ('à', "a"), ('á', "a"), ('â', "a"), ('ã', "a"), ('ä', "a"), ('å', "a"), ('ā', "a"), ('ă', "a"), ('ą', "a"), ('ǎ', "a"),
    ('æ', "ae"), ('ç', "c"), ('ć', "c"), ('ĉ', "c"), ('ċ', "c"), ('č', "c"),
    ('ď', "d"), ('đ', "d"), ('ð', "d"),
    ('è', "e"), ('é', "e"), ('ê', "e"), ('ë', "e"), ('ē', "e"), ('ĕ', "e"), ('ė', "e"), ('ę', "e"), ('ě', "e"),
    ('ĝ', "g"), ('ğ', "g"), ('ġ', "g"), ('ģ', "g"), ('ĥ', "h"), ('ħ', "h"),
    ('ì', "i"), ('í', "i"), ('î', "i"), ('ï', "i"), ('ĩ', "i"), ('ī', "i"), ('ĭ', "i"), ('į', "i"), ('ı', "i"), ('ǐ', "i"),
    ('ĺ', "l"), ('ļ', "l"), ('ľ', "l"), ('ŀ', "l"), ('ł', "l"),
    ('ñ', "n"), ('ń', "n"), ('ņ', "n"), ('ň', "n"), ('ŋ', "n"),
    ('ò', "o"), ('ó', "o"), ('ô', "o"), ('õ', "o"), ('ö', "o"), ('ø', "o"), ('ō', "o"), ('ŏ', "o"), ('ő', "o"), ('ǒ', "o"),
    ('œ', "oe"),
    ('ŕ', "r"), ('ŗ', "r"), ('ř', "r"),
    ('ś', "s"), ('ŝ', "s"), ('ş', "s"), ('š', "s"), ('ș', "s"), ('ß', "ss"),
    ('ţ', "t"), ('ť', "t"), ('ŧ', "t"), ('ț', "t"),
    ('ù', "u"), ('ú', "u"), ('û', "u"), ('ü', "u"), ('ũ', "u"), ('ū', "u"), ('ŭ', "u"), ('ů', "u"), ('ű', "u"), ('ų', "u"), ('ǔ', "u"),
    ('ý', "y"), ('ÿ', "y"), ('ŷ', "y"), ('ỳ', "y"), ('ỵ', "y"), ('ỷ', "y"), ('ỹ', "y"),
    ('ź', "z"), ('ż', "z"), ('ž', "z"),
];

fn fold_text(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            let lc = c.to_lowercase().next().unwrap_or(c);
            match FOLD.iter().find(|(f, _)| *f == lc) {
                Some((_, r)) => r.chars().collect::<Vec<_>>(),
                None => vec![lc],
            }
        })
        .collect()
}

fn fold_sql(col: &str) -> String {
    let mut e = format!("lower({col})");
    for (c, r) in FOLD {
        e = format!("replace({e}, '{c}', '{r}')");
        let mut up = c.to_uppercase();
        if let Some(u) = up.next() {
            if up.next().is_none() {
                e = format!("replace({e}, '{u}', '{r}')");
            }
        }
    }
    e
}

impl Library {
    pub fn open(db_path: &Path, events: Arc<Events>) -> Result<Library, String> {
        if let Some(p) = db_path.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let conn = Connection::open(db_path).map_err(|e| e.to_string())?;
        conn.pragma_update(None, "journal_mode", "WAL").ok();
        conn.pragma_update(None, "synchronous", "NORMAL").ok();
        conn.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
        register_name_in(&conn).map_err(|e| e.to_string())?;
        Ok(Library { conn: Mutex::new(conn), events, db_path: db_path.to_path_buf() })
    }

    /// Open the library, and if the file is damaged, move it aside and start a
    /// fresh one so the app still opens. The note says what happened, for the
    /// page to show once.
    pub fn open_or_recover(db_path: &Path, events: Arc<Events>) -> Result<(Library, Option<String>), String> {
        let healthy = |lib: &Library| -> bool {
            let conn = lib.conn.lock().unwrap();
            conn.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))
                .map(|v| v.eq_ignore_ascii_case("ok"))
                .unwrap_or(false)
        };
        match Library::open(db_path, Arc::clone(&events)) {
            Ok(lib) if healthy(&lib) => return Ok((lib, None)),
            Ok(lib) => drop(lib),
            Err(_) => {}
        }
        let stamp = now_secs();
        let mut moved = false;
        for ext in ["", "-wal", "-shm"] {
            let from = PathBuf::from(format!("{}{}", db_path.display(), ext));
            if from.exists() {
                let to = PathBuf::from(format!("{}.damaged-{}{}", db_path.display(), stamp, ext));
                moved |= std::fs::rename(&from, &to).is_ok();
            }
        }
        let lib = Library::open(db_path, events)?;
        let note = if moved {
            "Your library file was damaged, so a fresh one was started. Your songs come back on the next scan. The old file was kept beside it."
        } else {
            "Your library file could not be read, so a fresh one was started. Your songs come back on the next scan."
        };
        Ok((lib, Some(note.to_string())))
    }

    pub fn path(&self) -> &Path {
        &self.db_path
    }

    // ---- small saved values (kv table) ----

    pub fn kv_get(&self, key: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT value FROM kv WHERE key = ?1", params![key], |r| r.get(0)).ok()
    }

    pub fn kv_set(&self, key: &str, value: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO kv(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        );
    }

    pub fn kv_delete(&self, key: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("DELETE FROM kv WHERE key = ?1", params![key]);
    }

    pub fn kv_delete_prefix(&self, prefix: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("DELETE FROM kv WHERE substr(key, 1, length(?1)) = ?1", params![prefix]);
    }

    // ---- rows ----

    /// The same row as a rusqlite mapper.
    fn track_row(row: &Row) -> rusqlite::Result<Value> {
        Ok(Self::row_to_track(row))
    }

    pub fn row_to_track(row: &Row) -> Value {
        let artists: Value =
            serde_json::from_str(&row.get::<_, String>("artists").unwrap_or_default()).unwrap_or(json!([]));
        let album_artists: Value =
            serde_json::from_str(&row.get::<_, String>("album_artists").unwrap_or_default()).unwrap_or(json!([]));
        let genres: Value =
            serde_json::from_str(&row.get::<_, String>("genres").unwrap_or_default()).unwrap_or(json!([]));
        json!({
            "id": row.get::<_, i64>("id").unwrap_or(0),
            "path": row.get::<_, String>("path").unwrap_or_default(),
            "title": row.get::<_, String>("title").unwrap_or_default(),
            "artists": artists,
            "albumArtists": album_artists,
            "album": row.get::<_, String>("album").unwrap_or_default(),
            "albumKey": row.get::<_, String>("album_key").unwrap_or_default(),
            "genres": genres,
            "year": row.get::<_, Option<i64>>("year").unwrap_or(None),
            "trackNo": row.get::<_, Option<i64>>("track_no").unwrap_or(None),
            "discNo": row.get::<_, Option<i64>>("disc_no").unwrap_or(None),
            "duration": row.get::<_, f64>("duration").unwrap_or(0.0),
            "bitrate": row.get::<_, i64>("bitrate").unwrap_or(0),
            "sampleRate": row.get::<_, i64>("sample_rate").unwrap_or(0),
            "rating": row.get::<_, i64>("rating").unwrap_or(0),
            "love": row.get::<_, i64>("love").unwrap_or(0),
            "playCount": row.get::<_, i64>("play_count").unwrap_or(0),
            "skipCount": row.get::<_, i64>("skip_count").unwrap_or(0),
            "dateAdded": row.get::<_, Option<i64>>("date_added").unwrap_or(None),
            "dateModified": row.get::<_, Option<i64>>("mtime").unwrap_or(None),
            "lastPlayed": row.get::<_, Option<i64>>("last_played").unwrap_or(None),
            "artworkId": row.get::<_, Option<String>>("artwork_id").unwrap_or(None),
        })
    }

    const TRACK_COLS: &str = "id, path, title, artists, album_artists, album, album_key, genres, \
        year, track_no, disc_no, duration, bitrate, sample_rate, rating, love, play_count, \
        skip_count, date_added, last_played, artwork_id, mtime";

    fn query_tracks(&self, where_sql: &str, p: &[&dyn rusqlite::ToSql], order: &str, offset: i64, limit: i64) -> (i64, Vec<Value>) {
        let conn = self.conn.lock().unwrap();
        let total: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM tracks {where_sql}"),
                p,
                |r| r.get(0),
            )
            .unwrap_or(0);
        let mut st = match conn.prepare(&format!(
            "SELECT {} FROM tracks {where_sql} ORDER BY {order} LIMIT ?{} OFFSET ?{}",
            Self::TRACK_COLS,
            p.len() + 1,
            p.len() + 2
        )) {
            Ok(s) => s,
            Err(_) => return (total, Vec::new()),
        };
        let mut all: Vec<&dyn rusqlite::ToSql> = p.to_vec();
        all.push(&limit);
        all.push(&offset);
        let rows: Vec<Value> = match st.query_map(all.as_slice(), Self::track_row) {
            Ok(r) => r.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        };
        (total, rows)
    }

    pub fn track_by_id(&self, id: i64) -> Option<Value> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn
            .prepare(&format!("SELECT {} FROM tracks WHERE id = ?1", Self::TRACK_COLS))
            .ok()?;
        st.query_row(params![id], Self::track_row).ok()
    }

    /// The id of the library row for this exact file, when it is in the
    /// library (paths match case-blind, like every other path check).
    pub fn track_id_by_path(&self, path: &Path) -> Option<i64> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id FROM tracks WHERE path = ?1 COLLATE NOCASE",
            params![path.to_string_lossy()],
            |r| r.get(0),
        )
        .ok()
    }

    /// True when the file sits inside one of the watched folders.
    pub fn folder_contains(&self, path: &Path) -> bool {
        let p = path.to_string_lossy();
        self.folders_paths().iter().any(|f| is_under(&p, f))
    }

    pub fn tracks_by_ids(&self, ids: &[i64]) -> Vec<Value> {
        let conn = self.conn.lock().unwrap();
        let mut out = Vec::new();
        for id in ids {
            if let Ok(mut st) = conn.prepare(&format!("SELECT {} FROM tracks WHERE id = ?1", Self::TRACK_COLS)) {
                if let Ok(v) = st.query_row(params![id], Self::track_row) {
                    out.push(v);
                }
            }
        }
        out
    }

    fn ids_by_where(&self, where_sql: &str, p: &[&dyn rusqlite::ToSql], order: &str) -> Vec<i64> {
        let conn = self.conn.lock().unwrap();
        let mut st = match conn.prepare(&format!("SELECT id FROM tracks {where_sql} ORDER BY {order}")) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = st.query_map(p, |r| r.get::<_, i64>(0)).map(|it| it.collect::<Vec<_>>()).unwrap_or_default();
        rows.into_iter().filter_map(|r| r.ok()).collect()
    }

    // ---- overview / listing ----

    pub fn overview(&self) -> Value {
        // The counts take the connection lock one at a time; holding it
        // across the distinct counters deadlocks, because they lock too.
        let counts = {
            let conn = self.conn.lock().unwrap();
            let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0) };
            (
                count("SELECT COUNT(*) FROM tracks"),
                count("SELECT COUNT(DISTINCT album_key) FROM tracks WHERE album_key != ''"),
                count("SELECT COUNT(*) FROM folders"),
                self.playlist_files().len() as i64,
            )
        };
        let artists = self.count_distinct("artists");
        let genres = self.count_distinct("genres");
        json!({
            "tracks": counts.0,
            "albums": counts.1,
            "artists": artists,
            "genres": genres,
            "playlists": counts.3,
            "folders": counts.2,
        })
    }

    /// Distinct names in a JSON-array column, keyed by lowercase, with the
    /// spelling seen most often (so "AC/DC" never shows as "ac/dc").
    fn collect_distinct(&self, col: &str) -> HashMap<String, (String, i64)> {
        let conn = self.conn.lock().unwrap();
        let mut st = match conn.prepare(&format!("SELECT {col} FROM tracks")) {
            Ok(s) => s,
            Err(_) => return HashMap::new(),
        };
        let rows = st.query_map([], |r| r.get::<_, String>(0)).map(|it| it.collect::<Vec<_>>()).unwrap_or_default();
        let mut spellings: HashMap<String, HashMap<String, i64>> = HashMap::new();
        for row in rows.into_iter().flatten() {
            if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&row) {
                for v in arr {
                    if let Some(name) = v.as_str().map(str::trim).filter(|n| !n.is_empty()) {
                        *spellings.entry(name.to_lowercase()).or_default().entry(name.to_string()).or_insert(0) += 1;
                    }
                }
            }
        }
        spellings
            .into_iter()
            .map(|(key, forms)| {
                let total = forms.values().sum();
                let shown = forms
                    .into_iter()
                    .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                    .map(|f| f.0)
                    .unwrap_or_else(|| key.clone());
                (key, (shown, total))
            })
            .collect()
    }

    fn count_distinct(&self, col: &str) -> i64 {
        self.collect_distinct(col).len() as i64
    }

    /// The sort ORDER BY for the songs table. `sort` is a key, optionally with
    /// `:asc` or `:desc` on the end. With no direction each key uses its
    /// natural one (newest, most played and best rated first).
    fn track_order(sort: &str) -> String {
        let (key, dir) = match sort.split_once(':') {
            Some((k, d)) => (k, Some(d)),
            None => (sort, None),
        };
        let (main, main_desc, rest) = match key {
            "artist" => ("artists COLLATE NOCASE", false, "album COLLATE NOCASE, disc_no, track_no, title COLLATE NOCASE"),
            "album" => ("album COLLATE NOCASE", false, "disc_no, track_no, title COLLATE NOCASE"),
            "year" => ("year", false, "album COLLATE NOCASE, disc_no, track_no"),
            "trackNo" => ("track_no", false, "album COLLATE NOCASE, disc_no, title COLLATE NOCASE"),
            "genres" => ("trim(genres, ';') COLLATE NOCASE", false, "title COLLATE NOCASE"),
            "love" => ("love", true, "title COLLATE NOCASE"),
            "dateAdded" => ("date_added", true, "id DESC"),
            "dateModified" => ("mtime", true, "id DESC"),
            "datePlayed" => ("last_played", true, "id DESC"),
            "rating" => ("rating", true, "title COLLATE NOCASE"),
            "playCount" => ("play_count", true, "title COLLATE NOCASE"),
            "duration" => ("duration", false, "title COLLATE NOCASE"),
            "path" => ("path COLLATE NOCASE", false, "id"),
            _ => ("title COLLATE NOCASE", false, "album COLLATE NOCASE, disc_no, track_no"),
        };
        let desc = match dir {
            Some(d) => d == "desc",
            None => main_desc,
        };
        let missing = if key == "trackNo" { "track_no IS NULL, " } else { "" };
        format!("{missing}{main}{}, {rest}, id", if desc { " DESC" } else { "" })
    }

    pub fn tracks(&self, sort: &str, filter: Option<&str>, offset: i64, limit: i64) -> Value {
        let (total, items) = match filter {
            Some(f) if !f.trim().is_empty() => {
                let like = format!("%{}%", fold_text(f.trim().replace('%', "").replace('_', "").as_str()));
                let where_sql = format!(
                    "WHERE {} LIKE ?1 OR {} LIKE ?1 OR {} LIKE ?1 OR {} LIKE ?1",
                    fold_sql("title"), fold_sql("artists"), fold_sql("album"), fold_sql("genres")
                );
                self.query_tracks(
                    &where_sql,
                    &[&like],
                    &Self::track_order(sort),
                    offset,
                    limit,
                )
            }
            _ => self.query_tracks("", &[], &Self::track_order(sort), offset, limit),
        };
        json!({ "total": total, "items": items })
    }

    /// Every hearted song, for the Likes tab.
    pub fn loved(&self, sort: &str) -> Value {
        let (total, items) = self.query_tracks("WHERE love = 1", &[], &Self::track_order(sort), 0, -1);
        json!({ "total": total, "items": items })
    }

    /// Album rows grouped in SQL, shaped in Rust.
    fn album_rows(&self, artist: Option<&str>, genre: Option<&str>) -> Vec<Value> {
        let mut conds = Vec::new();
        let mut binds: Vec<String> = Vec::new();
        if let Some(a) = artist {
            conds.push("(name_in(album_artists, ?) OR name_in(artists, ?))");
            binds.push(a.to_string());
            binds.push(a.to_string());
        }
        if let Some(g) = genre {
            conds.push("name_in(genres, ?)");
            binds.push(g.to_string());
        }
        let where_sql = if conds.is_empty() { String::new() } else { format!("WHERE {}", conds.join(" AND ")) };
        let conn = self.conn.lock().unwrap();
        let sql = format!(
            "SELECT album_key, album, MIN(year) AS year, MIN(artwork_id) AS artwork_id, \
             COUNT(*) AS track_count, SUM(duration) AS total, MIN(album_artists) AS album_artists, \
             MIN(date_added) AS date_added \
             FROM tracks WHERE album_key != '' {where_clause} GROUP BY album_key",
            where_clause = if where_sql.is_empty() { String::new() } else { format!("AND {where_sql}") }
        );
        let mut st = match conn.prepare(&sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let refs: Vec<&dyn rusqlite::ToSql> = binds.iter().map(|b| b as &dyn rusqlite::ToSql).collect();
        let rows = st
            .query_map(refs.as_slice(), |r| {
                let key: String = r.get("album_key").unwrap_or_default();
                let album: String = r.get("album").unwrap_or_default();
                let year: Option<i64> = r.get("year").unwrap_or(None);
                let art: Option<String> = r.get("artwork_id").unwrap_or(None);
                let count: i64 = r.get("track_count").unwrap_or(0);
                let total: f64 = r.get("total").unwrap_or(0.0);
                let aa: String = r.get("album_artists").unwrap_or_default();
                let added: Option<i64> = r.get("date_added").unwrap_or(None);
                Ok(json!({
                    "albumKey": key,
                    "name": album,
                    "year": year,
                    "artworkId": art,
                    "trackCount": count,
                    "duration": total,
                    "artists": serde_json::from_str::<Value>(&aa).unwrap_or(json!([])),
                    "dateAdded": added,
                }))
            })
            .map(|it| it.collect::<Vec<_>>()).unwrap_or_default();
        let items: Vec<Value> = rows.into_iter().filter_map(|r| r.ok()).collect();
        items
    }

    fn sort_albums(items: &mut Vec<Value>, sort: &str) {
        let key = |v: &Value| -> (String, String, i64) {
            let artists = v["artists"].as_array().cloned().unwrap_or_default();
            let first_artist = artists.first().and_then(|a| a.as_str()).unwrap_or("").to_string();
            (
                logic::sortable_string_default(&first_artist),
                v["name"].as_str().unwrap_or("").to_lowercase(),
                v["year"].as_i64().unwrap_or(0),
            )
        };
        match sort {
            "dateAdded" => items.sort_by(|a, b| {
                b["dateAdded"].as_i64().unwrap_or(0).cmp(&a["dateAdded"].as_i64().unwrap_or(0))
            }),
            "album" => items.sort_by(|a, b| key(a).1.cmp(&key(b).1)),
            "year" => items.sort_by(|a, b| key(b).2.cmp(&key(a).2)),
            "artist" | _ => items.sort_by(|a, b| key(a).cmp(&key(b))),
        }
    }

    pub fn albums(&self, sort: &str, artist: Option<&str>, genre: Option<&str>) -> Value {
        let mut items = self.album_rows(artist, genre);
        Self::sort_albums(&mut items, sort);
        json!(items)
    }

    pub fn artists(&self, kind: &str) -> Value {
        let col = if kind == "album" { "album_artists" } else { "artists" };
        // One pass over the rows: per-artist spelling counts (most common
        // spelling wins, like collect_distinct) and album sets together.
        let conn = self.conn.lock().unwrap();
        let mut st = match conn.prepare(&format!("SELECT {col}, album_key FROM tracks")) {
            Ok(s) => s,
            Err(_) => return json!([]),
        };
        let rows = st
            .query_map([], |r| {
                Ok((r.get::<_, String>(0).unwrap_or_default(), r.get::<_, String>(1).unwrap_or_default()))
            })
            .map(|it| it.collect::<Vec<_>>()).unwrap_or_default();
        drop(st);
        drop(conn);
        let mut spellings: HashMap<String, HashMap<String, i64>> = HashMap::new();
        let mut albums_per: HashMap<String, HashSet<String>> = HashMap::new();
        for row in rows.into_iter().flatten() {
            if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&row.0) {
                for v in arr {
                    if let Some(name) = v.as_str().map(str::trim).filter(|n| !n.is_empty()) {
                        let key = name.to_lowercase();
                        *spellings.entry(key.clone()).or_default().entry(name.to_string()).or_insert(0) += 1;
                        albums_per.entry(key).or_default().insert(row.1.clone());
                    }
                }
            }
        }
        let mut items: Vec<Value> = spellings
            .into_iter()
            .map(|(key, forms)| {
                let track_count: i64 = forms.values().sum();
                let name = forms
                    .into_iter()
                    .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                    .map(|f| f.0)
                    .unwrap_or_else(|| key.clone());
                json!({
                    "name": name,
                    "trackCount": track_count,
                    "albumCount": albums_per.get(&key).map(|s| s.len()).unwrap_or(0),
                })
            })
            .collect();
        items.sort_by(|a, b| {
            let an = logic::sortable_string_default(a["name"].as_str().unwrap_or(""));
            let bn = logic::sortable_string_default(b["name"].as_str().unwrap_or(""));
            an.cmp(&bn)
        });
        json!(items)
    }

    pub fn genres(&self) -> Value {
        let counts = self.collect_distinct("genres");
        let mut items: Vec<Value> = counts
            .into_iter()
            .map(|(_, (name, track_count))| json!({ "name": name, "trackCount": track_count }))
            .collect();
        items.sort_by_cached_key(|v| v["name"].as_str().unwrap_or("").to_lowercase());
        json!(items)
    }

    pub fn album(&self, key: &str) -> Value {
        let ids = self.ids_by_where(
            "WHERE album_key = ?1",
            &[&key],
            "disc_no, track_no, title COLLATE NOCASE",
        );
        let tracks = self.tracks_by_ids(&ids);
        if tracks.is_empty() {
            return Value::Null;
        }
        let first = &tracks[0];
        json!({
            "album": {
                "albumKey": key,
                "name": first["album"],
                "year": first["year"],
                "artists": first["albumArtists"],
                "artworkId": first["artworkId"],
                "trackCount": tracks.len(),
                "duration": tracks.iter().filter_map(|t| t["duration"].as_f64()).sum::<f64>(),
            },
            "tracks": tracks,
        })
    }

    pub fn artist(&self, name: &str) -> Value {
        let track_ids = self.ids_by_where(
            "WHERE (name_in(artists, ?1) OR name_in(album_artists, ?1)) ORDER BY album COLLATE NOCASE, disc_no, track_no, title COLLATE NOCASE",
            &[&name],
            "",
        );
        let albums = self.album_rows(Some(name), None);
        let tracks = self.tracks_by_ids(&track_ids);
        json!({
            "artist": { "name": name, "trackCount": tracks.len() },
            "albums": albums,
            "tracks": tracks,
            "imageId": Value::Null,
        })
    }

    // ---- folders ----

    pub fn folders(&self) -> Value {
        let conn = self.conn.lock().unwrap();
        let mut st = match conn.prepare("SELECT id, path FROM folders ORDER BY path COLLATE NOCASE") {
            Ok(s) => s,
            Err(_) => return json!([]),
        };
        let rows = st
            .query_map([], |r| {
                Ok(json!({ "id": r.get::<_, i64>(0).unwrap_or(0), "path": r.get::<_, String>(1).unwrap_or_default() }))
            })
            .map(|it| it.collect::<Vec<_>>()).unwrap_or_default();
        let items: Vec<Value> = rows.into_iter().filter_map(|r| r.ok()).collect();
        json!(items)
    }

    pub fn folders_paths(&self) -> Vec<String> {
        self.folders()
            .as_array()
            .map(|a| a.iter().filter_map(|v| v["path"].as_str().map(String::from)).collect())
            .unwrap_or_default()
    }

    pub fn folder(&self, path: &str) -> Value {
        // Only songs inside this folder: "D:\Music" must not match "D:\Music Old".
        let prefix = under_like(path);
        let deep_prefix = format!("{}%\\%", &prefix[..prefix.len() - 1]);
        let direct = self.query_tracks(
            "WHERE path LIKE ?1 ESCAPE '^' AND path NOT LIKE ?2 ESCAPE '^'",
            &[&prefix, &deep_prefix],
            "title COLLATE NOCASE",
            0,
            5000,
        );
        // Subfolders: direct child directories of the path.
        let mut subfolders = Vec::new();
        if let Ok(rd) = std::fs::read_dir(path) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    let count_prefix = under_like(&p.to_string_lossy());
                    let count: i64 = {
                        let conn = self.conn.lock().unwrap();
                        conn.query_row("SELECT COUNT(*) FROM tracks WHERE path LIKE ?1 ESCAPE '^'", params![count_prefix], |r| r.get(0))
                            .unwrap_or(0)
                    };
                    subfolders.push(json!({ "name": name, "path": p.to_string_lossy(), "trackCount": count }));
                }
            }
        }
        subfolders.sort_by(|a, b| a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")));
        json!({ "subfolders": subfolders, "tracks": direct.1 })
    }

    pub fn add_folder(&self, path: &str) -> Result<Value, String> {
        if !Path::new(path).is_dir() {
            return Err(format!("That folder is not there: {path}"));
        }
        // One row per folder however it was typed ("D:\Music\", "d:/music").
        let trimmed = path.trim_end_matches(['\\', '/']);
        let stored = if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
            if trimmed.len() == 2 { path } else { trimmed }
        } else {
            trimmed
        };
        {
            let conn = self.conn.lock().unwrap();
            conn.execute("INSERT OR IGNORE INTO folders(path) VALUES (?1)", params![stored])
                .map_err(|e| e.to_string())?;
        }
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "ok": true, "path": stored }))
    }

    pub fn remove_folder(&self, id: i64) -> Result<Value, String> {
        let path: Option<String> = {
            let conn = self.conn.lock().unwrap();
            conn.query_row("SELECT path FROM folders WHERE id = ?1", params![id], |r| r.get(0)).ok()
        };
        {
            let conn = self.conn.lock().unwrap();
            conn.execute("DELETE FROM folders WHERE id = ?1", params![id]).map_err(|e| e.to_string())?;
            if let Some(p) = &path {
                // Only this folder's songs, and only when no other watched
                // folder still covers them (a parent or the same drive twice).
                let like = under_like(p);
                let others: Vec<String> = conn
                    .prepare("SELECT path FROM folders")
                    .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(0)).map(|it| it.flatten().collect()))
                    .unwrap_or_default();
                let covered = others.iter().any(|o| is_under(p, o));
                if !covered {
                    // A watched folder inside this one keeps its own songs.
                    let rows: Vec<(i64, String)> = conn
                        .prepare("SELECT id, path FROM tracks WHERE path LIKE ?1 ESCAPE '^'")
                        .and_then(|mut st| {
                            st.query_map(params![like], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                                .map(|it| it.flatten().collect())
                        })
                        .unwrap_or_default();
                    for (tid, tp) in rows {
                        if !others.iter().any(|o| is_under(&tp, o)) {
                            let _ = conn.execute("DELETE FROM tracks WHERE id = ?1", params![tid]);
                        }
                    }
                }
            }
        }
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "ok": true }))
    }

    // ---- search ----

    pub fn search(&self, q: &str) -> Value {
        let folded = fold_text(q.trim().replace('%', "").replace('_', "").as_str());
        let like = format!("%{folded}%");
        let where_sql = format!(
            "WHERE {} LIKE ?1 OR {} LIKE ?1 OR {} LIKE ?1 OR {} LIKE ?1",
            fold_sql("title"), fold_sql("artists"), fold_sql("album"), fold_sql("genres")
        );
        let (_, tracks) = self.query_tracks(
            &where_sql,
            &[&like],
            "title COLLATE NOCASE",
            0,
            50,
        );
        let albums = self.album_rows(None, None);
        let albums: Vec<Value> = albums
            .into_iter()
            .filter(|a| fold_text(a["name"].as_str().unwrap_or("")).contains(&folded))
            .take(50)
            .collect();
        let ql = fold_text(q.trim());
        let mut artists: Vec<(String, i64)> = self
            .collect_distinct("artists")
            .into_iter()
            .filter(|(key, _)| fold_text(key).contains(&ql))
            .map(|(_, shown)| shown)
            .collect();
        // Busiest artists first, so the one you meant is near the top.
        artists.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
        let artists: Vec<Value> = artists
            .into_iter()
            .take(50)
            .map(|(n, c)| json!({ "name": n, "trackCount": c }))
            .collect();
        json!({ "tracks": tracks, "albums": albums, "artists": artists })
    }

    // ---- track changes ----

    pub fn set_love(&self, id: i64, love: bool) -> Result<Value, String> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute("UPDATE tracks SET love = ?2 WHERE id = ?1", params![id, love as i64])
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("That song is no longer in the library".into());
        }
        Ok(json!({ "ok": true }))
    }

    pub fn set_rating(&self, id: i64, rating: i64) -> Result<Value, String> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute("UPDATE tracks SET rating = ?2 WHERE id = ?1", params![id, rating.clamp(0, 5)])
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("That song is no longer in the library".into());
        }
        Ok(json!({ "ok": true }))
    }

    /// The player calls these; playCount and lastPlayed update on a real
    /// play, skipCount when the track is left early.
    pub fn record_play(&self, id: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "UPDATE tracks SET play_count = play_count + 1, last_played = ?2 WHERE id = ?1",
            params![id, now_secs()],
        );
    }

    pub fn record_skip(&self, id: i64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute("UPDATE tracks SET skip_count = skip_count + 1 WHERE id = ?1", params![id]);
    }

    /// Delete to the Recycle Bin and drop the rows.
    pub fn delete_tracks(&self, ids: &[i64]) -> Result<Value, String> {
        let mut deleted = 0i64;
        let mut failed = 0i64;
        for id in ids {
            let path: Option<String> = {
                let conn = self.conn.lock().unwrap();
                conn.query_row("SELECT path FROM tracks WHERE id = ?1", params![id], |r| r.get(0)).ok()
            };
            if let Some(p) = path {
                let pb = PathBuf::from(&p);
                // Each song stands alone: one file that will not go (often the
                // one playing) keeps its own row and no longer blocks the rest.
                let gone = if pb.exists() { recycle_file(&pb).is_ok() } else { true };
                if gone {
                    deleted += 1;
                    let conn = self.conn.lock().unwrap();
                    let _ = conn.execute("DELETE FROM tracks WHERE id = ?1", params![id]);
                } else {
                    failed += 1;
                }
            }
        }
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "deleted": deleted, "failed": failed }))
    }

    // ---- playlists: m3u files in the app data Playlists folder ----

    pub fn playlists_dir(&self) -> PathBuf {
        app_dir().join("Playlists")
    }

    pub fn playlist_files(&self) -> Vec<PathBuf> {
        let dir = self.playlists_dir();
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                let is_m3u = p
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("m3u") || s.eq_ignore_ascii_case("m3u8"))
                    .unwrap_or(false);
                if is_m3u {
                    out.push(p);
                }
            }
        }
        out.sort();
        out
    }

    /// The playlist file a page path (or a bare playlist name) names, for
    /// reading. Only `.m3u` and `.m3u8` files are read as playlists.
    fn playlist_file(&self, path: &str) -> Result<PathBuf, PlaylistError> {
        let p = PathBuf::from(path);
        let p = if path.trim().is_empty() {
            return Err(PlaylistError::Gone);
        } else if p.extension().is_none() && p.components().count() == 1 {
            // A bare name: the app's own playlist of that name.
            let name = sanitize_playlist_name(path);
            let found = self
                .playlist_files()
                .into_iter()
                .find(|f| f.file_stem().is_some_and(|s| s.to_string_lossy() == name));
            found.ok_or(PlaylistError::Gone)?
        } else {
            p
        };
        if !is_playlist_name(&p) {
            return Err(PlaylistError::NotPlaylist);
        }
        match std::fs::symlink_metadata(&p) {
            Ok(meta) if meta.is_file() => Ok(p),
            Ok(meta) if meta.is_dir() => Err(PlaylistError::Unreadable("it is a folder".into())),
            Ok(_) => Err(PlaylistError::NotPlaylist),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(PlaylistError::Gone),
            Err(e) => Err(PlaylistError::Unreadable(e.to_string())),
        }
    }

    /// The playlist file an edit may change: an existing regular `.m3u` or
    /// `.m3u8` file directly inside the app's Playlists folder, with a name
    /// the list shows. A stale path (renamed or deleted since the page
    /// listed it), a song, a text file or anything elsewhere is refused and
    /// left exactly as it is.
    fn managed_playlist(&self, path: &str) -> Result<PathBuf, String> {
        let file = self.playlist_file(path).map_err(|e| e.to_string())?;
        let folder = std::fs::canonicalize(self.playlists_dir())
            .map_err(|_| PlaylistError::Gone.to_string())?;
        let inside = file
            .parent()
            .and_then(|d| std::fs::canonicalize(d).ok())
            .is_some_and(|d| d == folder);
        let named = file
            .file_stem()
            .is_some_and(|s| !sanitize_playlist_name(&s.to_string_lossy()).is_empty());
        if !inside || !named {
            return Err(PlaylistError::NotPlaylist.to_string());
        }
        Ok(file)
    }

    /// The app's playlist already called `name` (any case, `.m3u` or
    /// `.m3u8`), other than `except`.
    fn playlist_named(&self, name: &str, except: Option<&Path>) -> Option<PathBuf> {
        let want = name.to_lowercase();
        // `except` is in the same folder (an edit checked that), so its file
        // name alone tells it apart, in any case, as Windows does.
        let own = |f: &Path| -> String { f.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default() };
        let skip = except.map(own);
        self.playlist_files().into_iter().find(|f| {
            skip.as_deref() != Some(own(f).as_str())
                && f.file_stem()
                    .is_some_and(|s| s.to_string_lossy().to_lowercase() == want)
        })
    }

    pub fn playlists(&self) -> Value {
        let items: Vec<Value> = self
            .playlist_files()
            .iter()
            .map(|p| {
                let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let count = std::fs::read(p).map(|b| PlaylistText::parse(&b).len()).unwrap_or(0);
                json!({
                    "path": p.to_string_lossy(),
                    "name": name,
                    "trackCount": count,
                })
            })
            .collect();
        json!(items)
    }

    /// The songs of a playlist. A playlist that is gone or can't be read
    /// answers `error` ("gone" or "unreadable") with a `message`, never an
    /// empty list: the page offers Retry and nothing plays or edits on it.
    /// `playlistRevision` names the file as read; edits by line number send
    /// it back.
    pub fn playlist_tracks(&self, path: &str) -> Value {
        let failed = |e: PlaylistError| {
            json!({ "items": [], "missing": 0, "error": e.code(), "message": e.to_string() })
        };
        let file = match self.playlist_file(path) {
            Ok(file) => file,
            Err(e) => return failed(e),
        };
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return failed(PlaylistError::Gone),
            Err(e) => return failed(PlaylistError::Unreadable(e.to_string())),
        };
        let playlist_dir = file.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let entries = PlaylistText::parse(&bytes).paths();
        let mut items = Vec::new();
        let mut missing = 0i64;
        let mut missing_paths: Vec<String> = Vec::new();
        for (line, raw) in entries.into_iter().enumerate() {
            let resolved = logic::resolve_playlist_path(&raw, &playlist_dir);
            match self.track_by_path(&resolved) {
                // "entry" is the song's line in the file. The page sends it
                // back for remove and reorder, so a missing song hidden from
                // the list never shifts which line gets changed.
                Some(mut t) => {
                    t["entry"] = json!(line);
                    items.push(t);
                }
                None => {
                    missing += 1;
                    missing_paths.push(resolved.clone());
                }
            }
        }
        json!({ "items": items, "missing": missing, "missingPaths": missing_paths, "playlistRevision": playlist_text::revision(&bytes) })
    }

    /// Change one of the app's playlists: read it, change its entries, save
    /// it. One edit at a time. With a `revision` the file must still be the
    /// one the page read, or nothing is changed. A file that can't be read
    /// (another program holds it, a disk error) is never written over, and a
    /// file another program saved meanwhile is kept. Every byte the change
    /// does not touch is saved as it was (see [`PlaylistText`]).
    fn edit_playlist(
        &self,
        path: &str,
        revision: Option<&str>,
        change: impl FnOnce(&mut PlaylistText) -> Result<(), String>,
    ) -> Result<(), String> {
        let _one_at_a_time = PLAYLIST_EDITS.lock().unwrap_or_else(|e| e.into_inner());
        let file = self.managed_playlist(path)?;
        let bytes = std::fs::read(&file)
            .map_err(|e| format!("Couldn't read the playlist, so it was left as it was: {e}"))?;
        if revision.is_some_and(|r| r != playlist_text::revision(&bytes)) {
            return Err(PLAYLIST_CHANGED.into());
        }
        let mut text = PlaylistText::parse(&bytes);
        change(&mut text)?;
        let saved = text.to_bytes();
        if saved != bytes {
            write_playlist_bytes(&file, &saved, &bytes)?;
            self.events.emit("library.changed", json!({}));
        }
        Ok(())
    }

    /// What `playlists.tracks` gives as the file's revision now.
    #[cfg(test)]
    pub fn playlist_revision(&self, path: &str) -> String {
        self.playlist_tracks(path)["playlistRevision"].as_str().unwrap_or_default().to_string()
    }

    pub fn album_track_ids(&self, album_key: &str) -> Vec<i64> {
        self.ids_by_where("WHERE album_key = ?1", &[&album_key], "disc_no, track_no, title COLLATE NOCASE")
    }

    pub fn artist_track_ids(&self, name: &str) -> Vec<i64> {
        self.ids_by_where(
            "WHERE name_in(artists, ?1) OR name_in(album_artists, ?1)",
            &[&name],
            "album COLLATE NOCASE, disc_no, track_no",
        )
    }

    pub fn genre_track_ids(&self, name: &str) -> Vec<i64> {
        self.ids_by_where(
            "WHERE name_in(genres, ?1)",
            &[&name],
            "album COLLATE NOCASE, disc_no, track_no",
        )
    }

    /// One genre's songs, sorted like the songs table.
    pub fn genre_tracks(&self, name: &str, sort: &str, offset: i64, limit: i64) -> Value {
        let (total, items) = self.query_tracks("WHERE name_in(genres, ?1)", &[&name], &Self::track_order(sort), offset, limit);
        json!({ "total": total, "items": items })
    }

    #[cfg(test)]
    pub fn playlist_track_ids(&self, path: &str) -> Vec<i64> {
        self.playlist_ids(path).unwrap_or_default()
    }

    /// The songs Play would queue for a playlist, in order with repeats, or
    /// why there are none to trust (gone, unreadable).
    pub fn playlist_ids(&self, path: &str) -> Result<Vec<i64>, String> {
        let read = self.playlist_tracks(path);
        if let Some(message) = read["message"].as_str().filter(|_| !read["error"].is_null()) {
            return Err(message.to_string());
        }
        Ok(read["items"]
            .as_array()
            .map(|a| a.iter().filter_map(|t| t["id"].as_i64()).collect())
            .unwrap_or_default())
    }

    fn track_by_path(&self, path: &str) -> Option<Value> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn
            .prepare(&format!("SELECT {} FROM tracks WHERE path = ?1 COLLATE NOCASE", Self::TRACK_COLS))
            .ok()?;
        st.query_row(params![path], Self::track_row).ok()
    }

    /// Make an empty playlist. Answers its `path` (what the list shows) and
    /// `name`. A blank name, or one the list already shows in either
    /// extension or any case, is refused and nothing is written.
    /// Copy a playlist file (.m3u/.m3u8, any folder) into the app's
    /// Playlists folder so it shows in the list. A name already taken gets
    /// " (2)", " (3)" and so on; the file itself is copied, never moved.
    pub fn playlist_import(&self, source: &str) -> Result<Value, String> {
        let src = Path::new(source);
        let is_m3u = src
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("m3u") || e.eq_ignore_ascii_case("m3u8"));
        if !is_m3u || !src.is_file() {
            return Err("Pick a playlist file (.m3u or .m3u8)".into());
        }
        let dir = self.playlists_dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let base = src
            .file_stem()
            .map(|s| sanitize_playlist_name(&s.to_string_lossy()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Imported playlist".into());
        let ext = if src.extension().is_some_and(|e| e.eq_ignore_ascii_case("m3u8")) { "m3u8" } else { "m3u" };
        let mut name = base.clone();
        let mut n = 2;
        while self.playlist_named(&name, None).is_some() {
            name = format!("{base} ({n})");
            n += 1;
        }
        let dest = dir.join(format!("{name}.{ext}"));
        std::fs::copy(src, &dest).map_err(|e| e.to_string())?;
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "ok": true, "path": dest.to_string_lossy(), "name": name }))
    }

    pub fn playlist_create(&self, name: &str) -> Result<Value, String> {
        let name = playlist_name(name)?;
        let dir = self.playlists_dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        if self.playlist_named(&name, None).is_some() {
            return Err(taken(&name));
        }
        let file = dir.join(format!("{name}.m3u"));
        // create_new: a file that appeared meanwhile is never written over.
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => taken(&name),
                _ => e.to_string(),
            })?;
        if let Err(e) = out.write_all(logic::write_m3u(&[]).as_bytes()) {
            drop(out);
            let _ = std::fs::remove_file(&file);
            return Err(e.to_string());
        }
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "ok": true, "path": file.to_string_lossy(), "name": name }))
    }

    /// Rename one of the app's playlists, keeping its extension. Answers the
    /// new `path` and `name`; a refused rename leaves both playlists as they
    /// were.
    pub fn playlist_rename(&self, path: &str, name: &str) -> Result<Value, String> {
        let file = self.managed_playlist(path)?;
        let name = playlist_name(name)?;
        if self.playlist_named(&name, Some(&file)).is_some() {
            return Err(taken(&name));
        }
        let ext = file
            .extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_else(|| "m3u".into());
        let target = self.playlists_dir().join(format!("{name}.{ext}"));
        if target != file {
            move_without_replacing(&file, &target).map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => taken(&name),
                _ => e.to_string(),
            })?;
            // A case-only rename: Windows renames the file in place. A file
            // system layer that matched the old name instead (Wine) reports
            // success and keeps the old case, so finish through a temporary
            // name.
            if !named_exactly(&target) {
                rename_case_via_temp(&file, &target)?;
            }
            self.events.emit("library.changed", json!({}));
        }
        Ok(json!({ "ok": true, "path": target.to_string_lossy(), "name": name }))
    }

    pub fn playlist_delete(&self, path: &str) -> Result<Value, String> {
        let file = self.managed_playlist(path)?;
        std::fs::remove_file(&file).map_err(|e| e.to_string())?;
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "ok": true }))
    }

    /// Add songs to the end. Unknown ids are skipped; when none is known
    /// the playlist is left alone and the add refused.
    pub fn playlist_add(&self, path: &str, ids: &[i64]) -> Result<Value, String> {
        let songs: Vec<String> = ids
            .iter()
            .filter_map(|id| self.track_by_id(*id))
            .map(|t| t["path"].as_str().unwrap_or_default().to_string())
            .collect();
        if songs.is_empty() {
            // Still checked like any edit: a stale path says so.
            self.managed_playlist(path)?;
            return Err("None of those songs are in the library any more".into());
        }
        // Adding at the end names no line, so it needs no revision.
        self.edit_playlist(path, None, |text| songs.iter().try_for_each(|s| text.append(s)))?;
        Ok(json!({ "ok": true, "added": songs.len() }))
    }

    /// Remove entries (each song line with the lines just above it) of the
    /// file the page read (`revision`). A line no longer there refuses the
    /// whole removal.
    pub fn playlist_remove(&self, path: &str, indexes: &[usize], revision: &str) -> Result<Value, String> {
        self.edit_playlist(path, Some(revision), |text| text.remove(indexes))?;
        Ok(json!({ "ok": true }))
    }

    /// Move one entry of the file the page read to where another sits.
    pub fn playlist_move(&self, path: &str, from: usize, to: usize, revision: &str) -> Result<Value, String> {
        self.edit_playlist(path, Some(revision), |text| text.move_entry(from, to))?;
        Ok(json!({ "ok": true }))
    }

    /// Put the entries of the file the page read in a new order, each
    /// exactly once.
    pub fn playlist_reorder(&self, path: &str, order: &[usize], revision: &str) -> Result<Value, String> {
        self.edit_playlist(path, Some(revision), |text| text.reorder(order))?;
        Ok(json!({ "ok": true }))
    }

    // ---- scanning ----

    /// Rescan every watched folder: add new files, update changed ones, drop
    /// gone ones. Emits scan.progress while running and library.changed after.
    /// One scan at a time. A request that lands mid-scan runs once more
    /// when it ends, so nothing asked for is lost and no two scans fight.
    pub fn rescan(&self, events: &Arc<Events>) {
        use std::sync::atomic::{AtomicBool, Ordering};
        static SCANNING: AtomicBool = AtomicBool::new(false);
        static AGAIN: AtomicBool = AtomicBool::new(false);
        if SCANNING.swap(true, Ordering::AcqRel) {
            AGAIN.store(true, Ordering::Release);
            return;
        }
        loop {
            self.rescan_once(events);
            if AGAIN.swap(false, Ordering::AcqRel) {
                continue;
            }
            SCANNING.store(false, Ordering::Release);
            // A request that landed between the swap above and clearing the
            // flag would be lost: take it back if nobody else has.
            if AGAIN.load(Ordering::Acquire) && !SCANNING.swap(true, Ordering::AcqRel) {
                AGAIN.store(false, Ordering::Release);
                continue;
            }
            break;
        }
    }

    fn rescan_once(&self, events: &Arc<Events>) {
        let mut files = Vec::new();
        // Each watched folder, and whether it could be read this time. An
        // unplugged drive or offline share reads as "not read", and its songs
        // keep their likes, plays and ratings until it is back.
        let mut roots: Vec<(String, bool)> = Vec::new();
        for folder in self.folders_paths() {
            let readable = std::fs::read_dir(&folder).is_ok();
            roots.push((folder.trim_end_matches(['\\', '/']).to_lowercase() + "\\", readable));
            walk_audio(Path::new(&folder), 0, &mut files);
        }
        let total = files.len() as i64;
        events.emit("scan.progress", json!({ "done": 0, "total": total }));
        let existing: HashMap<String, (i64, i64, bool)> = {
            let conn = self.conn.lock().unwrap();
            let mut st = match conn.prepare("SELECT path, mtime, id, duration FROM tracks") {
                Ok(s) => s,
                Err(_) => {
                    events.emit("scan.progress", json!({ "done": total, "total": total }));
                    return;
                }
            };
            let rows = st
                // Keyed in lower case, like the lookups below. A mixed-case key
                // missed every lookup, so each scan re-added every song under a
                // new id and wiped likes, plays and the queue (owner bug, 2026-12-03).
                .query_map([], |r| {
                    let unread = r.get::<_, Option<f64>>(3)?.unwrap_or(0.0) <= 0.0;
                    Ok((r.get::<_, String>(0)?.to_lowercase(), (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, unread)))
                })
                .map(|it| it.collect::<Vec<_>>()).unwrap_or_default();
            rows.into_iter().filter_map(|r| r.ok()).collect()
        };
        let mut done = 0i64;
        let mut changed = false;
        let mut seen: HashSet<String> = HashSet::new();
        for path in &files {
            let key = path.to_string_lossy().to_string();
            let mtime = file_mtime(path);
            // A watched folder inside another one lists its songs twice.
            let first = seen.insert(key.to_lowercase());
            match existing.get(&key.to_lowercase()) {
                _ if !first => {}
                Some((m, id, unread)) if *m == mtime => {
                    // Read while it was still being copied, the row has no
                    // length. File times are whole seconds here, so the time
                    // alone can't tell the finished file from the half one.
                    if *unread {
                        let meta = read_tags(path);
                        if meta.duration > 0.0 {
                            self.store_track(path, mtime, Some(*id), meta);
                            changed = true;
                        }
                    }
                }
                Some((_, id, _)) => {
                    self.upsert_track(path, mtime, Some(*id));
                    changed = true;
                }
                None => {
                    self.upsert_track(path, mtime, None);
                    changed = true;
                }
            }
            done += 1;
            if done % 25 == 0 || done == total {
                events.emit("scan.progress", json!({ "done": done, "total": total }));
            }
        }
        // Rows whose files are gone.
        let gone: Vec<i64> = existing
            .iter()
            .filter(|(p, _)| !seen.contains(p.as_str()) && row_is_gone(p, &roots))
            .map(|(_, (_, id, _))| *id)
            .collect();
        if !gone.is_empty() {
            changed = true;
            let conn = self.conn.lock().unwrap();
            for id in gone {
                let _ = conn.execute("DELETE FROM tracks WHERE id = ?1", params![id]);
            }
        }
        // A scan that found nothing new must not redraw the page: every file
        // touch in a watched folder ran one, and each redraw blinked the app
        // (owner bug, 2026-12-02).
        if changed {
            events.emit("library.changed", json!({}));
        }
    }

    /// Add or refresh these files now, without waiting for a folder scan.
    pub fn add_files(&self, paths: &[PathBuf]) {
        let mut changed = false;
        for path in paths {
            let audio = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()));
            if !path.is_file() || !audio {
                continue;
            }
            let id: Option<i64> = {
                let conn = self.conn.lock().unwrap();
                conn.query_row(
                    "SELECT id FROM tracks WHERE path = ?1 COLLATE NOCASE",
                    params![path.to_string_lossy()],
                    |r| r.get(0),
                )
                .ok()
            };
            self.upsert_track(path, file_mtime(path), id);
            changed = true;
        }
        if changed {
            self.events.emit("library.changed", json!({}));
        }
    }

    /// Files and folders dragged in from Explorer. A folder joins the watched
    /// folders, a song is added where it is, and a playlist is copied in.
    /// Returns what happened, plus the folders the watcher must follow.
    pub fn add_dropped(&self, paths: &[PathBuf]) -> (Value, Vec<String>) {
        let (mut watch, mut names) = (Vec::new(), Vec::new());
        let (mut in_folders, mut known_folders) = (0usize, 0usize);
        let (mut songs, mut known_songs, mut playlists, mut skipped) = (Vec::new(), 0usize, 0usize, 0usize);
        for p in paths {
            let text = p.to_string_lossy().to_string();
            if p.is_dir() {
                let same = |f: &String| {
                    f.trim_end_matches(['\\', '/']).eq_ignore_ascii_case(text.trim_end_matches(['\\', '/']))
                };
                if self.folders_paths().iter().any(same) || self.folder_contains(p) {
                    known_folders += 1;
                    continue;
                }
                let Ok(added) = self.add_folder(&text) else {
                    skipped += 1;
                    continue;
                };
                let mut found = Vec::new();
                walk_audio(p, 0, &mut found);
                in_folders += found.len();
                names.push(p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(text));
                watch.push(added["path"].as_str().unwrap_or_default().to_string());
            } else if p.is_file() && crate::filetypes::is_audio_ext(p) {
                if self.track_id_by_path(p).is_some() {
                    known_songs += 1;
                } else {
                    songs.push(p.clone());
                }
            } else if is_playlist_name(p) && self.playlist_import(&text).is_ok() {
                playlists += 1;
            } else {
                skipped += 1;
            }
        }
        self.add_files(&songs);
        let added = songs.iter().filter(|p| self.track_id_by_path(p).is_some()).count();
        skipped += songs.len() - added;
        let said = json!({
            "folders": names, "folderSongs": in_folders, "knownFolders": known_folders,
            "songs": added, "knownSongs": known_songs, "playlists": playlists, "skipped": skipped,
        });
        (said, watch)
    }

    /// Whether a change at this path can touch the library: a song, a
    /// playlist or a folder. "Dr. Dre - 2001" is a folder although its name
    /// looks like it ends in a file type, so the disk is asked; one that has
    /// gone counts when songs inside it are still listed.
    fn change_matters(&self, path: &Path) -> bool {
        match path.extension().and_then(|x| x.to_str()) {
            None => true,
            Some(x) if AUDIO_EXTS.contains(&x.to_ascii_lowercase().as_str()) => true,
            Some(_) if is_playlist_name(path) || path.is_dir() => true,
            Some(_) => !path.exists() && self.has_songs_under(path),
        }
    }

    fn has_songs_under(&self, dir: &Path) -> bool {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT 1 FROM tracks WHERE path LIKE ?1 ESCAPE '^' LIMIT 1",
            params![under_like(&dir.to_string_lossy())],
            |_| Ok(()),
        )
        .is_ok()
    }

    /// Read the tags of one file and insert or update its row.
    fn upsert_track(&self, path: &Path, mtime: i64, id: Option<i64>) {
        self.store_track(path, mtime, id, read_tags(path));
    }

    fn store_track(&self, path: &Path, mtime: i64, id: Option<i64>, meta: FileMeta) {
        let conn = self.conn.lock().unwrap();
        if let Some(id) = id {
            let _ = conn.execute(
                "UPDATE tracks SET path=?2, title=?3, artists=?4, album_artists=?5, album=?6, album_key=?7, \
                 genres=?8, year=?9, track_no=?10, disc_no=?11, duration=?12, bitrate=?13, sample_rate=?14, \
                 artwork_id=?15, mtime=?16 WHERE id=?1",
                params![
                    id,
                    path.to_string_lossy(),
                    meta.title,
                    meta.artists_json,
                    meta.album_artists_json,
                    meta.album,
                    meta.album_key,
                    meta.genres_json,
                    meta.year,
                    meta.track_no,
                    meta.disc_no,
                    meta.duration,
                    meta.bitrate,
                    meta.sample_rate,
                    meta.artwork_id,
                    mtime,
                ],
            );
        } else {
            let added = file_date_added(path);
            let _ = conn.execute(
                // A path already in the table keeps its id, likes, ratings and plays.
                "INSERT INTO tracks (path, title, artists, album_artists, album, album_key, genres, \
                 year, track_no, disc_no, duration, bitrate, sample_rate, rating, love, play_count, skip_count, \
                 date_added, last_played, artwork_id, mtime) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,0,0,0,0,?14,NULL,?15,?16) \
                 ON CONFLICT(path) DO UPDATE SET title=excluded.title, artists=excluded.artists, \
                 album_artists=excluded.album_artists, album=excluded.album, album_key=excluded.album_key, \
                 genres=excluded.genres, year=excluded.year, track_no=excluded.track_no, disc_no=excluded.disc_no, \
                 duration=excluded.duration, bitrate=excluded.bitrate, sample_rate=excluded.sample_rate, \
                 artwork_id=excluded.artwork_id, mtime=excluded.mtime",
                params![
                    path.to_string_lossy(),
                    meta.title,
                    meta.artists_json,
                    meta.album_artists_json,
                    meta.album,
                    meta.album_key,
                    meta.genres_json,
                    meta.year,
                    meta.track_no,
                    meta.disc_no,
                    meta.duration,
                    meta.bitrate,
                    meta.sample_rate,
                    added,
                    meta.artwork_id,
                    mtime,
                ],
            );
        }
    }

    /// A debounced watcher over every watched folder. Runs until the process
    /// exits; folder changes arrive on the command channel.
    pub fn start_watcher(lib: Arc<Library>) -> std::sync::mpsc::Sender<WatcherCmd> {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<WatcherCmd>();
        std::thread::Builder::new()
            .name("watcher".into())
            .spawn(move || {
                let (ev_tx, ev_rx) = std::sync::mpsc::channel();
                let mut debouncer =
                    match notify_debouncer_full::new_debouncer(Duration::from_millis(800), None, ev_tx) {
                        Ok(d) => d,
                        Err(e) => {
                            eprintln!("folder watcher could not start: {e}");
                            crate::notice(
                                "New songs will not show up on their own",
                                "The app could not watch your music folders. Use Rescan in Folders after adding songs.",
                            );
                            return;
                        }
                    };
                // Folders that could not be watched (an unplugged drive, an
                // offline share) are tried again every minute.
                let mut unwatched: Vec<String> = Vec::new();
                for folder in lib.folders_paths() {
                    if debouncer.watch(Path::new(&folder), notify::RecursiveMode::Recursive).is_err() {
                        unwatched.push(folder);
                    }
                }
                if !unwatched.is_empty() {
                    let first = unwatched[0].clone();
                    let more = if unwatched.len() > 1 {
                        format!(" (and {} more)", unwatched.len() - 1)
                    } else {
                        String::new()
                    };
                    crate::notice(
                        "A music folder is offline",
                        &format!("Songs in {first}{more} will not update on their own until the drive is back. The app keeps trying every minute."),
                    );
                }
                let mut retry_at = std::time::Instant::now() + Duration::from_secs(60);
                loop {
                    match ev_rx.recv_timeout(Duration::from_millis(500)) {
                        Ok(Ok(events)) => {
                            // Only changes that can touch the library start a
                            // rescan, or a notice that Windows dropped some.
                            // The scan compares paths and times, so it only
                            // touches what actually moved.
                            let relevant = events
                                .iter()
                                .any(|e| e.need_rescan() || e.paths.iter().any(|p| lib.change_matters(p)));
                            if relevant {
                                scan_soon(&lib);
                            }
                        }
                        Ok(Err(errs)) => {
                            for e in errs {
                                eprintln!("folder watcher: {e}");
                            }
                            scan_soon(&lib);
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            WatcherCmd::Add(p) => {
                                if debouncer.watch(Path::new(&p), notify::RecursiveMode::Recursive).is_err() {
                                    crate::notice(
                                        "That folder cannot be watched",
                                        &format!("{p} will not update on its own. Use Rescan in Folders after adding songs there."),
                                    );
                                    unwatched.push(p);
                                }
                            }
                            WatcherCmd::Remove(p) => {
                                unwatched.retain(|u| !u.eq_ignore_ascii_case(&p));
                                let _ = debouncer.unwatch(Path::new(&p));
                            }
                        }
                    }
                    if std::time::Instant::now() >= retry_at {
                        retry_at = std::time::Instant::now() + Duration::from_secs(60);
                        // When a watched drive goes away Windows ends the watch
                        // for good, so it is set up again once the drive is back.
                        for f in lib.folders_paths() {
                            if !unwatched.contains(&f) && !Path::new(&f).is_dir() {
                                let _ = debouncer.unwatch(Path::new(&f));
                                unwatched.push(f);
                            }
                        }
                        let before = unwatched.len();
                        unwatched.retain(|p| {
                            debouncer.watch(Path::new(p), notify::RecursiveMode::Recursive).is_err()
                        });
                        if unwatched.len() < before {
                            // A folder came back: pick up what changed while away.
                            scan_soon(&lib);
                        }
                    }
                }
            })
            .ok();
        cmd_tx
    }
}

/// A rescan on its own thread. One that is already running goes round again.
pub fn scan_soon(lib: &Arc<Library>) {
    let lib = Arc::clone(lib);
    let _ = std::thread::Builder::new().name("rescan".into()).spawn(move || lib.rescan(&lib.events));
}

pub enum WatcherCmd {
    Add(String),
    Remove(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileMeta {
    title: String,
    artists_json: String,
    album_artists_json: String,
    album: String,
    album_key: String,
    genres_json: String,
    year: Option<i64>,
    track_no: Option<i64>,
    disc_no: Option<i64>,
    duration: f64,
    bitrate: i64,
    sample_rate: i64,
    artwork_id: Option<String>,
}

impl Default for FileMeta {
    fn default() -> Self {
        FileMeta {
            title: String::new(),
            artists_json: "[]".into(),
            album_artists_json: "[]".into(),
            album: String::new(),
            album_key: String::new(),
            genres_json: "[]".into(),
            year: None,
            track_no: None,
            disc_no: None,
            duration: 0.0,
            bitrate: 0,
            sample_rate: 0,
            artwork_id: None,
        }
    }
}

/// Read tags with lofty and produce the row values.
pub fn read_tags(path: &Path) -> FileMeta {
    use lofty::prelude::*;
    let mut meta = FileMeta::default();
    let name_title = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    meta.title = name_title.clone();
    let Ok(tagged) = lofty::probe::Probe::open(path).and_then(|p| p.read()) else {
        return meta;
    };
    let props = tagged.properties();
    meta.duration = props.duration().as_secs_f64();
    meta.bitrate = props.audio_bitrate().unwrap_or(0) as i64;
    meta.sample_rate = props.sample_rate().unwrap_or(0) as i64;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    if let Some(tag) = tag {
        if let Some(t) = tag.title() {
            if !t.is_empty() {
                meta.title = t.to_string();
            }
        }
        let split = |s: &str, genre: bool| -> String {
            let parts = logic::split_tag_values(s, genre);
            serde_json::to_string(&parts).unwrap_or_else(|_| "[]".into())
        };
        if let Some(a) = tag.artist() {
            meta.artists_json = split(&a, false);
        }
        if let Some(a) = tag.get_string(&lofty::tag::ItemKey::AlbumArtist) {
            meta.album_artists_json = split(a, false);
        }
        if let Some(a) = tag.album() {
            meta.album = a.to_string();
        }
        if let Some(g) = tag.genre() {
            meta.genres_json = split(&g, true);
        }
        meta.year = tag.year().map(|y| y as i64);
        meta.track_no = tag.track().and_then(|t| t.try_into().ok()).map(|t: u32| t as i64);
        meta.disc_no = tag.disk().and_then(|t| t.try_into().ok()).map(|t: u32| t as i64);
        if let Some(pic) = tag.pictures().first() {
            meta.artwork_id = store_artwork(pic.data());
        }
    }
    let album_artists: Vec<String> =
        serde_json::from_str::<Vec<String>>(&meta.album_artists_json).unwrap_or_default();
    meta.album_key = logic::album_key(&meta.album, &album_artists);
    meta
}

/// The track shape the page reads for a file played outside the library,
/// filled from its own tags, so an Explorer-opened song still shows its
/// title, artist, album, length and cover.
pub fn external_track(path: &Path) -> Value {
    let meta = read_tags(path);
    let parse = |s: &str| -> Vec<String> { serde_json::from_str(s).unwrap_or_default() };
    let artists = parse(&meta.artists_json);
    let album_artists = parse(&meta.album_artists_json);
    let genres = parse(&meta.genres_json);
    json!({
        "id": Value::Null,
        "path": path.to_string_lossy(),
        "title": meta.title,
        "artists": artists,
        "albumArtists": album_artists,
        "album": meta.album,
        "albumKey": meta.album_key,
        "genres": genres,
        "year": meta.year,
        "trackNo": meta.track_no,
        "discNo": meta.disc_no,
        "duration": meta.duration,
        "bitrate": meta.bitrate,
        "sampleRate": meta.sample_rate,
        "rating": 0,
        "love": false,
        "playCount": 0,
        "skipCount": 0,
        "dateAdded": 0,
        "lastPlayed": Value::Null,
        "artworkId": meta.artwork_id,
    })
}

/// A LIKE pattern for everything inside `dir` (and nothing beside it), with
/// SQL wildcards in the folder name escaped by `^`. Use with `ESCAPE '^'`.
fn under_like(dir: &str) -> String {
    let d = dir.trim_end_matches(['\\', '/']);
    let mut s = String::with_capacity(d.len() + 3);
    for c in d.chars() {
        if matches!(c, '%' | '_' | '^') {
            s.push('^');
        }
        s.push(c);
    }
    s.push_str("\\%");
    s
}

/// True when `path` sits inside folder `dir` (case-blind, whole folder names).
fn is_under(path: &str, dir: &str) -> bool {
    let p = path.trim_end_matches(['\\', '/']).to_lowercase();
    let d = dir.trim_end_matches(['\\', '/']).to_lowercase();
    p != d && p.starts_with(&(d + "\\"))
}

/// A row the scan did not see is dropped only when its file is really gone:
/// not when its drive is unplugged, its watched folder could not be read, or
/// it lives outside the watched folders (a download) and is still on disk.
fn row_is_gone(lower_path: &str, roots: &[(String, bool)]) -> bool {
    let path = Path::new(lower_path);
    if path.exists() {
        return false;
    }
    if let Some((_, readable)) = roots.iter().find(|(r, _)| lower_path.starts_with(r.as_str())) {
        return *readable;
    }
    match path.ancestors().filter(|a| !a.as_os_str().is_empty()).last() {
        Some(drive) => drive.exists(),
        None => false,
    }
}

fn walk_audio(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if depth > 12 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Some(name) = p.file_name().map(|n| n.to_string_lossy().to_lowercase()) else { continue };
        if p.is_dir() {
            if name.starts_with('.') || name == "$recycle.bin" || name == "system volume information" {
                continue;
            }
            walk_audio(&p, depth + 1, out);
        } else if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
            if AUDIO_EXTS.contains(&ext.to_ascii_lowercase().as_str()) {
                out.push(p);
            }
        }
    }
}

fn file_mtime(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn file_date_added(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.created().or_else(|_| m.modified()))
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or_else(now_secs)
}

/// Why a playlist can't be read or changed.
#[derive(Debug)]
enum PlaylistError {
    /// Deleted or renamed since the page listed it.
    Gone,
    /// There, but its text could not be read.
    Unreadable(String),
    /// Not one of the app's playlist files.
    NotPlaylist,
}

impl PlaylistError {
    fn code(&self) -> &'static str {
        match self {
            Self::Gone => "gone",
            Self::Unreadable(_) => "unreadable",
            Self::NotPlaylist => "notPlaylist",
        }
    }
}

impl std::fmt::Display for PlaylistError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Gone => write!(f, "That playlist is no longer there"),
            Self::Unreadable(e) => write!(f, "Couldn't read the playlist, so it was left as it was: {e}"),
            Self::NotPlaylist => write!(f, "That isn't one of the app's playlists"),
        }
    }
}

/// Whether a path names a playlist file by its extension.
fn is_playlist_name(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("m3u") || e.eq_ignore_ascii_case("m3u8"))
}

/// A playlist name as its file is named. Blank names (spaces, dots) would
/// make a file the list never shows, and the Windows device names make no
/// file at all; both are refused.
fn playlist_name(name: &str) -> Result<String, String> {
    let name = sanitize_playlist_name(name);
    if name.is_empty() {
        return Err("Give the playlist a name".into());
    }
    let device = name.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((device.starts_with("COM") || device.starts_with("LPT"))
            && device.len() == 4
            && device.as_bytes()[3].is_ascii_digit());
    if reserved {
        return Err(format!("Windows keeps the name {name} for itself; pick another"));
    }
    Ok(name)
}

fn taken(name: &str) -> String {
    format!("A playlist named {name} already exists")
}

/// Write a playlist's lines through a file beside it and swap it in, so a
/// failed write (a full disk, another program holding the file) leaves the
/// old songs as they were.
/// The answer when the file is not the one the page read: a page edit by
/// line number would change other songs.
pub const PLAYLIST_CHANGED: &str =
    "The playlist changed since it was shown, so nothing was changed. It has been reloaded.";

/// Playlist edits run one at a time: two at once would each save over the
/// other's change.
static PLAYLIST_EDITS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Save a playlist's new bytes. They go to a new temporary file first and
/// are swapped in, the displaced file kept under a backup name. That file
/// must be `was`, the bytes the edit read: when it is not (another program
/// saved meanwhile) or can't be read back, it is swapped back and the edit
/// undone. No version is ever lost: one that can't be put back stays under
/// its backup name, and the message names it and says what may be in place
/// now. Only files this save made are removed.
fn write_playlist_bytes(file: &Path, bytes: &[u8], was: &[u8]) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("Couldn't save the playlist, so it was left as it was: {e}");
    let (temp, mut out) = new_side_file(file, "saving").map_err(failed)?;
    if let Err(e) = out.write_all(bytes).and_then(|()| out.sync_all()) {
        drop(out);
        let _ = std::fs::remove_file(&temp);
        return Err(failed(e));
    }
    drop(out);
    let displaced = match swap_in(file, &temp) {
        Ok(displaced) => displaced,
        Err(f) => {
            // The new bytes were not swapped in: the temporary file is ours.
            let _ = std::fs::remove_file(&temp);
            return Err(save_failed(f));
        }
    };
    let check = std::fs::read(&displaced);
    if check.as_ref().is_ok_and(|old| old == was) {
        let _ = std::fs::remove_file(&displaced);
        return Ok(());
    }
    Err(undo_edit(file, &displaced, bytes, check.err()))
}

/// What a failed swap left.
#[derive(Debug, PartialEq)]
enum SwapFailed {
    /// Nothing moved: the file holds what it held before. `beside` is a
    /// file the swap left next to it, when there is one.
    InPlace { why: String, beside: Option<PathBuf> },
    /// It stopped halfway and the file was moved back: as before.
    MovedBack { why: String },
    /// It stopped halfway and the file that was in place could not be moved
    /// back: it is under `at` now, and its own name may be empty.
    Stranded { why: String, at: PathBuf },
}

/// Why the first swap of a save failed, for the owner.
fn save_failed(f: SwapFailed) -> String {
    match f {
        SwapFailed::InPlace { why, beside: None } | SwapFailed::MovedBack { why } => {
            format!("Couldn't save the playlist, so it was left as it was: {why}")
        }
        SwapFailed::InPlace { why, beside: Some(beside) } => format!(
            "Couldn't save the playlist, so it was left as it was: {why}. A file named {} was left beside it.",
            beside.display()
        ),
        SwapFailed::Stranded { why, at } => format!(
            "Couldn't save the playlist, and it could not be put back in place: its previous version is \
             kept as {}. Check the playlist before trying again: {why}",
            at.display()
        ),
    }
}

/// The edit was swapped in, but the file it displaced is not the one the
/// edit read (or can't be read back): swap that file back and say what is
/// in place now.
fn undo_edit(file: &Path, displaced: &Path, bytes: &[u8], unread: Option<std::io::Error>) -> String {
    let reason = match &unread {
        None => "The playlist changed while it was being saved".to_string(),
        Some(e) => format!("The playlist's previous version couldn't be read back to check it ({e})"),
    };
    match swap_in(file, displaced) {
        Ok(ours) if std::fs::read(&ours).is_ok_and(|b| b == bytes) => {
            let _ = std::fs::remove_file(&ours);
            match unread {
                None => PLAYLIST_CHANGED.into(),
                Some(_) => format!("{reason}, so this edit was undone. Check the playlist before trying again."),
            }
        }
        Ok(other) => format!(
            "{reason}, so this edit was undone and the version before it put back. The file that was in place \
             just before that is kept as {}. Check the playlist before trying again.",
            other.display()
        ),
        Err(SwapFailed::InPlace { why, beside }) => format!(
            "{reason}, and undoing this edit failed ({why}), so the edit may be in place. The version it \
             replaced is kept as {}.{} Check the playlist before trying again.",
            displaced.display(),
            beside.map(|b| format!(" A file named {} was left beside it.", b.display())).unwrap_or_default()
        ),
        Err(SwapFailed::MovedBack { why }) => format!(
            "{reason}, and undoing this edit failed ({why}), so the edit may be in place. The version it \
             replaced is kept as {}. Check the playlist before trying again.",
            displaced.display()
        ),
        Err(SwapFailed::Stranded { why, at }) => format!(
            "{reason}, and undoing this edit stopped halfway ({why}), so the playlist may be missing. The \
             version that was in place is kept as {} and the one this edit replaced as {}. Check the \
             playlist before trying again.",
            at.display(),
            displaced.display()
        ),
    }
}

/// Put `from` in place of `file` (Windows `ReplaceFileW`) and return the
/// new backup name the displaced file now has; on failure, what it left.
fn swap_in(file: &Path, from: &Path) -> Result<PathBuf, SwapFailed> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{ReplaceFileW, REPLACE_FILE_FLAGS};
    let (backup, _) = new_side_file(file, "before")
        .map_err(|e| SwapFailed::InPlace { why: e.to_string(), beside: None })?;
    // SAFETY: three file names; no other pointers.
    let swapped = unsafe {
        ReplaceFileW(
            &HSTRING::from(file.as_os_str()),
            &HSTRING::from(from.as_os_str()),
            &HSTRING::from(backup.as_os_str()),
            REPLACE_FILE_FLAGS(0),
            None,
            None,
        )
    };
    let Err(e) = swapped else {
        return Ok(backup);
    };
    let why = e.message().to_string();
    if original_moved_to_backup(e.code().0) {
        // Stopped halfway: the file has the backup name only, whatever may
        // sit at its own name by now.
        return Err(rescue_original(&backup, file, why));
    }
    // Any other failure leaves both files under their own names. The
    // backup is the empty name made above, which is all this removes; a
    // file there that is not empty is left and named.
    match std::fs::metadata(&backup) {
        Ok(m) if m.len() == 0 => {
            let _ = std::fs::remove_file(&backup);
            Err(SwapFailed::InPlace { why, beside: None })
        }
        Ok(_) => Err(SwapFailed::InPlace { why, beside: Some(backup) }),
        Err(_) => Err(SwapFailed::InPlace { why, beside: None }),
    }
}

/// Whether a failed `ReplaceFileW` left the replaced file under the backup
/// name: ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 (1177) is the one failure that
/// does (Microsoft's documentation of ReplaceFileW). After the others both
/// files keep their own names.
fn original_moved_to_backup(hresult: i32) -> bool {
    const ERROR_UNABLE_TO_MOVE_REPLACEMENT_2: i32 = 0x8007_0499_u32 as i32;
    hresult == ERROR_UNABLE_TO_MOVE_REPLACEMENT_2
}

/// Move a file back from its backup name, never over a file that is at its
/// own name now (another program's). When it can't go back it stays under
/// the backup name.
fn rescue_original(backup: &Path, file: &Path, why: String) -> SwapFailed {
    match move_without_replacing(backup, file) {
        Ok(()) => SwapFailed::MovedBack { why },
        Err(back) => SwapFailed::Stranded { why: format!("{why}; {back}"), at: backup.to_path_buf() },
    }
}

/// A new file beside `file`, made here (never an existing one), named
/// `<file>.<process>-<n>.<kind>`.
fn new_side_file(file: &Path, kind: &str) -> std::io::Result<(PathBuf, std::fs::File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    for _ in 0..32 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let side = file.with_file_name(format!("{name}.{}-{n}.{kind}", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&side) {
            Ok(f) => return Ok((side, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no free name for a temporary file"))
}

/// Rename a file, failing with `AlreadyExists` rather than replacing a file
/// already at `to` (the standard rename replaces it on Windows). A change of
/// case only is the same file and goes through.
fn move_without_replacing(from: &Path, to: &Path) -> std::io::Result<()> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};
    // No MOVEFILE_REPLACE_EXISTING: an existing target fails the move.
    unsafe { MoveFileExW(&HSTRING::from(from.as_os_str()), &HSTRING::from(to.as_os_str()), MOVE_FILE_FLAGS(0)) }
        .map_err(|e| {
            const ERROR_FILE_EXISTS: i32 = 0x8007_0050_u32 as i32;
            const ERROR_ALREADY_EXISTS: i32 = 0x8007_00B7_u32 as i32;
            match e.code().0 {
                ERROR_FILE_EXISTS | ERROR_ALREADY_EXISTS => {
                    std::io::Error::new(std::io::ErrorKind::AlreadyExists, e.message())
                }
                _ => std::io::Error::other(e.message()),
            }
        })
}

/// Whether the file at `path` carries exactly that name on disk (not just a
/// name that matches it ignoring case).
fn named_exactly(path: &Path) -> bool {
    let (Some(dir), Some(want)) = (path.parent(), path.file_name()) else {
        return true;
    };
    let want_lower = want.to_string_lossy().to_lowercase();
    match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .flatten()
            .map(|e| e.file_name())
            .find(|n| n.to_string_lossy().to_lowercase() == want_lower)
            .is_none_or(|n| n == want),
        Err(_) => true,
    }
}

/// Change only the case of a file's name through a temporary name in the
/// same folder. If the second step fails the file goes back to its old name.
fn rename_case_via_temp(from: &Path, to: &Path) -> Result<(), String> {
    let dir = to.parent().ok_or_else(|| "That playlist has no folder".to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp = dir.join(format!(".rename-{}-{stamp}.tmp", std::process::id()));
    move_without_replacing(from, &temp).map_err(|e| e.to_string())?;
    if let Err(e) = move_without_replacing(&temp, to) {
        let _ = move_without_replacing(&temp, from);
        return Err(e.to_string());
    }
    Ok(())
}

fn sanitize_playlist_name(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect::<String>()
        // Spaces and dots at either end, mixed in any order (". ." is blank).
        .trim_matches(|c: char| c.is_whitespace() || c == '.')
        .to_string()
}


/// Move a file to the Recycle Bin.
pub fn recycle_file(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::{
        SHFileOperationW, FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT,
        SHFILEOPSTRUCTW,
    };
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    wide.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: windows::core::PCWSTR(wide.as_ptr()),
        pTo: windows::core::PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT).0 as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&mut op) };
    if code == 0 {
        Ok(())
    } else {
        Err(format!("recycle failed with code {code}"))
    }
}

/// Store artwork bytes under a content hash id; returns the id.
pub fn store_artwork(bytes: &[u8]) -> Option<String> {
    use sha1::{Digest, Sha1};
    if bytes.is_empty() {
        return None;
    }
    let mut h = Sha1::new();
    h.update(bytes);
    let id = format!("{:x}", h.finalize());
    let dir = art_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let file = dir.join(format!("{id}.jpg"));
    if !file.exists() {
        let mut f = std::fs::File::create(&file).ok()?;
        f.write_all(bytes).ok()?;
    }
    Some(id)
}

/// The artwork cache folder, served at smp://art/<id>.
pub fn artwork_path(id: &str) -> PathBuf {
    art_dir().join(format!("{id}.jpg"))
}

pub fn ensure_app_dirs() {
    let _ = std::fs::create_dir_all(app_dir());
    let _ = std::fs::create_dir_all(art_dir());
}


#[cfg(test)]
mod rescan_tests {
    use super::*;

    /// A rescan must keep each song's id and like, even for a mixed-case path.
    #[test]
    fn rescan_keeps_ids_and_likes() {
        let dir = std::env::temp_dir().join(format!("smp-rescan-{}", std::process::id()));
        let music = dir.join("Music Folder");
        std::fs::create_dir_all(&music).unwrap();
        std::fs::write(music.join("Some Song.MP3"), b"not really audio").unwrap();
        let events = crate::Events::new();
        let lib = Library::open(&dir.join("t.db"), Arc::clone(&events)).unwrap();
        lib.add_folder(&music.to_string_lossy()).unwrap();
        lib.rescan(&events);
        let id = |lib: &Library| -> i64 {
            lib.conn.lock().unwrap().query_row("SELECT id FROM tracks", [], |r| r.get(0)).unwrap()
        };
        let first = id(&lib);
        lib.set_love(first, true).unwrap();
        lib.rescan(&events);
        lib.rescan(&events);
        assert_eq!(id(&lib), first);
        let love: i64 = lib.conn.lock().unwrap().query_row("SELECT love FROM tracks", [], |r| r.get(0)).unwrap();
        assert_eq!(love, 1);
        let n: i64 = lib.conn.lock().unwrap().query_row("SELECT count(*) FROM tracks", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        drop(lib);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A second of silence as a WAV file.
    fn wav() -> Vec<u8> {
        let data = vec![0u8; 16000];
        let mut b = b"RIFF".to_vec();
        b.extend((36 + data.len() as u32).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(8000u32.to_le_bytes());
        b.extend(16000u32.to_le_bytes());
        b.extend(2u16.to_le_bytes());
        b.extend(16u16.to_le_bytes());
        b.extend(b"data");
        b.extend((data.len() as u32).to_le_bytes());
        b.extend(data);
        b
    }

    fn scratch(tag: &str) -> (PathBuf, PathBuf, Arc<Library>) {
        let dir = std::env::temp_dir().join(format!("smp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let music = dir.join("Music");
        std::fs::create_dir_all(&music).unwrap();
        let lib = Arc::new(Library::open(&dir.join("t.db"), crate::Events::new()).unwrap());
        (dir, music, lib)
    }

    fn count(lib: &Library) -> i64 {
        lib.conn.lock().unwrap().query_row("SELECT count(*) FROM tracks", [], |r| r.get(0)).unwrap()
    }

    /// A song first read half-copied gets its length once it is whole, even
    /// when both reads land in the same second.
    #[test]
    fn a_half_copied_song_is_read_again() {
        let (dir, music, lib) = scratch("half");
        let song = music.join("Song.wav");
        std::fs::write(&song, b"RIFF").unwrap();
        let when = std::fs::metadata(&song).unwrap().modified().unwrap();
        lib.add_folder(&music.to_string_lossy()).unwrap();
        lib.rescan(&lib.events);
        let row = |lib: &Library| -> (i64, f64) {
            let c = lib.conn.lock().unwrap();
            c.query_row("SELECT id, duration FROM tracks", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
        };
        let (id, len) = row(&lib);
        assert_eq!(len, 0.0);
        std::fs::write(&song, wav()).unwrap();
        std::fs::File::options().write(true).open(&song).unwrap().set_modified(when).unwrap();
        lib.rescan(&lib.events);
        assert_eq!(row(&lib).0, id);
        assert!((row(&lib).1 - 1.0).abs() < 0.05, "length {}", row(&lib).1);
        drop(lib);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_with_a_dot_in_its_name_counts_as_a_change() {
        let (dir, music, lib) = scratch("dots");
        let album = music.join("Dr. Dre - 2001");
        std::fs::create_dir_all(&album).unwrap();
        std::fs::write(album.join("01.wav"), wav()).unwrap();
        std::fs::write(music.join("cover.jpg"), b"x").unwrap();
        lib.add_folder(&music.to_string_lossy()).unwrap();
        lib.rescan(&lib.events);
        assert!(lib.change_matters(&album));
        assert!(lib.change_matters(&album.join("01.wav")));
        assert!(!lib.change_matters(&music.join("cover.jpg")));
        std::fs::rename(&album, dir.join("gone")).unwrap();
        assert!(lib.change_matters(&album), "a moved-out album still has rows");
        assert!(!lib.change_matters(&music.join("half.part")), "a deleted temporary file does not");
        drop(lib);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real watcher: an album folder moved in shows up, moved out leaves.
    #[test]
    fn the_watcher_follows_a_moved_album() {
        let (dir, music, lib) = scratch("watch");
        let album = dir.join("Album [FLAC 24.96]");
        std::fs::create_dir_all(&album).unwrap();
        std::fs::write(album.join("Beyoncé.wav"), wav()).unwrap();
        lib.add_folder(&music.to_string_lossy()).unwrap();
        let _watch = Library::start_watcher(Arc::clone(&lib));
        let until = |want: i64| {
            let end = std::time::Instant::now() + Duration::from_secs(20);
            while count(&lib) != want && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(100));
            }
            assert_eq!(count(&lib), want);
        };
        std::thread::sleep(Duration::from_millis(1500));
        std::fs::rename(&album, music.join("Album [FLAC 24.96]")).unwrap();
        until(1);
        std::fs::rename(music.join("Album [FLAC 24.96]"), &album).unwrap();
        until(0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dropped_files_are_added_where_they_are() {
        let (dir, music, lib) = scratch("drop");
        let other = dir.join("Vol. 2");
        std::fs::create_dir_all(other.join("Disc 1")).unwrap();
        std::fs::write(other.join("Disc 1").join("a.wav"), wav()).unwrap();
        std::fs::write(music.join("b.wav"), wav()).unwrap();
        std::fs::write(music.join("notes.txt"), b"x").unwrap();
        let drop_all = [other.clone(), music.join("b.wav"), music.join("notes.txt")];
        let (said, watch) = lib.add_dropped(&drop_all);
        assert_eq!(watch, vec![other.to_string_lossy().to_string()]);
        assert_eq!(said["folders"], json!(["Vol. 2"]));
        assert_eq!((&said["folderSongs"], &said["songs"], &said["skipped"]), (&json!(1), &json!(1), &json!(1)));
        lib.rescan(&lib.events);
        assert_eq!(count(&lib), 2, "a song outside the watched folders stays after a rescan");
        let (again, watch) = lib.add_dropped(&drop_all);
        assert!(watch.is_empty());
        assert_eq!((&again["knownFolders"], &again["knownSongs"]), (&json!(1), &json!(1)));
        assert_eq!(count(&lib), 2);
        drop(lib);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A full playlist order from the page: every entry a line number. One that
/// isn't (negative, a fraction, text) refuses the whole order rather than
/// being dropped, which could turn a wrong order into a shorter one that
/// passes the every-line-once check.
pub fn line_numbers(order: &Value) -> Option<Vec<usize>> {
    order.as_array()?.iter().map(|v| v.as_u64().map(|n| n as usize)).collect()
}

/// A playlist file as text. UTF-8 first (byte-order mark dropped); anything
/// else is read as Windows-1252, the old Windows default, so a playlist
/// saved by an older player keeps its songs instead of reading as empty and
/// being overwritten by the next edit.
#[cfg(test)]
fn read_playlist_text(file: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(file)?;
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(&bytes);
    Ok(match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| crate::playlist_text::cp1252(b)).collect(),
    })
}

#[cfg(test)]
mod playlist_text_tests {
    use super::*;

    #[test]
    fn old_windows_playlists_keep_their_songs() {
        let dir = std::env::temp_dir().join(format!("smp-pl-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("old.m3u");
        std::fs::write(&f, b"D:\\M\xfasica\\Caf\xe9.mp3\r\n").unwrap();
        assert_eq!(read_playlist_text(&f).unwrap(), "D:\\M\u{fa}sica\\Caf\u{e9}.mp3\r\n");
        std::fs::write(&f, b"\xEF\xBB\xBFa.flac\n").unwrap();
        assert_eq!(read_playlist_text(&f).unwrap(), "a.flac\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod swap_failure_tests {
    use super::*;

    /// Only ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 moved the old file to the
    /// backup name; after any other failure the backup is the placeholder.
    #[test]
    fn only_1177_leaves_the_original_under_the_backup_name() {
        assert!(original_moved_to_backup(0x8007_0499_u32 as i32));
        for code in [0x8007_0498_u32, 0x8007_0497, 0x8007_0057, 0x8007_0005, 0x8007_0020, 0x8000_4005] {
            assert!(!original_moved_to_backup(code as i32), "{code:#x}");
        }
    }

    /// Hub r: each message says what a failure left. An undo that fails
    /// never says the playlist was left as it was, names every file kept,
    /// and an unreadable read-back is not called another program's save.
    #[test]
    fn messages_say_what_is_in_place() {
        let kept = PathBuf::from("C:\\P\\Mix.m3u.1-2.before");
        assert!(save_failed(SwapFailed::InPlace { why: "w".into(), beside: None }).contains("left as it was"));
        let beside = save_failed(SwapFailed::InPlace { why: "w".into(), beside: Some(kept.clone()) });
        assert!(beside.contains("left as it was") && beside.contains(&kept.display().to_string()), "{beside}");
        let stranded = save_failed(SwapFailed::Stranded { why: "w".into(), at: kept.clone() });
        assert!(!stranded.contains("left as it was") && stranded.contains(&kept.display().to_string()), "{stranded}");
        assert!(stranded.contains("Check the playlist"), "{stranded}");
        // An undo that can't even start (no file to swap back) leaves the
        // edit in place, and says so.
        let dir = std::env::temp_dir().join(format!("smp-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Mix.m3u");
        std::fs::write(&file, b"#EXTM3U\nnew\n").unwrap();
        let gone = dir.join("Mix.m3u.9-9.before");
        let said = undo_edit(&file, &gone, b"#EXTM3U\nnew\n", None);
        assert!(!said.contains("left as it was") && said.contains("may be in place"), "{said}");
        assert!(said.contains(&gone.display().to_string()) && said.contains("Check the playlist"), "{said}");
        assert_eq!(std::fs::read(&file).unwrap(), b"#EXTM3U\nnew\n");
        let unread = undo_edit(&file, &gone, b"#EXTM3U\nnew\n", Some(std::io::Error::other("busy")));
        assert!(unread.contains("couldn't be read back") && !unread.contains("changed while"), "{unread}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The rescue puts the old file back, but never over a file another
    /// program made at its name meanwhile: then the old one stays under the
    /// backup name, which the answer gives.
    #[test]
    fn a_rescue_never_writes_over_a_newer_file() {
        let dir = std::env::temp_dir().join(format!("smp-rescue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Mix.m3u");
        let backup = dir.join("Mix.m3u.1-1.before");
        std::fs::write(&backup, b"#EXTM3U\nold\n").unwrap();
        let left = rescue_original(&backup, &file, "test".into());
        assert_eq!(left, SwapFailed::MovedBack { why: "test".into() });
        assert!(save_failed(left).contains("left as it was"));
        assert_eq!(std::fs::read(&file).unwrap(), b"#EXTM3U\nold\n");
        assert!(!backup.exists());
        std::fs::write(&backup, b"#EXTM3U\nold again\n").unwrap();
        std::fs::write(&file, b"#EXTM3U\nsomeone else's\n").unwrap();
        let left = rescue_original(&backup, &file, "test".into());
        assert!(matches!(&left, SwapFailed::Stranded { at, .. } if *at == backup), "{left:?}");
        let said = save_failed(left);
        assert!(said.contains(&backup.display().to_string()) && !said.contains("left as it was"), "{said}");
        assert_eq!(std::fs::read(&file).unwrap(), b"#EXTM3U\nsomeone else's\n", "the newer file was written over");
        assert_eq!(std::fs::read(&backup).unwrap(), b"#EXTM3U\nold again\n", "the old version was lost");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod playlist_edit_tests {
    use super::*;

    /// A scratch app data folder (its own library, one playlist in its
    /// Playlists folder), all synthetic. Holds the data-folder lock: edits
    /// only touch the app's own Playlists folder, found through it.
    fn scratch(tag: &str, songs: &[&str]) -> (super::case_rig::DataDir, Library, PathBuf) {
        let data = super::case_rig::DataDir::new(&format!("pledit-{tag}"));
        let lib = Library::open(&data.root.join("t.db"), crate::Events::new()).unwrap();
        let file = lib.playlists_dir().join("Mix.m3u");
        let lines: Vec<String> = songs.iter().map(|s| s.to_string()).collect();
        std::fs::write(&file, logic::write_m3u(&lines)).unwrap();
        (data, lib, file)
    }

    fn songs_in(file: &Path) -> Vec<String> {
        let dir = file.parent().unwrap();
        logic::read_m3u(&read_playlist_text(file).unwrap(), dir).into_iter().map(|e| e.raw_path).collect()
    }

    /// Another program holds the playlist open and lets nobody read it, while
    /// writing still works. Every edit must fail and leave the songs alone.
    #[cfg(windows)]
    #[test]
    fn a_playlist_that_cannot_be_read_is_never_written_over() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_WRITE: u32 = 2;
        let (dir, lib, file) = scratch("locked", &["A.mp3", "B.mp3", "C.mp3"]);
        let before = std::fs::read(&file).unwrap();
        let path = file.to_string_lossy().to_string();
        let hold = std::fs::OpenOptions::new().write(true).share_mode(FILE_SHARE_WRITE).open(&file).unwrap();
        assert!(std::fs::read(&file).is_err(), "the test lock must stop reading");
        let failed = [
            lib.playlist_add(&path, &[]).is_err(),
            lib.playlist_remove(&path, &[1], &playlist_text::revision(&before)).is_err(),
            lib.playlist_move(&path, 0, 2, &playlist_text::revision(&before)).is_err(),
            lib.playlist_reorder(&path, &[2, 1, 0], &playlist_text::revision(&before)).is_err(),
        ];
        drop(hold);
        let after = std::fs::read(&file).unwrap();
        assert!(after == before, "the songs were written over: now {:?}", songs_in(&file));
        assert_eq!(failed, [true; 4], "add, remove, move and reorder must each report the failure");
        drop(lib);
        drop(dir);
    }

    /// The page's order must be all line numbers: a bad entry is never
    /// dropped to make the rest fit.
    #[test]
    fn a_reorder_with_a_bad_entry_is_refused_whole() {
        assert_eq!(line_numbers(&json!([2, 1, 0])), Some(vec![2, 1, 0]));
        assert_eq!(line_numbers(&json!([])), Some(vec![]));
        assert_eq!(line_numbers(&json!([2, -1, 1, 0])), None);
        assert_eq!(line_numbers(&json!([2, 1.5, 0])), None);
        assert_eq!(line_numbers(&json!([2, "1", 0])), None);
        assert_eq!(line_numbers(&json!(null)), None);
        assert_eq!(line_numbers(&json!({ "0": 1 })), None);
    }

    /// A full reorder names every line once. A repeat such as [0, 0, 2, 3]
    /// would copy one song over another; a song in the list twice is still
    /// two lines and keeps both.
    #[test]
    fn reorder_must_name_every_line_once() {
        let (dir, lib, file) = scratch("order", &["A.mp3", "B.mp3", "A.mp3", "C.mp3"]);
        let path = file.to_string_lossy().to_string();
        let before = std::fs::read(&file).unwrap();
        let bad: [&[usize]; 5] = [&[0, 0, 2, 3], &[3, 2, 1, 1], &[2, 2, 2, 2], &[0, 1, 2], &[0, 1, 2, 4]];
        for order in bad {
            let result = lib.playlist_reorder(&path, order, &lib.playlist_revision(&path));
            assert!(std::fs::read(&file).unwrap() == before, "order {order:?} changed the playlist to {:?}", songs_in(&file));
            assert!(result.is_err(), "order {order:?} was accepted");
        }
        lib.playlist_reorder(&path, &[2, 3, 1, 0], &lib.playlist_revision(&path)).unwrap();
        assert_eq!(songs_in(&file), ["A.mp3", "C.mp3", "B.mp3", "A.mp3"]);
        lib.playlist_move(&path, 3, 0, &lib.playlist_revision(&path)).unwrap();
        assert_eq!(songs_in(&file), ["A.mp3", "A.mp3", "C.mp3", "B.mp3"]);
        lib.playlist_remove(&path, &[1], &lib.playlist_revision(&path)).unwrap();
        assert_eq!(songs_in(&file), ["A.mp3", "C.mp3", "B.mp3"]);
        drop(lib);
        drop(dir);
    }
}

#[cfg(test)]
#[path = "../tests/rust/playlist_rig.rs"]
pub(crate) mod case_rig;
#[cfg(test)]
#[path = "../tests/rust/playlist_cases.rs"]
mod playlist_cases;

/// `name_in(json_array, name)`: true when the array holds the name, ignoring
/// case for every letter (SQLite's own LIKE only folds A to Z, so names with
/// accents such as "Édith" matched nothing).
fn register_name_in(conn: &Connection) -> rusqlite::Result<()> {
    use rusqlite::functions::FunctionFlags;
    conn.create_scalar_function(
        "name_in",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let list = ctx.get::<Option<String>>(0)?.unwrap_or_default();
            let want = ctx.get::<Option<String>>(1)?.unwrap_or_default();
            Ok(names_hold(&list, &want))
        },
    )
}

fn names_hold(list: &str, want: &str) -> bool {
    let want = want.trim().to_lowercase();
    if want.is_empty() {
        return false;
    }
    match serde_json::from_str::<Value>(list) {
        Ok(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str())
            .any(|n| n.trim().to_lowercase() == want),
        _ => false,
    }
}

#[cfg(test)]
mod name_tests {
    use super::names_hold;

    #[test]
    fn names_match_any_case_with_accents() {
        assert!(names_hold(r#"["Édith Piaf","Other"]"#, "édith piaf"));
        assert!(names_hold(r#"["Die Ärzte"]"#, "DIE ÄRZTE"));
        assert!(!names_hold(r#"["Édith Piaf"]"#, "Edith"));
        assert!(!names_hold("not json", "x"));
    }
}

#[cfg(test)]
#[path = "../tests/rust/recheck_playlist.rs"]
mod recheck_playlist;

#[cfg(test)]
#[path = "../tests/rust/playlist_files.rs"]
mod playlist_files;
