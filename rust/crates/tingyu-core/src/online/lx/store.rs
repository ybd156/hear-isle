//! LX 脚本库：索引 + 脚本文件的本地持久化。
//!
//! 磁盘布局（与原版一致，方便用户直接看/手工放脚本）：
//! ```text
//! <data>/lx/index.json        索引（元信息、启用开关、排序、成功率）
//! <data>/lx/scripts/<id>.js   脚本正文，文件名即 id
//! ```
//!
//! 设计要点：
//! * 写盘一律「原子替换」——脚本库是用户资产，半截 JSON 会让整库读不出来。
//! * 内存态与磁盘态要么一起变，要么都不变：每次改动失败都回滚内存。
//! * 排序权 `lx_before` 用「成功率优先、再按用户排序、再按加入时间」，
//!   坏脚本会自己沉到后面，用户不需要手工调整。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::infra::atomicfile::write_file_atomic;
use crate::online::error::{ErrKind, OnlineError, OnlineResult};

use super::types::{source_key, ScriptDecl, ScriptSource, SOURCE_KEYS};

const INDEX_FILE: &str = "index.json";
const SCRIPTS_DIR: &str = "scripts";
/// 连续失败这么多次且从未成功过，视为坏脚本。
const DEAD_FAILS: i64 = 20;
/// 「最近坏过」的时间窗：6 小时。
const DEAD_WINDOW_SECS: i64 = 6 * 3600;

/// 单个源上的成功率统计。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LxStat {
    #[serde(default)]
    pub ok: i64,
    #[serde(default)]
    pub fail: i64,
    /// 最后一次更新的 unix 秒。
    #[serde(default)]
    pub at: i64,
}

impl LxStat {
    /// 平滑成功率：新脚本按 1/2 起步，避免一次失败就被判死。
    pub fn rate(&self) -> f64 {
        (self.ok as f64 + 1.0) / (self.ok as f64 + self.fail as f64 + 2.0)
    }

    pub fn total(&self) -> i64 {
        self.ok + self.fail
    }
}

/// 库里的一个脚本。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptEntry {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub homepage: String,
    /// 脚本声明的源（key → 声明）。
    #[serde(default)]
    pub sources: BTreeMap<String, ScriptSource>,
    /// 每个源是否启用。
    #[serde(default)]
    pub enabled: BTreeMap<String, bool>,
    /// 每个源的排序权（小的优先）。
    #[serde(default)]
    pub rank: BTreeMap<String, i32>,
    #[serde(default)]
    pub stats: BTreeMap<String, LxStat>,
    #[serde(default)]
    pub added_at: i64,
    #[serde(default)]
    pub mtime: i64,
    #[serde(default)]
    pub size: i64,
}

impl ScriptEntry {
    /// 补齐 5 个源 key，让「没声明的源」也有确定的 false/0 语义。
    pub fn normalize(&mut self) {
        for key in SOURCE_KEYS {
            self.enabled.entry(key.to_string()).or_insert(false);
            self.rank.entry(key.to_string()).or_insert(0);
            self.stats.entry(key.to_string()).or_default();
        }
    }

    pub fn is_enabled(&self, source: &str) -> bool {
        self.enabled.get(source).copied().unwrap_or(false)
    }

    pub fn rank_of(&self, source: &str) -> i32 {
        self.rank.get(source).copied().unwrap_or(0)
    }

    pub fn stat_of(&self, source: &str) -> LxStat {
        self.stats.get(source).copied().unwrap_or_default()
    }

    /// 声明了 musicUrl 的源。
    pub fn music_url_sources(&self) -> Vec<String> {
        self.sources
            .iter()
            .filter(|(_, s)| s.supports(super::types::LxAction::MusicUrl))
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// 在某个源上「最近一直失败、从没成功」——临时跳过，但不永久禁用。
    pub fn dead_recent(&self, source: &str, now: i64) -> bool {
        let st = self.stat_of(source);
        if st.ok != 0 || st.fail < DEAD_FAILS || st.at == 0 {
            return false;
        }
        now - st.at < DEAD_WINDOW_SECS
    }
}

/// 索引文件外壳。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct IndexFile {
    #[serde(default = "one")]
    version: i32,
    #[serde(default)]
    scripts: Vec<ScriptEntry>,
}

