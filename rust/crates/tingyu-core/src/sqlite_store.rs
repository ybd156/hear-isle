//! SQLite 主存储。
//!
//! 曲库/账号/歌单等按行存放；每次保存与内存里的上一版做 diff，只写变化的行。
//! 旧 `library.json` / `activity.json` 只在首次迁移或导出备份时使用，不再作为
//! 热路径的落盘格式。

use crate::store::Persisted;
use crate::model::*;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const SQLITE_FILE: &str = "tingyu.db";

#[derive(Default)]
struct LastRows {
    meta: HashMap<String, String>,
    tracks: Vec<(String, String)>,
    users: HashMap<String, String>,
    tokens: HashMap<String, String>,
    playlists: Vec<(String, String)>,
    favorites: HashMap<(String, String), i64>,
    history: Vec<String>,
    play_stats: HashMap<String, String>,
    play_hours: Vec<(i64, i64)>,
}

pub struct SqliteStore {
    path: PathBuf,
    conn: Mutex<Connection>,
    last: Mutex<LastRows>,
}

fn db_err(e: rusqlite::Error) -> io::Error {
    io::Error::new(io::ErrorKind::Other, e.to_string())
}

fn json_err(e: serde_json::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

fn to_json<T: Serialize + ?Sized>(v: &T) -> io::Result<String> {
    serde_json::to_string(v).map_err(json_err)
}

fn rows_from_persisted(data: &Persisted) -> io::Result<LastRows> {
    let mut meta = HashMap::new();
    meta.insert("initialized".to_string(), "1".to_string());
    meta.insert("version".to_string(), to_json(&data.version)?);
    meta.insert("roots".to_string(), to_json(&data.roots)?);
    meta.insert("favorites".to_string(), to_json(&data.favorites)?);
    meta.insert("downloads".to_string(), to_json(&data.downloads)?);
    meta.insert("pending".to_string(), to_json(&data.pending)?);
    meta.insert("settings".to_string(), to_json(&data.settings)?);
    meta.insert("ignored".to_string(), to_json(&data.ignored)?);
    meta.insert("last_scan".to_string(), to_json(&data.last_scan)?);
    meta.insert("online_refs".to_string(), to_json(&data.online_refs)?);

    let tracks = data
        .tracks
        .iter()
        .map(|t| Ok((t.id.clone(), to_json(t)?)))
        .collect::<io::Result<Vec<_>>>()?;
    let users = data
        .users
        .iter()
        .map(|(k, v)| Ok((k.clone(), to_json(v)?)))
        .collect::<io::Result<HashMap<_, _>>>()?;
    let tokens = data
        .tokens
        .iter()
        .map(|(k, v)| Ok((k.clone(), to_json(v)?)))
        .collect::<io::Result<HashMap<_, _>>>()?;
    let playlists = data
        .playlists
        .iter()
        .map(|p| Ok((p.id.clone(), to_json(p)?)))
        .collect::<io::Result<Vec<_>>>()?;
    let mut favorites = HashMap::new();
    for (user, map) in &data.favorites_by_user {
        for (track, at) in map {
            favorites.insert((user.clone(), track.clone()), *at);
        }
    }
    let history = data
        .history
        .iter()
        .map(to_json)
        .collect::<io::Result<Vec<_>>>()?;
    let play_stats = data
        .play_stats
        .iter()
        .map(|(k, v)| Ok((k.clone(), to_json(v)?)))
        .collect::<io::Result<HashMap<_, _>>>()?;
    Ok(LastRows {
        meta,
        tracks,
        users,
        tokens,
        playlists,
        favorites,
        history,
        play_stats,
        play_hours: data.play_hours.clone(),
    })
}

fn meta_get<T: DeserializeOwned + Default>(conn: &Connection, key: &str) -> io::Result<T> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key=?1", params![key], |r| r.get(0))
        .optional()
        .map_err(db_err)?;
    match raw {
        Some(s) => serde_json::from_str(&s).map_err(json_err),
        None => Ok(T::default()),
    }
}

fn read_rows(conn: &Connection, table: &str) -> io::Result<Vec<(String, String)>> {
    let mut stmt = conn
        .prepare(&format!("SELECT id,data FROM {table} ORDER BY ord"))
        .map_err(db_err)?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
}

