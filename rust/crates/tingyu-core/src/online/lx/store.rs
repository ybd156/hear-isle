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

use super::types::{
    canonical_source, declared_key_for, is_builtin_source, source_label, ScriptDecl, ScriptSource,
    SOURCE_KEYS,
};

const INDEX_FILE: &str = "index.json";
const SCRIPTS_DIR: &str = "scripts";
/// 连续失败这么多次且从未成功过，视为坏脚本。
const DEAD_FAILS: i64 = 20;
/// 「最近坏过」的时间窗：6 小时。
const DEAD_WINDOW_SECS: i64 = 6 * 3600;
/// 连续失败几次开始熔断。
const FAIL_STREAK_START: i64 = 3;
/// 熔断退避起点：30 秒，之后每次翻倍，封顶 30 分钟。
const FAIL_COOLDOWN_BASE_SECS: i64 = 30;
const FAIL_COOLDOWN_MAX_SECS: i64 = 30 * 60;
/// 从未成功且失败累计到 DEAD_FAILS 的脚本：冷却 6 小时再试探。
const DEAD_COOLDOWN_SECS: i64 = DEAD_WINDOW_SECS;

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
    /// 最近连续失败次数（成功清零）。
    #[serde(default)]
    pub streak: i64,
    /// 熔断截止时间（unix 秒）；0/过去表示可用。
    #[serde(default)]
    pub cool_until: i64,
}

impl LxStat {
    /// 平滑成功率：新脚本按 1/2 起步，避免一次失败就被判死。
    pub fn rate(&self) -> f64 {
        (self.ok as f64 + 1.0) / (self.ok as f64 + self.fail as f64 + 2.0)
    }

    pub fn total(&self) -> i64 {
        self.ok + self.fail
    }

    /// 当前是否处于熔断冷却期。
    pub fn cooling(&self, now: i64) -> bool {
        self.cool_until > now
    }