fn one() -> i32 {
    1
}

/// 一个可用的脚本（解析链只关心这三个字段）。
#[derive(Debug, Clone)]
pub struct EnabledScript {
    pub id: String,
    pub name: String,
    pub path: String,
    pub rank: i32,
    pub rate: f64,
}

/// 脚本库。
pub struct LxStore {
    dir: PathBuf,
    state: RwLock<Vec<ScriptEntry>>,
}

impl LxStore {
    /// 打开（或初始化）一个库目录。
    pub fn open(dir: impl AsRef<Path>) -> OnlineResult<LxStore> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(dir.join(SCRIPTS_DIR))
            .map_err(|e| OnlineError::internal(format!("创建 LX 目录失败：{e}")))?;
        let mut scripts = Vec::new();
        let index = dir.join(INDEX_FILE);
        if index.exists() {
            let raw = fs::read_to_string(&index)
                .map_err(|e| OnlineError::internal(format!("读取 LX 索引失败：{e}")))?;
            let parsed: IndexFile = serde_json::from_str(&raw).map_err(|e| {
                OnlineError::internal(format!("LX 索引格式损坏（{index:?}）：{e}"))
            })?;
            scripts = parsed.scripts;
            for s in scripts.iter_mut() {
                s.normalize();
            }
        }
        Ok(LxStore {
            dir,
            state: RwLock::new(scripts),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn index_path(&self) -> PathBuf {
        self.dir.join(INDEX_FILE)
    }

    pub fn script_path(&self, id: &str) -> PathBuf {
        self.dir.join(SCRIPTS_DIR).join(format!("{id}.js"))
    }

    fn read(&self) -> OnlineResult<std::sync::RwLockReadGuard<'_, Vec<ScriptEntry>>> {
        self.state
            .read()
            .map_err(|_| OnlineError::internal("LX 库锁中毒"))
    }

    fn write(&self) -> OnlineResult<std::sync::RwLockWriteGuard<'_, Vec<ScriptEntry>>> {
        self.state
            .write()
            .map_err(|_| OnlineError::internal("LX 库锁中毒"))
    }

