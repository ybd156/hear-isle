//! 状态容器与持久化。
//!
//! 设计对齐 Go 版 `store.go`：
//! - 全部状态在一个 `Persisted` 里，整体序列化成 `library.json`；
//! - 落盘顺序是「写 .tmp → 主文件挪成 .bak → .tmp 换上去」，
//!   任何一步被杀都不会留下半截主文件；
//! - 派生索引（by_id / by_album / by_artist / albums / artists）每次增删改后整体重建，
//!   用 O(n) 换「索引永不与曲目漂移」。

use crate::model::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

pub const DB_FILE: &str = "library.json";

/// `library.json` 的完整形状。字段名与 Go 版逐字一致，两边可以交替启动。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Persisted {
    #[serde(default)]
    pub version: i32,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub users: HashMap<String, User>,
    #[serde(default)]
    pub tokens: HashMap<String, Token>,
    #[serde(default)]
    pub playlists: Vec<Playlist>,
    #[serde(default)]
    pub favorites: HashMap<String, i64>,
    #[serde(
        rename = "favoritesByUser",
        default,
        skip_serializing_if = "HashMap::is_empty"
    )]
    pub favorites_by_user: HashMap<String, HashMap<String, i64>>,
    #[serde(default)]
    pub history: Vec<HistoryEntry>,
    #[serde(default)]
    pub downloads: Vec<Download>,
    #[serde(default)]
    pub pending: Vec<Pending>,
    #[serde(default)]
    pub settings: Settings,
    /// 用户手动移除过的 `root\0rel`，重扫不再收录。
    #[serde(default)]
    pub ignored: Vec<String>,
    #[serde(rename = "lastScan", default)]
    pub last_scan: ScanState,
    /// 在线曲目 → 本地文件：key 是 `source\0id`。
    #[serde(
        rename = "onlineRefs",
        default,
        skip_serializing_if = "HashMap::is_empty"
    )]
    pub online_refs: HashMap<String, String>,
}

/// 派生索引。所有下标指向 `data.tracks`，增删后必须 reindex。
#[derive(Debug, Default)]
pub struct Inner {
    pub data: Persisted,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    by_id: HashMap<String, usize>,
    by_album: HashMap<String, Vec<usize>>,
    by_artist: HashMap<String, Vec<usize>>,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
}

pub struct Db {
    path: PathBuf,
    inner: RwLock<Inner>,
}