    /// 记一次结果并计算退避：连续失败 3 次起熔断，30s→60s→…→30min；
    /// 从未成功且累计失败到 DEAD_FAILS 的坏脚本冷却 6 小时。
    pub fn record(&mut self, ok: bool, now: i64) {
        self.at = now;
        if ok {
            self.ok += 1;
            self.streak = 0;
            self.cool_until = 0;
            return;
        }
        self.fail += 1;
        self.streak += 1;
        if self.ok == 0 && self.fail >= DEAD_FAILS {
            self.cool_until = now + DEAD_COOLDOWN_SECS;
        } else if self.ok == 0 && self.fail >= 2 {
            // 从未成功过的脚本不陪跑三次：历史失败已经证明它不可用，
            // 这次一失败就先冷却，后续连续失败再翻倍。
            let step = (self.streak.saturating_sub(2)).clamp(0, 6) as u32;
            let secs = (FAIL_COOLDOWN_BASE_SECS << step).min(FAIL_COOLDOWN_MAX_SECS);
            self.cool_until = now + secs;
        } else if self.streak >= FAIL_STREAK_START {
            let step = (self.streak - FAIL_STREAK_START).min(6) as u32;
            let secs = (FAIL_COOLDOWN_BASE_SECS << step).min(FAIL_COOLDOWN_MAX_SECS);
            self.cool_until = now + secs;
        }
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
    /// 脚本来源链接（`add_from_url` 存下来的原始地址）。
    ///
    /// 空串表示「本地粘贴/添加」的脚本——这种脚本没法在线更新。
    #[serde(default)]
    pub url: String,
    /// 上次在线检查拉取的时间戳（秒）；自动更新按它算间隔，
    /// 拉取失败时也会刷新，避免每小时重打同一个挂掉的源站。
    #[serde(default)]
    pub checked_at: i64,
}

impl ScriptEntry {
    /// 补齐内置 5 源 + 汽水音乐 + 脚本声明的所有源 key，
    /// 让「没声明的源」也有确定的 false/0 语义，同时不丢额外平台。
    pub fn normalize(&mut self) {
        let mut keys: Vec<String> = SOURCE_KEYS.iter().map(|k| k.to_string()).collect();
        keys.push("qs".to_string());
        keys.extend(self.sources.keys().cloned());
        for key in keys {
            self.enabled.entry(key.clone()).or_insert(false);
            self.rank.entry(key.clone()).or_insert(0);
            self.stats.entry(key).or_default();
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

    /// 用 `/list` 探到的声明覆盖「源 + 元信息」。
    ///
    /// 名字为空时保留原名：更新时宿主偶发探不到 `name`，不该把用户看到的名字刷没。
    pub fn apply_decl(&mut self, decl: &ScriptDecl) {
        self.sources = decl.sources.clone();
        if let Some(meta) = &decl.meta {
            if !meta.name.trim().is_empty() {
                self.name = meta.name.trim().to_string();
            }
            self.version = meta.version.trim().to_string();
            self.author = meta.author.trim().to_string();
            self.description = meta.description.trim().to_string();
            self.homepage = meta.homepage.trim().to_string();
        }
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
    /// 脚本实际声明的源 key（别名归一后仍传这个，如 `qishui`）。
    pub source: String,
    pub rank: i32,
    pub rate: f64,
    /// 是否处于健康度熔断冷却期（调度时排到最后再试）。
    pub cooling: bool,
}

/// 设置页「各平台优先匹配顺序」的固定平台表：key 与展示名。
///
/// 顺序固定为 wy/tx/kw/kg/mg（与 web 设置页 `ROUTING_PLATFORMS` 一致）。
pub const ROUTING_PLATFORMS: [(&str, &str); 5] = [
    ("wy", "网易云音乐"),
    ("tx", "QQ音乐"),
    ("kw", "酷我"),
    ("kg", "酷狗"),
    ("mg", "咪咕"),
];

/// `/api/lx/routing` 里单个脚本在某平台上的匹配顺序与成功率统计。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingScript {
    pub id: String,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub rank: i32,
    pub ok: i64,
    pub fail: i64,
    /// 平滑成功率，四舍五入到 3 位小数。
    pub rate: f64,
    /// 启用脚本的 1 基尝试序号；未启用脚本为 0（排在启用脚本之后）。
    pub order: usize,
}

/// `/api/lx/routing` 里单个平台（sources 数组元素）。
#[derive(Debug, Clone, Serialize)]
pub struct RoutingSource {
    pub source: String,
    pub platform: String,
    /// 是否有原生解析器（由调用方按 registry 支持列表标出）。
    pub native: bool,
    pub scripts: Vec<RoutingScript>,
}

/// 单个脚本在线更新的结果（批量更新的 `items` 元素）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptUpdateItem {
    pub id: String,
    pub name: String,
    /// 这次拉取/写入是否成功。
    pub ok: bool,
    /// 成功时：线上正文与本地是否不同（`false` = 已是最新）。
    pub changed: bool,
    /// 失败原因（`ok = false` 时非空）。
    pub error: String,
}

/// 批量在线更新（手动全量 / 每小时自动）的汇总。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptUpdateReport {
    /// 成功处理（含内容未变）的脚本数。
    pub updated: usize,
    /// 其中正文真的变了的脚本数。
    pub changed: usize,
    pub failed: usize,
    pub items: Vec<ScriptUpdateItem>,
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
        self.add_with_url(content, name_hint, decl, "")
    }