fn read_map(conn: &Connection, table: &str) -> io::Result<HashMap<String, String>> {
    let mut stmt = conn
        .prepare(&format!("SELECT id,data FROM {table}"))
        .map_err(db_err)?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(db_err)?;
    rows.collect::<Result<HashMap<_, _>, _>>().map_err(db_err)
}

fn read_json_rows<T: DeserializeOwned>(rows: Vec<(String, String)>) -> io::Result<Vec<T>> {
    rows.into_iter()
        .map(|(_, s)| serde_json::from_str(&s).map_err(json_err))
        .collect()
}

fn read_json_map<T: DeserializeOwned>(rows: HashMap<String, String>) -> io::Result<HashMap<String, T>> {
    rows.into_iter()
        .map(|(k, s)| Ok((k, serde_json::from_str(&s).map_err(json_err)?)))
        .collect()
}

fn sync_ordered(tx: &Transaction<'_>, table: &str, old: &[(String, String)], new: &[(String, String)]) -> io::Result<()> {
    let old_index: HashMap<&str, usize> = old.iter().enumerate().map(|(i, (k, _))| (k.as_str(), i)).collect();
    let old_data: HashMap<&str, &str> = old.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let new_keys: std::collections::HashSet<&str> = new.iter().map(|(k, _)| k.as_str()).collect();
    let upsert = format!(
        "INSERT INTO {table}(id, ord, data) VALUES(?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET ord=excluded.ord, data=excluded.data"
    );
    for (i, (k, v)) in new.iter().enumerate() {
        let same = old_data.get(k.as_str()).copied() == Some(v.as_str()) && old_index.get(k.as_str()) == Some(&i);
        if !same {
            tx.execute(&upsert, params![k, i as i64, v]).map_err(db_err)?;
        }
    }
    for (k, _) in old {
        if !new_keys.contains(k.as_str()) {
            tx.execute(&format!("DELETE FROM {table} WHERE id=?1"), params![k]).map_err(db_err)?;
        }
    }
    Ok(())
}

fn sync_map(tx: &Transaction<'_>, table: &str, old: &HashMap<String, String>, new: &HashMap<String, String>) -> io::Result<()> {
    let upsert = format!("INSERT INTO {table}(id, data) VALUES(?1, ?2) ON CONFLICT(id) DO UPDATE SET data=excluded.data");
    for (k, v) in new {
        if old.get(k) != Some(v) {
            tx.execute(&upsert, params![k, v]).map_err(db_err)?;
        }
    }
    for k in old.keys() {
        if !new.contains_key(k) {
            tx.execute(&format!("DELETE FROM {table} WHERE id=?1"), params![k]).map_err(db_err)?;
        }
    }
    Ok(())
}

fn apply(tx: &Transaction<'_>, old: &LastRows, new: &LastRows) -> io::Result<()> {
    let upsert_meta = "INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value";
    for (k, v) in &new.meta {
        if old.meta.get(k) != Some(v) {
            tx.execute(upsert_meta, params![k, v]).map_err(db_err)?;
        }
    }
    for k in old.meta.keys() {
        if !new.meta.contains_key(k) {
            tx.execute("DELETE FROM meta WHERE key=?1", params![k]).map_err(db_err)?;
        }
    }
    sync_ordered(tx, "tracks", &old.tracks, &new.tracks)?;
    sync_ordered(tx, "playlists", &old.playlists, &new.playlists)?;
    sync_map(tx, "users", &old.users, &new.users)?;
    sync_map(tx, "tokens", &old.tokens, &new.tokens)?;
    sync_map(tx, "play_stats", &old.play_stats, &new.play_stats)?;

    for ((user, track), at) in &new.favorites {
        if old.favorites.get(&(user.clone(), track.clone())) != Some(at) {
            tx.execute(
                "INSERT INTO favorites(user, track_id, at) VALUES(?1, ?2, ?3) ON CONFLICT(user, track_id) DO UPDATE SET at=excluded.at",
                params![user, track, at],
            )
            .map_err(db_err)?;
        }
    }
    for (user, track) in old.favorites.keys() {
        if !new.favorites.contains_key(&(user.clone(), track.clone())) {
            tx.execute(
                "DELETE FROM favorites WHERE user=?1 AND track_id=?2",
                params![user, track],
            )
            .map_err(db_err)?;
        }
    }
    if old.history != new.history {
        tx.execute("DELETE FROM history", []).map_err(db_err)?;
        for (i, s) in new.history.iter().enumerate() {
            tx.execute("INSERT INTO history(seq, data) VALUES(?1, ?2)", params![i as i64, s])
                .map_err(db_err)?;
        }
    }
    if old.play_hours != new.play_hours {
        tx.execute("DELETE FROM play_hours", []).map_err(db_err)?;
        for (hour, count) in &new.play_hours {
            tx.execute(
                "INSERT OR REPLACE INTO play_hours(hour, count) VALUES(?1, ?2)",
                params![hour, count],
            )
            .map_err(db_err)?;
        }
    }
    Ok(())
}