impl Db {
    /// 打开数据目录。文件不存在按空库启动；解析失败先把原文另存，再尝试 `.bak`。
    pub fn open(dir: impl AsRef<Path>) -> io::Result<Self> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir)?;
        let path = dir.join(DB_FILE);

        let mut data = Persisted::default();
        match fs::read(&path) {
            Ok(bytes) if !bytes.is_empty() => match serde_json::from_slice::<Persisted>(&bytes) {
                Ok(d) => data = d,
                Err(err) => {
                    let stamp = chrono_like_stamp();
                    let broken = dir.join(format!("{DB_FILE}.broken-{stamp}"));
                    let _ = fs::write(&broken, &bytes);
                    tracing::error!(
                        "[db] library.json 解析失败（原文已另存 {}）：{err}",
                        broken.display()
                    );
                    // 上一版快照能读就用它，比空库少丢一次全量索引。
                    if let Ok(rb) = fs::read(dir.join(format!("{DB_FILE}.bak"))) {
                        if let Ok(prev) = serde_json::from_slice::<Persisted>(&rb) {
                            tracing::warn!("[db] 已从 library.json.bak 恢复上一版（{} 首）", prev.tracks.len());
                            data = prev;
                        }
                    }
                }
            },
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }

        // 老库补默认值：Dedupe 默认 true，但 bool 零值是 false，只能靠「这是老库」还原。
        if data.settings.transcode_bitrate.is_empty() {
            data.settings.dedupe = true;
        }

        let db = Self {
            path,
            inner: RwLock::new(Inner {
                data,
                ..Default::default()
            }),
        };
        db.reindex();
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn data_dir(&self) -> PathBuf {
        self.path.parent().unwrap_or(Path::new(".")).to_path_buf()
    }

    pub fn read(&self) -> RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn write(&self) -> RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(|e| e.into_inner())
    }

    /// 序列化 + 原子替换。失败只记日志，不把进程带走（与 Go 版一致）。
    pub fn save(&self) {
        let inner = self.write();
        Self::save_locked(&self.path, &inner.data);
    }

    fn save_locked(path: &Path, data: &Persisted) {
        let bytes = match serde_json::to_vec(data) {
            Ok(b) => b,
            Err(e) => {
                tracing::error!("[db] 序列化失败: {e}");
                return;
            }
        };
        let tmp = path.with_extension("json.tmp");
        if let Err(e) = write_synced(&tmp, &bytes) {
            tracing::error!("[db] 写临时文件失败: {e}");
            return;
        }
        let bak = path.with_extension("json.bak");
        if path.exists() {
            // Windows 不能直接覆盖已存在的主文件；先挪成 .bak 顺带留一份可回退快照。
            if let Err(e) = fs::rename(path, &bak) {
                tracing::warn!("[db] 旧库另存 .bak 失败（继续替换）: {e}");
            }
        }
        if let Err(e) = fs::rename(&tmp, path) {
            tracing::error!("[db] 替换库文件失败: {e}");
            if !path.exists() {
                let _ = fs::rename(&bak, path);
            }
        }
    }

    /// 重建专辑 / 艺术家索引与去重标记。
    pub fn reindex(&self) {
        let mut inner = self.write();
        reindex_locked(&mut inner);
    }

    pub fn reindex_and_save(&self) {
        let mut inner = self.write();
        reindex_locked(&mut inner);
        Self::save_locked(&self.path, &inner.data);
    }

    pub fn snapshot(&self) -> Snapshot {
        let inner = self.read();
        Snapshot {
            tracks: inner.data.tracks.clone(),
            albums: inner.albums.clone(),
            artists: inner.artists.clone(),
        }
    }

    pub fn track(&self, id: &str) -> Option<Track> {
        let inner = self.read();
        inner.by_id.get(id).map(|&i| inner.data.tracks[i].clone())
    }

    pub fn tracks(&self) -> Vec<Track> {
        self.read().data.tracks.clone()
    }

    /// 可见曲目（去重后的副本被 hidden 掉，默认不返回）。
    pub fn visible_tracks(&self) -> Vec<Track> {
        let inner = self.read();
        inner
            .data
            .tracks
            .iter()
            .filter(|t| !t.hidden)
            .cloned()
            .collect()
    }

    pub fn albums(&self) -> Vec<Album> {
        self.read().albums.clone()
    }

    pub fn artists(&self) -> Vec<Artist> {
        self.read().artists.clone()
    }

    pub fn tracks_of_album(&self, album_id: &str) -> Vec<Track> {
        let inner = self.read();
        inner
            .by_album
            .get(album_id)
            .map(|ix| ix.iter().map(|&i| inner.data.tracks[i].clone()).collect())
            .unwrap_or_default()
    }

    pub fn tracks_of_artist(&self, artist_id: &str) -> Vec<Track> {
        let inner = self.read();
        inner
            .by_artist
            .get(artist_id)
            .map(|ix| ix.iter().map(|&i| inner.data.tracks[i].clone()).collect())
            .unwrap_or_default()
    }

    /// 扫描批量写入入口：只动曲目表与 by_id，不重建索引（否则 O(n²)）。
    /// 返回 true 表示是新插入。
    pub fn upsert_track(&self, t: Track) -> bool {
        let mut inner = self.write();
        let idx = inner.by_id.get(&t.id).copied();
        match idx {
            Some(i) => {
                // 保留原 added_at：重扫不应把「加入时间」刷新成现在。
                let added = inner.data.tracks[i].added_at;
                let mut t = t;
                if t.added_at == 0 {
                    t.added_at = added;
                }
                inner.data.tracks[i] = t;
                false
            }
            None => {
                let i = inner.data.tracks.len();
                inner.by_id.insert(t.id.clone(), i);
                inner.data.tracks.push(t);
                true
            }
        }
    }

    pub fn remove_track(&self, id: &str) -> bool {
        let mut inner = self.write();
        let Some(i) = inner.by_id.get(id).copied() else {
            return false;
        };
        inner.data.tracks.remove(i);
        // 下标全部后移，必须重建
        reindex_locked(&mut inner);
        true
    }

    /// 扫描收尾：删掉本轮没见到的曲目（不碰 Ignored 名单）。
    pub fn prune(&self, seen: &HashSet<String>) -> usize {
        let mut inner = self.write();
        let before = inner.data.tracks.len();
        inner
            .data
            .tracks
            .retain(|t| seen.contains(&track_key(&t.root, &t.rel_path)));
        let removed = before - inner.data.tracks.len();
        if removed > 0 {
            reindex_locked(&mut inner);
        }
        removed
    }

    pub fn is_ignored(&self, root: &str, rel: &str) -> bool {
        let k = track_key(root, rel);
        self.read().data.ignored.iter().any(|x| x == &k)
    }

    pub fn add_ignored(&self, root: &str, rel: &str) {
        let k = track_key(root, rel);
        let mut inner = self.write();
        if !inner.data.ignored.iter().any(|x| x == &k) {
            inner.data.ignored.push(k);
        }
    }

    // ---- 根目录 ----

    pub fn roots(&self) -> Vec<String> {
        self.read().data.roots.clone()
    }

    pub fn ensure_roots(&self, defaults: &[String]) {
        let mut inner = self.write();
        if inner.data.roots.is_empty() {
            inner.data.roots = defaults.to_vec();
        }
    }

    pub fn add_root(&self, root: &str) {
        let mut inner = self.write();
        if !inner.data.roots.iter().any(|r| r == root) {
            inner.data.roots.push(root.to_string());
        }
    }

    pub fn remove_root(&self, root: &str) {
        let mut inner = self.write();
        inner.data.roots.retain(|r| r != root);
    }

    // ---- 设置 ----

    /// Go 的 `DB.Settings()` 在出口无条件补默认值（store.go:701-708），
    /// 保证运行期永远拿到可用配置。老库缺字段、或字段存在但为零值时，
    /// serde 的 `#[serde(default)]` 都管不到（它只在键缺失时生效），
    /// 必须在这里补，否则 source_timeout=0 / filename_rule="" 会漏给运行期。
    pub fn settings(&self) -> Settings {
        let mut st = self.read().data.settings.clone();
        crate::infra::settings_defaults::apply_defaults(&mut st);
        st
    }

    /// Go 在保存前洗一遍跨源顺序（api.go:883 `sanitizeCrossOrder`），
    /// 丢掉未知音源与重复项，避免脏值落库。
    pub fn set_settings(&self, s: Settings) {
        let mut inner = self.write();
        let mut s = s;
        s.cross_order = crate::infra::settings_defaults::sanitize_cross_order(&s.cross_order);
        inner.data.settings = s;
        reindex_locked(&mut inner);
        Self::save_locked(&self.path, &inner.data);
    }

    // ---- 用户 ----

    pub fn user(&self, name: &str) -> Option<User> {
        self.read().data.users.get(name).cloned()
    }

    pub fn users(&self) -> Vec<User> {
        let inner = self.read();
        let mut out: Vec<User> = inner.data.users.values().cloned().collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn put_user(&self, u: User) {
        let mut inner = self.write();
        inner.data.users.insert(u.name.clone(), u);
        Self::save_locked(&self.path, &inner.data);
    }

    pub fn remove_user(&self, name: &str) -> bool {
        let mut inner = self.write();
        let ok = inner.data.users.remove(name).is_some();
        if ok {
            Self::save_locked(&self.path, &inner.data);
        }
        ok
    }

    // ---- 收藏 / 歌单 / 历史 ----

    pub fn favorites(&self, user: &str) -> HashMap<String, i64> {
        self.read()
            .data
            .favorites_by_user
            .get(user)
            .cloned()
            .unwrap_or_default()
    }

    pub fn toggle_favorite(&self, user: &str, track_id: &str) -> bool {
        let mut inner = self.write();
        let map = inner
            .data
            .favorites_by_user
            .entry(user.to_string())
            .or_default();
        let now = now_unix();
        let added = if map.remove(track_id).is_some() {
            false
        } else {
            map.insert(track_id.to_string(), now);
            true
        };
        Self::save_locked(&self.path, &inner.data);
        added
    }

    pub fn playlists(&self) -> Vec<Playlist> {
        self.read().data.playlists.clone()
    }

    pub fn playlist(&self, id: &str) -> Option<Playlist> {
        self.read().data.playlists.iter().find(|p| p.id == id).cloned()
    }

    pub fn add_history(&self, entry: HistoryEntry) {
        let mut inner = self.write();
        inner.data.history.push(entry);
        // 只留最近 500 条，与 Go 版一致（更早的没有展示入口）。
        let len = inner.data.history.len();
        if len > 500 {
            inner.data.history.drain(0..len - 500);
        }
        Self::save_locked(&self.path, &inner.data);
    }

    pub fn history(&self, user: &str, limit: usize) -> Vec<HistoryEntry> {
        let inner = self.read();
        let mut out: Vec<HistoryEntry> = inner
            .data
            .history
            .iter()
            .filter(|h| user.is_empty() || h.user == user)
            .cloned()
            .collect();
        out.reverse();
        out.truncate(limit);
        out
    }

    // ---- 统计 ----

    pub fn stats(&self) -> Stats {
        let inner = self.read();
        let mut duration = 0i64;
        let mut formats: HashMap<String, i32> = HashMap::new();
        let mut visible = 0;
        for t in &inner.data.tracks {
            if t.hidden {
                continue;
            }
            visible += 1;
            duration += t.duration as i64;
            *formats.entry(t.format.clone()).or_default() += 1;
        }
        Stats {
            tracks: visible,
            albums: inner.albums.len() as i32,
            artists: inner.artists.len() as i32,
            duration,
            formats,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub tracks: i32,
    pub albums: i32,
    pub artists: i32,
    pub duration: i64,
    pub formats: HashMap<String, i32>,
}

/// 曲目身份键：根目录 + 相对路径。
pub fn track_key(root: &str, rel: &str) -> String {
    format!("{root}\0{rel}")
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = fs::File::create(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

fn chrono_like_stamp() -> String {
    // 不引 chrono：这里只要一个不会撞名的后缀。
    let secs = now_unix();
    format!("{secs}")
}

// ---- 归一化（与 Go 版 albumnorm.go / dedupe.go 对齐）----

pub fn album_unknown(album: &str) -> bool {
    matches!(
        album.trim(),
        "" | "未知专辑" | "Unknown" | "unknown" | "未知"
    )
}

/// 折叠空白差异，把空/未知统一成「未知专辑」。
pub fn canonical_album_name(album: &str) -> String {
    let name = album.split_whitespace().collect::<Vec<_>>().join(" ");
    if album_unknown(&name) {
        "未知专辑".to_string()
    } else {
        name
    }
}

/// 比较键：全角括号转半角，只留字母数字汉字。用于判断「这个专辑名是不是等于空」。
pub fn album_compare_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.trim().to_lowercase().chars() {
        let ch = match ch {
            '（' => '(',
            '）' => ')',
            '【' => '[',
            '】' => ']',
            '「' => '[',
            '」' => ']',
            other => other,
        };
        if ch.is_alphanumeric() {
            out.push(ch);
        }
    }
    out
}

/// 专辑页上显示的名字：源站给什么就是什么，空值才兜底。
pub fn display_album_name(album: &str, _title: &str) -> String {
    if album_unknown(album) {
        return "未知专辑".to_string();
    }
    let name = canonical_album_name(album);
    if album_compare_key(&name).is_empty() {
        return "未知专辑".to_string();
    }
    name
}

pub fn album_group_id(album_artist: &str, album: &str) -> String {
    short_id(&norm_key(album_artist.trim(), &canonical_album_name(album)))
}

/// 「同一首歌」判定键：艺人 + 标题（小写去空白）+ 时长按 5 秒一档。
pub fn dedupe_key(t: &Track) -> String {
    format!(
        "{}\0{}\0{}",
        t.artist.trim().to_lowercase(),
        t.title.trim().to_lowercase(),
        t.duration / 5
    )
}

pub fn fallback(s: &str, def: &str) -> String {
    if s.is_empty() {
        def.to_string()
    } else {
        s.to_string()
    }
}

fn reindex_locked(inner: &mut Inner) {
    let Inner {
        data,
        albums,
        artists,
        by_id,
        by_album,
        by_artist,
    } = inner;

    by_id.clear();
    by_album.clear();
    by_artist.clear();

    let dedupe = data.settings.dedupe;
    for t in &mut data.tracks {
        t.hidden = false;
    }

    if dedupe {
        let mut best: HashMap<String, usize> = HashMap::with_capacity(data.tracks.len());
        for (i, t) in data.tracks.iter().enumerate() {
            let k = dedupe_key(t);
            match best.get(&k).copied() {
                Some(j) if !better_quality(t, &data.tracks[j]) => {}
                _ => {
                    best.insert(k, i);
                }
            }
        }
        for i in 0..data.tracks.len() {
            let k = dedupe_key(&data.tracks[i]);
            if let Some(&j) = best.get(&k) {
                if j != i {
                    data.tracks[i].hidden = true;
                }
            }
        }
    }

    let mut album_map: HashMap<String, Album> = HashMap::new();
    let mut artist_map: HashMap<String, Artist> = HashMap::new();

    for i in 0..data.tracks.len() {
        let (id, hidden, album_artist, artist, album, title, year, genre, cover, added, dur) = {
            let t = &data.tracks[i];
            (
                t.id.clone(),
                t.hidden,
                t.album_artist.clone(),
                t.artist.clone(),
                t.album.clone(),
                t.title.clone(),
                t.year,
                t.genre.clone(),
                t.cover_key.clone(),
                t.added_at,
                t.duration,
            )
        };

        by_id.insert(id.clone(), i);
        if hidden {
            continue; // 重复副本不进专辑/艺术家统计
        }

        let aa = if album_artist.is_empty() { artist } else { album_artist };
        let album_name = display_album_name(&album, &title);
        let album_id = album_group_id(&aa, &album_name);
        let artist_id = short_id(&norm_key(&aa, ""));

        data.tracks[i].album_id = album_id.clone();
        data.tracks[i].artist_id = artist_id.clone();

        by_album.entry(album_id.clone()).or_default().push(i);
        by_artist.entry(artist_id.clone()).or_default().push(i);

        let al = album_map.entry(album_id.clone()).or_insert_with(|| Album {
            id: album_id.clone(),
            name: album_name,
            artist: fallback(&aa, "未知艺术家"),
            year,
            genre: genre.clone(),
            added_at: added,
            ..Default::default()
        });
        al.track_count += 1;
        al.duration += dur;
        if al.cover_key.is_empty() && !cover.is_empty() {
            al.cover_key = cover.clone();
        }
        if al.year == 0 {
            al.year = year;
        }
        if al.genre.is_empty() {
            al.genre = genre;
        }
        if added > al.added_at {
            al.added_at = added;
        }

        let ar = artist_map.entry(artist_id.clone()).or_insert_with(|| Artist {
            id: artist_id.clone(),
            name: fallback(&aa, "未知艺术家"),
            ..Default::default()
        });
        ar.track_count += 1;
        if ar.cover_key.is_empty() && !cover.is_empty() {
            ar.cover_key = cover;
        }
    }

    // 专辑内排序：碟号 → 轨号 → 标题
    for ix in by_album.values_mut() {
        ix.sort_by(|&a, &b| Track::order(&data.tracks[a], &data.tracks[b]));
    }

    // 艺术家专辑数
    let mut album_sets: HashMap<String, HashSet<String>> = HashMap::new();
    for al in album_map.values() {
        let aid = short_id(&norm_key(&al.artist, ""));
        album_sets.entry(aid).or_default().insert(al.id.clone());
    }
    for (id, ar) in artist_map.iter_mut() {
        ar.album_count = album_sets.get(id).map(|s| s.len() as i32).unwrap_or(0);
    }

    *albums = album_map.into_values().collect();
    albums.sort_by(|a, b| {
        b.added_at
            .cmp(&a.added_at)
            .then_with(|| a.name.cmp(&b.name))
    });

    *artists = artist_map.into_values().collect();
    artists.sort_by(|a, b| a.name.cmp(&b.name));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("tingyu-rs-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn track(id: &str, artist: &str, album: &str, title: &str, dur: i32) -> Track {
        Track {
            id: id.into(),
            root: "D:/Music".into(),
            rel_path: format!("{album}/{title}.flac"),
            path: format!("D:/Music/{album}/{title}.flac"),
            artist: artist.into(),
            album: album.into(),
            title: title.into(),
            duration: dur,
            format: "flac".into(),
            added_at: 100,
            ..Default::default()
        }
    }

    #[test]
    fn open_empty_then_persist_and_reload() {
        let dir = tmpdir("persist");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(track("a", "艺人", "专辑", "歌", 200));
        db.reindex_and_save();
        assert!(dir.join(DB_FILE).exists());

        let db2 = Db::open(&dir).unwrap();
        let s = db2.snapshot();
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(s.albums.len(), 1);
        assert_eq!(s.artists.len(), 1);
        assert_eq!(s.albums[0].track_count, 1);
        assert_eq!(s.tracks[0].album_id, s.albums[0].id);
    }

    #[test]
    fn dedupe_hides_lower_quality_copy() {
        let dir = tmpdir("dedupe");
        let db = Db::open(&dir).unwrap();
        let mut a = track("a", "X", "A", "Same", 200);
        a.bitrate = 320;
        let mut b = track("b", "X", "A", "Same", 201);
        b.bitrate = 128;
        db.upsert_track(a);
        db.upsert_track(b);
        db.reindex();
        let all = db.tracks();
        assert_eq!(all.iter().filter(|t| t.hidden).count(), 1);
        assert_eq!(db.visible_tracks().len(), 1);
    }

    #[test]
    fn prune_drops_unseen() {
        let dir = tmpdir("prune");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(track("a", "X", "A", "One", 100));
        db.upsert_track(track("b", "X", "A", "Two", 100));
        db.reindex();
        let mut seen = HashSet::new();
        seen.insert(track_key("D:/Music", "A/One.flac"));
        assert_eq!(db.prune(&seen), 1);
        assert_eq!(db.tracks().len(), 1);
    }

    #[test]
    fn broken_json_falls_back_to_bak() {
        let dir = tmpdir("broken");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(track("a", "X", "A", "One", 100));
        db.reindex_and_save();
        db.upsert_track(track("b", "X", "A", "Two", 100));
        db.reindex_and_save(); // 这次把上一版留成 .bak
        fs::write(dir.join(DB_FILE), b"{ not json").unwrap();
        let db2 = Db::open(&dir).unwrap();
        assert!(db2.tracks().len() >= 1, "应从 .bak 恢复");
    }
}