    /// 新增脚本并记住来源链接（`url` 为空等价于本地添加）。
    pub fn add_with_url(
        &self,
        content: &str,
        name_hint: Option<&str>,
        decl: Option<&ScriptDecl>,
        url: &str,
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
            url: url.trim().to_string(),
            checked_at: now,
            ..Default::default()
        };
        if let Some(d) = decl {
            entry.apply_decl(d);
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
        let mut guard = self.write()?;
        let idx = guard
            .iter()
            .position(|s| s.id == id.trim())
            .ok_or_else(|| OnlineError::not_found(format!("脚本 {} 不存在", id.trim())))?;
        let key = resolve_source_key(&guard[idx], source)
            .ok_or_else(|| OnlineError::new(ErrKind::Validation, format!("未知源 {source}")))?;
        let snapshot = guard[idx].clone();
        // 排名要在拿可变借用之前算好：next_rank 需要读整张表。
        let next = if on && snapshot.rank_of(&key) <= 0 {
            Some(next_rank(&guard, &key, snapshot.id.as_str()))
        } else {
            None
        };
        {
            let entry = &mut guard[idx];
            entry.normalize();
            entry.enabled.insert(key.clone(), on);
            if let Some(next) = next {
                entry.rank.insert(key, next);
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
        let guard = self.read()?;
        let now = now_secs();
        let mut out: Vec<(EnabledScript, &ScriptEntry)> = Vec::new();
        for entry in guard.iter() {
            let Some((declared, data_key)) = enabled_keys_for(entry, source) else {
                continue;
            };
            let path = self.script_path(&entry.id);
            if !path.exists() {
                continue;
            }
            out.push((
                EnabledScript {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    path: path.to_string_lossy().to_string(),
                    source: declared,
                    rank: entry.rank_of(&data_key),
                    rate: entry.stat_of(&data_key).rate(),
                    cooling: entry.stat_of(&data_key).cooling(now),
                },
                entry,
            ));
        }
        out.sort_by(|(a, ea), (b, eb)| before(a, b, ea, eb));
        Ok(out.into_iter().map(|(s, _)| s).collect())
    }

    /// 每个在线平台的**真实尝试顺序**（供设置页「实时每平台优先顺序」面板）。
    ///
    /// 顺序与取链链 `enabled_for` + [`before`] 完全一致：启用脚本按
    /// 平滑成功率降序 → rank 升序 → added_at → id；未启用脚本排在后面
    /// （按 rank、id）。`order` 是启用脚本的 1 基序号，未启用为 0。
    /// `native_sources` 是 registry 支持的 key 列表，用来标 `native`。
    pub fn routing(
        &self,
        native_sources: &[&str],
        fixed_order: bool,
    ) -> OnlineResult<Vec<RoutingSource>> {
        let guard = self.read()?;
        // 固定 5 平台 + 汽水音乐 + 所有脚本声明的额外平台（按规范 key 去重、字典序）。
        let mut platforms: Vec<(String, String)> = ROUTING_PLATFORMS
            .iter()
            .map(|(k, p)| (k.to_string(), p.to_string()))
            .collect();
        platforms.push(("qs".to_string(), "汽水音乐".to_string()));
        let mut extras: Vec<String> = Vec::new();
        for entry in guard.iter() {
            for raw in entry.sources.keys() {
                let canonical = canonical_source(raw);
                if canonical.is_empty()
                    || platforms.iter().any(|(k, _)| k == &canonical)
                    || extras.contains(&canonical)
                {
                    continue;
                }
                extras.push(canonical);
            }
        }
        extras.sort();
        for key in extras {
            platforms.push((key.clone(), source_label(&key)));
        }
        let mut out = Vec::with_capacity(platforms.len());
        for (key, platform) in platforms {
            let mut on: Vec<(RoutingScript, &ScriptEntry, EnabledScript)> = Vec::new();
            let mut off: Vec<RoutingScript> = Vec::new();
            for entry in guard.iter() {
                // 只列**声明了**该平台的脚本（含未启用的）。
                let Some(declared) = declared_key_for(&entry.sources, &key) else {
                    continue;
                };
                let data_key = if entry.is_enabled(&declared) {
                    declared.clone()
                } else {
                    enabled_keys_for(entry, &key)
                        .map(|(_, dk)| dk)
                        .unwrap_or_else(|| declared.clone())
                };
                let enabled = entry.is_enabled(&data_key);
                let st = entry.stat_of(&data_key);
                let rank = entry.rank_of(&data_key);
                let rate = (st.rate() * 1000.0).round() / 1000.0;
                let script = RoutingScript {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    version: entry.version.clone(),
                    enabled,
                    rank,
                    ok: st.ok,
                    fail: st.fail,
                    rate,
                    order: 0,
                };
                if script.enabled {
                    let es = EnabledScript {
                        id: entry.id.clone(),
                        name: entry.name.clone(),
                        path: String::new(),
                        source: declared,
                        rank,
                        rate: st.rate(),
                        cooling: st.cooling(now_secs()),
                    };
                    on.push((script, entry, es));
                } else {
                    off.push(script);
                }
            }
            if fixed_order {
                // 固定顺序模式：与 `link_for` 同规则，只按 rank（<=0 排最后）→ id。
                on.sort_by(|(_, a, sa), (_, b, sb)| {
                    let ra = if sa.rank <= 0 { i32::MAX / 2 } else { sa.rank };
                    let rb = if sb.rank <= 0 { i32::MAX / 2 } else { sb.rank };
                    ra.cmp(&rb).then_with(|| a.id.cmp(&b.id))
                });
            } else {
                on.sort_by(|(_, ea, sa), (_, eb, sb)| before(sa, sb, ea, eb));
            }
            let mut scripts: Vec<RoutingScript> = on
                .into_iter()
                .enumerate()
                .map(|(i, (mut s, _, _))| {
                    s.order = i + 1;
                    s
                })
                .collect();
            off.sort_by(|a, b| {
                let ra = if a.rank <= 0 { i32::MAX / 2 } else { a.rank };
                let rb = if b.rank <= 0 { i32::MAX / 2 } else { b.rank };
                ra.cmp(&rb).then(a.id.cmp(&b.id))
            });
            scripts.extend(off);
            out.push(RoutingSource {
                native: native_sources.contains(&key.as_str()),
                source: key,
                platform,
                scripts,
            });
        }
        Ok(out)
    }

    /// 重排某个源上的脚本顺序（`ids` 之外的一律排到后面）。
    ///
    /// 重排会**清空该源的成功率统计**：用户手工调序等于宣布「以我的顺序为准」，
    /// 留着旧统计会让新顺序立刻被旧成功率打乱。
    pub fn set_order(&self, source: &str, ids: &[String]) -> OnlineResult<Vec<ScriptEntry>> {
        let mut guard = self.write()?;
        let snapshot = guard.clone();
        let canonical = canonical_source(source);
        let known = !canonical.is_empty()
            && (is_builtin_source(&canonical)
                || guard
                    .iter()
                    .any(|s| declared_key_for(&s.sources, source).is_some()));
        if !known {
            return Err(OnlineError::new(
                ErrKind::Validation,
                format!("未知源 {source}"),
            ));
        }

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
            if enabled_keys_for(entry, source).is_none() {
                return Err(OnlineError::new(
                    ErrKind::Validation,
                    format!("脚本 {id} 在 {canonical} 上未启用，不能参与排序"),
                ));
            }
            wanted.push(id);
        }

        // 先按用户给的顺序排，未列出的按原有 lx_before 接在后面
        let mut rest: Vec<ScriptEntry> = guard
            .iter()
            .filter(|s| enabled_keys_for(s, source).is_some() && !wanted.contains(&s.id))
            .cloned()
            .collect();
        rest.sort_by(|a, b| {
            let (sa, ka) = enabled_keys_for(a, source).unwrap_or_default();
            let (sb, kb) = enabled_keys_for(b, source).unwrap_or_default();
            let ea = EnabledScript {
                id: a.id.clone(),
                name: a.name.clone(),
                path: String::new(),
                source: sa,
                rank: a.rank_of(&ka),
                rate: a.stat_of(&ka).rate(),
                cooling: a.stat_of(&ka).cooling(now_secs()),
            };
            let eb = EnabledScript {
                id: b.id.clone(),
                name: b.name.clone(),
                path: String::new(),
                source: sb,
                rank: b.rank_of(&kb),
                rate: b.stat_of(&kb).rate(),
                cooling: b.stat_of(&kb).cooling(now_secs()),
            };
            before(&ea, &eb, a, b)
        });
        let tail: Vec<String> = rest.into_iter().map(|s| s.id).collect();
        wanted.extend(tail);

        for (i, id) in wanted.iter().enumerate() {
            if let Some(entry) = guard.iter_mut().find(|s| &s.id == id) {
                let Some((declared, data_key)) = enabled_keys_for(entry, source) else {
                    continue;
                };
                // 旧索引把开关记在别名（如 qs）上时，顺手迁到脚本实际声明的 key。
                if data_key != declared {
                    entry.enabled.insert(declared.clone(), true);
                }
                entry.rank.insert(declared.clone(), (i + 1) as i32);
                entry.stats.insert(declared, LxStat::default());
            }
        }
        if let Err(e) = self.save_locked(&guard) {
            *guard = snapshot;
            return Err(e);
        }
        let mut out = guard.clone();
        out.retain(|s| enabled_keys_for(s, source).is_some());
        out.sort_by_key(|s| {
            let declared = resolve_source_key(s, source).unwrap_or_default();
            s.rank_of(&declared)
        });
        Ok(out)
    }

    /// 记一次成功/失败（写盘失败只记日志，不影响本次播放）。
    pub fn record_result(&self, id: &str, source: &str, ok: bool) {
        let mut guard = match self.write() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(entry) = guard.iter_mut().find(|s| s.id == id.trim()) else {
            return;
        };
        let Some(key) = resolve_source_key(entry, source) else {
            return;
        };
        let mut st = entry.stat_of(&key);
        st.record(ok, now_secs());
        entry.stats.insert(key.clone(), st);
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
            entry.apply_decl(decl);
            entry.normalize();
        }
        if let Err(e) = self.save_locked(&guard) {
            guard[idx] = snapshot;
            return Err(e);
        }
        Ok(())
    }