    /// 全部脚本，按「先加入的在前」。
    pub fn list(&self) -> OnlineResult<Vec<ScriptEntry>> {
        let mut out = self.read()?.clone();
        out.sort_by(|a, b| b.added_at.cmp(&a.added_at).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    pub fn get(&self, id: &str) -> OnlineResult<Option<ScriptEntry>> {
        let id = id.trim();
        Ok(self.read()?.iter().find(|s| s.id == id).cloned())
    }

    /// 新增脚本。
    ///
    /// `decl` 是宿主 `/list` 探到的声明（可以为 None —— 探不到也能存，
    /// 只是不知道该在哪些源上启用）。
    pub fn add(
        &self,
        content: &str,
        name_hint: Option<&str>,
        decl: Option<&ScriptDecl>,
    ) -> OnlineResult<ScriptEntry> {
        let content = content.trim();
        if content.is_empty() {
            return Err(OnlineError::new(ErrKind::Validation, "脚本内容为空"));
        }
        let now = now_secs();
        let mut entry = ScriptEntry {
            id: new_id(),
            added_at: now,
            mtime: now,
            size: content.len() as i64,
            ..Default::default()
        };
        if let Some(d) = decl {
            entry.sources = d.sources.clone();
            if let Some(meta) = &d.meta {
                entry.name = meta.name.trim().to_string();
                entry.version = meta.version.trim().to_string();
                entry.author = meta.author.trim().to_string();
                entry.description = meta.description.trim().to_string();
                entry.homepage = meta.homepage.trim().to_string();
            }
        }
        if entry.name.is_empty() {
            entry.name = name_hint.unwrap_or("").trim().to_string();
        }
        if entry.name.is_empty() {
            entry.name = entry.id.clone();
        }
        entry.normalize();

        // 先写脚本文件（写不成就不进索引）
        let path = self.script_path(&entry.id);
        fs::write(&path, content.as_bytes())
            .map_err(|e| OnlineError::internal(format!("写入脚本失败：{e}")))?;

        let saved = {
            let mut guard = self.write()?;
            guard.push(entry.clone());
            if let Err(e) = self.save_locked(&guard) {
                guard.pop();
                let _ = fs::remove_file(&path);
                return Err(e);
            }
            entry
        };
        Ok(saved)
    }

    /// 删除脚本（索引与文件一起）。
    pub fn delete(&self, id: &str) -> OnlineResult<()> {
        let id = id.trim().to_string();
        let mut guard = self.write()?;
        let idx = guard
            .iter()
            .position(|s| s.id == id)
            .ok_or_else(|| OnlineError::not_found(format!("脚本 {id} 不存在")))?;
        let removed = guard.remove(idx);
        if let Err(e) = self.save_locked(&guard) {
            guard.insert(idx, removed);
            return Err(e);
        }
        let _ = fs::remove_file(self.script_path(&id));
        Ok(())
    }

    /// 开关某个源。
    pub fn set_enabled(&self, id: &str, source: &str, on: bool) -> OnlineResult<ScriptEntry> {
        let key = source_key(source)
            .ok_or_else(|| OnlineError::new(ErrKind::Validation, format!("未知源 {source}")))?;
        let mut guard = self.write()?;
        let idx = guard
            .iter()
            .position(|s| s.id == id.trim())
            .ok_or_else(|| OnlineError::not_found(format!("脚本 {} 不存在", id.trim())))?;
        let snapshot = guard[idx].clone();
        // 排名要在拿可变借用之前算好：next_rank 需要读整张表。
        let next = if on && snapshot.rank_of(key) <= 0 {
            Some(next_rank(&guard, key, snapshot.id.as_str()))
        } else {
            None
        };
        {
            let entry = &mut guard[idx];
            entry.normalize();
            entry.enabled.insert(key.to_string(), on);
            if let Some(next) = next {
                entry.rank.insert(key.to_string(), next);
            }
        }
        if let Err(e) = self.save_locked(&guard) {
            guard[idx] = snapshot;
            return Err(e);
        }
        Ok(guard[idx].clone())
    }

    /// 某个源上启用中的脚本，按 `lx_before` 排好序；文件缺失的跳过。
    pub fn enabled_for(&self, source: &str) -> OnlineResult<Vec<EnabledScript>> {
        let key = source_key(source).unwrap_or(source);
        let guard = self.read()?;
        let mut out: Vec<(EnabledScript, &ScriptEntry)> = Vec::new();
        for entry in guard.iter() {
            if !entry.is_enabled(key) {
                continue;
            }
            let path = self.script_path(&entry.id);
            if !path.exists() {
                continue;
            }
            out.push((
                EnabledScript {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    path: path.to_string_lossy().to_string(),
                    rank: entry.rank_of(key),
                    rate: entry.stat_of(key).rate(),
                },
                entry,
            ));
        }
        out.sort_by(|(a, ea), (b, eb)| before(ea, eb, key, a, b));
        Ok(out.into_iter().map(|(s, _)| s).collect())
    }

    /// 重排某个源上的脚本顺序（`ids` 之外的一律排到后面）。
    ///
    /// 重排会**清空该源的成功率统计**：用户手工调序等于宣布「以我的顺序为准」，
    /// 留着旧统计会让新顺序立刻被旧成功率打乱。
    pub fn set_order(&self, source: &str, ids: &[String]) -> OnlineResult<Vec<ScriptEntry>> {
        let key = source_key(source)
            .ok_or_else(|| OnlineError::new(ErrKind::Validation, format!("未知源 {source}")))?;
        let mut guard = self.write()?;
        let snapshot = guard.clone();

        let mut wanted: Vec<String> = Vec::new();
        for raw in ids {
            let id = raw.trim().to_string();
            if id.is_empty() || wanted.contains(&id) {
                continue;
            }
            let entry = guard
                .iter()
                .find(|s| s.id == id)
                .ok_or_else(|| OnlineError::not_found(format!("脚本 {id} 不存在")))?;
            if !entry.is_enabled(key) {
                return Err(OnlineError::new(
                    ErrKind::Validation,
                    format!("脚本 {id} 在 {key} 上未启用，不能参与排序"),
                ));
            }
            wanted.push(id);
        }

        // 先按用户给的顺序排，未列出的按原有 lx_before 接在后面
        let mut rest: Vec<ScriptEntry> = guard
            .iter()
            .filter(|s| s.is_enabled(key) && !wanted.contains(&s.id))
            .cloned()
            .collect();
        rest.sort_by(|a, b| {
            let ea = EnabledScript {
                id: a.id.clone(),
                name: a.name.clone(),
                path: String::new(),
                rank: a.rank_of(key),
                rate: a.stat_of(key).rate(),
            };
            let eb = EnabledScript {
                id: b.id.clone(),
                name: b.name.clone(),
                path: String::new(),
                rank: b.rank_of(key),
                rate: b.stat_of(key).rate(),
            };
            before(a, b, key, &ea, &eb)
        });
        let tail: Vec<String> = rest.into_iter().map(|s| s.id).collect();
        wanted.extend(tail);

        for (i, id) in wanted.iter().enumerate() {
            if let Some(entry) = guard.iter_mut().find(|s| &s.id == id) {
                entry.rank.insert(key.to_string(), (i + 1) as i32);
                entry.stats.insert(key.to_string(), LxStat::default());
            }
        }
        if let Err(e) = self.save_locked(&guard) {
            *guard = snapshot;
            return Err(e);
        }
        let mut out = guard.clone();
        out.retain(|s| s.is_enabled(key));
        out.sort_by_key(|s| s.rank_of(key));
        Ok(out)
    }

    /// 记一次成功/失败（写盘失败只记日志，不影响本次播放）。
    pub fn record_result(&self, id: &str, source: &str, ok: bool) {
        let key = match source_key(source) {
            Some(k) => k,
            None => return,
        };
        let mut guard = match self.write() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(entry) = guard.iter_mut().find(|s| s.id == id.trim()) else {
            return;
        };
        let mut st = entry.stat_of(key);
        if ok {
            st.ok += 1;
        } else {
            st.fail += 1;
        }
        st.at = now_secs();
        entry.stats.insert(key.to_string(), st);
        if let Err(e) = self.save_locked(&guard) {
            tracing::warn!(error = %e, script = id, source = key, "记录 LX 脚本结果失败");
        }
    }

    /// 整体替换某个脚本的声明（重新探测脚本后更新）。
    pub fn update_decl(&self, id: &str, decl: &ScriptDecl) -> OnlineResult<()> {
        let mut guard = self.write()?;
        let idx = guard
            .iter()
            .position(|s| s.id == id.trim())
            .ok_or_else(|| OnlineError::not_found(format!("脚本 {} 不存在", id.trim())))?;
        let snapshot = guard[idx].clone();
        {
            let entry = &mut guard[idx];
            entry.sources = decl.sources.clone();
            if let Some(meta) = &decl.meta {
                if !meta.name.trim().is_empty() {
                    entry.name = meta.name.trim().to_string();
                }
                entry.version = meta.version.trim().to_string();
                entry.author = meta.author.trim().to_string();
                entry.description = meta.description.trim().to_string();
                entry.homepage = meta.homepage.trim().to_string();
            }
            entry.normalize();
        }
        if let Err(e) = self.save_locked(&guard) {
            guard[idx] = snapshot;
            return Err(e);
        }
        Ok(())
    }

    fn save_locked(&self, scripts: &[ScriptEntry]) -> OnlineResult<()> {
        let file = IndexFile {
            version: 1,
            scripts: scripts.to_vec(),
        };
        let mut body = serde_json::to_string_pretty(&file)
            .map_err(|e| OnlineError::internal(format!("序列化 LX 索引失败：{e}")))?;
        body.push('\n');
        let dir = self.dir.to_string_lossy().to_string();
        write_file_atomic(&dir, INDEX_FILE, body.as_bytes(), 0o644)
            .map_err(|e| OnlineError::internal(format!("保存 LX 索引失败：{e}")))
    }
}

/// 排序：成功率高的在前，其次用户排序权，最后加入时间早的在前。
fn before(a: &ScriptEntry, b: &ScriptEntry, key: &str, ea: &EnabledScript, eb: &EnabledScript) -> std::cmp::Ordering {
    let ra = a.stat_of(key).rate();
    let rb = b.stat_of(key).rate();
    match rb.partial_cmp(&ra) {
        Some(std::cmp::Ordering::Equal) | None => {}
        Some(other) => return other,
    }
    let rank_a = if ea.rank <= 0 { i32::MAX / 2 } else { ea.rank };
    let rank_b = if eb.rank <= 0 { i32::MAX / 2 } else { eb.rank };
    rank_a
        .cmp(&rank_b)
        .then(a.added_at.cmp(&b.added_at))
        .then(a.id.cmp(&b.id))
}

/// 新脚本在某源上的排序权：排在所有已启用脚本之后。
fn next_rank(scripts: &[ScriptEntry], key: &str, self_id: &str) -> i32 {
    let mut max = 0;
    for s in scripts {
        if s.id == self_id || !s.is_enabled(key) {
            continue;
        }
        max = max.max(s.rank_of(key));
    }
    max + 1
}

fn new_id() -> String {
    let mut rng = rand::thread_rng();
    let bytes: [u8; 6] = rng.gen();
    hex::encode(bytes)
}

pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let mut rng = rand::thread_rng();
            let bytes: [u8; 6] = rng.gen();
            let p = std::env::temp_dir().join(format!("tingyu-lx-{tag}-{}", hex::encode(bytes)));
            fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        fn path(&self) -> String {
            self.0.to_string_lossy().to_string()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn decl_for(sources: &[&str]) -> ScriptDecl {
        let mut d = ScriptDecl::default();
        for key in sources {
            d.sources.insert(
                key.to_string(),
                ScriptSource {
                    name: format!("源{key}"),
                    actions: vec!["musicUrl".to_string()],
                    qualitys: vec!["320k".to_string(), "flac".to_string()],
                },
            );
        }
        d.meta = Some(super::super::types::ScriptMeta {
            name: "测试脚本".into(),
            version: "1.0.0".into(),
            ..Default::default()
        });
        d
    }

    #[test]
    fn add_persists_and_survives_reopen() {
        let tmp = TempDir::new("add");
        let store = LxStore::open(&tmp.path()).unwrap();
        let entry = store
            .add("console.log(1)", None, Some(&decl_for(&["wy"])))
            .unwrap();
        assert_eq!(entry.id.len(), 12);
        assert_eq!(entry.name, "测试脚本");
        assert!(store.script_path(&entry.id).exists());

        let reopened = LxStore::open(&tmp.path()).unwrap();
        let list = reopened.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, entry.id);
        assert!(list[0].enabled.contains_key("mg"), "5 个源 key 都应补齐");
        assert_eq!(list[0].sources.len(), 1);
    }

    #[test]
    fn empty_content_is_rejected() {
        let tmp = TempDir::new("empty");
        let store = LxStore::open(&tmp.path()).unwrap();
        let err = store.add("   ", None, None).unwrap_err();
        assert_eq!(err.kind(), ErrKind::Validation);
    }

    #[test]
    fn name_falls_back_to_id() {
        let tmp = TempDir::new("name");
        let store = LxStore::open(&tmp.path()).unwrap();
        let e = store.add("x=1", None, None).unwrap();
        assert_eq!(e.name, e.id);
    }

    #[test]
    fn delete_removes_file_and_index() {
        let tmp = TempDir::new("del");
        let store = LxStore::open(&tmp.path()).unwrap();
        let e = store.add("x=1", Some("a"), None).unwrap();
        let path = store.script_path(&e.id);
        store.delete(&e.id).unwrap();
        assert!(!path.exists());
        assert!(store.get(&e.id).unwrap().is_none());
        assert_eq!(
            store.delete(&e.id).unwrap_err().kind(),
            ErrKind::NotFound
        );
    }

    #[test]
    fn enable_assigns_increasing_rank() {
        let tmp = TempDir::new("rank");
        let store = LxStore::open(&tmp.path()).unwrap();
        let a = store.add("a", Some("a"), None).unwrap();
        let b = store.add("b", Some("b"), None).unwrap();
        let a = store.set_enabled(&a.id, "wy", true).unwrap();
        let b = store.set_enabled(&b.id, "wy", true).unwrap();
        assert_eq!(a.rank_of("wy"), 1);
        assert_eq!(b.rank_of("wy"), 2);
        // 关掉再开不应该把 rank 归零（否则顺序会漂）
        let a2 = store.set_enabled(&a.id, "wy", false).unwrap();
        assert_eq!(a2.rank_of("wy"), 1);
        assert!(!a2.is_enabled("wy"));
    }

    #[test]
    fn unknown_source_rejected() {
        let tmp = TempDir::new("badsrc");
        let store = LxStore::open(&tmp.path()).unwrap();
        let e = store.add("a", None, None).unwrap();
        assert_eq!(
            store.set_enabled(&e.id, "spotify", true).unwrap_err().kind(),
            ErrKind::Validation
        );
    }

    #[test]
    fn enabled_for_sorts_by_rate_then_rank() {
        let tmp = TempDir::new("sort");
        let store = LxStore::open(&tmp.path()).unwrap();
        let a = store.add("a", Some("a"), None).unwrap();
        let b = store.add("b", Some("b"), None).unwrap();
        store.set_enabled(&a.id, "wy", true).unwrap();
        store.set_enabled(&b.id, "wy", true).unwrap();
        // a 先启用（rank 1），b rank 2 → 顺序 a,b
        let list = store.enabled_for("wy").unwrap();
        assert_eq!(list[0].id, a.id);
        // b 成功一次，成功率超过 a → b 提到前面
        store.record_result(&b.id, "wy", true);
        let list = store.enabled_for("wy").unwrap();
        assert_eq!(list[0].id, b.id, "成功率高的优先");
        // 关掉 b 就只剩 a
        store.set_enabled(&b.id, "wy", false).unwrap();
        let list = store.enabled_for("wy").unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, a.id);
    }

