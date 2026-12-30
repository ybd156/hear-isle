//! 状态容器与持久化。
//!
//! - 热路径主存储是 SQLite（`tingyu.db`，见 `sqlite_store.rs`）：曲目/用户/令牌/歌单按行存放，
//!   每次保存与上一版做 diff，只写变化的行；WAL 模式保证写入原子性；
//! - `Persisted` 仍是内存与接口使用的完整形状；旧版 `library.json` / `activity.json`
//!   只在首次打开（迁移）或导出备份时读写，迁移后原文件保留便于回滚；
//! - 派生索引（by_id / by_album / by_artist / albums / artists）每次增删改后整体重建，
//!   用 O(n) 换「索引永不与曲目漂移」。

use crate::model::*;
use crate::sqlite_store::{SqliteStore, SQLITE_FILE};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// 旧版 JSON 曲库文件名：只在首次迁移和导出备份时读取/写入。
pub const DB_FILE: &str = "library.json";
/// 旧版独立活动文件名：只在首次迁移时读取。
pub const ACTIVITY_FILE: &str = "activity.json";

/// 高频写入合并窗口：`record_play` / `add_history` 在一秒内的多次修改只落盘一次。
const DEFERRED_FLUSH_DELAY: Duration = Duration::from_secs(1);

/// 播放统计的一行（t127）。
///
/// 形状对齐任务书的 `play_stats(track_id TEXT PRIMARY KEY, plays INTEGER,
/// last_played_at INTEGER)`：`track_id` 是 `play_stats` 这个 map 的键，
/// 这里只存 `plays` 与 `last_played_at`。**「最近播放」不另建表**——按
/// `last_played_at` 倒序就是它，多存一份列表只会多一处要同步的地方。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayStat {
    #[serde(default, deserialize_with = "de_default")]
    pub plays: i64,
    /// 最近一次「真正开始播放」的秒级时间戳（0 = 还没播过）。
    #[serde(default, deserialize_with = "de_default")]
    pub last_played_at: i64,
}

/// `library.json` 的完整形状。字段名与 Go 版逐字一致，两边可以交替启动。
///
/// 每个字段都走 `de_default`：**键缺失**与**显式 `null`** 都归一到默认值。
/// 只写 `#[serde(default)]` 时 `null` 仍会让整个文件解析失败，一个 `"tracks": null`
/// 就足以把整库判成不可读（原文另存 `.broken-*`，再退回 `.bak` 或空库）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Persisted {
    #[serde(default, deserialize_with = "de_default")]
    pub version: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub roots: Vec<String>,
    #[serde(default, deserialize_with = "de_default")]
    pub tracks: Vec<Track>,
    #[serde(default, deserialize_with = "de_default")]
    pub users: HashMap<String, User>,
    #[serde(default, deserialize_with = "de_default")]
    pub tokens: HashMap<String, Token>,
    #[serde(default, deserialize_with = "de_default")]
    pub playlists: Vec<Playlist>,
    #[serde(default, deserialize_with = "de_default")]
    pub favorites: HashMap<String, i64>,
    #[serde(
        rename = "favoritesByUser",
        default,
        skip_serializing_if = "HashMap::is_empty",
        deserialize_with = "de_default"
    )]
    pub favorites_by_user: HashMap<String, HashMap<String, i64>>,
    /// 播放活动已拆到 `activity.json`；旧库里的同名字段仍可反序列化并自动迁移。
    #[serde(default, deserialize_with = "de_default")]
    pub history: Vec<HistoryEntry>,
    #[serde(default, deserialize_with = "de_default")]
    pub downloads: Vec<Download>,
    #[serde(default, deserialize_with = "de_default")]
    pub pending: Vec<Pending>,
    #[serde(default, deserialize_with = "de_default")]
    pub settings: Settings,
    /// 用户手动移除过的 `root\0rel`，重扫不再收录。
    #[serde(default, deserialize_with = "de_default")]
    pub ignored: Vec<String>,
    #[serde(
        rename = "lastScan",
        default,
        deserialize_with = "de_default"
    )]
    pub last_scan: ScanState,
    /// 在线曲目 → 本地文件：key 是 `source\0id`。
    #[serde(
        rename = "onlineRefs",
        default,
        skip_serializing_if = "HashMap::is_empty",
        deserialize_with = "de_default"
    )]
    pub online_refs: HashMap<String, String>,
    /// 播放统计（t127）：`trackId → {plays, lastPlayedAt}`。
    ///
    /// 老库没有这个键 → `de_default` 给空 map，**不需要迁移脚本**；
    /// 空的时候 `skip_serializing_if` 不写盘，所以不播的库文件形状与改前一致。
    #[serde(
        rename = "playStats",
        default,
        skip_serializing_if = "HashMap::is_empty",
        deserialize_with = "de_default"
    )]
    pub play_stats: HashMap<String, PlayStat>,
    /// 最近播放的**小时桶** `(unixHour, count)`，只为 `/api/system/metrics` 的
    /// `plays24h` 服务（t127）。
    ///
    /// 为什么不复用 `play_stats` 求和：那个是**累计**计数，答不出「最近 24 小时」。
    /// 为什么不用逐日桶：按日粒度只能给「今天 + 昨天」（≥24h 且 ≤48h）的含糊值。
    /// 小时桶定长 48 条（滚动裁掉 48 小时前的），单条 16 字节，比多一张表便宜得多。
    #[serde(
        rename = "playHours",
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "de_default"
    )]
    pub play_hours: Vec<(i64, i64)>,
}

/// 高频播放活动的独立落盘形状。
///
/// 曲库大时 `library.json` 的重写成本主要来自曲目表；把随播放不断变化、最多
/// 只保留最近 500 条的历史与统计拆到小文件后，`record_play`/`add_history`
/// 的后台合并落盘只重写活动文件，不再反复序列化整库。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Activity {
    #[serde(default, deserialize_with = "de_default")]
    pub version: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub history: Vec<HistoryEntry>,
    #[serde(
        rename = "playStats",
        default,
        skip_serializing_if = "HashMap::is_empty",
        deserialize_with = "de_default"
    )]
    pub play_stats: HashMap<String, PlayStat>,
    #[serde(
        rename = "playHours",
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "de_default"
    )]
    pub play_hours: Vec<(i64, i64)>,
}

/// 派生索引。所有下标指向 `data.tracks`，增删后必须 reindex。
#[derive(Debug, Default)]
pub struct Inner {
    pub data: Persisted,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    /// 写代数：任何会移动 `tracks` / 聚合结果 / 影响可见性的写路径都 +1。
    ///
    /// 只给「读路径缓存」用（例如 `tingyu-server` 的 `domain::library_index`）：
    /// 缓存里同时存下建索引时的代数，取数据时比对，不符就重建。
    /// 放在 `Inner` 里而不是 `Db` 上，是为了和 `tracks` / `albums` 同一把锁读到，
    /// 否则「读到新代数 + 旧曲目表」会让缓存错位。
    pub generation: u64,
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
    store: Arc<SqliteStore>,
    inner: Arc<RwLock<Inner>>,
    writer: DeferredWriter,
}

#[derive(Default)]
struct WriterState {
    dirty: bool,
    stop: bool,
}

struct WriterShared {
    store: Arc<SqliteStore>,
    inner: Arc<RwLock<Inner>>,
    state: Mutex<WriterState>,
    cv: Condvar,
}

/// 单个后台写者：合并高频内存修改，按固定窗口落盘；退出时 flush 未写数据。
struct DeferredWriter {
    shared: Arc<WriterShared>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl DeferredWriter {
    fn start(store: Arc<SqliteStore>, inner: Arc<RwLock<Inner>>) -> io::Result<Self> {
        let shared = Arc::new(WriterShared {
            store,
            inner,
            state: Mutex::new(WriterState::default()),
            cv: Condvar::new(),
        });
        let thread_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("tingyu-db-writer".into())
            .spawn(move || Self::run(thread_shared))?;
        Ok(Self {
            shared,
            handle: Mutex::new(Some(handle)),
        })
    }

    fn schedule(&self) {
        let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        st.dirty = true;
        self.shared.cv.notify_one();
    }

    fn run(shared: Arc<WriterShared>) {
        loop {
            let mut st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            while !st.dirty && !st.stop {
                st = shared.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            if st.stop && !st.dirty {
                break;
            }
            if !st.stop {
                let deadline = Instant::now() + DEFERRED_FLUSH_DELAY;
                while st.dirty && !st.stop {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    let (next, _) = shared
                        .cv
                        .wait_timeout(st, deadline - now)
                        .unwrap_or_else(|e| e.into_inner());
                    st = next;
                }
            }
            if !st.dirty {
                if st.stop {
                    break;
                }
                continue;
            }
            st.dirty = false;
            drop(st);
            // 与同步保存共用 inner 的写锁互斥：写盘期间不阻塞其他读请求，
            // 同时保证不会把旧快照覆盖到更新的同步保存之上。
            let inner = shared.inner.read().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = shared.store.save(&inner.data) {
                tracing::error!("[db] SQLite 后台写入失败: {e}");
            }
        }
    }
}

impl Drop for DeferredWriter {
    fn drop(&mut self) {
        {
            let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            st.stop = true;
            self.shared.cv.notify_all();
        }
        let handle = self
            .handle
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

/// 读取旧版 `library.json` 与 `activity.json`（含坏文件/`.bak` 回退）。
fn load_legacy(dir: &Path) -> io::Result<Persisted> {
    let path = dir.join(DB_FILE);
    let activity_path = dir.join(ACTIVITY_FILE);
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
                if let Ok(rb) = fs::read(dir.join(format!("{DB_FILE}.bak"))) {
                    if let Ok(prev) = serde_json::from_slice::<Persisted>(&rb) {
                        tracing::warn!("[db] 已从 library.json.bak 恢复上一版（{} 首）", prev.tracks.len());
                        data = prev;
                    }
                }
            }
        },
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Ok(rb) = fs::read(dir.join(format!("{DB_FILE}.bak"))) {
                if let Ok(prev) = serde_json::from_slice::<Persisted>(&rb) {
                    tracing::warn!(
                        "[db] library.json 缺失，已从 library.json.bak 恢复（{} 首）",
                        prev.tracks.len()
                    );
                    data = prev;
                }
            }
        }
        Err(e) => return Err(e),
    }