    /// 用新拉到的脚本文本替换某个脚本的正文（在线更新走这里）。
    ///
    /// 保留 `enabled` / `rank` / `stats` / `added_at` / `url`：用户在这些上的选择与
    /// 成功率统计不该因为一次更新被清掉。内容没变时只刷新 `checked_at`
    /// （返回 `changed = false`），既不重写文件也不动 `mtime`。
    pub fn replace_body(
        &self,
        id: &str,
        content: &str,
        decl: Option<&ScriptDecl>,
    ) -> OnlineResult<(ScriptEntry, bool)> {
        let content = content.trim();
        if content.is_empty() {
            return Err(OnlineError::new(ErrKind::Validation, "脚本内容为空"));
        }
        let mut guard = self.write()?;
        let idx = guard
            .iter()
            .position(|s| s.id == id.trim())
            .ok_or_else(|| OnlineError::not_found(format!("脚本 {} 不存在", id.trim())))?;
        let snapshot = guard[idx].clone();
        let path = self.script_path(&snapshot.id);
        let old = fs::read_to_string(&path).unwrap_or_default();
        let changed = old.trim() != content;
        let now = now_secs();
        {
            let entry = &mut guard[idx];
            entry.checked_at = now;
            if changed {
                entry.mtime = now;
                entry.size = content.len() as i64;
                // 探不到声明（宿主起不来等）时保留旧声明，别把源清空。
                if let Some(d) = decl {
                    entry.apply_decl(d);
                }
                entry.normalize();
            }
        }
        if changed {
            if let Err(e) = fs::write(&path, content.as_bytes()) {
                guard[idx] = snapshot;
                return Err(OnlineError::internal(format!("写入脚本失败：{e}")));
            }
        }
        if let Err(e) = self.save_locked(&guard) {
            guard[idx] = snapshot;
            if changed {
                let _ = fs::write(&path, old.as_bytes());
            }
            return Err(e);
        }
        let entry = guard[idx].clone();
        Ok((entry, changed))
    }