    #[test]
    fn enabled_for_skips_missing_file() {
        let tmp = TempDir::new("missing");
        let store = LxStore::open(&tmp.path()).unwrap();
        let e = store.add("a", None, None).unwrap();
        store.set_enabled(&e.id, "wy", true).unwrap();
        fs::remove_file(store.script_path(&e.id)).unwrap();
        assert!(store.enabled_for("wy").unwrap().is_empty());
    }

    #[test]
    fn set_order_rewrites_ranks_and_clears_stats() {
        let tmp = TempDir::new("order");
        let store = LxStore::open(&tmp.path()).unwrap();
        let a = store.add("a", Some("a"), None).unwrap();
        let b = store.add("b", Some("b"), None).unwrap();
        let c = store.add("c", Some("c"), None).unwrap();
        for e in [&a, &b, &c] {
            store.set_enabled(&e.id, "wy", true).unwrap();
        }
        store.record_result(&a.id, "wy", true);
        let out = store
            .set_order("wy", &[c.id.clone(), a.id.clone()])
            .unwrap();
        assert_eq!(out[0].id, c.id);
        assert_eq!(out[1].id, a.id);
        assert_eq!(out[2].id, b.id, "未列出的接在后面");
        assert_eq!(out[1].stat_of("wy").ok, 0, "重排清空旧统计");
        assert_eq!(out[0].rank_of("wy"), 1);
    }

