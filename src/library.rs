//! Library: the SQLite database, the scanner, the folder watcher and every
//! library.*, track.* and playlists.* command. The schema is ours; the
//! Dopamine import (migrate.rs) fills it from a copy of the old database.

use crate::logic;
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
                let like = format!("%{}%", f.trim().replace('%', "").replace('_', ""));
                self.query_tracks(
                    "WHERE title LIKE ?1 OR artists LIKE ?1 OR album LIKE ?1 OR genres LIKE ?1",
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
        let mut items: Vec<Value> = rows.into_iter().filter_map(|r| r.ok()).collect();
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
        let counts = self.collect_distinct(col);
        // Album counts per artist need the album keys: one pass over the rows.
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
        let mut albums_per: HashMap<String, HashSet<String>> = HashMap::new();
        for row in rows.into_iter().flatten() {
            if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&row.0) {
                for v in arr {
                    if let Some(name) = v.as_str().map(str::trim) {
                        albums_per
                            .entry(name.to_lowercase())
                            .or_default()
                            .insert(row.1.clone());
                    }
                }
            }
        }
        drop(st);
        drop(conn);
        let mut items: Vec<Value> = counts
            .into_iter()
            .map(|(key, (name, track_count))| {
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
            "WHERE name_in(artists, ?1) ORDER BY album COLLATE NOCASE, disc_no, track_no, title COLLATE NOCASE",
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
            100000,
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
        {
            let conn = self.conn.lock().unwrap();
            conn.execute("INSERT OR IGNORE INTO folders(path) VALUES (?1)", params![path])
                .map_err(|e| e.to_string())?;
        }
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "ok": true, "path": path }))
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
        let like = format!("%{}%", q.trim().replace('%', "").replace('_', ""));
        let (_, tracks) = self.query_tracks(
            "WHERE title LIKE ?1 OR artists LIKE ?1 OR album LIKE ?1",
            &[&like],
            "title COLLATE NOCASE",
            0,
            50,
        );
        let albums = self.album_rows(None, None);
        let albums: Vec<Value> = albums
            .into_iter()
            .filter(|a| a["name"].as_str().unwrap_or("").to_lowercase().contains(&q.to_lowercase()))
            .take(50)
            .collect();
        let ql = q.trim().to_lowercase();
        let mut artists: Vec<(String, i64)> = self
            .collect_distinct("artists")
            .into_iter()
            .filter(|(key, _)| key.contains(&ql))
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
        conn.execute("UPDATE tracks SET love = ?2 WHERE id = ?1", params![id, love as i64])
            .map_err(|e| e.to_string())?;
        Ok(json!({ "ok": true }))
    }

    pub fn set_rating(&self, id: i64, rating: i64) -> Result<Value, String> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE tracks SET rating = ?2 WHERE id = ?1", params![id, rating.clamp(0, 5)])
            .map_err(|e| e.to_string())?;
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

    fn playlist_file(&self, path: &str) -> Option<PathBuf> {
        // Accepts either a full file path or a playlist name.
        let p = PathBuf::from(path);
        if p.extension().is_some() && p.exists() {
            return Some(p);
        }
        let safe = sanitize_playlist_name(path);
        let file = self.playlists_dir().join(format!("{safe}.m3u"));
        file.exists().then_some(file)
    }

    pub fn playlists(&self) -> Value {
        let items: Vec<Value> = self
            .playlist_files()
            .iter()
            .map(|p| {
                let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let dir = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
                let count = read_playlist_text(p)
                    .map(|body| logic::read_m3u(&body, &dir).len())
                    .unwrap_or(0);
                json!({
                    "path": p.to_string_lossy(),
                    "name": name,
                    "trackCount": count,
                })
            })
            .collect();
        json!(items)
    }

    pub fn playlist_tracks(&self, path: &str) -> Value {
        let Some(file) = self.playlist_file(path) else {
            return json!({ "items": [], "missing": 0 });
        };
        let body = read_playlist_text(&file).unwrap_or_default();
        let playlist_dir = file.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let entries = logic::read_m3u(&body, &playlist_dir);
        let mut items = Vec::new();
        let mut missing = 0i64;
        for (line, e) in entries.into_iter().enumerate() {
            match self.track_by_path(&e.full_path) {
                // "entry" is the song's line in the file. The page sends it
                // back for remove and reorder, so a missing song hidden from
                // the list never shifts which line gets changed.
                Some(mut t) => {
                    t["entry"] = json!(line);
                    items.push(t);
                }
                None => missing += 1,
            }
        }
        json!({ "items": items, "missing": missing })
    }

    /// The playlist's entries as written in the file, so a rewrite keeps
    /// relative paths relative. A file that can't be read (another program
    /// holds it, a disk error) is an error, never an empty list: an edit
    /// built on an empty list would write over every song in it.
    fn playlist_lines(&self, file: &Path) -> Result<Vec<String>, String> {
        let dir = file.parent().map(|d| d.to_path_buf()).unwrap_or_default();
        let body = read_playlist_text(file)
            .map_err(|e| format!("Couldn't read the playlist, so it was left as it was: {e}"))?;
        Ok(logic::read_m3u(&body, &dir).into_iter().map(|e| e.raw_path).collect())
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

    pub fn playlist_track_ids(&self, path: &str) -> Vec<i64> {
        match self.playlist_tracks(path) {
            Value::Object(o) => o["items"]
                .as_array()
                .map(|a| a.iter().filter_map(|t| t["id"].as_i64()).collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn track_by_path(&self, path: &str) -> Option<Value> {
        let conn = self.conn.lock().unwrap();
        let mut st = conn
            .prepare(&format!("SELECT {} FROM tracks WHERE path = ?1 COLLATE NOCASE", Self::TRACK_COLS))
            .ok()?;
        st.query_row(params![path], Self::track_row).ok()
    }

    pub fn playlist_create(&self, name: &str) -> Result<Value, String> {
        let dir = self.playlists_dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = dir.join(format!("{}.m3u", sanitize_playlist_name(name)));
        if file.exists() {
            return Err("a playlist with that name already exists".into());
        }
        std::fs::write(&file, logic::write_m3u(&[])).map_err(|e| e.to_string())?;
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "ok": true, "path": file.to_string_lossy() }))
    }

    pub fn playlist_rename(&self, path: &str, name: &str) -> Result<Value, String> {
        let Some(file) = self.playlist_file(path) else { return Err("playlist not found".into()) };
        let target = self.playlists_dir().join(format!("{}.m3u", sanitize_playlist_name(name)));
        if target.exists() {
            return Err("a playlist with that name already exists".into());
        }
        std::fs::rename(&file, &target).map_err(|e| e.to_string())?;
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "ok": true, "path": target.to_string_lossy() }))
    }

    pub fn playlist_delete(&self, path: &str) -> Result<Value, String> {
        let Some(file) = self.playlist_file(path) else { return Err("playlist not found".into()) };
        std::fs::remove_file(&file).map_err(|e| e.to_string())?;
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "ok": true }))
    }

    pub fn playlist_add(&self, path: &str, ids: &[i64]) -> Result<Value, String> {
        let Some(file) = self.playlist_file(path) else { return Err("playlist not found".into()) };
        let mut entries = self.playlist_lines(&file)?;
        for id in ids {
            if let Some(t) = self.track_by_id(*id) {
                entries.push(t["path"].as_str().unwrap_or_default().to_string());
            }
        }
        std::fs::write(&file, logic::write_m3u(&entries)).map_err(|e| e.to_string())?;
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "ok": true }))
    }

    pub fn playlist_remove(&self, path: &str, indexes: &[usize]) -> Result<Value, String> {
        let Some(file) = self.playlist_file(path) else { return Err("playlist not found".into()) };
        let mut entries = self.playlist_lines(&file)?;
        let mut idx: Vec<usize> = indexes.to_vec();
        idx.sort_unstable();
        idx.dedup();
        for i in idx.into_iter().rev() {
            if i < entries.len() {
                entries.remove(i);
            }
        }
        std::fs::write(&file, logic::write_m3u(&entries)).map_err(|e| e.to_string())?;
        self.events.emit("library.changed", json!({}));
        Ok(json!({ "ok": true }))
    }

    /// Move one line of the playlist file to where another sits.
    pub fn playlist_move(&self, path: &str, from: usize, to: usize) -> Result<Value, String> {
        let Some(file) = self.playlist_file(path) else { return Err("playlist not found".into()) };
        let mut entries = self.playlist_lines(&file)?;
        if from >= entries.len() || to >= entries.len() {
            return Err("That song is no longer in the playlist".into());
        }
        if from != to {
            let e = entries.remove(from);
            entries.insert(to, e);
            std::fs::write(&file, logic::write_m3u(&entries)).map_err(|e| e.to_string())?;
            self.events.emit("library.changed", json!({}));
        }
        Ok(json!({ "ok": true }))
    }

    pub fn playlist_reorder(&self, path: &str, order: &[usize]) -> Result<Value, String> {
        let Some(file) = self.playlist_file(path) else { return Err("playlist not found".into()) };
        let entries = self.playlist_lines(&file)?;
        if order.len() != entries.len() {
            return Err("reorder needs every index once".into());
        }
        // Each line exactly once: [0, 0, 2] would copy the first song over
        // the second and lose it.
        let mut used = vec![false; entries.len()];
        let mut reordered = Vec::with_capacity(entries.len());
        for &i in order {
            let Some(seen) = used.get_mut(i) else { return Err("reorder index out of range".into()) };
            if std::mem::replace(seen, true) {
                return Err("reorder needs every index once".into());
            }
            reordered.push(entries[i].clone());
        }
        std::fs::write(&file, logic::write_m3u(&reordered)).map_err(|e| e.to_string())?;
        self.events.emit("library.changed", json!({}));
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
            if !AGAIN.swap(false, Ordering::AcqRel) {
                break;
            }
        }
        SCANNING.store(false, Ordering::Release);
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
        let existing: HashMap<String, (i64, i64)> = {
            let conn = self.conn.lock().unwrap();
            let mut st = match conn.prepare("SELECT path, mtime, id FROM tracks") {
                Ok(s) => s,
                Err(_) => return,
            };
            let rows = st
                // Keyed in lower case, like the lookups below. A mixed-case key
                // missed every lookup, so each scan re-added every song under a
                // new id and wiped likes, plays and the queue (owner bug, 2026-12-03).
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?.to_lowercase(), (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))
                })
                .map(|it| it.collect::<Vec<_>>()).unwrap_or_default();
            rows.into_iter().filter_map(|r| r.ok()).collect()
        };
        let mut done = 0i64;
        let mut changed = false;
        let mut seen: HashSet<String> = HashSet::new();
        for path in &files {
            let key = path.to_string_lossy().to_string();
            seen.insert(key.to_lowercase());
            let mtime = file_mtime(path);
            match existing.get(&key.to_lowercase()) {
                Some((m, _)) if *m == mtime => {}
                Some((_, id)) => {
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
            .map(|(_, (_, id))| *id)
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
            if !path.is_file() {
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

    /// Read the tags of one file and insert or update its row.
    fn upsert_track(&self, path: &Path, mtime: i64, id: Option<i64>) {
        let meta = read_tags(path);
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
                let mut retry_at = std::time::Instant::now() + Duration::from_secs(60);
                loop {
                    match ev_rx.recv_timeout(Duration::from_millis(500)) {
                        Ok(Ok(events)) => {
                            // Only changes that can touch the library start a
                            // rescan: a song, a playlist, or a folder (a name
                            // with no extension). The scan diffs by path and
                            // mtime, so it only touches what actually moved.
                            let relevant = events.iter().any(|e| {
                                e.paths.iter().any(|p| match p.extension().and_then(|x| x.to_str()) {
                                    None => true,
                                    Some(x) => {
                                        let x = x.to_ascii_lowercase();
                                        AUDIO_EXTS.contains(&x.as_str()) || x == "m3u" || x == "m3u8"
                                    }
                                })
                            });
                            if relevant {
                                let lib2 = Arc::clone(&lib);
                                let ev = Arc::clone(&lib.events);
                                std::thread::Builder::new()
                                    .name("rescan".into())
                                    .spawn(move || lib2.rescan(&ev))
                                    .ok();
                            }
                        }
                        Ok(Err(errs)) => {
                            for e in errs {
                                eprintln!("folder watcher: {e}");
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            WatcherCmd::Add(p) => {
                                if debouncer.watch(Path::new(&p), notify::RecursiveMode::Recursive).is_err() {
                                    unwatched.push(p);
                                }
                            }
                            WatcherCmd::Remove(p) => {
                                unwatched.retain(|u| !u.eq_ignore_ascii_case(&p));
                                let _ = debouncer.unwatch(Path::new(&p));
                            }
                        }
                    }
                    if !unwatched.is_empty() && std::time::Instant::now() >= retry_at {
                        retry_at = std::time::Instant::now() + Duration::from_secs(60);
                        let before = unwatched.len();
                        unwatched.retain(|p| {
                            debouncer.watch(Path::new(p), notify::RecursiveMode::Recursive).is_err()
                        });
                        if unwatched.len() < before {
                            // A folder came back: pick up what changed while away.
                            let lib2 = Arc::clone(&lib);
                            let ev = Arc::clone(&lib.events);
                            std::thread::Builder::new()
                                .name("rescan".into())
                                .spawn(move || lib2.rescan(&ev))
                                .ok();
                        }
                    }
                }
            })
            .ok();
        cmd_tx
    }
}

pub enum WatcherCmd {
    Add(String),
    Remove(String),
}

#[derive(Debug, Clone, PartialEq)]
struct FileMeta {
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

fn sanitize_playlist_name(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect::<String>()
        .trim()
        .trim_matches('.')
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
fn read_playlist_text(file: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(file)?;
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(&bytes);
    Ok(match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| cp1252(b)).collect(),
    })
}

fn cp1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '\u{20AC}', '\u{FFFD}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
        '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{FFFD}', '\u{017D}', '\u{FFFD}',
        '\u{FFFD}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
        '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{FFFD}', '\u{017E}', '\u{0178}',
    ];
    match b {
        0x80..=0x9F => HIGH[(b - 0x80) as usize],
        _ => b as char,
    }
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
mod playlist_edit_tests {
    use super::*;

    /// A scratch folder with its own library and one playlist, all synthetic.
    fn scratch(tag: &str, songs: &[&str]) -> (PathBuf, Library, PathBuf) {
        let dir = std::env::temp_dir().join(format!("smp-pledit-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lib = Library::open(&dir.join("t.db"), crate::Events::new()).unwrap();
        let file = dir.join("Mix.m3u");
        let lines: Vec<String> = songs.iter().map(|s| s.to_string()).collect();
        std::fs::write(&file, logic::write_m3u(&lines)).unwrap();
        (dir, lib, file)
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
            lib.playlist_remove(&path, &[1]).is_err(),
            lib.playlist_move(&path, 0, 2).is_err(),
            lib.playlist_reorder(&path, &[2, 1, 0]).is_err(),
        ];
        drop(hold);
        let after = std::fs::read(&file).unwrap();
        assert!(after == before, "the songs were written over: now {:?}", songs_in(&file));
        assert_eq!(failed, [true; 4], "add, remove, move and reorder must each report the failure");
        drop(lib);
        let _ = std::fs::remove_dir_all(&dir);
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
            let result = lib.playlist_reorder(&path, order);
            assert!(std::fs::read(&file).unwrap() == before, "order {order:?} changed the playlist to {:?}", songs_in(&file));
            assert!(result.is_err(), "order {order:?} was accepted");
        }
        lib.playlist_reorder(&path, &[2, 3, 1, 0]).unwrap();
        assert_eq!(songs_in(&file), ["A.mp3", "C.mp3", "B.mp3", "A.mp3"]);
        lib.playlist_move(&path, 3, 0).unwrap();
        assert_eq!(songs_in(&file), ["A.mp3", "A.mp3", "C.mp3", "B.mp3"]);
        lib.playlist_remove(&path, &[1]).unwrap();
        assert_eq!(songs_in(&file), ["A.mp3", "C.mp3", "B.mp3"]);
        drop(lib);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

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