    /// 只记一次「检查过了」（拉取失败时用：仍按间隔重试，不打爆源站）。
    pub fn mark_checked(&self, id: &str, at: i64) {
        let id = id.trim().to_string();
        let mut guard = match self.write() {
            Ok(g) => g,
            Err(_) => return,
        };
        let Some(entry) = guard.iter_mut().find(|s| s.id == id) else {
            return;
        };
        entry.checked_at = at;
        if let Err(e) = self.save_locked(&guard) {
            tracing::warn!(error = %e, script = id, "记录 LX 脚本检查时间失败");
        }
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

/// 把调用方给的 source 解析成脚本实际声明的 key；未声明但属于内置平台时用规范 key。
fn resolve_source_key(entry: &ScriptEntry, source: &str) -> Option<String> {
    if let Some(key) = declared_key_for(&entry.sources, source) {
        return Some(key);
    }
    let canonical = canonical_source(source);
    if is_builtin_source(&canonical) {
        Some(canonical)
    } else {
        None
    }
}

/// 某个源上该脚本是否启用；返回（脚本实际声明的 key，开关/统计实际所在的 key）。
fn enabled_keys_for(entry: &ScriptEntry, source: &str) -> Option<(String, String)> {
    let declared = resolve_source_key(entry, source)?;
    if entry.is_enabled(&declared) {
        return Some((declared.clone(), declared));
    }
    let canonical = canonical_source(&declared);
    entry
        .enabled
        .iter()
        .find(|(k, on)| **on && canonical_source(k) == canonical)
        .map(|(k, _)| (declared, k.clone()))
}

/// 排序：成功率高的在前，其次用户排序权，最后加入时间早的在前。
fn before(
    ea: &EnabledScript,
    eb: &EnabledScript,
    a: &ScriptEntry,
    b: &ScriptEntry,
) -> std::cmp::Ordering {
    let ra = ea.rate;
    let rb = eb.rate;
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

    /// 把索引里某个脚本的 `mtime` / `checkedAt` 拨回过去（同一次测试里时间戳
    /// 都是「秒」，不拨回去没法断言更新真的刷新了它们）。
    fn backdate(store: &LxStore, id: &str, mtime: i64, checked_at: i64) {
        let raw = fs::read_to_string(store.index_path()).unwrap();
        let mut file: serde_json::Value = serde_json::from_str(&raw).unwrap();
        if let Some(list) = file.get_mut("scripts").and_then(|v| v.as_array_mut()) {
            for s in list.iter_mut() {
                if s.get("id").and_then(|v| v.as_str()) == Some(id) {
                    s["mtime"] = serde_json::json!(mtime);
                    s["checkedAt"] = serde_json::json!(checked_at);
                }
            }
        }
        fs::write(store.index_path(), serde_json::to_string_pretty(&file).unwrap()).unwrap();
    }

    #[test]
    fn url_and_checked_at_are_persisted() {
        let tmp = TempDir::new("url");
        let store = LxStore::open(&tmp.path()).unwrap();
        let e = store
            .add_with_url(
                "console.log(1)",
                Some("a"),
                None,
                "  https://example.com/a.js  ",
            )
            .unwrap();
        assert_eq!(e.url, "https://example.com/a.js");
        assert!(e.checked_at > 0);
        // 老入口（本地粘贴）不带 url
        assert!(store.add("x=1", None, None).unwrap().url.is_empty());

        let reopened = LxStore::open(&tmp.path()).unwrap();
        let got = reopened.get(&e.id).unwrap().unwrap();
        assert_eq!(got.url, "https://example.com/a.js");
        assert_eq!(got.checked_at, e.checked_at);
    }

    #[test]
    fn replace_body_updates_content_and_keeps_user_state() {
        let tmp = TempDir::new("replace");
        let store = LxStore::open(&tmp.path()).unwrap();
        let base = store
            .add_with_url(
                "@1",
                Some("a"),
                Some(&decl_for(&["kw"])),
                "https://example.com/a.js",
            )
            .unwrap();
        store.set_enabled(&base.id, "kw", true).unwrap();
        store
            .set_order("kw", std::slice::from_ref(&base.id))
            .unwrap();
        store.record_result(&base.id, "kw", true);
        backdate(&store, &base.id, 1, 0);

        let store = LxStore::open(&tmp.path()).unwrap();
        let before = store.get(&base.id).unwrap().unwrap();
        assert_eq!(before.checked_at, 0);
        assert_eq!(before.rank_of("kw"), 1);

        // 内容没变：只刷 checked_at，不动 mtime、不重写文件
        let (same, changed) = store.replace_body(&base.id, " @1 \n", None).unwrap();
        assert!(!changed);
        assert_eq!(same.mtime, 1);
        assert!(same.checked_at > 0);

        // 内容变了：正文/大小/mtime/声明都更新，用户状态与 url 保留
        let body = format!("@2\n{}\n", "x".repeat(40));
        let (after, changed) = store
            .replace_body(&base.id, &body, Some(&decl_for(&["kw", "tx"])))
            .unwrap();
        assert!(changed);
        assert!(after.mtime > 1);
        assert_eq!(after.size, body.trim().len() as i64);
        assert_eq!(after.url, "https://example.com/a.js");
        assert_eq!(after.added_at, before.added_at);
        assert!(after.is_enabled("kw"));
        assert_eq!(after.rank_of("kw"), 1);
        assert_eq!(after.stat_of("kw").ok, 1);
        assert!(after.sources.contains_key("tx"));
        assert_eq!(after.version, "1.0.0");
        assert_eq!(
            fs::read_to_string(store.script_path(&base.id)).unwrap().trim(),
            body.trim()
        );

        assert_eq!(
            store.replace_body("nope", "x=1", None).unwrap_err().kind(),
            ErrKind::NotFound
        );
        assert_eq!(
            store.replace_body(&base.id, "  ", None).unwrap_err().kind(),
            ErrKind::Validation
        );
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
                ..Default::default()
            },
        );
        assert!(e.dead_recent("wy", now));
        e.stats.insert(
            "wy".into(),
            LxStat {
                ok: 1,
                fail: DEAD_FAILS,
                at: now - 10,
                ..Default::default()
            },
        );
        assert!(!e.dead_recent("wy", now), "成功过就不算坏");
        e.stats.insert(
            "wy".into(),
            LxStat {
                ok: 0,
                fail: DEAD_FAILS,
                at: now - DEAD_WINDOW_SECS - 1,
                ..Default::default()
            },
        );
        assert!(!e.dead_recent("wy", now), "窗口外自动恢复");
    }