impl SqliteStore {
    /// 打开数据库。返回值第二项 `None` 表示这是新建的库，调用方应从旧 JSON 迁移或写入空库。
    pub fn open(path: &Path) -> io::Result<(Self, Option<Persisted>)> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).map_err(db_err)?;
        conn.pragma_update(None, "journal_mode", "WAL").map_err(db_err)?;
        conn.pragma_update(None, "synchronous", "NORMAL").map_err(db_err)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS tracks(id TEXT PRIMARY KEY, ord INTEGER NOT NULL, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS users(id TEXT PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS tokens(id TEXT PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS playlists(id TEXT PRIMARY KEY, ord INTEGER NOT NULL, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS favorites(user TEXT NOT NULL, track_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY(user, track_id));
             CREATE TABLE IF NOT EXISTS history(seq INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS play_stats(id TEXT PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS play_hours(hour INTEGER PRIMARY KEY, count INTEGER NOT NULL);",
        )
        .map_err(db_err)?;
        let initialized: Option<String> = conn
            .query_row("SELECT value FROM meta WHERE key='initialized'", [], |r| r.get(0))
            .optional()
            .map_err(db_err)?;
        let store = Self {
            path: path.to_path_buf(),
            conn: Mutex::new(conn),
            last: Mutex::new(LastRows::default()),
        };
        if initialized.is_none() {
            return Ok((store, None));
        }
        let data = store.load()?;
        let rows = rows_from_persisted(&data)?;
        *store.last.lock().unwrap_or_else(|e| e.into_inner()) = rows;
        Ok((store, Some(data)))
    }

    fn load(&self) -> io::Result<Persisted> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = Persisted::default();
        data.version = meta_get(&conn, "version")?;
        data.roots = meta_get(&conn, "roots")?;
        data.favorites = meta_get(&conn, "favorites")?;
        data.downloads = meta_get(&conn, "downloads")?;
        data.pending = meta_get(&conn, "pending")?;
        data.settings = meta_get(&conn, "settings")?;
        data.ignored = meta_get(&conn, "ignored")?;
        data.last_scan = meta_get(&conn, "last_scan")?;
        data.online_refs = meta_get(&conn, "online_refs")?;

        data.tracks = read_json_rows(read_rows(&conn, "tracks")?)?;
        data.users = read_json_map(read_map(&conn, "users")?)?;
        data.tokens = read_json_map(read_map(&conn, "tokens")?)?;
        data.playlists = read_json_rows(read_rows(&conn, "playlists")?)?;
        data.play_stats = read_json_map(read_map(&conn, "play_stats")?)?;
        data.history = {
            let mut stmt = conn.prepare("SELECT data FROM history ORDER BY seq").map_err(db_err)?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(db_err)?;
            rows.map(|r| serde_json::from_str::<HistoryEntry>(&r.map_err(db_err)?).map_err(json_err))
                .collect::<io::Result<Vec<_>>>()?
        };
        data.play_hours = {
            let mut stmt = conn.prepare("SELECT hour, count FROM play_hours ORDER BY hour").map_err(db_err)?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).map_err(db_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
        };
        data.favorites_by_user = {
            let mut stmt = conn.prepare("SELECT user, track_id, at FROM favorites").map_err(db_err)?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))).map_err(db_err)?;
            let mut out: HashMap<String, HashMap<String, i64>> = HashMap::new();
            for row in rows {
                let (user, track, at) = row.map_err(db_err)?;
                out.entry(user).or_default().insert(track, at);
            }
            out
        };
        Ok(data)
    }

    /// 单事务写入。失败会回滚且不推进内存影子，调用方决定是否记录日志或向上返回。
    pub fn save(&self, data: &Persisted) -> io::Result<()> {
        let new_rows = rows_from_persisted(data)?;
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction().map_err(db_err)?;
        apply(&tx, &last, &new_rows)?;
        tx.commit().map_err(db_err)?;
        *last = new_rows;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}