    #[test]
    fn set_order_rejects_disabled_script() {
        let tmp = TempDir::new("order2");
        let store = LxStore::open(&tmp.path()).unwrap();
        let a = store.add("a", None, None).unwrap();
        assert_eq!(
            store.set_order("wy", &[a.id.clone()]).unwrap_err().kind(),
            ErrKind::Validation
        );
        assert_eq!(
            store.set_order("wy", &["nope".to_string()]).unwrap_err().kind(),
            ErrKind::NotFound
        );
    }

    #[test]
    fn record_result_updates_stats() {
        let tmp = TempDir::new("stat");
        let store = LxStore::open(&tmp.path()).unwrap();
        let e = store.add("a", None, None).unwrap();
        store.record_result(&e.id, "wy", true);
        store.record_result(&e.id, "wy", false);
        let got = store.get(&e.id).unwrap().unwrap();
        let st = got.stat_of("wy");
        assert_eq!(st.ok, 1);
        assert_eq!(st.fail, 1);
        assert!(st.at > 0);
        assert!((st.rate() - 0.5).abs() < 1e-9);
        // 未知脚本不 panic
        store.record_result("nope", "wy", true);
        store.record_result(&e.id, "spotify", true);
    }

    #[test]
    fn dead_recent_only_when_never_succeeded() {
        let mut e = ScriptEntry::default();
        e.normalize();
        let now = 1_000_000;
        assert!(!e.dead_recent("wy", now), "没有统计不算坏");
        e.stats.insert(
            "wy".into(),
            LxStat {
                ok: 0,
                fail: DEAD_FAILS,
                at: now - 10,
            },
        );
        assert!(e.dead_recent("wy", now));
        e.stats.insert(
            "wy".into(),
            LxStat {
                ok: 1,
                fail: DEAD_FAILS,
                at: now - 10,
            },
        );
        assert!(!e.dead_recent("wy", now), "成功过就不算坏");
        e.stats.insert(
            "wy".into(),
            LxStat {
                ok: 0,
                fail: DEAD_FAILS,
                at: now - DEAD_WINDOW_SECS - 1,
            },
        );
        assert!(!e.dead_recent("wy", now), "窗口外自动恢复");
    }

    #[test]
    fn update_decl_refreshes_meta() {
        let tmp = TempDir::new("decl");
        let store = LxStore::open(&tmp.path()).unwrap();
        let e = store.add("a", None, None).unwrap();
        store.update_decl(&e.id, &decl_for(&["wy", "kw"])).unwrap();
        let got = store.get(&e.id).unwrap().unwrap();
        assert_eq!(got.name, "测试脚本");
        assert_eq!(got.music_url_sources().len(), 2);
    }

    #[test]
    fn corrupt_index_is_reported() {
        let tmp = TempDir::new("corrupt");
        fs::create_dir_all(tmp.0.join(SCRIPTS_DIR)).unwrap();
        fs::write(tmp.0.join(INDEX_FILE), b"{not json").unwrap();
        let err = match LxStore::open(&tmp.path()) {
            Ok(_) => panic!("损坏的索引应当打开失败"),
            Err(e) => e,
        };
        assert_eq!(err.kind(), ErrKind::Internal);
        assert!(err.message().contains("LX 索引格式损坏"));
    }
}