    #[test]
    fn fail_streak_backoff_and_success_reset() {
        let mut st = LxStat::default();
        let now = 1_000_000;
        st.record(false, now);
        assert!(!st.cooling(now), "第一次失败先给一次机会");
        st.record(false, now);
        assert_eq!(st.cool_until, now + FAIL_COOLDOWN_BASE_SECS);
        assert!(st.cooling(now));
        st.record(false, now);
        assert_eq!(st.cool_until, now + FAIL_COOLDOWN_BASE_SECS * 2, "失败越久退避越长");
        st.record(true, now + 1);
        assert_eq!(st.streak, 0);
        assert_eq!(st.cool_until, 0);
        assert!(!st.cooling(now + 1));
    }

    #[test]
    fn historically_dead_script_cools_on_first_new_failure() {
        let mut st = LxStat { ok: 0, fail: 12, ..Default::default() };
        let now = 3_000_000;
        st.record(false, now);
        assert_eq!(st.cool_until, now + FAIL_COOLDOWN_BASE_SECS, "老失败累计的脚本一次失败即冷却");
    }

    #[test]
    fn never_succeeded_dead_script_gets_long_cooldown() {
        let mut st = LxStat::default();
        let now = 2_000_000;
        for _ in 0..DEAD_FAILS {
            st.record(false, now);
        }
        assert!(st.cooling(now));
        assert_eq!(st.cool_until, now + DEAD_COOLDOWN_SECS);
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

    #[test]
    fn routing_lists_platforms_in_attempt_order() {
        let tmp = TempDir::new("routing");
        let store = LxStore::open(&tmp.path()).unwrap();
        let a = store.add("a", Some("甲"), Some(&decl_for(&["wy"]))).unwrap();
        let b = store.add("b", Some("乙"), Some(&decl_for(&["wy"]))).unwrap();
        let c = store.add("c", Some("丙"), Some(&decl_for(&["wy"]))).unwrap();
        let d = store.add("d", Some("丁"), Some(&decl_for(&["wy"]))).unwrap();
        let _tx = store.add("t", Some("QQ"), Some(&decl_for(&["tx"]))).unwrap();

        // 先把四个脚本都启用（rank 依次 1/2/3/4），再拨回 a 为未启用。
        for s in [&a, &b, &c, &d] {
            store.set_enabled(&s.id, "wy", true).unwrap();
        }
        store.set_enabled(&a.id, "wy", false).unwrap();
        // b：3 次成功 → 4/5 = 0.8，排第一（尽管 rank 是 2）
        for _ in 0..3 {
            store.record_result(&b.id, "wy", true);
        }
        // c：5 次失败 → 1/7 ≈ 0.142857 → 0.143
        for _ in 0..5 {
            store.record_result(&c.id, "wy", false);
        }

        let srcs = store.routing(&["wy", "kw"], false).unwrap();
        let keys: Vec<&str> = srcs.iter().map(|s| s.source.as_str()).collect();
        assert_eq!(keys, vec!["wy", "tx", "kw", "kg", "mg", "qs"]);
        assert!(srcs[0].native && !srcs[1].native);
        assert_eq!(srcs[0].platform, "网易云音乐");
        assert_eq!(srcs[5].platform, "汽水音乐");

        let wy = &srcs[0].scripts;
        // 启用脚本按 rate 降序：b(0.8) → d(0.5，rank 4) → c(0.143)
        // 未启用（a 与从未启用的）排在后面，order=0。
        let on: Vec<&RoutingScript> = wy.iter().filter(|s| s.enabled).collect();
        assert_eq!(on.len(), 3);
        assert_eq!(on[0].id, b.id);
        assert_eq!(on[0].order, 1);
        assert_eq!(on[0].rate, 0.8);
        assert_eq!(on[0].ok, 3);
        assert_eq!(on[1].id, d.id);
        assert_eq!(on[1].order, 2);
        assert_eq!(on[2].id, c.id);
        assert_eq!(on[2].order, 3);
        assert_eq!(on[2].fail, 5);
        assert_eq!(on[2].rate, 0.143, "rate 四舍五入 3 位");

        assert_eq!(wy.len(), 4);
        let off: Vec<&RoutingScript> = wy.iter().filter(|s| !s.enabled).collect();
        assert_eq!(off.len(), 1);
        assert_eq!(off[0].id, a.id);
        assert_eq!(off[0].order, 0);
        assert!(off[0].rank >= 1, "被禁用的脚本保留原 rank");

        // 只声明了 tx 的脚本不出现在 wy 下
        assert!(wy.iter().all(|s| s.name != "QQ"));
    }

    #[test]
    fn routing_disabled_sorted_by_rank_then_id() {
        let tmp = TempDir::new("routing-off");
        let store = LxStore::open(&tmp.path()).unwrap();
        let s1 = store.add("1", Some("一号"), Some(&decl_for(&["kg"]))).unwrap();
        let s2 = store.add("2", Some("二号"), Some(&decl_for(&["kg"]))).unwrap();
        // 都未启用：rank 都是 0 → 按 id 升序
        let kg = &store.routing(&[], false).unwrap()[3].scripts;
        assert_eq!(kg.len(), 2);
        assert!(kg[0].order == 0 && kg[1].order == 0);
        let mut ids = vec![s1.id.clone(), s2.id.clone()];
        ids.sort();
        assert_eq!(kg[0].id, ids[0]);
        assert_eq!(kg[1].id, ids[1]);
    }

    #[test]
    fn extra_sources_accept_aliases_and_appear_in_routing() {
        let tmp = TempDir::new("extras");
        let store = LxStore::open(&tmp.path()).unwrap();
        let e = store
            .add(
                "x",
                Some("多平台"),
                Some(&decl_for(&[
                    "bilibili",
                    "qishui",
                    "xmly",
                    "kuaishou",
                    "youtube",
                    "qmkg",
                ])),
            )
            .unwrap();

        // 额外平台用规范 key 或别名开启都落到脚本实际声明的 key 上。
        let on = store.set_enabled(&e.id, "bili", true).unwrap();
        assert!(on.is_enabled("bilibili"));
        assert_eq!(on.rank_of("bilibili"), 1);
        store.set_enabled(&e.id, "soda", true).unwrap();
        store.set_enabled(&e.id, "喜马拉雅", true).unwrap();
        store.set_enabled(&e.id, "ks", true).unwrap();
        store.set_enabled(&e.id, "yt", true).unwrap();
        store.set_enabled(&e.id, "全民k歌", true).unwrap();

        // enabled_for 接受别名/中文名，返回脚本实际声明的 key。
        let bili = store.enabled_for("bilibili").unwrap();
        assert_eq!(bili.len(), 1);
        assert_eq!(bili[0].source, "bilibili");
        let qs = store.enabled_for("qs").unwrap();
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].source, "qishui", "调用脚本要传实际声明的 key");
        let qs_alias = store.enabled_for("汽水音乐").unwrap();
        assert_eq!(qs_alias[0].source, "qishui");
        assert_eq!(store.enabled_for("xmly").unwrap()[0].source, "xmly");