    match fs::read(&activity_path) {
        Ok(bytes) if !bytes.is_empty() => match serde_json::from_slice::<Activity>(&bytes) {
            Ok(a) => {
                data.history = a.history;
                data.play_stats = a.play_stats;
                data.play_hours = a.play_hours;
            }
            Err(err) => {
                tracing::error!("[db] activity.json 解析失败（保留旧库活动字段并尝试 .bak）：{err}");
                if let Ok(rb) = fs::read(dir.join(format!("{ACTIVITY_FILE}.bak"))) {
                    if let Ok(prev) = serde_json::from_slice::<Activity>(&rb) {
                        tracing::warn!("[db] 已从 activity.json.bak 恢复播放活动");
                        data.history = prev.history;
                        data.play_stats = prev.play_stats;
                        data.play_hours = prev.play_hours;
                    }
                }
            }
        },
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(data)
}

fn normalize_data(data: &mut Persisted) {
    if data.settings.transcode_bitrate.is_empty() {
        data.settings.dedupe = true;
    }
    for (key, user) in data.users.iter_mut() {
        if user.name.trim().is_empty() {
            user.name = key.clone();
        }
    }
    // SQLite 主键是 id：旧 JSON 若含重复曲目/歌单，保留最后一次出现的版本，
    // 避免迁移时数量悄悄变少或不同字段被拆到两条记录里。
    fn keep_last_by_id<T>(items: &mut Vec<T>, id: impl Fn(&T) -> &str) {
        let mut seen = std::collections::HashSet::new();
        let mut keep = vec![false; items.len()];
        for (i, item) in items.iter().enumerate().rev() {
            keep[i] = seen.insert(id(item).to_string());
        }
        let mut idx = 0;
        items.retain(|_| {
            let k = keep[idx];
            idx += 1;
            k
        });
    }
    keep_last_by_id(&mut data.tracks, |t| t.id.as_str());
    keep_last_by_id(&mut data.playlists, |p| p.id.as_str());
    if data.play_hours.len() > 1 {
        let mut merged: std::collections::BTreeMap<i64, i64> = std::collections::BTreeMap::new();
        for (hour, count) in data.play_hours.drain(..) {
            *merged.entry(hour).or_insert(0) += count;
        }
        data.play_hours = merged.into_iter().collect();
    }
}

impl Db {
    /// 打开数据目录。优先使用 SQLite；首次启动自动从旧 `library.json` / `activity.json`
    /// 迁移。旧文件保留不删，方便回滚；之后所有热路径只读写 SQLite。
    pub fn open(dir: impl AsRef<Path>) -> io::Result<Self> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir)?;
        let db_path = dir.join(SQLITE_FILE);
        let (store, loaded) = SqliteStore::open(&db_path)?;
        let store = Arc::new(store);
        let migrated = loaded.is_none();
        let mut data = match loaded {
            Some(d) => d,
            None => load_legacy(dir)?,
        };
        normalize_data(&mut data);
        let inner = Arc::new(RwLock::new(Inner {
            data,
            ..Default::default()
        }));
        let writer = DeferredWriter::start(Arc::clone(&store), Arc::clone(&inner))?;
        let db = Self {
            store,
            inner,
            writer,
        };
        db.reindex();
        if migrated {
            // 迁移必须落盘成功才允许服务启动，否则运行期改动会在重启时丢失。
            db.try_save()?;
            tracing::info!("[db] 已迁移旧 JSON 到 SQLite：{}", db_path.display());
        }
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        self.store.path()
    }

    pub fn data_dir(&self) -> PathBuf {
        self.store
            .path()
            .parent()
            .unwrap_or(Path::new("."))
            .to_path_buf()
    }

    pub fn read(&self) -> RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn write(&self) -> RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(|e| e.into_inner())
    }

    /// 把当前内存状态写入 SQLite。常规热路径失败只记日志，不把进程带走。
    pub fn save(&self) {
        if let Err(e) = self.try_save() {
            tracing::error!("[db] SQLite 保存失败: {e}");
        }
    }

    /// 与 [`Db::save`] 相同，但把错误返回给需要保证落盘的调用方（迁移/恢复/导入）。
    pub fn try_save(&self) -> io::Result<()> {
        let inner = self.read();
        self.store.save(&inner.data)
    }

    /// 立即把当前内存状态落盘（SQLite 单写者，天然串行）。
    pub fn flush(&self) {
        self.save();
    }

    /// 导出旧版 JSON 形状的快照，仅用于备份/导出，不参与热路径落盘。
    pub fn export_json_bytes(&self) -> io::Result<Vec<u8>> {
        let inner = self.read();
        serde_json::to_vec(&inner.data).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// 用一份完整状态替换内存与 SQLite（备份恢复/导入替换使用）。
    /// SQLite 提交失败时回滚内存，保证进程内状态与磁盘一致。
    pub fn replace_all(&self, mut data: Persisted) -> io::Result<()> {
        normalize_data(&mut data);
        self.install_replacement(data)
    }

    /// 从备份 JSON 恢复。旧版备份（JSON 中缺少 history/playStats/playHours 键）不得
    /// 用空数组覆盖当前播放活动，否则一次恢复就会永久清空历史与统计。
    pub fn replace_all_from_backup(&self, mut data: Persisted, raw_json: &[u8]) -> io::Result<()> {
        let raw: serde_json::Value = serde_json::from_slice(raw_json)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let obj = raw
            .as_object()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "备份快照不是 JSON 对象"))?;
        let has_history = obj.contains_key("history");
        let has_stats = obj.contains_key("playStats");
        let has_hours = obj.contains_key("playHours");
        {
            let inner = self.read();
            if !has_history {
                data.history = inner.data.history.clone();
            }
            if !has_stats {
                data.play_stats = inner.data.play_stats.clone();
            }
            if !has_hours {
                data.play_hours = inner.data.play_hours.clone();
            }
        }
        normalize_data(&mut data);
        self.install_replacement(data)
    }

    fn install_replacement(&self, data: Persisted) -> io::Result<()> {
        let mut inner = self.write();
        let old = std::mem::replace(&mut inner.data, data);
        reindex_locked(&mut inner);
        if let Err(e) = self.store.save(&inner.data) {
            inner.data = old;
            reindex_locked(&mut inner);
            return Err(e);
        }
        Ok(())
    }

    fn schedule_save(&self) {
        self.writer.schedule();
    }

    /// 重建专辑 / 艺术家索引与去重标记。
    pub fn reindex(&self) {
        let mut inner = self.write();
        reindex_locked(&mut inner);
    }

    pub fn reindex_and_save(&self) {
        let mut inner = self.write();
        reindex_locked(&mut inner);
        if let Err(e) = self.store.save(&inner.data) {
            tracing::error!("[db] SQLite 保存失败: {e}");
        }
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

    /// 按 id 列表取曲目：保序、忽略不存在的 id、重复 id 各自返回。
    ///
    /// 直接走 `by_id` 索引，一次读锁内只 clone 命中的那几首。旧做法每次把
    /// 整库 `tracks()` clone 出来再建一份 `HashMap<String, Track>`，歌单/历史/
    /// 收藏一刷新就是整库复制（5000 首库上每次十几毫秒）。
    pub fn tracks_by_ids(&self, ids: &[String]) -> Vec<Track> {
        let inner = self.read();
        ids.iter()
            .filter_map(|id| inner.by_id.get(id).map(|&i| inner.data.tracks[i].clone()))
            .collect()
    }

    pub fn tracks(&self) -> Vec<Track> {
        self.read().data.tracks.clone()
    }

    /// 在读锁内**借用**曲目表（不 clone），闭包返回值原样带出。
    ///
    /// 给「筛选 → 排序 → 分页」这类只要最后一页的读取路径用。旧做法是先把整份
    /// `Vec<Track>` 复制出来再在副本上筛排（5000 首库上每请求要克隆
    /// 5000 × 十几个 String，`/api/tracks` 13.55 ms/请求、200 QPS 时 CPU 236.7%）；
    /// 走这个入口时筛选与排序都只碰 `&Track` 与下标，只有当前页被 clone。
    ///
    /// # 锁纪律
    /// 闭包在**读锁内**执行：闭包里不要再调 `Db` 上任何会加锁的方法
    /// （`read` / `write` / `tracks` / `visible_tracks` / `settings`…）。
    /// 有写者在排队时 `std::sync::RwLock` 会为写者让路，闭包里二次加读锁可能自锁。
    pub fn with_tracks<R>(&self, f: impl FnOnce(&[Track]) -> R) -> R {
        let inner = self.read();
        f(&inner.data.tracks)
    }

    /// 写代数（见 [`Inner::generation`]）。读路径缓存拿它判断要不要重建。
    pub fn generation(&self) -> u64 {
        self.read().generation
    }

    /// 在读锁内一次性借出「代数 + 曲目 + 专辑聚合 + 艺术家聚合」。
    ///
    /// 读路径缓存（小写键、排序键）要的正是这四样。分两次锁会出现
    /// 「代数已经变新、数据还是旧的」的错位窗口，缓存按旧代数对新数据会用出
    /// 越界或串行的结果，所以这里必须同锁读出。
    pub fn with_index_inputs<R>(
        &self,
        f: impl FnOnce(u64, &[Track], &[Album], &[Artist]) -> R,
    ) -> R {
        let inner = self.read();
        f(
            inner.generation,
            &inner.data.tracks,
            &inner.albums,
            &inner.artists,
        )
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
        // 曲目内容可能整个换掉（标题/艺术家/专辑都会变），读路径缓存一律作废。
        inner.generation = inner.generation.wrapping_add(1);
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

    /// 批量删除：只从 `tracks` 摘除，不在每首后面重建索引。
    ///
    /// 调用方必须在本轮删除结束后立刻调用 [`Db::reindex_and_save`]（且期间不能再
    /// 读 `by_id` / `by_album` 等派生索引），否则索引与曲目会短暂不一致。
    /// 批量上限 500 首时，避免把 O(k·n) 的索引重建放大成 O(k²·n)。
    pub fn remove_tracks_deferred(&self, ids: &[String]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let drop_ids: std::collections::HashSet<&str> =
            ids.iter().map(String::as_str).collect();
        let mut inner = self.write();
        let before = inner.data.tracks.len();
        inner.data.tracks.retain(|t| !drop_ids.contains(t.id.as_str()));
        before - inner.data.tracks.len()
    }

    /// 扫描收尾：删掉本轮没见到的**本地**曲目（不碰 Ignored 名单）。
    ///
    /// 在线虚拟曲目一律不参与裁剪：
    /// - 对齐 Go `scan.go:438-455` 的 `if t.OnlineSource != "" { continue }`
    ///   （"在线虚拟曲目没有本地文件，不在 seen 里属于正常现象，不能当文件被删清掉"）；
    /// - 再兜一层 `path.is_empty()`：Go 早期落盘的在线曲目可能没写 `onlineSource`，
    ///   只有空 `path`/`relPath`。这类曲目本来就不是「本地文件」，`track_key("","")`
    ///   永远不在 seen 里，拿它判断「文件消失」必错。
    ///
    /// **事故（2026-12-15，NAS 192.168.150.100 `/opt/tingyu/data`）**：从备份恢复的
    /// Go 时代 library.json 里有 22 条在线曲目（`path`/`relPath` 全空、id 形如
    /// `on63687192abcf49`）。启动并扫描一次后 tracks 变成 0 —— 旧实现只看
    /// `track_key(root, rel_path)` 是否在 seen 里，于是这 22 条每扫一次被删一次，
    /// 歌单「同花顺进行曲」的 22 个 trackId 与历史 500 条全部悬空。回归测试：
    /// `prune_keeps_online_tracks`。
    pub fn prune(&self, seen: &HashSet<String>) -> usize {
        let mut inner = self.write();
        let before = inner.data.tracks.len();
        inner.data.tracks.retain(|t| {
            if !t.online_source.is_empty() || t.path.is_empty() {
                return true;
            }
            seen.contains(&track_key(&t.root, &t.rel_path))
        });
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

    /// 摘掉某个目录范围内的「不再收录」记录，返回摘掉的条数。
    ///
    /// 对齐 Go `store.go:445-470`（`DB.UnignorePrefix`），调用点同
    /// `compat.go:2088/2096`（folder-view/recover）。为什么按**目录范围**而不是
    /// 按曲目 id：客户端只给 guid，而曲目已经从索引里删掉了，guid 反查不回路径；
    /// 所以恢复时给的是 `root` + 可选子目录。
    ///
    /// 语义逐条抄自 Go：
    /// - `root` 为空 → 什么也不做（返回 0，不写盘）；
    /// - `sub` 为空 → 整个曲库范围，匹配所有以 `root\0` 开头的键；
    /// - `sub` 非空 → 只匹配该子目录本身及其**下级**（`root\0sub` 或 `root\0sub/…`），
    ///   不会误伤 `root\0sub2/…` 这种同前缀的兄弟目录；
    /// - 只有真的摘掉过才落盘（与 Go `if removed > 0 { db.saveLocked() }` 一致）。
    ///
    /// `sub` 两端的 `/` 会被忽略：调用方常把 `rel_path` 的父目录原样传进来。
    pub fn unignore_prefix(&self, root: &str, sub: &str) -> usize {
        let root = root.trim();
        if root.is_empty() {
            return 0;
        }
        let sub = sub.trim().trim_matches('/');
        let prefix = track_key(root, sub);
        let removed = {
            let mut inner = self.write();
            let before = inner.data.ignored.len();
            if sub.is_empty() {
                let head = format!("{root}\u{0}");
                inner.data.ignored.retain(|k| !k.starts_with(&head));
            } else {
                let head = format!("{prefix}/");
                inner
                    .data
                    .ignored
                    .retain(|k| k != &prefix && !k.starts_with(&head));
            }
            before - inner.data.ignored.len()
        };
        if removed > 0 {
            self.save();
        }
        removed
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
        let dedupe_changed = inner.data.settings.dedupe != s.dedupe;
        inner.data.settings = s;
        // 当前 reindex 只依赖 settings.dedupe；改主题/码率等设置时不必重建整库索引。
        if dedupe_changed {
            reindex_locked(&mut inner);
        }
        if let Err(e) = self.store.save(&inner.data) {
            tracing::error!("[db] SQLite 保存失败: {e}");
        }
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
        if let Err(e) = self.store.save(&inner.data) {
            tracing::error!("[db] SQLite 保存失败: {e}");
        }
    }

    pub fn remove_user(&self, name: &str) -> bool {
        let mut inner = self.write();
        let ok = inner.data.users.remove(name).is_some();
        if ok {
            if let Err(e) = self.store.save(&inner.data) {
            tracing::error!("[db] SQLite 保存失败: {e}");
        }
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
        if let Err(e) = self.store.save(&inner.data) {
            tracing::error!("[db] SQLite 保存失败: {e}");
        }
        added
    }

    pub fn playlists(&self) -> Vec<Playlist> {
        self.read().data.playlists.clone()
    }

    pub fn playlist(&self, id: &str) -> Option<Playlist> {
        self.read().data.playlists.iter().find(|p| p.id == id).cloned()
    }

    pub fn add_history(&self, entry: HistoryEntry) {
        {
            let mut inner = self.write();
            inner.data.history.push(entry);
            // 只留最近 500 条，与 Go 版一致（更早的没有展示入口）。
            let len = inner.data.history.len();
            if len > 500 {
                inner.data.history.drain(0..len - 500);
            }
        }
        self.schedule_save();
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

    /// 最近播放的**完整曲目**：在同一把读锁里把历史倒序解析成 `Track`，
    /// 找不到的曲目（已从库中删除）直接跳过。顺序、重复与 [`Db::history`]
    /// 完全一致（同一首歌连播多次就有多条），只是省掉了逐条按 id 再查的开销。
    pub fn history_tracks(&self, user: &str, limit: usize) -> Vec<Track> {
        if limit == 0 {
            return Vec::new();
        }
        let inner = self.read();
        let mut out = Vec::with_capacity(limit.min(inner.data.history.len()));
        // 同一首曲目只保留最近一次（倒序遍历时首次遇到即最新），避免反复播放同一首
        // 把「最近播放」刷成一整页重复行。
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for h in inner.data.history.iter().rev() {
            if !user.is_empty() && h.user != user {
                continue;
            }
            if !seen.insert(h.track_id.as_str()) {
                continue;
            }
            if let Some(&i) = inner.by_id.get(&h.track_id) {
                out.push(inner.data.tracks[i].clone());
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }

    // ---- 在线曲目 → 本地文件（Go 版 `SetOnlineRef` / `LocalTrackForOnline`
    //      / `BackfillOnlineRefs`，语义逐条对齐） ----
    //
    // 下载记录只保留最近若干条、会被裁掉，不能当长期索引，所以这张表单独存。

    /// 记下「这条在线曲目已经下载到哪个文件」，供播放时本地优先。
    ///
    /// 任一参数为空直接忽略（Go 版同）；值没变则不落盘，返回 false。
    // ── 播放统计（t127） ─────────────────────────────────────────────────

    /// 记一次「真正开始播放」。**同一首 3 秒内的重复请求只算 1 次**（拖进度条
    /// 会连续打 `/api/stream`，不拦就是刷计数）。
    ///
    /// 去重状态直接复用 `last_played_at`，不额外维护「最近 N 秒里播过谁」的表：
    /// 多一张表就多一份要和曲目删除同步的状态，而 `last_played_at` 本来就是
    /// 要持久化的东西。进程重启后这条判断依然成立（不会把刚播过的歌重复计一次）。
    ///
    /// 返回 `true` 表示这次真的累加了（调用方据此决定要不要再打日志）。
    pub fn record_play(&self, id: &str, at: i64, dedupe_secs: i64) -> bool {
        if id.is_empty() {
            return false;
        }
        {
            let mut inner = self.write();
            let entry = inner.data.play_stats.entry(id.to_string()).or_default();
            if entry.last_played_at > 0 && at.saturating_sub(entry.last_played_at) < dedupe_secs {
                return false;
            }
            entry.plays += 1;
            entry.last_played_at = at;
            bump_play_hour(&mut inner.data, at);
        }
        self.schedule_save();
        true
    }

    /// 最近 24 小时（含当前这一小时）的播放次数，小时粒度。
    ///
    /// `now` 由调用方传入而不是在这里取 `now_unix()`：单测要能造时间，
    /// 而且同一个响应里 `plays24h` 和 `http.p95Ms` 用同一个时刻更对得上账。
    pub fn plays_last_24h(&self, now: i64) -> i64 {
        let hour = now.div_euclid(3600);
        self.read()
            .data
            .play_hours
            .iter()
            .filter(|(h, _)| *h >= hour - 23)
            .map(|(_, n)| *n)
            .sum()
    }

    /// 全库累计播放次数（`play_stats` 的 plays 求和）。
    pub fn plays_total(&self) -> i64 {
        self.read().data.play_stats.values().map(|s| s.plays).sum()
    }

    /// 单曲统计（`None` = 从没播过）。
    pub fn play_stat(&self, id: &str) -> Option<PlayStat> {
        self.read().data.play_stats.get(id).copied()
    }

    /// 全量统计快照。排序/截断留给读接口在锁外做（`/api/stats/*`）。
    pub fn play_stats(&self) -> Vec<(String, PlayStat)> {
        let inner = self.read();
        inner
            .data
            .play_stats
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect()
    }

    /// 删曲目时连带删掉统计行，**不落盘**。
    ///
    /// 批量删除（删专辑）会一次删几十首，逐首落盘等于把整个
    /// `library.json` 重写几十遍；调用方在那个循环之后本来就会
    /// `reindex_and_save()`，一次落盘就够。单曲入口用 [`Db::remove_play_stat`]。
    pub fn forget_play_stat(&self, id: &str) -> bool {
        self.write().data.play_stats.remove(id).is_some()
    }

    /// 删统计行并立刻落盘（单曲删除路径用）。
    pub fn remove_play_stat(&self, id: &str) -> bool {
        let mut inner = self.write();
        if inner.data.play_stats.remove(id).is_none() {
            return false;
        }
        if let Err(e) = self.store.save(&inner.data) {
            tracing::error!("[db] SQLite 保存失败: {e}");
        }
        true
    }

    pub fn set_online_ref(&self, source: &str, id: &str, path: &str) -> bool {
        let (source, id, path) = (source.trim(), id.trim(), path.trim());
        if source.is_empty() || id.is_empty() || path.is_empty() {
            return false;
        }
        let key = online_ref_key(source, id);
        let mut inner = self.write();
        if inner.data.online_refs.get(&key).map(String::as_str) == Some(path) {
            return false;
        }
        inner.data.online_refs.insert(key, path.to_string());
        if let Err(e) = self.store.save(&inner.data) {
            tracing::error!("[db] SQLite 保存失败: {e}");
        }
        true
    }

    /// 映射里记下的文件路径（没记过就是 None）。调试/诊断用。
    pub fn online_ref(&self, source: &str, id: &str) -> Option<String> {
        self.read().data.online_refs.get(&online_ref_key(source, id)).cloned()
    }

    /// 返回同一首在线曲目已经入库的本地曲目；没有则 None。
    ///
    /// 只在「确实是同一首」（同源同 id，靠 [`Self::set_online_ref`] 记下的映射）
    /// 时命中，不做标题/歌手猜测——猜错了就是放错歌。
    pub fn local_track_for_online(&self, source: &str, id: &str) -> Option<Track> {
        let key = online_ref_key(source, id);
        let inner = self.read();
        let path = inner.data.online_refs.get(&key)?;
        if path.is_empty() {
            return None;
        }
        let mut hit = inner
            .data
            .tracks
            .iter()
            .find(|t| t.online_source.is_empty() && t.path == *path)
            .cloned()?;
        if hit.origin_source.is_empty() {
            if let Some((src, oid)) = inner
                .data
                .online_refs
                .iter()
                .find(|(_, p)| p.as_str() == hit.path.as_str())
                .and_then(|(k, _)| k.split_once('\0'))
            {
                hit.origin_source = src.to_string();
                hit.origin_id = oid.to_string();
            }
        }
        Some(hit)
    }

    /// 本地文件路径对应的在线来源（`source\0id` 里拆出的 source 与 id）。
    pub fn online_origin_for_path(&self, path: &str) -> Option<(String, String)> {
        let inner = self.read();
        inner
            .data
            .online_refs
            .iter()
            .find(|(_, p)| p.as_str() == path)
            .and_then(|(key, _)| key.split_once('\0'))
            .map(|(src, id)| (src.to_string(), id.to_string()))
    }

    /// 给「在线曲目 → 已下载的本地文件」补建映射，返回新补的条数。
    ///
    /// 老版本的下载流程没把 source/id 记进 `online_refs`（下载记录里只有
    /// name/singer/path），于是库里有成对的「虚拟在线曲目 + 已落盘本地曲目」，
    /// 但播放时查不到映射，只能先去取链（2~3 秒）才回落到本地。这里按
    /// 「标题 + 歌手」把这类成对关系补上；同一键命中多首本地文件就跳过
    /// （宁可慢一点，也不放错歌）。重复调用无副作用。
    pub fn backfill_online_refs(&self) -> usize {
        let mut inner = self.write();
        // 先建「标题+歌手 → 本地文件」索引，再补映射：不能边遍历 tracks 边写
        // online_refs（同一个 `data` 上的借用冲突，且写出半截索引更难收拾）。
        let mut locals: HashMap<String, Vec<String>> = HashMap::new();
        for t in &inner.data.tracks {
            if t.path.is_empty() || !t.online_source.is_empty() {
                continue;
            }
            let k = online_ref_match_key(&t.title, &t.artist);
            if !k.is_empty() {
                locals.entry(k).or_default().push(t.path.clone());
            }
        }
        let mut plan: Vec<(String, String)> = Vec::new();
        for t in &inner.data.tracks {
            if t.online_source.is_empty() || t.online_id.trim().is_empty() {
                continue;
            }
            let key = online_ref_key(&t.online_source, &t.online_id);
            if inner.data.online_refs.contains_key(&key) {
                continue;
            }
            let Some(paths) = locals.get(&online_ref_match_key(&t.title, &t.artist)) else {
                continue;
            };
            if paths.len() == 1 {
                plan.push((key, paths[0].clone()));
            }
        }
        let mut added = 0usize;
        for (key, path) in plan {
            // 同一 source+id 可能有多条虚拟曲目，只算第一次插入。
            if inner.data.online_refs.insert(key, path).is_none() {
                added += 1;
            }
        }
        if added > 0 {
            if let Err(e) = self.store.save(&inner.data) {
            tracing::error!("[db] SQLite 保存失败: {e}");
        }
        }
        added
    }

    // ---- 统计 ----

    pub fn stats(&self) -> Stats {
        self.stats_with_online(true)
    }

    /// 按是否包含在线虚拟曲目统计曲库。
    ///
    /// `include_online=false` 对应设置项 `chartsInLibrary=false`：榜单曲目
    /// 不再出现在歌曲库时，统计里的曲目数、时长、格式以及专辑/歌手数都要
    /// 跟着剔除在线曲目，避免侧栏仍显示「歌曲 312」而列表只有 0 条。
    pub fn stats_with_online(&self, include_online: bool) -> Stats {
        let inner = self.read();
        let mut duration = 0i64;
        let mut formats: HashMap<String, i32> = HashMap::new();
        let mut visible = 0;
        let mut album_ids: HashSet<String> = HashSet::new();
        let mut artist_ids: HashSet<String> = HashSet::new();
        for t in &inner.data.tracks {
            if t.hidden {
                continue;
            }
            if !include_online && !t.online_id.trim().is_empty() {
                continue;
            }
            visible += 1;
            duration += t.duration as i64;
            *formats.entry(t.format.clone()).or_default() += 1;
            if !include_online {
                if !t.album_id.is_empty() {
                    album_ids.insert(t.album_id.clone());
                }
                if !t.artist_id.is_empty() {
                    artist_ids.insert(t.artist_id.clone());
                }
            }
        }
        let (albums, artists) = if include_online {
            (inner.albums.len() as i32, inner.artists.len() as i32)
        } else {
            (album_ids.len() as i32, artist_ids.len() as i32)
        };
        Stats {
            tracks: visible,
            albums,
            artists,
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

/// 在线曲目映射键：`小写源 \0 id`，与 Go 版 `onlineRefKey` 逐字一致
/// （两边可以交替启动同一个数据目录）。
pub fn online_ref_key(source: &str, id: &str) -> String {
    format!("{}\0{}", source.trim().to_lowercase(), id.trim())
}

/// 「标题 + 歌手」归一化比对键，只用于 backfill 的模糊配对。
///
/// 大小写、空白与常见括号标点不参与比较，避免「弱水三千 (0.8xDJ版)」
/// 和全角括号版本对不上（Go 版 `refMatchKey` 的等价实现）。
pub fn online_ref_match_key(title: &str, artist: &str) -> String {
    fn norm(s: &str) -> String {
        s.trim()
            .chars()
            .filter(|c| {
                !matches!(
                    c,
                    ' ' | '\t'
                        | '\u{3000}'
                        | '-'
                        | '_'
                        | '.'
                        | '·'
                        | '（'
                        | '）'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '【'
                        | '】'
                )
            })
            .flat_map(char::to_lowercase)
            .collect()
    }
    let t = norm(title);
    if t.is_empty() {
        return String::new();
    }
    format!("{t}|{}", norm(artist))
}

pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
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
    // 聚合结果、`album_id` / `artist_id`、`hidden` 都会在这一轮里被改写，
    // 所以无论从哪个写路径进来（reindex / remove_track / prune / set_settings），
    // 代数都要 +1，读路径缓存才不会拿着旧键去对新数据。
    inner.generation = inner.generation.wrapping_add(1);
    let Inner {
        data,
        albums,
        artists,
        by_id,
        by_album,
        by_artist,
        // 代数在上面已经 +1，这里不参与重建。
        generation: _,
    } = inner;

    by_id.clear();
    by_album.clear();
    by_artist.clear();

    let dedupe = data.settings.dedupe;
    for t in &mut data.tracks {
        t.hidden = false;
    }

    // 在线来源回填到本地文件（originSource/originId），并让已经下载落地的
    // 在线虚拟曲目从曲库主列表消失 —— 首页不应同时出现「虚拟条目 + 本地文件」两份。
    let local_paths: std::collections::HashSet<String> = data
        .tracks
        .iter()
        .filter(|t| t.online_source.is_empty() && !t.path.trim().is_empty())
        .map(|t| t.path.clone())
        .collect();
    let effective_refs: std::collections::HashSet<String> = data
        .online_refs
        .iter()
        .filter(|(_, path)| local_paths.contains(path.as_str()))
        .map(|(key, _)| key.clone())
        .collect();
    // 路径 → 在线来源的映射只建一次，避免每首本地曲目都遍历整张 online_refs。
    let mut origin_by_path: HashMap<String, (String, String)> = HashMap::new();
    for (key, path) in &data.online_refs {
        if !local_paths.contains(path.as_str()) {
            continue;
        }
        if let Some((src, id)) = key.split_once('\0') {
            origin_by_path
                .entry(path.clone())
                .or_insert_with(|| (src.to_string(), id.to_string()));
        }
    }
    for t in &mut data.tracks {
        if t.is_virtual() || !t.online_source.is_empty() {
            continue;
        }
        let path = t.path.as_str();
        let (src, id) = origin_by_path.get(path).cloned().unwrap_or_default();
        if t.origin_source != src || t.origin_id != id {
            t.origin_source = src;
            t.origin_id = id;
        }
    }
    if !effective_refs.is_empty() {
        for t in &mut data.tracks {
            if t.is_virtual()
                && effective_refs.contains(&online_ref_key(&t.online_source, &t.online_id))
            {
                t.hidden = true;
            }
        }
    }

    let dedupe_keys: Vec<Option<String>> = if dedupe {
        data.tracks
            .iter()
            .map(|t| {
                if t.is_virtual() {
                    None
                } else {
                    Some(dedupe_key(t))
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    if dedupe {
        let mut best: HashMap<String, usize> = HashMap::with_capacity(data.tracks.len());
        for (i, k) in dedupe_keys.iter().enumerate() {
            let Some(k) = k.as_deref() else {
                continue; // 在线虚拟曲目不参与去重：它们只活在歌单/收藏里
            };
            match best.get(k).copied() {
                Some(j) if !better_quality(&data.tracks[i], &data.tracks[j]) => {}
                _ => {
                    best.insert(k.to_string(), i);
                }
            }
        }
        for (i, k) in dedupe_keys.iter().enumerate() {
            let Some(k) = k.as_deref() else { continue };
            if let Some(&j) = best.get(k) {
                if j != i {
                    data.tracks[i].hidden = true;
                }
            }
        }
    }

    let mut album_map: HashMap<String, Album> = HashMap::new();
    let mut artist_map: HashMap<String, Artist> = HashMap::new();

    for i in 0..data.tracks.len() {
        let is_virtual = data.tracks[i].is_virtual();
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
        if is_virtual {
            // 在线曲目没有本地文件，不进专辑 / 艺术家索引（否则侧栏会冒出一堆
            // 只有一首在线歌的「专辑」和没有头像的「歌手」）。
            data.tracks[i].album_id.clear();
            data.tracks[i].artist_id.clear();
            continue;
        }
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

/// 把一次播放记进 `play_hours` 的小时桶，并裁掉 48 小时前的桶。
///
/// 时钟回拨（`at` 比最后一个桶还小）时退化成「插入 + 重排」，不 panic、不丢计数：
/// NTP 校时、双系统切换都可能让 `now_unix()` 往回跳。
fn bump_play_hour(data: &mut Persisted, at: i64) {
    let hour = at.div_euclid(3600);
    if let Some(last) = data.play_hours.last_mut() {
        if last.0 == hour {
            last.1 += 1;
            return;
        }
    }
    data.play_hours.push((hour, 1));
    data.play_hours.sort_by_key(|(h, _)| *h);
    data.play_hours.retain(|(h, _)| *h >= hour - 47);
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
        assert!(dir.join(SQLITE_FILE).exists());

        let db2 = Db::open(&dir).unwrap();
        let s = db2.snapshot();
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(s.albums.len(), 1);
        assert_eq!(s.artists.len(), 1);
        assert_eq!(s.albums[0].track_count, 1);
        assert_eq!(s.tracks[0].album_id, s.albums[0].id);
    }

    #[test]
    fn sqlite_roundtrip_keeps_edits_deletes_and_order() {
        let dir = tmpdir("sqlite-diff");
        {
            let db = Db::open(&dir).unwrap();
            for id in ["a", "b", "c"] {
                db.upsert_track(track(id, "X", "A", id, 100));
            }
            db.reindex_and_save();
            db.remove_tracks_deferred(&["b".into()]);
            db.reindex_and_save();
            let mut moved = db.track("c").unwrap();
            moved.title = "C2".into();
            db.upsert_track(moved);
            db.reindex_and_save();
            assert!(db.set_online_ref("netease", "1", "/music/a.flac"));
            db.toggle_favorite("admin", "a");
            db.set_settings({
                let mut s = db.settings();
                s.scan_interval = "30m".into();
                s
            });
            db.add_history(HistoryEntry {
                track_id: "a".into(),
                at: 42,
                source: "web".into(),
                user: "admin".into(),
                ..Default::default()
            });
            assert!(db.record_play("a", 1_000, 3));
            db.flush();
        }
        let db = Db::open(&dir).unwrap();
        assert_eq!(db.tracks().iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["a", "c"]);
        assert_eq!(db.track("c").unwrap().title, "C2");
        assert_eq!(db.online_ref("netease", "1").as_deref(), Some("/music/a.flac"));
        assert!(db.favorites("admin").contains_key("a"));
        assert_eq!(db.settings().scan_interval, "30m");
        assert_eq!(db.history("admin", 10).len(), 1);
        assert_eq!(db.play_stat("a").map(|s| s.plays), Some(1));
    }

    #[test]
    fn sqlite_handles_ten_thousand_tracks_and_large_playlists() {
        let dir = tmpdir("sqlite-10k");
        let tracks: Vec<Track> = (0..10_000)
            .map(|i| track(&format!("t{i}"), "艺人", "专辑", &format!("歌{i}"), 200))
            .collect();
        let playlists: Vec<Playlist> = (0..5)
            .map(|p| Playlist {
                id: format!("p{p}"),
                name: format!("歌单{p}"),
                track_ids: (0..10_000).filter(|i| i % 5 == p).map(|i| format!("t{i}")).collect(),
                ..Default::default()
            })
            .collect();
        {
            let db = Db::open(&dir).unwrap();
            db.replace_all(Persisted {
                version: 1,
                tracks,
                playlists,
                ..Default::default()
            })
            .unwrap();
            assert!(db.record_play("t5000", 1_000, 3));
            db.flush();
        }
        let db = Db::open(&dir).unwrap();
        assert_eq!(db.tracks().len(), 10_000);
        assert_eq!(db.playlists().len(), 5);
        assert_eq!(db.playlist("p3").unwrap().track_ids.len(), 2_000);
        assert_eq!(db.play_stat("t5000").map(|s| s.plays), Some(1));
        assert!(db.track("t9999").is_some());
    }

    /// 按 id 批量取：保序、丢缺失、重复 id 保留，且只 clone 命中项。
    #[test]
    fn tracks_by_ids_keeps_order_skips_missing_and_duplicates() {
        let dir = tmpdir("tracks-by-ids");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(track("a", "艺人", "专辑", "甲", 100));
        db.upsert_track(track("b", "艺人", "专辑", "乙", 200));
        db.upsert_track(track("c", "艺人", "专辑", "丙", 300));
        db.reindex();
        let ids: Vec<String> = ["c", "missing", "a", "c", "b"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let got: Vec<String> = db.tracks_by_ids(&ids).into_iter().map(|t| t.id).collect();
        assert_eq!(got, vec!["c", "a", "c", "b"]);
        assert!(db.tracks_by_ids(&[]).is_empty());
        assert!(db.tracks_by_ids(&["nope".to_string()]).is_empty());
    }

    /// 恢复（folder-view/recover）只按目录范围摘「不再收录」记录，不能误伤兄弟目录。
    ///
    /// 对照 Go `store.go:445-470`：`sub` 非空时匹配 `root\0sub` 本身及其**下级**，
    /// 所以 `A` 不能顺手把 `AB/…` 也恢复（那是同前缀的另一个目录）。
    #[test]
    fn unignore_prefix_scopes_to_subdir_not_sibling_with_same_prefix() {
        let dir = tmpdir("unignore-sub");
        let db = Db::open(&dir).unwrap();
        for rel in ["A/x.flac", "A/deep/y.flac", "AB/z.flac", "B/w.flac"] {
            db.add_ignored("D:/Music", rel);
        }
        assert_eq!(db.unignore_prefix("D:/Music", "A"), 2, "A 自己 + 下级");
        assert!(!db.is_ignored("D:/Music", "A/x.flac"));
        assert!(!db.is_ignored("D:/Music", "A/deep/y.flac"));
        assert!(
            db.is_ignored("D:/Music", "AB/z.flac"),
            "AB 是兄弟目录，不能被 A 的前缀带掉"
        );
        assert!(db.is_ignored("D:/Music", "B/w.flac"));
    }

    #[test]
    fn unignore_prefix_empty_sub_clears_whole_root_only() {
        let dir = tmpdir("unignore-root");
        let db = Db::open(&dir).unwrap();
        db.add_ignored("D:/Music", "A/x.flac");
        db.add_ignored("D:/Music", "B/y.flac");
        db.add_ignored("D:/Other", "C/z.flac");
        // 空 sub = 整个曲库根；另一个根不受影响。
        assert_eq!(db.unignore_prefix("D:/Music", ""), 2);
        assert_eq!(db.unignore_prefix("D:/Music", "/"), 0, "已经清空，不重复计数");
        assert!(db.is_ignored("D:/Other", "C/z.flac"));
        // root 为空是空操作（Go 同样直接 return 0）。
        assert_eq!(db.unignore_prefix("", ""), 0);
    }

    #[test]
    fn unignore_prefix_persists_only_when_something_was_removed() {
        let dir = tmpdir("unignore-persist");
        let db = Db::open(&dir).unwrap();
        db.add_ignored("D:/Music", "A/x.flac");
        db.save();
        assert_eq!(db.unignore_prefix("D:/Music", "Nope"), 0);
        // 没摘掉任何东西时不该落盘：重开仍然看得到那条记录。
        assert!(Db::open(&dir).unwrap().is_ignored("D:/Music", "A/x.flac"));
        assert_eq!(db.unignore_prefix("D:/Music", " A/ "), 1, "sub 两端空白与斜杠要归一");
        // 真摘掉时必须落盘，否则下次扫描又把这批目录当「用户手动移除」跳过。
        assert!(!Db::open(&dir).unwrap().is_ignored("D:/Music", "A/x.flac"));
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

    /// 在线虚拟曲目不许被 `prune` 当成本地文件消失删掉。
    ///
    /// **事故（2026-12-15，NAS 192.168.150.100 /opt/tingyu/data）**：从备份恢复的
    /// Go 时代 library.json 里有 22 条在线曲目（`path`/`relPath` 均为空、id 形如
    /// `on63687192abcf49`）。启动并扫描一次后 tracks 变成 0 —— 旧 `prune` 只看
    /// `track_key(root, rel_path)` 是否在 seen 里，而 `track_key("","")` 永远不在，
    /// 于是每扫一次删一次；歌单「同花顺进行曲」的 22 个 trackId 与历史 500 条
    /// 全部悬空。对齐 Go `scan.go:438-455`（`if t.OnlineSource != "" { continue }`）。
    #[test]
    fn prune_keeps_online_tracks() {
        let dir = tmpdir("prune-online");
        let db = Db::open(&dir).unwrap();
        // 2 条本地：one 被扫到，two 的本地文件确实没了 → 应当被删。
        db.upsert_track(track("a", "X", "A", "One", 100));
        db.upsert_track(track("b", "X", "A", "Two", 100));
        // 3 条在线虚拟曲目：path / rel_path 全空，靠源站 source+id 生存。
        let mut on_netease = track("on63687192abcf49", "DJ筱轩", "在线", "游京", 200);
        on_netease.path.clear();
        on_netease.rel_path.clear();
        on_netease.online_source = "netease".into();
        on_netease.online_id = "63687192".into();
        db.upsert_track(on_netease);

        // Go 早期版本落盘的在线曲目可能没写 onlineSource，只有空 path ——
        // 同样不许当成本地文件删除（`track_key("","")` 不在 seen 是老 bug 的触发点）。
        let mut on_legacy = track("on9ac1f0b7d2e34566", "某歌手", "在线", "某歌", 180);
        on_legacy.path.clear();
        on_legacy.rel_path.clear();
        db.upsert_track(on_legacy);

        let mut on_kuwo = track("onf0c3e5d7a1b24980", "酷我歌手", "在线", "另一首", 210);
        on_kuwo.path.clear();
        on_kuwo.rel_path.clear();
        on_kuwo.online_source = "kuwo".into();
        on_kuwo.online_id = "F001".into();
        db.upsert_track(on_kuwo);
        db.reindex();

        let mut seen = HashSet::new();
        seen.insert(track_key("D:/Music", "A/One.flac"));
        assert_eq!(db.prune(&seen), 1, "只该删掉本地消失的那 1 条");

        let mut ids: Vec<String> = db.tracks().iter().map(|t| t.id.clone()).collect();
        ids.sort();
        assert_eq!(
            ids,
            vec![
                "a".to_string(),
                "on63687192abcf49".to_string(),
                "on9ac1f0b7d2e34566".to_string(),
                "onf0c3e5d7a1b24980".to_string(),
            ],
            "在线曲目必须原样保留，悬空的歌单/历史才回得来"
        );
        // 索引也得跟着活着：歌单要按 id 反查得到。
        assert!(db.track("on63687192abcf49").is_some());
        assert!(db.track("on9ac1f0b7d2e34566").is_some());
        assert!(db.track("b").is_none());
    }

    #[test]
    fn broken_legacy_json_falls_back_to_bak_before_migration() {
        let dir = tmpdir("broken");
        let backup = Persisted {
            tracks: vec![track("a", "X", "A", "One", 100)],
            ..Default::default()
        };
        fs::write(dir.join(format!("{DB_FILE}.bak")), serde_json::to_vec(&backup).unwrap()).unwrap();
        fs::write(dir.join(DB_FILE), b"{ not json").unwrap();
        let db = Db::open(&dir).unwrap();
        assert_eq!(db.tracks().len(), 1, "首次迁移应从旧 .bak 恢复");
        assert!(db.track("a").is_some());
        assert!(dir.join(SQLITE_FILE).is_file(), "迁移后应生成 SQLite 主库");
    }

    #[test]
    fn missing_legacy_main_recovers_from_bak_before_migration() {
        let dir = tmpdir("missing-main");
        let backup = Persisted {
            tracks: vec![track("a", "X", "A", "One", 100)],
            ..Default::default()
        };
        fs::write(dir.join(format!("{DB_FILE}.bak")), serde_json::to_vec(&backup).unwrap()).unwrap();
        let db = Db::open(&dir).expect("旧主文件缺失时应从 .bak 迁移");
        assert_eq!(db.tracks().len(), 1, "恢复的是旧 .bak 完整快照");
        assert!(db.track("a").is_some());
        assert!(dir.join(SQLITE_FILE).is_file());
    }

    #[test]
    fn set_settings_only_reindexes_when_dedupe_changes() {
        let dir = tmpdir("settings-reindex");
        let db = Db::open(&dir).unwrap();
        let g0 = db.generation();
        let mut s = db.settings();
        s.scan_interval = "60m".into();
        db.set_settings(s);
        assert_eq!(db.generation(), g0, "无关设置不应重建曲库索引");

        let mut s2 = db.settings();
        s2.dedupe = !s2.dedupe;
        db.set_settings(s2);
        assert_ne!(db.generation(), g0, "dedupe 变化必须重建索引");
    }

    #[test]
    fn deferred_batch_remove_then_reindex_is_consistent() {
        let dir = tmpdir("batch-remove");
        let db = Db::open(&dir).unwrap();
        for (id, title) in [("t1", "One"), ("t2", "Two"), ("t3", "Three")] {
            db.upsert_track(track(id, "X", "A", title, 100));
        }
        db.reindex_and_save();
        let removed = db.remove_tracks_deferred(&["t2".into(), "t3".into(), "missing".into()]);
        assert_eq!(removed, 2);
        db.reindex_and_save();
        assert!(db.track("t1").is_some());
        assert!(db.track("t2").is_none());
        assert_eq!(db.tracks().len(), 1);
        assert_eq!(db.albums()[0].track_count, 1);
    }

    /// 目录里有没有 `library.json.broken-*`（有就说明整库被判不可读过一次）。
    fn has_broken(dir: &Path) -> bool {
        let head = format!("{DB_FILE}.broken-");
        fs::read_dir(dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .any(|e| e.file_name().to_string_lossy().starts_with(&head))
            })
            .unwrap_or(false)
    }

    /// 宽容加载：缺可选字段不该让整库不可读。
    ///
    /// 现实触发点：手写/老工具写入的 `library.json` 少了 `albumId`、`artistId`
    /// 之类的字段，旧实现直接判解析失败 → 原文另存 `.broken-*` → 退回旧 `.bak`
    /// （少几十首新曲）或空库（首次升级没有 `.bak`）。用户看到的就是「曲库没了」。
    #[test]
    fn tolerant_load_keeps_tracks_when_optional_fields_missing() {
        let dir = tmpdir("tolerant-missing");
        // 三条曲目都缺 albumId / artistId / genre / lyricPath / addedAt / size / mtime …
        let json = r#"{
          "version": 1,
          "settings": { "transcodeBitrate": "192k" },
          "tracks": [
            {"id":"t1","path":"D:/Music/A/1.flac","root":"D:/Music","relPath":"A/1.flac","title":"一","artist":"X","albumArtist":"X","album":"A","duration":100,"format":"flac"},
            {"id":"t2","path":"D:/Music/A/2.flac","root":"D:/Music","relPath":"A/2.flac","title":"二","artist":"X","album":"A","duration":120},
            {"id":"t3","path":"D:/Music/A/3.flac","root":"D:/Music","relPath":"A/3.flac","title":"三","artist":"Y","album":"B","duration":140}
          ]
        }"#;
        fs::write(dir.join(DB_FILE), json.as_bytes()).unwrap();

        let db = Db::open(&dir).expect("缺可选字段不该让 Db::open 失败");
        assert_eq!(db.tracks().len(), 3, "曲目数量要与原文一致，不能退回空库");
        assert!(!has_broken(&dir), "不该把可读的库另存成 .broken-*");
        // 缺的字段按零值补上，reindex 会把派生字段算出来。
        let t = db.track("t2").expect("t2 应可读");
        assert_eq!(t.genre, "");
        assert_eq!(t.year, 0);
        assert_eq!(t.album_artist, "", "缺失的 albumArtist 落成空串");
        assert!(!t.album_id.is_empty(), "reindex 应把派生 albumId 算出来");

        // 落盘后字段被补全（客户端下次读到的就是完整形状）。
        db.reindex_and_save();
        let saved = String::from_utf8(db.export_json_bytes().unwrap()).unwrap();
        assert!(saved.contains("\"albumId\""), "落盘要补全 albumId：{saved}");
        assert!(saved.contains("\"artistId\""), "落盘要补全 artistId：{saved}");
        assert!(saved.contains("\"genre\""), "落盘要补全 genre：{saved}");
    }

    /// 显式 `null` 也算「没填」，不能整库失败。
    ///
    /// `#[serde(default)]` 只覆盖「键缺失」，对 `null` 不生效；而 `null` 是会真的
    /// 出现的（手写、脚本、降级写）。这里把顶层集合字段全写成 `null` 压一遍。
    #[test]
    fn null_collections_load_as_empty_not_broken() {
        let dir = tmpdir("tolerant-null");
        let json = r#"{
          "version": 1,
          "roots": null,
          "tracks": null,
          "users": null,
          "tokens": null,
          "playlists": null,
          "favorites": null,
          "favoritesByUser": null,
          "history": null,
          "downloads": null,
          "pending": null,
          "settings": null,
          "ignored": null,
          "lastScan": null,
          "onlineRefs": null
        }"#;
        fs::write(dir.join(DB_FILE), json.as_bytes()).unwrap();

        let db = Db::open(&dir).expect("显式 null 不该让 Db::open 失败");
        assert_eq!(db.tracks().len(), 0);
        assert!(db.roots().is_empty());
        assert!(db.playlists().is_empty());
        assert_eq!(db.settings().scan_interval, "0", "null 的 settings 要回到默认值");
        assert!(!has_broken(&dir), "不该把顶层 null 的库另存成 .broken-*");
    }

    /// `settings` 是**对象**、但里面某个集合字段是 `null` —— 2026-12-15 NAS 首启事故的形状。
    ///
    /// Go 侧 `crossOrder` / `scrapeFields` 是 nil 切片时写成 `null` 而不是 `[]`；
    /// `#[serde(default)]` 只覆盖「键缺失」，对显式 null 不生效，于是整份 library.json
    /// 判成不可读：原文另存 `.broken-*`、退回空库，歌单/收藏/历史/设置一次性丢光。
    #[test]
    fn null_inside_settings_does_not_break_the_whole_library() {
        let dir = tmpdir("tolerant-null-in-settings");
        let json = r#"{
          "version": 1,
          "tracks": [
            {"id":"t1","path":"/music/A/1.flac","root":"/music","relPath":"A/1.flac","title":"一","artist":"X","album":"A","duration":100,"format":"flac"}
          ],
          "playlists": [{"id":"p1","name":"我的歌单","trackIds":["t1"]}],
          "history": [{"trackId":"t1","at":1790000000,"source":"web","user":"admin"}],
          "settings": {
            "scanInterval": "15m",
            "crossOrder": null,
            "scrapeFields": null,
            "preferFormat": "flac"
          }
        }"#;
        fs::write(dir.join(DB_FILE), json.as_bytes()).unwrap();

        let db = Db::open(&dir).expect("settings 里的 null 集合字段不该让整库不可读");
        assert_eq!(db.tracks().len(), 1, "曲目不能丢");
        assert_eq!(db.playlists().len(), 1, "歌单不能丢");
        let s = db.settings();
        // null 先落成空集合，再由 sanitize_settings 补成默认顺序 / 默认字段集，
        // 所以这里断言的是「空值被当成没填，走默认」而不是「保持空」。
        assert_eq!(
            s.cross_order,
            crate::infra::settings_defaults::DEFAULT_CROSS_ORDER
                .iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>(),
            "null 的 crossOrder 应按默认顺序填回"
        );
        // scrapeFields 的「空」是合法状态（空 = 按默认 6 项刮削，见 settings_defaults 的断言），
        // 所以这里只要求它没把整库打挂，不要求被填成非空。
        let _ = &s.scrape_fields;
        assert_eq!(s.scan_interval, "15m", "同一对象里的其它字段要保住");
        assert!(!has_broken(&dir), "不该把可读的库另存成 .broken-*");
    }

    /// 一条「已下载到本地」的曲目：没有 online 字段，只有 path。
    fn local_track(id: &str, title: &str, artist: &str) -> Track {
        let mut t = track(id, artist, "下载", title, 180);
        t.path = format!("D:/Music/下载/{title}.mp3");
        t.format = "mp3".into();
        t
    }

    /// 一条在线虚拟曲目：只有 source/id，没有本地文件。
    fn virtual_track(id: &str, source: &str, oid: &str, title: &str, artist: &str) -> Track {
        let mut t = track(id, artist, "", title, 180);
        t.path.clear();
        t.root.clear();
        t.rel_path.clear();
        t.format = "mp3".into();
        t.online_source = source.into();
        t.online_id = oid.into();
        t
    }

    #[test]
    fn online_ref_set_then_lookup() {
        let dir = tmpdir("onref");
        let db = Db::open(&dir).unwrap();
        let local = local_track("t-local", "夜曲", "周杰伦");
        db.upsert_track(local.clone());
        db.reindex();

        // 源/id 的大小写与空白都不影响命中（与 Go 版 onlineRefKey 一致）。
        assert!(db.set_online_ref("Netease", " 1001 ", &local.path));
        let got = db.local_track_for_online("netease", "1001").expect("应命中本地曲目");
        assert_eq!(got.id, "t-local");
        // 重复写同一个值不再落盘。
        assert!(!db.set_online_ref("netease", "1001", &local.path));
        // 文件路径变了要更新。
        assert!(db.set_online_ref("netease", "1001", "D:/Music/下载/夜曲-2.mp3"));
        assert!(
            db.local_track_for_online("netease", "1001").is_none(),
            "旧曲目的 path 已不匹配，必须查不到（不能放错歌）"
        );
    }

    #[test]
    fn online_ref_absent_returns_none() {
        let dir = tmpdir("onref-none");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(local_track("t-local", "夜曲", "周杰伦"));
        db.reindex();
        assert!(db.local_track_for_online("netease", "1001").is_none());
        // 空 source/id 不收：写了也读不回来。
        assert!(!db.set_online_ref("", "1001", "D:/Music/下载/夜曲.mp3"));
        assert!(!db.set_online_ref("netease", "  ", "D:/Music/下载/夜曲.mp3"));
        assert!(db.local_track_for_online("netease", "1001").is_none());
    }

    #[test]
    fn backfill_online_refs_is_idempotent() {
        let dir = tmpdir("onref-backfill");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(local_track("t-local", "弱水三千 (0.8xDJ版)", "某歌手"));
        // 全角括号 + 多余空白的在线标题也应配上（refMatchKey 归一）。
        db.upsert_track(virtual_track("on-v1", "netease", "2614435703", "弱水三千（0.8xDJ版）", "某歌手"));
        // 同一标题+歌手命中两首本地文件 → 有歧义，必须跳过。
        db.upsert_track(local_track("t-amb1", "同名歌", "X"));
        db.upsert_track(local_track("t-amb2", "同名歌", "X"));
        db.upsert_track(virtual_track("on-v2", "netease", "999", "同名歌", "X"));
        db.reindex();

        assert_eq!(db.backfill_online_refs(), 1);
        let first = db.local_track_for_online("netease", "2614435703");
        assert_eq!(first.as_ref().map(|t| t.id.as_str()), Some("t-local"));
        assert!(db.local_track_for_online("netease", "999").is_none());

        // 连跑两次结果一致：第二次没有新补的，映射也不变。
        assert_eq!(db.backfill_online_refs(), 0);
        let second = db.local_track_for_online("netease", "2614435703");
        assert_eq!(second.map(|t| t.id), first.map(|t| t.id));
    }

    #[test]
    fn online_ref_survives_reopen() {
        let dir = tmpdir("onref-reopen");
        {
            let db = Db::open(&dir).unwrap();
            let local = local_track("t-local", "夜曲", "周杰伦");
            db.upsert_track(local.clone());
            db.reindex_and_save();
            assert!(db.set_online_ref("netease", "1001", &local.path));
            assert!(dir.join(SQLITE_FILE).exists());
        }
        // 同一临时库 reopen：映射与曲目都还在（落盘靠 set_online_ref 里那次 save）。
        let db2 = Db::open(&dir).unwrap();
        assert_eq!(
            db2.online_ref("netease", "1001").as_deref(),
            Some("D:/Music/下载/夜曲.mp3")
        );
        let got = db2.local_track_for_online("netease", "1001").expect("重组后仍应命中");
        assert_eq!(got.id, "t-local");
    }

    /// t127：同一首 3 秒内的连续请求只算 1 次（拖进度条会连打 `/api/stream`），
    /// 过了窗口才算下一次；统计落盘后重启仍在，且老库（没有 `playStats` 键）
    /// 照常能开——这条同时守着「不用迁移脚本」这个前提。
    #[test]
    fn play_stats_dedupe_and_persist() {
        let dir = tmpdir("play-stats");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(track("a", "艺人", "专辑", "歌", 200));
        db.reindex_and_save();

        // 0s / 1s / 2s 三次请求相距都 < 3s，只算第一下。
        assert!(db.record_play("a", 1_000, 3), "第一次播放要计");
        assert!(!db.record_play("a", 1_001, 3), "1 秒后重复不该再计");
        assert!(!db.record_play("a", 1_002, 3), "2 秒后重复不该再计");
        let st = db.play_stat("a").expect("应有一条统计");
        assert_eq!(st.plays, 1, "4 次请求里只有 1 次进窗口");
        assert_eq!(st.last_played_at, 1_000, "被去重时 lastPlayedAt 不动");

        // 距上次满 3 秒 → 算新的一次。
        assert!(db.record_play("a", 1_005, 3), "满 3 秒该计第二次");
        let st = db.play_stat("a").expect("应有一条统计");
        assert_eq!(st.plays, 2);
        assert_eq!(st.last_played_at, 1_005, "lastPlayedAt 跟最后一次走");

        // 重启后仍在：`playStats` 落盘了，老库缺这个键也不影响打开。
        db.flush();
        drop(db);
        let db2 = Db::open(&dir).unwrap();
        assert_eq!(db2.play_stat("a").map(|s| s.plays), Some(2), "重启后 plays 不丢");
        let all = db2.play_stats();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, "a");

        // 删曲目连带删统计：否则重启后会留一行读不到曲目的孤儿统计。
        assert!(db2.remove_play_stat("a"));
        assert!(db2.play_stat("a").is_none());
        assert!(Db::open(&dir).unwrap().play_stat("a").is_none(), "删除也要落盘");
        assert!(!db2.remove_play_stat("a"), "删第二次返回 false");
    }

    /// `plays24h` 走小时桶：窗口外的桶不计数，且桶数量有上限（不能随播放次数无限长）。
    #[test]
    fn plays24h_uses_rolling_hour_buckets() {
        let dir = tmpdir("play-hours");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(track("a", "艺人", "专辑", "歌", 200));
        db.reindex_and_save();

        // 固定时刻只用来构造相对距离，不依赖真实时钟。
        let now = 1_700_000_000_i64;
        // 同一小时播 2 次（相距 >3s 才算两次，这里隔 10s）。
        assert!(db.record_play("a", now, 3));
        assert!(db.record_play("a", now + 10, 3));
        assert_eq!(db.plays_last_24h(now + 10), 2, "当前小时算在窗口内");

        // 30 小时后再播：新桶入窗，30 小时前的旧桶已经出窗。
        assert!(db.record_play("a", now + 30 * 3600, 3));
        assert_eq!(db.plays_last_24h(now + 30 * 3600), 1, "30 小时前的桶已出窗");

        // 再往后 15 小时：连 48 小时滚动窗口都待不住的桶要被裁掉。
        assert!(db.record_play("a", now + 45 * 3600, 3));
        let kept = db.read().data.play_hours.len();
        assert!(kept <= 48, "小时桶个数有上限（实际 {kept}）");
        // 此刻 24 小时窗口回溯到 `now+21h`，所以 `now+30h` 那一次**仍在窗口内**，
        // 只有 `now` 那一小时（2 次）出窗 —— 计数 2 才是对的。
        assert_eq!(db.plays_last_24h(now + 45 * 3600), 2, "窗口是滚动的，不是'只看最新一次'");
        // 累计口径不受窗口影响。
        assert_eq!(db.play_stat("a").map(|s| s.plays), Some(4));
    }

    /// 批量历史曲目：一次解析成完整 Track，顺序/重复/用户过滤与 `history()` 一致，
    /// 已从库中删除的曲目跳过，limit 截断在「取到 N 首曲目」而不是「扫过 N 条记录」。
    #[test]
    fn history_tracks_resolves_order_duplicates_and_skips_missing() {
        let dir = tmpdir("hist-tracks");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(track("a", "甲", "专辑", "一", 100));
        db.upsert_track(track("b", "乙", "专辑", "二", 100));
        let mk = |id: &str, user: &str, at: i64| HistoryEntry {
            track_id: id.into(),
            at,
            source: "web".into(),
            user: user.into(),
            ..Default::default()
        };
        db.add_history(mk("a", "admin", 1));
        db.add_history(mk("b", "admin", 2));
        db.add_history(mk("a", "admin", 3));
        db.add_history(mk("b", "guest", 4));
        db.add_history(mk("gone", "admin", 5));

        let ids = |v: Vec<Track>| v.into_iter().map(|t| t.id).collect::<Vec<_>>();
        // 同一首只保留最近一次（最近播放页不应出现重复行）。
        assert_eq!(ids(db.history_tracks("admin", 10)), vec!["a", "b"]);
        assert_eq!(ids(db.history_tracks("guest", 10)), vec!["b"]);
        assert_eq!(ids(db.history_tracks("admin", 2)), vec!["a", "b"]);
        assert!(db.history_tracks("admin", 0).is_empty());
        // 空用户 = 不过滤（与 history() 的约定一致）。
        assert_eq!(ids(db.history_tracks("", 10)), vec!["b", "a"]);
        // 顺序与逐条接口完全一致。
        let entry_ids: Vec<String> = db
            .history("admin", 10)
            .into_iter()
            .map(|h| h.track_id)
            .filter(|id| id != "gone")
            .collect();
        assert_eq!(entry_ids, vec!["a", "b", "a"]);
        // 完整 Track（不是只有 id）。
        let first = db.history_tracks("admin", 1);
        assert_eq!(first[0].title, "一");
        assert_eq!(first[0].artist, "甲");
    }

    /// 高频写入走合并落盘：不显式 flush 时，Drop 也必须把历史和播放统计写完。
    #[test]
    fn deferred_history_and_play_flush_on_drop() {
        let dir = tmpdir("deferred-drop");
        {
            let db = Db::open(&dir).unwrap();
            db.upsert_track(track("a", "艺人", "专辑", "歌", 200));
            db.reindex_and_save();
            db.add_history(HistoryEntry {
                track_id: "a".into(),
                at: 10,
                source: "web".into(),
                user: "admin".into(),
                ..Default::default()
            });
            assert!(db.record_play("a", 1_000, 3));
            assert!(db.record_play("a", 1_005, 3));
            // db 在这里 Drop；后台写者应停止前把 dirty 状态落盘。
        }
        let db2 = Db::open(&dir).unwrap();
        assert_eq!(db2.history("admin", 10).len(), 1);
        assert_eq!(db2.play_stat("a").map(|s| s.plays), Some(2));
    }

    /// 播放活动与曲库一起持久化到 SQLite，重启后仍在。
    #[test]
    fn activity_survives_sqlite_reload() {
        let dir = tmpdir("activity-sqlite");
        {
            let db = Db::open(&dir).unwrap();
            db.upsert_track(track("a", "艺人", "专辑", "歌", 200));
            db.reindex_and_save();
            db.add_history(HistoryEntry {
                track_id: "a".into(),
                at: 10,
                source: "web".into(),
                user: "admin".into(),
                ..Default::default()
            });
            assert!(db.record_play("a", 1_000, 3));
            db.flush();
        }
        assert!(dir.join(SQLITE_FILE).is_file(), "应生成 SQLite 主库");
        let db2 = Db::open(&dir).unwrap();
        assert_eq!(db2.history("admin", 10).len(), 1);
        assert_eq!(db2.play_stat("a").map(|s| s.plays), Some(1));
        assert_eq!(db2.snapshot().tracks.len(), 1);
    }

    /// 旧库把活动字段放在 library.json：首次打开迁移进 SQLite，旧文件原样保留便于回滚。
    #[test]
    fn legacy_activity_is_migrated_on_open() {
        let dir = tmpdir("activity-migrate");
        let legacy = serde_json::json!({
            "version": 1,
            "history": [{
                "track_id": "a",
                "at": 10,
                "source": "web",
                "user": "admin"
            }],
            "playStats": {"a": {"plays": 3}},
            "playHours": [[123, 5]]
        });
        fs::write(dir.join(DB_FILE), serde_json::to_vec(&legacy).unwrap()).unwrap();

        let db = Db::open(&dir).unwrap();
        assert_eq!(db.history("admin", 10).len(), 1);
        assert_eq!(db.play_stat("a").map(|s| s.plays), Some(3));
        drop(db);

        assert!(dir.join(SQLITE_FILE).is_file(), "迁移后应生成 SQLite 主库");
        assert!(dir.join(DB_FILE).is_file(), "旧 JSON 保留用于回滚");
        let db2 = Db::open(&dir).unwrap();
        assert_eq!(db2.history("admin", 10).len(), 1);
        assert_eq!(db2.play_stat("a").map(|s| s.plays), Some(3));
        let exported: serde_json::Value = serde_json::from_slice(&db2.export_json_bytes().unwrap()).unwrap();
        assert_eq!(exported["playHours"][0][0], 123);
    }

    /// 在线虚拟曲目只在歌单/收藏里出现：不能把它的专辑/歌手塞进资料库索引，
    /// 否则侧栏/统计会冒出一堆只有一个在线歌的「专辑」。
    #[test]
    fn virtual_tracks_stay_out_of_album_and_artist_index() {
        let dir = tmpdir("virtual-index");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(local_track("t-local", "夜曲", "周杰伦"));
        db.upsert_track(virtual_track("on-v1", "netease", "2614435703", "弱水三千", "某歌手"));
        db.reindex();

        assert_eq!(db.albums().len(), 1, "只有本地曲目那一张专辑");
        assert_eq!(db.artists().len(), 1, "只有本地曲目那位歌手");
        let v = db.track("on-v1").expect("虚拟曲目本身还要保留");
        assert!(v.album_id.is_empty() && v.artist_id.is_empty());
        assert_eq!(db.albums()[0].name, "下载");
        let s = db.stats();
        assert_eq!((s.albums, s.artists), (1, 1));
    }

    /// 关闭榜单曲目入库时，统计要剔除在线虚拟曲目：曲目数、时长、格式与
    /// 专辑/歌手数都只按剩余本地曲目计算。
    #[test]
    fn stats_with_online_filters_online_tracks() {
        let dir = tmpdir("stats-online");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(local_track("t-local", "夜曲", "周杰伦"));
        db.upsert_track(local_track("t-local2", "晴天", "周杰伦"));
        db.upsert_track(virtual_track("on-v1", "netease", "2614435703", "弱水三千", "某歌手"));
        db.reindex();

        let all = db.stats();
        assert_eq!(all.tracks, 3, "默认统计包含在线虚拟曲目");
        assert_eq!((all.albums, all.artists), (1, 1));
        assert_eq!(all.duration, 540);

        let off = db.stats_with_online(false);
        assert_eq!(off.tracks, 2, "关闭时只数本地曲目");
        assert_eq!((off.albums, off.artists), (1, 1), "专辑/歌手按剩余本地曲目统计");
        assert_eq!(off.duration, 360);
        assert_eq!(off.formats.get("mp3").copied(), Some(2));

        // 库里只有在线虚拟曲目时，关闭后曲目/专辑/歌手都应归零。
        let only_online_dir = tmpdir("stats-only-online");
        let only_online = Db::open(&only_online_dir).unwrap();
        only_online.upsert_track(virtual_track(
            "on-v2",
            "netease",
            "2614435704",
            "弱水三千 2",
            "某歌手",
        ));
        only_online.reindex();
        let off = only_online.stats_with_online(false);
        assert_eq!(off.tracks, 0);
        assert_eq!((off.albums, off.artists), (0, 0));
        assert_eq!(off.duration, 0);
        assert!(off.formats.is_empty());
    }

    /// 下载落地后：本地文件继承在线来源（歌词/评论用），对应虚拟曲目隐藏，
    /// 避免首页/歌单同时出现「本地文件 + 在线虚拟条目」两份。
    #[test]
    fn downloaded_local_track_gets_origin_and_hides_virtual_duplicate() {
        let dir = tmpdir("download-origin");
        let db = Db::open(&dir).unwrap();
        let local = local_track("t-local", "晴天", "周杰伦");
        db.upsert_track(local.clone());
        assert!(db.set_online_ref("QQ", " 0039MnYb0qxYhV ", &local.path));
        let virtual_track = virtual_track("on-v1", "qq", "0039MnYb0qxYhV", "晴天", "周杰伦");
        db.upsert_track(virtual_track);
        db.reindex();

        let got = db.track("t-local").expect("本地曲目");
        assert_eq!(got.origin_source, "qq");
        assert_eq!(got.origin_id, "0039MnYb0qxYhV");
        assert!(!got.hidden);
        let v = db.track("on-v1").expect("虚拟曲目记录保留");
        assert!(v.hidden, "已下载的在线虚拟曲目应从列表隐藏");

        let hit = db.local_track_for_online("qq", "0039MnYb0qxYhV").unwrap();
        assert_eq!(hit.id, "t-local");
        assert_eq!(hit.origin_source, "qq");
        assert_eq!(hit.origin_id, "0039MnYb0qxYhV");
        assert_eq!(
            db.online_origin_for_path(&local.path),
            Some(("qq".to_string(), "0039MnYb0qxYhV".to_string()))
        );
    }

    #[test]
    fn sqlite_backup_restore_preserves_activity_when_old_snapshot_lacks_fields() {
        let dir = tmpdir("sqlite-old-backup-activity");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(track("a", "艺人", "专辑", "歌", 200));
        db.reindex_and_save();
        db.add_history(HistoryEntry {
            track_id: "a".into(),
            at: 42,
            source: "web".into(),
            user: "admin".into(),
            ..Default::default()
        });
        assert!(db.record_play("a", 1_000, 3));
        db.flush();

        // 旧版备份的 library.json 不含 history/playStats/playHours。
        let mut restored = db.tracks()[0].clone();
        restored.title = "恢复后的标题".into();
        let raw = serde_json::json!({
            "version": 1,
            "tracks": [restored],
            "playlists": [],
        });
        let raw_bytes = serde_json::to_vec(&raw).unwrap();
        let data: Persisted = serde_json::from_slice(&raw_bytes).unwrap();
        db.replace_all_from_backup(data, &raw_bytes).unwrap();

        assert_eq!(db.track("a").unwrap().title, "恢复后的标题");
        assert_eq!(db.history("admin", 10).len(), 1, "旧备份不得清空历史");
        assert_eq!(db.play_stat("a").map(|s| s.plays), Some(1), "旧备份不得清空统计");
        let exported: serde_json::Value =
            serde_json::from_slice(&db.export_json_bytes().unwrap()).unwrap();
        assert!(!exported["playHours"].as_array().unwrap().is_empty(), "旧备份不得清空时段桶");
    }

    #[test]
    fn normalize_dedupes_tracks_and_merges_duplicate_hour_buckets() {
        let dir = tmpdir("sqlite-normalize-duplicates");
        let db = Db::open(&dir).unwrap();
        let mut old = track("dup", "X", "A", "旧标题", 100);
        old.title = "旧标题".into();
        let mut new = track("dup", "X", "A", "新标题", 100);
        new.title = "新标题".into();
        db.replace_all(Persisted {
            version: 1,
            tracks: vec![old, new],
            play_hours: vec![(1, 2), (1, 3), (2, 4)],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(db.tracks().len(), 1, "重复 id 必须折叠，不能静默丢最后一条");
        assert_eq!(db.track("dup").unwrap().title, "新标题");
        let exported: serde_json::Value =
            serde_json::from_slice(&db.export_json_bytes().unwrap()).unwrap();
        assert_eq!(exported["playHours"], serde_json::json!([[1, 5], [2, 4]]));
    }
}