        // 统计也记到实际声明的 key 上。
        store.record_result(&e.id, "qs", true);
        let got = store.get(&e.id).unwrap().unwrap();
        assert_eq!(got.stat_of("qishui").ok, 1);
        assert_eq!(got.stat_of("qs").ok, 0, "不再写到别名 key");

        // routing 动态包含额外平台，且 qs 不因声明 qishui 而重复。
        let srcs = store.routing(&[], false).unwrap();
        let keys: Vec<&str> = srcs.iter().map(|s| s.source.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "wy", "tx", "kw", "kg", "mg", "qs", "bili", "kuaishou", "qmkg", "xmly", "youtube"
            ]
        );
        let qs_lane = srcs.iter().find(|s| s.source == "qs").unwrap();
        assert_eq!(qs_lane.platform, "汽水音乐");
        assert_eq!(qs_lane.scripts.len(), 1);
        assert!(qs_lane.scripts[0].enabled);
        assert_eq!(qs_lane.scripts[0].ok, 1);
        let bili_lane = srcs.iter().find(|s| s.source == "bili").unwrap();
        assert_eq!(bili_lane.platform, "哔哩哔哩");
        assert_eq!(bili_lane.scripts[0].id, e.id);
        let yt_lane = srcs.iter().find(|s| s.source == "youtube").unwrap();
        assert_eq!(yt_lane.platform, "YouTube");

        // set_order 支持额外平台（规范 key 与脚本声明 key 都认）。
        let out = store.set_order("bilibili", &[e.id.clone()]).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].rank_of("bilibili"), 1);
        assert!(store.set_order("spotify", &[]).is_err());

        // 关闭同样走别名。
        store.set_enabled(&e.id, "qishui", false).unwrap();
        assert!(store.enabled_for("qs").unwrap().is_empty());
    }
}
