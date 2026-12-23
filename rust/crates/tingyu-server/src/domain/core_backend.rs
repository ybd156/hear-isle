//! 把 `tingyu_core` 的在线能力接到 `OnlineBackend` 上。
//!
//! HTTP 层只负责把 query/body 合成一个请求对象交下来，后端按 `op` 分派。
//! 这样 `/api/online/*` 与 `/api/lx/*` 的路由可以一次性全部注册（客户端按
//! 「接口在不在」判断服务端版本），具体能力随着 core 补齐逐个点亮。

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::{json, Value};

use super::online::{BackendFuture, BoxFuture, OnlineBackend};
use tingyu_core::media::cover::CoverStore;
use tingyu_core::media::tags_write;
use tingyu_core::media::scrape::{
    self as core_scrape, ChangeAction, ScrapeCandidate, ScrapePlan, TrackSnapshot,
};
use tingyu_core::model::Track;
use tingyu_core::model::Pending;
use tingyu_core::online::charts;
use tingyu_core::online::pending;
use tingyu_core::online::lx::types::SOURCE_KEYS;
use tingyu_core::online::lx::{canonical_source, ScriptEntry};
use tingyu_core::online::lx_health;
use tingyu_core::online::search::{collect as search_collect, SearchRequest};
use tingyu_core::online::{Budget, DownloadRequest, Online as CoreOnline, PlayRequest};
use tingyu_core::store::Db;

use crate::domain::collections::{Collections, VirtualTrack};
use tingyu_sources::search::{self as sources_search, SearchOptions};
// 榜单真取数（网易云/QQ/酷狗），与 `tingyu_core::online::charts` 的静态目录区分开。
use tingyu_sources::charts as chart_data;
use tingyu_sources::{
    quality, BoxFut, Ctx, Playlist, Registry, ResolveRequest, Song, Source, SourceError,
};

pub struct CoreBackend {
    core: Arc<CoreOnline>,
    /// 刮削落库用的句柄。`CoreOnline` 只拿在线配置、不碰库，所以这里单独注入：
    /// `state.rs` 调 [`CoreBackend::with_deps`] 之后 `/api/scrape` 才能真写库。
    deps: Option<ScrapeDeps>,
    /// 裸 id 取链失败的短 TTL 负缓存（key = `id|quality`）。
    ///
    /// fnos / Subsonic 拿到的 `online_id` 不带源前缀，取链要按降级顺序逐个源试；
    /// 一旦全失败，客户端每次 302 前都会再来问一遍，不加负缓存就会把外部源打满。
    url_neg: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    /// 歌单/榜单内容（`(source, id)` → name/cover/tracks）的进程内短时缓存。
    ///
    /// 榜单本质就是固定 id 的歌单，详情页重复打开会反复打上游（实测 0.5–1.7s，
    /// 跨网首开 7.5s）。只缓存成功且曲目非空的结果；`fresh`/`force` 为真时跳过读
    /// 缓存直接回源，并在成功后回填。容量上限 [`PLAYLIST_CACHE_CAP`]，TTL
    /// [`PLAYLIST_CACHE_TTL`]（LRU 淘汰由 `LruTtl` 负责）。
    playlist_cache: std::sync::Mutex<tingyu_sources::cache::LruTtl<PlaylistBody>>,
    /// `LocalMarkerIndex` 的按库代数缓存：`Db::generation()` 不变就复用上次快照，
    /// 避免每次 `CoreBackend::call`（含搜索/歌单等高频请求）都整库 clone 重建。
    /// 文件是否存在仍在 `lookup` 时现查 `Path::is_file()`，不靠缓存判断。
    local_index_cache: std::sync::Mutex<Option<(u64, Arc<LocalMarkerIndex>)>>,
}

/// 歌单/榜单内容的响应体：名称、封面、曲目，以及创建者信息（源站没有则留空）。
#[derive(Debug, Clone, Default, PartialEq)]
struct PlaylistBody {
    name: String,
    cover: String,
    tracks: Vec<Value>,
    creator_nickname: String,
    creator_avatar: String,
    creator_id: String,
}
/// 歌单/榜单内容缓存 TTL（秒级 5 分钟）。
const PLAYLIST_CACHE_TTL: Duration = Duration::from_secs(300);
/// 歌单/榜单内容缓存容量上限。
const PLAYLIST_CACHE_CAP: usize = 64;

/// 请求里的开关值是否为「真」：兼容 query 字符串（`1/true/yes/on`）与 JSON 布尔/数字。
fn flag_is_true(req: &Value, key: &str) -> bool {
    match req.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|v| v != 0).unwrap_or(false),
        Some(Value::String(s)) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        _ => false,
    }
}

/// `fresh` 或 `force` 为真 → 显式绕过读缓存（仍回填）。缺省/空/假 → 走缓存。
fn wants_fresh(req: &Value) -> bool {
    flag_is_true(req, "fresh") || flag_is_true(req, "force")
}

/// 读缓存或回源，只回填成功且曲目非空的结果。
async fn cached_playlist<F, Fut>(
    cache: &std::sync::Mutex<tingyu_sources::cache::LruTtl<PlaylistBody>>,
    key: &str,
    fresh: bool,
    fetch: F,
) -> Result<PlaylistBody, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<PlaylistBody, String>>,
{
    if !fresh {
        let hit = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(key);
        if let Some(v) = hit {
            return Ok(v);
        }
    }
    let body = fetch().await?;
    if !body.tracks.is_empty() {
        cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .put(key.to_string(), body.clone());
    }
    Ok(body)
}

/// 一次刮削请求的参数（已校验、已归一）。
#[derive(Debug, Clone)]
pub(crate) struct ScrapeInput {
    pub ids: Vec<String>,
    pub fields: Vec<&'static str>,
    pub overwrite: bool,
    pub dry_run: bool,
    /// 把结果写回音频文件标签（`writeFiles`，默认 `false` = 只改库）。
    pub write_files: bool,
}

/// 刮削落库要碰的三样东西。
///
/// 单独拎出来而不是塞进 `OnlineConfig`：封面/歌词目录是服务端布局的细节，
/// 而 `tingyu-core` 的在线层完全不需要知道库在哪。
#[derive(Clone)]
pub struct ScrapeDeps {
    pub db: Arc<Db>,
    /// 进程内共享的封面库句柄 —— 与 `AppState::covers` 是**同一个** `Arc`。
    ///
    /// 为什么必须共享：`CoverStore` 的索引是内存里的 `HashMap`（构造时扫一遍目录）。
    /// 以前这里每个请求各自 open 一份 `CoverStore`，图写进了磁盘、索引只在
    /// 那个临时实例里，进程内共享的那份**永远不知道**，于是 `/api/cover/<新key>`
    /// 404，直到 `reload_covers()` 或重启才恢复。
    ///
    /// **不要在 `CoreBackend::new` 里缓存快照**：`reload_covers_at()` 会整体换掉里面
    /// 的 `Arc<CoverStore>`，缓存住就永远指向旧目录；每个调用点现取（`cover_store()`）。
    pub covers: Arc<RwLock<Arc<CoverStore>>>,
    pub lyrics_dir: PathBuf,
}

impl ScrapeDeps {
    pub fn new(
        db: Arc<Db>,
        covers: Arc<RwLock<Arc<CoverStore>>>,
        lyrics_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            db,
            covers,
            lyrics_dir: lyrics_dir.into(),
        }
    }

    /// 取共享封面库的**快照**：`reload_covers_at()` 之后拿到的是新实例。
    ///
    /// 锁中毒（某线程 panic 在持锁期间）不该让刮削整条链路死掉：拿回内部值继续用，
    /// 与 `url_neg` 的处理口径一致。
    pub fn cover_store(&self) -> Arc<CoverStore> {
        self.covers
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// 未注入 [`ScrapeDeps`] 时的报错文案（`map_err` 会把它变成 400）。
pub(crate) const SCRAPE_NO_DEPS: &str = "刮削需要曲库句柄：服务端没有接线（AppState::boot 里 core_online 的 CoreBackend 未 with_deps）";
/// 一次请求最多的曲目数（Go 版是 50，这里放到 200）。
pub(crate) const SCRAPE_MAX_TRACKS: usize = 200;
/// 一次请求的总预算：单首搜索/封面/歌词各有超时，但 200 首串起来能跑很久。
const SCRAPE_BUDGET: Duration = Duration::from_secs(8 * 60);
const SCRAPE_SEARCH_TIMEOUT: Duration = Duration::from_secs(10);
const SCRAPE_SEARCH_LIMIT: usize = 8;
/// 小于这个字节数的「封面」基本都是占位图/错误页。
const SCRAPE_COVER_MIN_BYTES: u64 = 8 * 1024;
const SCRAPE_COVER_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// 单张封面的下载上限（秒）。比整批预算小得多，别让一张图吃掉整批。
const SCRAPE_COVER_TIMEOUT: Duration = Duration::from_secs(20);

/// 裸 id 取封面时 `search` 的取样条数（只用来挑 `cover` 直链，不落库）。
const COVER_SEARCH_LIMIT: usize = 5;

// ---------------------------------------------------------------- 封面补齐（`cover_backfill`）

/// 一次补齐的默认条数 / 条数上限。
const COVER_BACKFILL_LIMIT_DEFAULT: usize = 50;
const COVER_BACKFILL_LIMIT_MAX: usize = 500;
/// 批内并发：Go 版是 `coverBackfillWorkers = 4`，这里对齐。
const COVER_BACKFILL_CONCURRENCY: usize = 4;
/// 单首「查封面地址 → 取图」的总超时（t31 契约 ≤5s；远小于 `SCRAPE_COVER_TIMEOUT`）。
const COVER_BACKFILL_TRACK_TIMEOUT: Duration = Duration::from_secs(5);

/// **封面场景**的源尝试顺序，与搜索用的 `tingyu_sources::FALLBACK_ORDER` 解耦。
///
/// `FALLBACK_ORDER[0]` 是 `wy`，那是为「搜索命中率」定的顺序；把它直接用在封面上会
/// 让所有没写 `online_source` 的本地曲目都去问 `wy`，而 `wy` 的 `Source::cover` 当前
/// 拿不到封面地址（搜索条目里没有封面字段，上游也不给）。2026-12-14 真机对照：同一首
/// `晴天|周杰伦`，`kg` 返回 `imge.kugou.com` 的 29,970 B JPEG，`wy` 返回空串。
/// 所以封面按 `kg → wy → kw → mg` 逐个试，任一首拿到图就停。
const COVER_SOURCE_ORDER: &[&str] = &["kg", "wy", "kw", "mg"];

/// `search.stream` 只在 HTTP 层存在：NDJSON 边搜边吐需要 `Stream` 响应体。
const SEARCH_STREAM_IS_HTTP_LAYER: &str =
    "search.stream 只走 HTTP 流式端点（GET /api/online/search/stream，NDJSON 分片）；要一次性结果请用 search";

/// `preview` 只在 HTTP 层存在：Range 透传与 302 跟随只有响应体才表达得出来。
const PREVIEW_IS_HTTP_LAYER: &str =
    "preview 只走 HTTP 代理端点（GET /api/online/preview，支持 Range 透传）；只要直链请用 url";
/// kugou 按 hash 补查元数据的超时（见 [`kugou_song_info`]）。
const KUGOU_SONG_INFO_TIMEOUT: Duration = Duration::from_secs(8);
/// kugou `getSongInfo` 的入口：sources 层没有「按 id 取元数据」的通用方法，
/// 拿不到播放链（VIP/无版权）时只能靠它把 hash 换成歌名/歌手/专辑图。
const KUGOU_SONG_INFO_API: &str = "http://m.kugou.com/app/i/getSongInfo.php";

/// 自检用的探针脚本：一个合法的最小 LX 脚本（声明一个假源，然后立刻 inited）。
///
/// 宿主只有在脚本执行 `lx.send(lx.EVENT_NAMES.inited, { sources })` 之后才算
/// 初始化完成（见 host.mjs 的 `send`），所以探针必须带这一句——纯注释会被
/// 判成「脚本执行失败」，不带 inited 则会等到 init 超时。
const SETUP_PROBE_SCRIPT: &str = r#"const sources = {
  kw: { name: 'setup-probe', actions: ['musicUrl'], qualitys: ['128k'] },
};
lx.on(lx.EVENT_NAMES.request, () => { throw new Error('setup 探针不接请求'); });
lx.send(lx.EVENT_NAMES.inited, { openDevTools: false, sources });
"#;

// ---------------------------------------------------------------- 歌单导入
//
// 三条路由（`/api/online/playlist/import`、`/import/{id}`、`/favorite`）早在
// `api/mod.rs:173-180` 就挂上了；`call` 侧的三个臂现在都是真实现，闭合方式：
//   * 归属：`api/online_api.rs` 的 `online_op!(…, user)` 把登录身份注入请求
//     （`inject_identity`），后端只认这份身份；
//   * 注册：`Collections::register_virtual_track` 把在线曲目登记成 `path=""` 的
//     虚拟 Track，再 `add_tracks` / `set_favorite`；
//   * 回填：下载 `enqueue` 成功后写 `Persisted.pending`（`token` = 队列 task id），
//     终态由 `state.rs` 的订阅者调 [`backfill_after_download`] 置 done/failed。

/// 一次导入最多的曲目数（与 `/api/online/download/batch` 的上限对齐）。
/// 单次歌单导入/收藏的曲目上限。批量登记已改为一次落盘，放大到 2000
/// （超长歌单前端按 `ONLINE_IMPORT_CHUNK` 分块），避免 1100 首被拆成多次请求。
const PLAYLIST_IMPORT_MAX: usize = 2000;

/// `import.get` 查不到作业时的提示。
const IMPORT_GET_NOT_WIRED: &str =
    "这个歌单还没有导入任务：playlist.import 只在有曲目时建作业，先去导入一次。";

/// `import.get` 需要曲库句柄（要读 `Persisted.pending`）。
const IMPORT_NO_DEPS: &str =
    "歌单导入状态查询需要曲库句柄：服务端没有接线（AppState::boot 里 core_online 的 CoreBackend 未 with_deps）";

impl CoreBackend {
    pub fn new(core: Arc<CoreOnline>) -> Self {
        Self {
            core,
            deps: None,
            url_neg: std::sync::Mutex::new(std::collections::HashMap::new()),
            playlist_cache: std::sync::Mutex::new(tingyu_sources::cache::LruTtl::new(
                PLAYLIST_CACHE_CAP,
                Some(PLAYLIST_CACHE_TTL),
            )),
            local_index_cache: std::sync::Mutex::new(None),
        }
    }

    /// 注入刮削落库依赖（库 / 封面目录 / 歌词目录）。
    pub fn with_deps(mut self, deps: ScrapeDeps) -> Self {
        self.deps = Some(deps);
        self
    }

    /// 取当前库代数的本地标识索引；库写代数变了才重建。
    fn cached_local_index(&self, db: &Db) -> Arc<LocalMarkerIndex> {
        let gen = db.generation();
        let cached = {
            let guard = self
                .local_index_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .filter(|(g, _)| *g == gen)
                .map(|(_, idx)| Arc::clone(idx))
        };
        if let Some(idx) = cached {
            return idx;
        }
        let idx = Arc::new(LocalMarkerIndex::build(db));
        let mut guard = self
            .local_index_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some((gen, Arc::clone(&idx)));
        idx
    }

    /// `/api/lx/scripts`：脚本库 + 宿主状态。
    ///
    /// 宿主是懒启动的 —— `running=false` 只表示「还没取过链」，页面要据此
    /// 显示「未启动」而不是「不可用」。
    fn lx_scripts(&self) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        let mut scripts = engine.store.list().map_err(|e| e.to_string())?;
        for s in scripts.iter_mut() {
            s.normalize();
        }
        let (running, base, can_start) = engine.host_status();
        let reason = if running {
            String::new()
        } else if can_start {
            "宿主是懒启动的：第一次取链时自动拉起".to_string()
        } else {
            format!("当前后端 {} 使用进程内宿主，不需要子进程", engine.backend())
        };
        Ok(json!({
            "scripts": scripts,
            "sources": lx_script_sources_for(&scripts),
            "host": {
                "running": running,
                "base": base.unwrap_or_default(),
                "canStart": can_start,
                "reason": reason,
            },
            "backend": engine.backend(),
        }))
    }

    /// `/api/lx/routing`：设置页展示「每个平台优先匹配哪个脚本」的实时路由表。
    ///
    /// 严格契约（web 端并行开发）：
    /// `{"config":{"wave":32,"cheapTop":4,"attemptTimeoutSecs":8,"linkBudgetSecs":12,
    /// "memoTtlSecs":900},"sources":[{"source":"wy","platform":"网易云音乐",
    /// "native":true,"scripts":[{"id","name","version","enabled","rank","ok","fail",
    /// "rate","order"}]}]}`
    fn lx_routing(&self) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        let cfg = &engine.cfg;
        let s = self
            .deps
            .as_ref()
            .map(|d| d.db.settings())
            .unwrap_or_default();
        let sources = engine
            .store
            .routing(tingyu_sources::SUPPORTED_KEYS, s.lx_fixed_order)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "config": {
                "wave": cfg.wave,
                "cheapTop": cfg.cheap_top,
                "attemptTimeoutSecs": cfg.attempt_timeout.as_secs(),
                "linkBudgetSecs": cfg.link_budget.as_secs(),
                "memoTtlSecs": tingyu_core::online::memo::LINK_MEMO_TTL.as_secs(),
                "lxFirst": s.lx_first,
                "lxFixedOrder": s.lx_fixed_order,
                "lxTopOnly": s.lx_top_only,
            },
            "sources": sources,
        }))
    }

    /// `/api/lx/scripts` POST：导入脚本。body `{name, script}` 或 `{name, url}`。
    ///
    /// 带 `url` 的一律把来源链接存进脚本（`{name, url}` 是拉取后入库，
    /// `{name, script, url}` 是粘贴正文但注明来源）——之后才能在线更新。
    async fn lx_save(&self, req: &Value) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        let name = req
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let code = req.get("script").and_then(Value::as_str).unwrap_or("");
        let url = req.get("url").and_then(Value::as_str).unwrap_or("");

        let entry = if !code.trim().is_empty() {
            // 先向宿主问声明，问不到也能存（只是不知道该在哪些源上启用）
            let decl = engine.list_script(None, Some(code)).await.ok();
            engine
                .store
                .add_with_url(code, Some(&name), decl.as_ref(), url)
                .map_err(|e| e.to_string())?
        } else if !url.trim().is_empty() {
            engine.add_from_url(url).await.map_err(|e| e.to_string())?
        } else {
            return Err("缺少 script 或 url".to_string());
        };
        Ok(json!({ "ok": true, "script": entry }))
    }

    /// `/api/lx/scripts/export`：把已安装的脚本（正文 + 来源地址 + 启用平台）打成 JSON 包。
    ///
    /// 脚本只存在用户的本地数据目录、不随仓库分发；这个包用于本地备份 / 迁机。
    fn lx_export(&self) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        let scripts = engine.store.list().map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(scripts.len());
        let mut missing: Vec<Value> = Vec::new();
        for s in scripts {
            let path = engine.store.script_path(&s.id);
            match std::fs::read_to_string(&path) {
                Ok(code) => {
                    let mut enabled = serde_json::Map::new();
                    for key in s.sources.keys() {
                        let on = s.enabled.get(key).copied().unwrap_or(false);
                        enabled.insert(key.clone(), Value::Bool(on));
                    }
                    out.push(json!({
                        "name": s.name,
                        "url": s.url,
                        "enabled": enabled,
                        "script": code,
                    }));
                }
                Err(e) => {
                    missing.push(json!({ "id": s.id, "name": s.name, "error": e.to_string() }));
                }
            }
        }
        Ok(json!({
            "ok": true,
            "format": "tingyu-lx-scripts",
            "version": 1,
            "exportedAt": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
            "count": out.len(),
            "scripts": out,
            "missing": missing,
        }))
    }

    /// `/api/lx/scripts/import`：导入导出包（`{scripts:[{name,url,script,enabled}]}` 或直接数组）。
    ///
    /// 同名脚本已存在 → 替换正文并重新探测声明；否则新增。`enabled` 只对脚本实际声明的源生效。
    async fn lx_import(&self, req: &Value) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        let items: Vec<Value> = match req.get("scripts").and_then(Value::as_array) {
            Some(arr) => arr.clone(),
            None => match req.as_array() {
                Some(arr) => arr.clone(),
                None => {
                    return Err("缺少 scripts 列表（需要导入的脚本包）".to_string());
                }
            },
        };
        if items.is_empty() {
            return Err("脚本包是空的，没有可导入的脚本".to_string());
        }
        let mut imported = 0usize;
        let mut updated = 0usize;
        let mut skipped = 0usize;
        let mut failed: Vec<Value> = Vec::new();
        for item in &items {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let code = item.get("script").and_then(Value::as_str).unwrap_or("");
            let url = item
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if code.trim().is_empty() && url.is_empty() {
                skipped += 1;
                continue;
            }
            let entry = if !code.trim().is_empty() {
                let decl = engine.list_script(None, Some(code)).await.ok();
                let old = if name.is_empty() {
                    None
                } else {
                    engine.store.list().ok().and_then(|list| {
                        list.into_iter().find(|e| e.name == name)
                    })
                };
                match old {
                    Some(old) => match engine.store.replace_body(&old.id, code, decl.as_ref()) {
                        Ok((entry, _)) => {
                            updated += 1;
                            entry
                        }
                        Err(e) => {
                            failed.push(json!({ "name": name, "error": e.to_string() }));
                            continue;
                        }
                    },
                    None => {
                        let hint = if name.is_empty() {
                            None
                        } else {
                            Some(name.as_str())
                        };
                        match engine
                            .store
                            .add_with_url(code, hint, decl.as_ref(), &url)
                        {
                            Ok(entry) => {
                                imported += 1;
                                entry
                            }
                            Err(e) => {
                                failed.push(json!({ "name": name, "error": e.to_string() }));
                                continue;
                            }
                        }
                    }
                }
            } else {
                match engine.add_from_url(&url).await {
                    Ok(entry) => {
                        imported += 1;
                        entry
                    }
                    Err(e) => {
                        failed.push(json!({ "name": name, "url": url, "error": e.to_string() }));
                        continue;
                    }
                }
            };
            if let Some(map) = item.get("enabled").and_then(Value::as_object) {
                for (raw_src, v) in map {
                    let on = v.as_bool().unwrap_or(false);
                    // 额外平台（哔哩哔哩/喜马拉雅/快手/YouTube/全民K歌…）与别名
                    // （qs/qishui/soda）都交给 store 解析成脚本实际声明的 key。
                    let _ = engine.store.set_enabled(&entry.id, raw_src, on);
                }
            }
        }
        Ok(json!({
            "ok": true,
            "imported": imported,
            "updated": updated,
            "skipped": skipped,
            "failed": failed,
        }))
    }

    /// `/api/lx/scripts/{id}/update`：用脚本存下的 url 重新拉取。
    ///
    /// 返回 `{script, changed}`；脚本不是从 URL 添加的时错误文案直出给前端。
    async fn lx_update(&self, id: &str) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        let (script, changed) = engine
            .update_from_url(id)
            .await
            .map_err(|e| e.to_string())?;
        Ok(json!({ "ok": true, "script": script, "changed": changed }))
    }

    /// `/api/lx/scripts/update`：批量更新所有带 url 的脚本。
    async fn lx_update_all(&self) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        let report = engine.update_all().await;
        Ok(json!({
            "ok": true,
            "updated": report.updated,
            "changed": report.changed,
            "failed": report.failed,
            "items": report.items,
        }))
    }

    /// `/api/lx/scripts/{id}` DELETE。
    fn lx_delete(&self, id: &str) -> Result<Value, String> {
        if id.trim().is_empty() {
            return Err("缺少脚本 id".to_string());
        }
        self.core
            .lx
            .store
            .delete(id)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "ok": true, "id": id }))
    }

    /// `/api/lx/scripts/{id}/enable`：body `{source, enabled}`。
    fn lx_enable(&self, id: &str, req: &Value) -> Result<Value, String> {
        let source = req
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if source.is_empty() {
            return Err("缺少 source".to_string());
        }
        // 前端发 `enabled`，Go 版也认 `on`
        let on = req
            .get("enabled")
            .or_else(|| req.get("on"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let entry = self
            .core
            .lx
            .store
            .set_enabled(id, &source, on)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "ok": true, "script": entry }))
    }

    /// `/api/lx/scripts/{id}/test`：问宿主这个脚本到底声明了哪些源。
    async fn lx_test(&self, id: &str) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        let decl = engine.refresh_decl(id).await.map_err(|e| e.to_string())?;
        let entry = engine.store.get(id).map_err(|e| e.to_string())?;
        Ok(json!({
            "ok": true,
            "sources": decl.sources.keys().cloned().collect::<Vec<_>>(),
            "meta": decl.meta,
            "script": entry,
        }))
    }

    /// `/api/lx/order`：body `{source, ids}`。
    fn lx_order(&self, req: &Value) -> Result<Value, String> {
        let source = req
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if source.is_empty() {
            return Err("缺少 source".to_string());
        }
        let ids: Vec<String> = req
            .get("ids")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let list = self
            .core
            .lx
            .store
            .set_order(&source, &ids)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "ok": true, "scripts": list }))
    }

    /// `/api/lx/host/start`：立刻拉起宿主，不必等第一次取链。
    async fn lx_host_start(&self) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        if engine.backend() == "embedded" {
            // 进程内嵌引擎没有独立宿主，随服务常驻，视为已就绪。
            return Ok(json!({ "ok": true, "base": "" }));
        }
        let (running, base, can_start) = engine.host_status();
        if running {
            return Ok(json!({ "ok": true, "base": base.unwrap_or_default() }));
        }
        if !can_start {
            return Err(format!(
                "当前后端 {} 不需要独立宿主",
                engine.backend()
            ));
        }
        // 没有一个「只启动不干活」的公开入口，就用一次内联探针把 ensure 带起来；
        // 探针必须是**合法**的 LX 脚本（要 inited），否则宿主会报编译错误。
        match engine.list_script(None, Some(SETUP_PROBE_SCRIPT)).await {
            Ok(_) => {
                let (_, base, _) = engine.host_status();
                Ok(json!({ "ok": true, "base": base.unwrap_or_default() }))
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// `/api/lx/compat-check`：脚本兼容性自检（装载级探针，不解析歌曲、不取链）。
    ///
    /// body 可带 `{ids?, timeoutMs?, concurrency?, probeNode?, offset?, limit?}`；
    /// 返回 `{items, summary, backend, embeddedAvailable, nodeAvailable,
    /// nodeChecked, timeoutMs, elapsedMs, total, offset, limit, truncated}`。
    async fn lx_compat_check(&self, req: &Value) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        let request: tingyu_core::online::lx::CompatRequest =
            serde_json::from_value(req.clone()).unwrap_or_default();
        let report = engine
            .compat_check(&request)
            .await
            .map_err(|e| e.to_string())?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    }

    /// `/api/online/setup`：在线源自检（Rust 独有的路由，Go 版没有）。
    ///
    /// 数据全部来自现有对象，不新造状态：源数看 `Registry`，脚本数看 `LxStore`，
    /// 宿主看 `LxEngine::host_status`，node 版本现场问一次 `node --version`
    /// （与 `lx/node.rs` 同一套 `TINGYU_NODE` 覆盖）。`missing` 是「修不了就点不亮」
    /// 的项，`hints` 是照着能做的下一步。
    async fn setup(&self) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        let registry = &self.core.registry;
        let sources: Vec<&'static str> = registry
            .keys()
            .into_iter()
            .filter(|k| registry.is_supported(*k))
            .collect();
        let scripts = engine.store.list().map(|v| v.len()).unwrap_or(0);
        let (running, base, can_start) = engine.host_status();
        let backend = engine.backend();
        let node_bin = engine.effective_node_path();
        let node = node_version(&node_bin).await;
        let enabled = self.lx_sources();

        let mut missing: Vec<String> = Vec::new();
        let mut hints: Vec<String> = Vec::new();
        if sources.is_empty() {
            missing.push("在线源：一个都没有注册".to_string());
            hints.push("检查 tingyu-sources 的 Registry 构造与 enable_kugou 配置".to_string());
        }
        if scripts == 0 {
            missing.push("LX 脚本：脚本库里还没有脚本".to_string());
            hints.push(
                "POST /api/lx/scripts，body {\"name\":\"…\",\"script\":\"…\"} 或 {\"name\":\"…\",\"url\":\"…\"}"
                    .to_string(),
            );
        } else if enabled.is_empty() {
            missing.push("LX 启用：脚本已导入，但没有在任一源上启用".to_string());
            hints.push(
                "POST /api/lx/scripts/{id}/enable，body {\"source\":\"wy\",\"enabled\":true}"
                    .to_string(),
            );
        } else {
            hints.push(format!("已启用的 LX 源：{}", enabled.join(",")));
        }
        if can_start && node.is_none() {
            missing.push("Node：找不到可用的 node，脚本宿主起不来".to_string());
            hints.push(
                "到 设置 → 依赖工具 一键安装 Node.js，或用 TINGYU_NODE 指向 node 可执行文件"
                    .to_string(),
            );
        }
        // 宿主脚本现在是四级解析 + 内嵌兜底（见 `lx::host_script`），正常永远不会缺；
        // 只有「数据目录不可写且临时目录也写不进去」才会走到这里，如实报解析路径。
        let host = engine.host_script();
        if can_start && !host.installed() {
            missing.push(format!(
                "Node 宿主脚本：{} 不可用（source={}）",
                host.path.display(),
                host.source.as_str()
            ));
            hints.push(match host.note.clone() {
                Some(note) => format!("{note}；可用 TINGYU_LX_HOST 指到一个可读的 host.mjs"),
                None => "用 TINGYU_LX_HOST 指向一个可读的 host.mjs".to_string(),
            });
        }
        if can_start && !running {
            hints.push(
                "Node 宿主是懒启动的：第一次取链会自动拉起，也可以 POST /api/lx/host/start"
                    .to_string(),
            );
        }
        // 健康度建议只针对启用中的源，直接复用 lx_health 的判据，避免第二套标准。
        if let Ok(health) = lx_health::report(&engine.store) {
            for a in lx_health::advice(&health) {
                hints.push(format!(
                    "{}：{}（{}）",
                    a.script_name,
                    a.reason,
                    a.action.as_str()
                ));
            }
        }

        let ready = !sources.is_empty()
            && scripts > 0
            && !enabled.is_empty()
            && (!can_start || node.is_some());
        Ok(json!({
            "ready": ready,
            "sources": sources.len(),
            "scripts": scripts,
            "host": {
                // 解析结果即真值：路径、来源、是否在盘上都在这里说清楚，
                // 前端「一键准备」据此判断还需不需要人干预。
                "installed": host.installed(),
                "path": host.path.display().to_string(),
                "source": host.source.as_str(),
                "note": host.note.clone(),
                "node": node,
                "backend": backend,
                "running": running,
                "base": base.unwrap_or_default(),
                "canStart": can_start,
            },
            "missing": missing,
            "hints": hints,
        }))
    }

    /// `/api/online/setup.install`：尽力把能自动修的修掉，**永远成功**。
    ///
    /// 能自动做的只有两件：补脚本目录、把 node 宿主拉起来。脚本正文与站点凭据
    /// 必须人工处理，如实列进 `skipped`，不假装装好。
    async fn setup_install(&self) -> Result<Value, String> {
        let engine = self.core.lx.as_ref();
        let mut installed: Vec<String> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();

        // 1) 脚本目录（`LxStore::open` 建过；被外部删掉也能补回来）
        let dir = engine.store.dir().to_path_buf();
        if !dir.exists() {
            match std::fs::create_dir_all(&dir) {
                Ok(()) => installed.push(format!("scripts-dir：{}", dir.display())),
                Err(e) => skipped.push(format!("scripts-dir：建不出来（{e}）")),
            }
        }

        // 2) 宿主脚本：内嵌资产在 `LxEngine::new` 里就已经落盘，这里只报现状
        let hs = engine.host_script();
        if hs.source == tingyu_core::online::lx::HostSource::Embedded && hs.installed() {
            installed.push(format!(
                "host-script：内嵌资产已落盘（{}，{} 字节）",
                hs.path.display(),
                std::fs::metadata(&hs.path).map(|m| m.len()).unwrap_or(0)
            ));
        }

        // 3) 宿主：嵌入式不用管，node 后端缺 node 就只能报出来
        let (running, base, can_start) = engine.host_status();
        let node_bin = engine.effective_node_path();
        if !can_start {
            installed.push(format!(
                "lx-backend：{}（进程内宿主，不需要子进程）",
                engine.backend()
            ));
        } else if running {
            installed.push(format!("node-host：已在运行（{}）", base.unwrap_or_default()));
        } else if node_version(&node_bin).await.is_none() {
            skipped.push(
                "node-host：找不到可用的 node（到设置 → 依赖工具一键安装 Node.js，或设 TINGYU_NODE）"
                    .to_string(),
            );
        } else if !hs.installed() {
            // 四级解析都落空（数据目录与临时目录都不可写）。先自检文件在不在，
            // 比拉起一个必然失败的子进程干净。
            skipped.push(format!(
                "node-host：宿主脚本不可用（{}，source={}{}）",
                hs.path.display(),
                hs.source.as_str(),
                hs.note
                    .as_ref()
                    .map(|n| format!("；{n}"))
                    .unwrap_or_default()
            ));
        } else {
            // 拉起宿主可能很久，给个上限，别让自检端点挂住。
            match tokio::time::timeout(
                Duration::from_secs(20),
                engine.list_script(None, Some(SETUP_PROBE_SCRIPT)),
            )
            .await
            {
                Ok(Ok(decl)) => installed.push(format!(
                    "node-host：已拉起（{}，探针声明 {} 个源）",
                    engine.host_status().1.unwrap_or_default(),
                    decl.sources.len()
                )),
                Ok(Err(e)) => skipped.push(format!("node-host：拉起失败（{e}）")),
                Err(_) => skipped.push("node-host：拉起超时（20s）".to_string()),
            }
        }

        // 4) 只能人工的两件
        if engine.store.list().map(|v| v.is_empty()).unwrap_or(true) {
            skipped.push("lx-scripts：脚本正文需要人工导入（POST /api/lx/scripts）".to_string());
        }
        skipped.push("cookie：站点要求登录时只能手工配置（env NETEASE_COOKIE）".to_string());

        Ok(json!({
            "installed": installed,
            "skipped": skipped,
            "reason": if skipped.is_empty() {
                Value::Null
            } else {
                json!("skipped 里的项属于可选/人工步骤，不影响其他能力")
            },
        }))
    }

    /// 榜单目录：`kind` 为空 / `all` 时全量，`limit` 为 0 表示不限。
    async fn charts_value(&self, kind: &str, limit: usize) -> Result<Value, String> {
        let raw = kind.trim();
        let list: Vec<&'static charts::Chart> = if raw.is_empty() || raw.eq_ignore_ascii_case("all")
        {
            charts::all().iter().collect()
        } else {
            let k = parse_chart_kind(raw).ok_or_else(|| {
                format!("未知榜单类型：{raw}（hot|new|rising|original|singer|all）")
            })?;
            charts::by_kind(k)
        };
        let cap = if limit == 0 { list.len() } else { limit };
        // 只保留真能取到曲目的源：`kw`/`mg` 在上游没有可用的公开榜单接口，
        // 留在响应里就是「零首」的假条目（用户现场反馈的正是这个）。
        let list: Vec<&'static charts::Chart> = list
            .into_iter()
            .filter(|c| chart_data::fetchable(c.source))
            .take(cap)
            .collect();
        // 缓存优先 + 三源并行 + 整批 8s 预算（冷启动不卡首屏，单源失败只降级自己）。
        let reqs: Vec<(String, String)> = list
            .iter()
            .map(|c| (c.source.to_string(), c.id.to_string()))
            .collect();
        let fetched = chart_data::list(&self.core.ctx, &reqs).await;
        let items: Vec<Value> = list
            .iter()
            .zip(fetched.iter())
            .map(|(c, d)| chart_value(c, d))
            .collect();
        let total = items.len();
        Ok(json!({ "items": items, "count": total }))
    }

    /// 取一个歌单（榜单本质就是固定 id 的歌单，两者共用这条路）。
    async fn playlist_body(
        &self,
        source: &str,
        id: &str,
        fresh: bool,
    ) -> Result<PlaylistBody, String> {
        let key = format!(
            "{}:{}",
            tingyu_sources::normalize_source(source).unwrap_or(source),
            id
        );
        cached_playlist(&self.playlist_cache, &key, fresh, || async {
            let src = self
                .core
                .registry
                .get(source)
                .ok_or_else(|| format!("未知音源：{source}"))?;
            let pl = src
                .playlist(&self.core.ctx, id)
                .await
                .map_err(|e| e.to_string())?;
            let tracks = playlist_tracks(&pl);
            Ok(PlaylistBody {
                name: pl.name,
                cover: pl.cover,
                tracks,
                creator_nickname: pl.creator_nickname,
                creator_avatar: pl.creator_avatar,
                creator_id: pl.creator_id,
            })
        })
        .await
    }

    /// `/api/online/chart`：榜单内容。
    async fn chart(&self, req: &Value) -> Result<Value, String> {
        let source = req.get("source").and_then(Value::as_str).unwrap_or("");
        let id = req.get("id").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() {
            return Err("缺少榜单 id".to_string());
        }
        let fresh = wants_fresh(req);
        // 目录榜单统一走榜单真取数（与 `/api/online/charts` 同源同缓存），
        // 不再先绕歌单接口：否则列表 count 与详情曲目数会来自两条不同路径
        // （如网易云热歌榜列表 100、详情 200）。
        let norm = tingyu_sources::normalize_source(source).unwrap_or(source);
        if let Some(c) = charts::find(norm, id) {
            let d = chart_data::get(&self.core.ctx, norm, id, fresh).await;
            if d.items.is_empty() {
                let why = d
                    .error
                    .clone()
                    .unwrap_or_else(|| "榜单接口没取到曲目".to_string());
                return Err(format!("取不到这个榜单的曲目：{why}"));
            }
            return Ok(json!({
                "name": c.name,
                "cover": chart_cover(&d),
                "source": source,
                "id": id,
                "items": chart_items(&d),
                "note": "",
            }));
        }
        // 先走歌单接口（老路径）；它取不到（如 QQ 榜单没有可播歌单、或源站
        // 限流）或返回空曲目时，退回榜单真取数，并注明这次用了哪条路。
        let mut note = String::new();
        let PlaylistBody {
            mut name,
            mut cover,
            tracks: mut items,
            ..
        } = match self.playlist_body(source, id, fresh).await {
            Ok(v) => v,
            Err(e) => {
                note = format!("歌单接口取不到（{e}），改用榜单接口");
                PlaylistBody::default()
            }
        };
        if items.is_empty() {
            let d = chart_data::get(&self.core.ctx, source, id, fresh).await;
            if d.items.is_empty() {
                let why = d
                    .error
                    .clone()
                    .unwrap_or_else(|| "榜单接口也没取到曲目".to_string());
                if note.is_empty() {
                    note = why.clone();
                }
                if items.is_empty() && name.is_empty() {
                    return Err(format!("取不到这个榜单的曲目：{why}"));
                }
            } else {
                if name.is_empty() {
                    name = d.name.clone();
                }
                if cover.is_empty() {
                    cover = d.cover.clone();
                }
                items = chart_items(&d);
                if note.is_empty() {
                    note = "歌单接口没有曲目，改用榜单接口".to_string();
                }
            }
        }
        // 目录里有登记就用中文名（歌单接口给的名字往往是源站的数字标题）
        let name = match charts::find(source, id) {
            Some(c) => c.name.to_string(),
            None => name,
        };
        Ok(json!({
            "name": name,
            "cover": cover,
            "source": source,
            "id": id,
            "items": items,
            // 空字符串 = 走的是歌单接口；非空说明降级过并给原因。
            "note": note,
        }))
    }

    /// `/api/online/playlist`：任意歌单。
    async fn playlist(&self, req: &Value) -> Result<Value, String> {
        let source = req.get("source").and_then(Value::as_str).unwrap_or("");
        let id = req.get("id").and_then(Value::as_str).unwrap_or("");
        if id.is_empty() {
            return Err("缺少歌单 id".to_string());
        }
        let fresh = wants_fresh(req);
        let PlaylistBody {
            name,
            cover,
            tracks,
            creator_nickname,
            creator_avatar,
            creator_id,
        } = self.playlist_body(source, id, fresh).await?;
        Ok(json!({
            "name": name,
            "cover": cover,
            "source": source,
            "id": id,
            "tracks": tracks,
            "items": tracks,
            "creator_nickname": creator_nickname,
            "creator_avatar": creator_avatar,
            "creator_id": creator_id,
        }))
    }

    /// `/api/online/playlist/search`：搜歌单。
    async fn playlist_search(&self, req: &Value) -> Result<Value, String> {
        let q = req
            .get("q")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if q.is_empty() {
            return Err("缺少歌单关键词".to_string());
        }
        let source = req.get("source").and_then(Value::as_str).unwrap_or("");
        let limit = req
            .get("limit")
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(24)
            .clamp(1, 100);
        let src = self
            .core
            .registry
            .get(source)
            .ok_or_else(|| format!("未知音源：{source}"))?;
        let out = src
            .playlist_search(&self.core.ctx, &q, limit)
            .await
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "name": q,
            "cover": "",
            "source": source,
            "id": "",
            "tracks": [],
            "items": [],
            "playlists": out.items,
            "count": out.count,
        }))
    }

    /// `/api/online/user/search`：搜索网易云用户。
    async fn search_users(&self, req: &Value) -> Result<Value, String> {
        let q = v_str(req, "q");
        if q.is_empty() {
            return Err("缺少用户搜索关键词".to_string());
        }
        let limit = req_usize(
            req,
            "limit",
            tingyu_core::online::USER_SEARCH_DEFAULT_LIMIT,
            tingyu_core::online::USER_SEARCH_MAX_LIMIT,
        );
        let offset = req_offset(req, "offset");
        let page = tingyu_core::online::search_users(&self.core, &q, limit, offset)
            .await
            .map_err(|e| e.to_string())?;
        serde_json::to_value(page).map_err(|e| format!("序列化用户搜索结果失败：{e}"))
    }

    /// `/api/online/user/playlists`：用户空间歌单列表（分页）。
    async fn user_playlists(&self, req: &Value) -> Result<Value, String> {
        let uid = v_str(req, "uid");
        if uid.is_empty() {
            return Err("缺少用户 uid".to_string());
        }
        let limit = req_usize(
            req,
            "limit",
            tingyu_core::online::USER_PLAYLIST_DEFAULT_LIMIT,
            tingyu_core::online::USER_PLAYLIST_MAX_LIMIT,
        );
        let offset = req_offset(req, "offset");
        let page = tingyu_core::online::user_playlists(&self.core, &uid, limit, offset)
            .await
            .map_err(|e| e.to_string())?;
        serde_json::to_value(page).map_err(|e| format!("序列化用户歌单失败：{e}"))
    }

    /// `/api/online/playlist/tracks`：歌单曲目分页（突破 1000 首上限）。
    async fn playlist_tracks(&self, req: &Value) -> Result<Value, String> {
        let raw_source = v_str(req, "source");
        let source = if raw_source.is_empty() {
            "wy".to_string()
        } else {
            tingyu_sources::normalize_source(&raw_source)
                .map(str::to_string)
                .unwrap_or(raw_source)
        };
        let id = v_str(req, "id");
        if id.is_empty() {
            return Err("缺少歌单 id".to_string());
        }
        let limit = req_usize(
            req,
            "limit",
            tingyu_core::online::PLAYLIST_TRACKS_DEFAULT_LIMIT,
            tingyu_core::online::PLAYLIST_TRACKS_MAX_LIMIT,
        );
        let offset = req_offset(req, "offset");
        // 目录榜单与列表同源：直接对 chart_data 的完整曲目做分页，
        // 保证 `/api/online/charts` 的 count、`/api/online/chart` 的 items 与本接口
        // 的 total / 实际可翻页曲目数完全一致。
        if let Some(c) = charts::find(&source, &id) {
            let fresh = wants_fresh(req);
            let d = chart_data::get(&self.core.ctx, &source, &id, fresh).await;
            if d.items.is_empty() {
                let why = d
                    .error
                    .unwrap_or_else(|| "榜单接口没取到曲目".to_string());
                return Err(format!("取不到这个榜单的曲目：{why}"));
            }
            return Ok(chart_playlist_page(c, &source, &id, &d, limit, offset));
        }
        let page =
            tingyu_core::online::playlist_tracks_page(&self.core, &source, &id, limit, offset)
                .await
                .map_err(|e| e.to_string())?;
        serde_json::to_value(page).map_err(|e| format!("序列化歌单曲目页失败：{e}"))
    }

    /// `/api/online/artists`：源站普遍没有稳定的歌手检索接口，
    /// 拿一次歌曲搜索的结果按演唱者聚合成歌手条目（与 Go 版同策略）。
    async fn artists(&self, req: &Value) -> Result<Value, String> {
        let q = req
            .get("q")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if q.is_empty() {
            return Err("缺少搜索关键词".to_string());
        }
        // 聚合要比普通搜索看得多一点，否则小众歌手聚合不出条目。
        let want = req
            .get("limit")
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(60)
            .clamp(60, 200);

        let mut raw: Vec<(String, String, String, String)> = Vec::new();
        for key in SOURCE_KEYS.iter() {
            let Some(src) = self.core.registry.get(key) else {
                continue;
            };
            if !src.supported() {
                continue;
            }
            if let Ok(list) = src.search(&self.core.ctx, &q, want).await {
                for s in list {
                    raw.push((s.name, s.singer, s.cover, s.source));
                }
            }
        }

        // 一个条目可能挂「A、B」「A/B」「A & B」多个演唱者，先拆再计数。
        let mut order: Vec<(String, i64, String, String, String)> = Vec::new();
        let mut index: std::collections::HashMap<String, usize> = Default::default();
        for (name, singer, cover, source) in raw {
            let trimmed = singer.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
                continue;
            }
            for one in split_singers(trimmed) {
                let k = one.to_lowercase();
                match index.get(&k) {
                    Some(&i) => order[i].1 += 1,
                    None => {
                        index.insert(k, order.len());
                        order.push((one, 1, cover.clone(), source.clone(), name.clone()));
                    }
                }
            }
        }

        let qn = q.to_lowercase();
        order.sort_by(|a, b| {
            let ha = a.0.to_lowercase().contains(&qn);
            let hb = b.0.to_lowercase().contains(&qn);
            hb.cmp(&ha).then(b.1.cmp(&a.1)).then(a.0.cmp(&b.0))
        });

        let limit = req
            .get("limit")
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(30)
            .clamp(1, 99);
        let items: Vec<Value> = order
            .iter()
            .take(limit)
            .map(|(name, count, cover, source, sample)| {
                json!({
                    "name": name,
                    "count": count,
                    "cover": cover,
                    "source": source,
                    "sample": sample,
                })
            })
            .collect();
        Ok(json!({ "items": items }))
    }

    /// `/api/online/probe`：批量探活。解析不出来不判死，标 unknown。
    async fn probe(&self, req: &Value) -> Result<Value, String> {
        let items = req
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            return Err("items 为空".to_string());
        }
        let mut out: Vec<Value> = Vec::new();
        for it in items.into_iter().take(60) {
            let source = it.get("source").and_then(Value::as_str).unwrap_or("");
            let id = it.get("id").and_then(Value::as_str).unwrap_or("");
            let key = it
                .get("key")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{source}:{id}"));
            if source.is_empty() || id.is_empty() {
                out.push(json!({
                    "key": key, "playable": null, "definitive": false,
                    "unknown": true, "reason": "缺少 source/id",
                    "size": 0, "ctype": "", "ms": 0, "cached": false,
                }));
                continue;
            }
            let Some(src) = self.core.registry.get(source) else {
                out.push(json!({
                    "key": key, "playable": null, "definitive": false,
                    "unknown": true, "reason": format!("未知音源：{source}"),
                    "size": 0, "ctype": "", "ms": 0, "cached": false,
                }));
                continue;
            };
            let name = it.get("name").and_then(Value::as_str).unwrap_or("");
            let singer = it.get("singer").and_then(Value::as_str).unwrap_or("");
            let started = std::time::Instant::now();
            let resolved = src
                .resolve(
                    &self.core.ctx,
                    ResolveRequest {
                        id,
                        name,
                        singer,
                        album: "",
                        quality: quality::Quality::default(),
                    },
                )
                .await;
            let ms = started.elapsed().as_millis() as i64;
            match resolved {
                Ok(song) if song.has_url() => out.push(json!({
                    "key": key, "playable": true, "definitive": true, "reason": "",
                    "size": song.size.unwrap_or(0), "ctype": song.ext,
                    "ms": ms, "cached": false,
                })),
                Ok(_) => out.push(json!({
                    "key": key, "playable": false, "definitive": true,
                    "reason": "源站未返回直链", "size": 0, "ctype": "",
                    "ms": ms, "cached": false,
                })),
                Err(e) => out.push(json!({
                    "key": key, "playable": null, "definitive": false,
                    "unknown": true, "reason": e.to_string(),
                    "size": 0, "ctype": "", "ms": ms, "cached": false,
                })),
            }
        }
        Ok(json!({ "items": out }))
    }

    /// `/api/online/meta`：批量补齐 size / quality / ext / duration。
    async fn meta(&self, req: &Value) -> Result<Value, String> {
        let items = req
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            return Err("items 为空".to_string());
        }
        let mut out: Vec<Value> = Vec::new();
        for it in items.into_iter().take(40) {
            let source = it.get("source").and_then(Value::as_str).unwrap_or("");
            let id = it.get("id").and_then(Value::as_str).unwrap_or("");
            let key = it
                .get("key")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{source}:{id}"));
            let duration = it.get("duration").and_then(Value::as_i64).unwrap_or(0);
            let name = it.get("name").and_then(Value::as_str).unwrap_or("");
            let singer = it.get("singer").and_then(Value::as_str).unwrap_or("");
            let resolved = match self.core.registry.get(source) {
                Some(src) if !source.is_empty() && !id.is_empty() => {
                    src.resolve(
                        &self.core.ctx,
                        ResolveRequest {
                            id,
                            name,
                            singer,
                            album: "",
                            quality: quality::Quality::default(),
                        },
                    )
                    .await
                }
                _ => Err(SourceError::unsupported("未知音源".to_string())),
            };
            match resolved {
                Ok(song) => {
                    let bitrate_k = song.bitrate / 1000;
                    out.push(json!({
                        "key": key,
                        "size": song.size.unwrap_or(0),
                        "quality": if bitrate_k > 0 { format!("{bitrate_k}k") } else { String::new() },
                        "ext": song.ext,
                        "duration": song.duration_s.unwrap_or(duration as u32) as i64,
                    }));
                }
                Err(e) => out.push(json!({
                    "key": key, "size": 0, "quality": "", "ext": "",
                    "duration": duration, "error": e.to_string(),
                })),
            }
        }
        Ok(json!({ "items": out }))
    }

    /// `/api/online/alternatives`：跨源候选列表。
    async fn alternatives(&self, req: &Value) -> Result<Value, String> {
        let name = req
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty() {
            return Err("缺少歌名".to_string());
        }
        let singer = req
            .get("singer")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let limit = req
            .get("limit")
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(20)
            .clamp(1, 100);
        let exclude: std::collections::HashSet<String> = req
            .get("exclude")
            .and_then(Value::as_str)
            .unwrap_or("")
            .split(',')
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        let keyword = format!("{} {}", name, singer).trim().to_string();
        let want = (limit * 3).max(20);
        let mut raw: Vec<Song> = Vec::new();
        for key in SOURCE_KEYS.iter() {
            let Some(src) = self.core.registry.get(key) else {
                continue;
            };
            if !src.supported() {
                continue;
            }
            if let Ok(list) = src.search(&self.core.ctx, &keyword, want).await {
                raw.extend(list);
            }
        }

        let mut seen: std::collections::HashSet<String> = Default::default();
        let mut items: Vec<Value> = Vec::new();
        for s in raw {
            if s.source.is_empty() || s.id.is_empty() {
                continue;
            }
            if exclude.contains(&s.source.to_lowercase()) {
                continue;
            }
            if !seen.insert(format!("{}:{}", s.source, s.id)) {
                continue;
            }
            items.push(song_value(&s));
            if items.len() >= limit {
                break;
            }
        }
        Ok(json!({ "items": items }))
    }

    // ----------------------------------------------------------------------
    // typed 方法共用的私有实现（HTTP API 与 typed 调用走同一条路）
    // ----------------------------------------------------------------------

    /// 多源并发取歌词。
    // 目前只有 typed `lyric()` 用到它；HTTP 侧 `/api/online/lyric` 仍由
    // `api/online_api.rs` 直连 core，所以 bin 目标上看起来是「未调用」。
    #[allow(dead_code)]
    async fn lyric_value(&self, source: &str, name: &str, singer: &str) -> Result<Value, String> {
        let key = if source.trim().is_empty() {
            lyric_default_source()
        } else {
            source.trim().to_ascii_lowercase()
        };
        let budget = Budget::new(Duration::from_secs(20));
        let got = self
            .core
            .resolver
            .lyric_full(&key, name, singer, &budget)
            .await
            .map_err(|e| e.to_string())?;
        let has_lyric = !got.lyric.trim().is_empty();
        Ok(json!({
            "lyric": got.lyric,
            "trans": got.trans,
            "source": key,
            "name": name,
            "singer": singer,
            "has_lyric": has_lyric,
        }))
    }

    /// 把请求体里的字段拼成 `PlayRequest` 再取链。
    ///
    /// `lx_only` = 只走自定义源脚本（`/api/lx/play` 的语义）。
    /// 用户设置「只用 LX 脚本源」（`settings.lxOnly`）同样生效：这里与入参取或，
    /// 让经门面（`/api/online/*` 及 fnos/Subsonic 等）的取链也先走 LX。
    async fn play_from(
        &self,
        req: &Value,
        lx_only: bool,
        budget_secs: u64,
    ) -> Result<Value, String> {
        let lx_only = lx_only
            || self
                .deps
                .as_ref()
                .map(|d| d.db.settings().lx_only)
                .unwrap_or(false);
        let lx_policy = self
            .deps
            .as_ref()
            .map(|d| {
                let s = d.db.settings();
                tingyu_core::online::LxPolicy {
                    first: s.lx_first,
                    fixed_order: s.lx_fixed_order,
                    top_only: s.lx_top_only,
                }
            })
            .unwrap_or_default();
        let id = v_str(req, "id");
        if id.is_empty() {
            return Err("缺少 id".to_string());
        }
        let play = PlayRequest {
            source: v_str(req, "source"),
            id,
            name: v_str(req, "name"),
            singer: v_str(req, "singer"),
            album: v_str(req, "album"),
            duration: v_i64(req, "duration"),
            quality: {
                let q = v_str(req, "quality");
                if q.is_empty() {
                    "auto".to_string()
                } else {
                    q
                }
            },
            stream: v_bool(req, "stream"),
            lx_only,
            lx_policy,
        };
        let budget = Budget::new(Duration::from_secs(budget_secs));
        let played = self
            .core
            .play(&play, &budget)
            .await
            .map_err(|e| e.to_string())?;
        serde_json::to_value(&played).map_err(|e| e.to_string())
    }

    /// 只有裸 id（fnos 的 `online_id` 不带源前缀）时逐源试着解析直链。
    ///
    /// 外面套了总预算 + 60s 负缓存，见 [`Self::url_by_id_once`] 的说明。
    async fn url_by_id(&self, raw: &str, quality_raw: &str) -> Result<Value, String> {
        const NEG_TTL: Duration = Duration::from_secs(60);
        const NEG_CAP: usize = 512;
        const TOTAL_BUDGET: Duration = Duration::from_secs(5);

        let key = format!("{}|{}", raw, quality_raw.trim());
        match self.url_neg.lock() {
            Ok(mut cache) => {
                if neg_cache_hit(&mut cache, &key, NEG_TTL) {
                    return Err(format!(
                        "按 id `{raw}` 取链失败（{}s 内刚失败过，请稍后重试）",
                        NEG_TTL.as_secs()
                    ));
                }
            }
            // 锁中毒只是丢掉缓存，不该让请求失败
            Err(poisoned) => poisoned.into_inner().clear(),
        }

        let got = match tokio::time::timeout(TOTAL_BUDGET, self.url_by_id_once(raw, quality_raw)).await
        {
            Ok(r) => r,
            Err(_) => Err(format!(
                "按 id `{raw}` 取链超时：{}s 预算用完",
                TOTAL_BUDGET.as_secs()
            )),
        };

        if got.is_err() {
            if let Ok(mut cache) = self.url_neg.lock() {
                // 顺手做一次有界裁剪：只留还在 TTL 里的，别让它只增不减
                if cache.len() >= NEG_CAP {
                    cache.retain(|_, at| at.elapsed() < NEG_TTL);
                }
                cache.insert(key, std::time::Instant::now());
            }
        }
        got
    }

    /// 真的逐源试一遍（无预算、无缓存，由 [`Self::url_by_id`] 包一层）。
    async fn url_by_id_once(&self, raw: &str, quality_raw: &str) -> Result<Value, String> {
        let q = quality_raw.trim();
        let quality = quality::Quality::parse(if q.is_empty() || q.eq_ignore_ascii_case("auto") {
            "128k"
        } else {
            q
        })
        .unwrap_or_default();
        let mut tried: Vec<String> = Vec::new();
        for key in tingyu_sources::SUPPORTED_KEYS.iter() {
            // 汽水音乐匿名只能拿到加密音频，且按 id 取链需要先搜歌名；
            // 这里按 id 逐源盲试时跳过，避免每次多打两次上游请求。
            if *key == tingyu_sources::KEY_QS {
                continue;
            }
            let Some(src) = self.core.registry.get(key) else {
                continue;
            };
            if !src.supported() {
                continue;
            }
            let req = ResolveRequest {
                id: raw,
                name: "",
                singer: "",
                album: "",
                quality,
            };
            match src.resolve(&self.core.ctx, req).await {
                Ok(song) if song.has_url() => {
                    let mut v = song_value(&song);
                    v["url"] = json!(song.download_url);
                    v["headers"] = json!(song.headers.iter().cloned().collect::<Vec<_>>());
                    v["bitrate"] = json!(song.bitrate);
                    return Ok(v);
                }
                Ok(_) => tried.push(format!("{key}: 源站没有给出直链")),
                Err(e) => tried.push(format!("{key}: {e}")),
            }
        }
        Err(format!("按 id `{raw}` 取链失败：{}", tried.join("；")))
    }

    /// 多源并发搜歌单（`/api/online/playlist.search` 的 typed 版）。
    #[allow(dead_code)]
    async fn playlist_search_value(&self, q: &str, limit: usize) -> Result<Value, String> {
        if q.trim().is_empty() {
            return Err("缺少歌单关键词".to_string());
        }
        let limit = limit.clamp(1, 100);
        let mut items: Vec<Value> = Vec::new();
        let mut errors: Vec<Value> = Vec::new();
        for key in SOURCE_KEYS.iter() {
            let Some(src) = self.core.registry.get(key) else {
                continue;
            };
            if !src.supported() {
                continue;
            }
            match src.playlist_search(&self.core.ctx, q, limit).await {
                Ok(out) => {
                    for it in out.items {
                        if let Ok(v) = serde_json::to_value(&it) {
                            items.push(v);
                        }
                    }
                }
                Err(e) => errors.push(json!({ "source": key, "error": e.to_string() })),
            }
        }
        let total = items.len();
        Ok(json!({
            "items": items,
            "count": total,
            "keyword": q,
            "partial": !errors.is_empty(),
            "errors": errors,
        }))
    }

    /// `/api/online/playlist/import`：把在线歌单导入成本地歌单。
    ///
    /// 三环里「归属」与「注册」都在这里：
    ///
    /// * `owner` 只认 HTTP 层注入的登录身份（`api/online_api.rs::inject_identity`），
    ///   前端传的 `owner`/`user` 一律不算数；
    /// * 每首歌先按 `online_source + online_id` 找库里已有曲目，找不到才走
    ///   `Collections::register_virtual_track` 建成 `path=""` 的虚拟 Track ——
    ///   这就是「在线曲目进歌单」的唯一入口（FINOS 兼容层走的是同一条路）；
    /// * 要落地文件时排下载任务，**enqueue 成功之后**才写 pending：失败不留孤儿；
    ///   `pending.token` 存队列 task id，下载终态由 [`backfill_after_download`] 反查回填；
    /// * 不下载的歌：虚拟曲目本身已经在歌单里，pending 直接记 done（`added` 靠它计数）。
    async fn playlist_import(&self, req: &Value) -> Result<Value, String> {
        let tracks = import_tracks(req, "导入")?;
        let (owner, admin) = import_owner(req)?;
        let deps = self.deps.as_ref().ok_or_else(|| IMPORT_NO_DEPS.to_string())?;
        let coll = Collections::new(deps.db.clone());
        let pid = import_playlist(req, &coll, deps.db.as_ref(), &owner, admin)?;
        // 歌单封面：下载进共享封面库，歌单 cover 存 key（Web 走 /api/cover/<key>，
        // 飞牛端封面接口读同一个 key）；下载失败则退回存原始 URL（Web 代理显示）。
        let cover_src = v_str(req, "cover");
        if !cover_src.trim().is_empty() {
            let existing = deps
                .db
                .playlist(&pid)
                .map(|p| p.cover.clone())
                .unwrap_or_default();
            if existing.trim().is_empty() {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
                match self.scrape_cover(&cover_src, deps, deadline).await {
                    Some(key) => {
                        coll.set_cover(&pid, &key);
                    }
                    None => {
                        coll.set_cover(&pid, cover_src.trim());
                    }
                }
            }
        }
        let target = format!("{}{pid}", pending::TARGET_PLAYLIST);
        let download_all = req.get("download").and_then(Value::as_bool).unwrap_or(false);
        let now = crate::util::now_unix();
        let ids = import_local_ids(&coll, deps.db.as_ref(), &tracks)?;
        let mut pendings: Vec<Pending> = Vec::with_capacity(tracks.len());
        for (i, (v, url_hint)) in tracks.iter().enumerate() {
            let local = ids[i].clone();
            let mut pr = pending::PendingRequest::new(&v.source, &v.id, &v.name, &target);
            pr.singer = v.singer.clone();
            pr.album = v.album.clone();
            pr.cover = v.cover.clone();
            let mut p = pending::create(
                &pr,
                &pending::pending_id(&v.source, &v.id, &target),
                now,
            )?;
            // 曲目已经在歌单里了（虚拟或既有本地曲目），下载只是把它升级成文件。
            p.local_track_id = local.clone();
            if download_all || !url_hint.trim().is_empty() {
                match self.enqueue_import_download(v, url_hint, &owner).await {
                    Ok(task_id) => {
                        // 队列接住了才算「在跑」：task id 存 token，回填靠它反查。
                        p.token = task_id;
                        pending::mark_running(&mut p, now);
                    }
                    Err(e) => pending::mark_failed(&mut p, &e, now),
                }
            } else {
                pending::mark_done(&mut p, &local, now);
            }
            pendings.push(p);
        }
        coll.add_tracks(&pid, &ids);
        {
            let mut g = deps.db.write();
            for p in pendings {
                match g.data.pending.iter_mut().find(|x| x.id == p.id) {
                    Some(old) => *old = p,
                    None => g.data.pending.push(p),
                }
            }
        }
        deps.db.save();
        let list = deps.db.read().data.pending.clone();
        Ok(import_job_value(&pid, &list))
    }

    /// `/api/online/playlist/favorite`：把整张在线歌单收藏。
    ///
    /// 归属同样只认注入身份（不同用户互不可见）；在线曲目先注册成虚拟 Track
    /// 再收藏 —— `Collections::set_favorite` 要求曲目在库里存在，这是它和
    /// `register_virtual_track` 的接线点。`on` 省略时逐首切换。
    async fn playlist_favorite(&self, req: &Value) -> Result<Value, String> {
        let tracks = import_tracks(req, "收藏")?;
        let (user, _admin) = import_owner(req)?;
        let deps = self.deps.as_ref().ok_or_else(|| IMPORT_NO_DEPS.to_string())?;
        let coll = Collections::new(deps.db.clone());
        let explicit = req.get("on").and_then(Value::as_bool);
        let ids = import_local_ids(&coll, deps.db.as_ref(), &tracks)?;
        let (mut added, mut removed) = (0i64, 0i64);
        {
            // 一次写锁 + 一次落盘（旧实现逐首 toggle_favorite，每首整库写盘）。
            let mut g = deps.db.write();
            let now = crate::util::now_unix();
            let map = g.data.favorites_by_user.entry(user.clone()).or_default();
            for local in &ids {
                let on = match explicit {
                    Some(on) => on,
                    None => !map.contains_key(local),
                };
                if on {
                    if !map.contains_key(local) {
                        map.insert(local.clone(), now);
                        added += 1;
                    }
                } else if map.remove(local).is_some() {
                    removed += 1;
                }
            }
        }
        deps.db.save();
        Ok(json!({
            "user": user,
            "count": ids.len(),
            "added": added,
            "removed": removed,
            "ids": ids,
        }))
    }

    /// `/api/online/playlist/import/{id}`：把该歌单的 pending 汇总成 `ImportJob`。
    ///
    /// 这条是**真实现**：`Persisted.pending` 里 `target == playlist:<id>` 的记录
    /// 就是导入作业的进度（`done` 用 `local_track_id` 判定「已写入本地歌单」）。
    /// 等驱动环节接上（下载完成 → 扫库 → 回填），这条臂不用改。
    async fn playlist_import_get(&self, req: &Value) -> Result<Value, String> {
        let pid = v_str(req, "id");
        if pid.is_empty() {
            return Err("缺少歌单 id".to_string());
        }
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| IMPORT_NO_DEPS.to_string())?;
        // 归属校验：HTTP 层注入了登录身份时，只有歌单可见的用户（管理员/歌单主/
        // 公共歌单）能看该歌单的导入进度；req 没有 user 是内部直调/旧测试，放行。
        let user = v_str(req, "user");
        let admin = req.get("admin").and_then(Value::as_bool).unwrap_or(false);
        if !user.is_empty() && !admin {
            let coll = Collections::new(deps.db.clone());
            match deps.db.playlist(&pid) {
                Some(p) if coll.can_view(&p, &user, admin) => {}
                _ => return Err("没有权限查看该导入作业".to_string()),
            }
        }
        let list = { deps.db.read().data.pending.clone() };
        let job = import_job_value(&pid, &list);
        if job.get("total").and_then(Value::as_i64).unwrap_or(0) == 0 {
            return Err(IMPORT_GET_NOT_WIRED.to_string());
        }
        Ok(job)
    }

    /// 给要落地的导入曲目排一个下载任务，返回队列 task id。
    ///
    /// 直链优先用请求里带的 `url`（前端搜索结果里本来就有，省一次取链），
    /// 没有才走 [`Self::play_from`]；取不到就把这一条记 failed，不拖累整批。
    async fn enqueue_import_download(
        &self,
        v: &VirtualTrack,
        url_hint: &str,
        owner: &str,
    ) -> Result<String, String> {
        let mut url = url_hint.trim().to_string();
        if url.is_empty() {
            let req = json!({
                "source": v.source,
                "id": v.id,
                "name": v.name,
                "singer": v.singer,
                "album": v.album,
            });
            let played = self.play_from(&req, false, 45).await?;
            url = played
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
        }
        if url.is_empty() {
            return Err("取链失败：没有拿到直链".to_string());
        }
        let mut dreq = DownloadRequest::new(&v.source, &v.id, &v.name, &v.singer, &url);
        dreq.user = owner.to_string();
        dreq.album = v.album.clone();
        dreq.dest_dir = self.core.queue.config().dir.clone();
        self.core
            .queue
            .clone()
            .enqueue(dreq)
            .map_err(|e| e.to_string())
    }

    /// 有启用中脚本的源；LX 侧只能在这些源上取链。
    fn lx_sources(&self) -> Vec<String> {
        let store = &self.core.lx.store;
        let mut candidates: Vec<String> = SOURCE_KEYS.iter().map(|k| k.to_string()).collect();
        candidates.push("qs".to_string());
        if let Ok(entries) = store.list() {
            for entry in entries {
                for raw in entry.sources.keys().chain(entry.enabled.keys()) {
                    let canonical = canonical_source(raw);
                    if !canonical.is_empty() && !candidates.contains(&canonical) {
                        candidates.push(canonical);
                    }
                }
            }
        }
        candidates
            .into_iter()
            .filter(|k| {
                store
                    .enabled_for(k)
                    .map(|v| !v.is_empty())
                    .unwrap_or(false)
            })
            .collect()
    }
}

/// 问一次 `node --version`。`bin` 来自 `LxEngine::cfg.node_path`，已经按
/// 「`TINGYU_NODE` → `<data>/tools/node` → PATH」解析过，与 `NodeBackend` 同源。
///
/// `setup` 需要它来判断「node 后端到底能不能起」。没有 node 是正常环境
/// （嵌入式后端就不需要），所以失败一律折成 `None`，不向上抛错。
async fn node_version(bin: &str) -> Option<String> {
    let out = tokio::process::Command::new(bin)
        .arg("--version")
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

/// 解析 `tracks` 并校验（空 / 超上限要报得出人话）。返回 `(曲目, 直链提示)`。
///
/// 直链提示取的是原始对象上的 `url` —— 前端搜索结果里就带着它，给了就不用再取链。
/// `what` 只用在错误文案里（「没有要导入的曲目」/「没有要收藏的曲目」）。
fn import_tracks(req: &Value, what: &str) -> Result<Vec<(VirtualTrack, String)>, String> {
    let arr = req
        .get("tracks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if arr.is_empty() {
        return Err(format!("没有要{what}的曲目：请求里 tracks 为空"));
    }
    if arr.len() > PLAYLIST_IMPORT_MAX {
        return Err(format!("一次最多{what} {PLAYLIST_IMPORT_MAX} 首，请分批"));
    }
    let mut out = Vec::with_capacity(arr.len());
    for raw in arr {
        let mut v: VirtualTrack = serde_json::from_value(raw.clone())
            .map_err(|e| format!("曲目格式不对（要 {{source,id,name,singer,album,cover,durationS}}）：{e}"))?;
        v.source = v.source.trim().to_string();
        v.id = v.id.trim().to_string();
        if v.source.is_empty() {
            return Err("曲目缺少 source（不知道这首属于哪个源）".to_string());
        }
        if v.id.is_empty() {
            return Err(format!("曲目缺少 id：{}", v.name));
        }
        let url = raw
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        out.push((v, url));
    }
    Ok(out)
}

/// 归属：只认 HTTP 层注入的登录身份。
///
/// 前端给的同名键在 `inject_identity` 里就被覆盖了，这里再挡一道：没有身份就是
/// 接线断了，报错比静默写进 `owner=""`（谁都能改）诚实。
fn import_owner(req: &Value) -> Result<(String, bool), String> {
    let user = v_str(req, "user");
    if user.is_empty() {
        return Err("缺少登录用户：在线歌单要按用户隔离".to_string());
    }
    let admin = req.get("admin").and_then(Value::as_bool).unwrap_or(false);
    Ok((user, admin))
}

/// 目标歌单：给了 `playlistId` 就复用（要写权限），否则按 `name` 新建。
fn import_playlist(
    req: &Value,
    coll: &Collections,
    db: &Db,
    owner: &str,
    admin: bool,
) -> Result<String, String> {
    let given = v_str(req, "playlistId");
    if !given.is_empty() {
        let p = db
            .playlist(&given)
            .ok_or_else(|| format!("歌单不存在：{given}"))?;
        if !coll.can_edit(&p, owner, admin) {
            return Err("没有权限往这个歌单里写".to_string());
        }
        return Ok(given);
    }
    let mut name = v_str(req, "name");
    if name.is_empty() {
        name = "在线导入".to_string();
    }
    Ok(coll.create(&name, owner, &[])?.id)
}

/// 批量曲目入库：已有同源同 id 的本地曲目就复用，其余一次性登记成虚拟 Track。
///
/// 旧实现每首 `db.tracks()` 克隆全库 + `register_virtual_track` 逐首重建索引并写盘，
/// 1100 首歌会触发 1100 次整库落盘；这里改为「一次读全库建映射 + 一批登记 + 一次落盘」。
fn import_local_ids(
    coll: &Collections,
    db: &Db,
    tracks: &[(VirtualTrack, String)],
) -> Result<Vec<String>, String> {
    use std::collections::HashMap;
    let existing: HashMap<(String, String), String> = db.with_tracks(|ts| {
        let mut m: HashMap<(String, String), String> = HashMap::new();
        for t in ts {
            let src = t.online_source.trim();
            let oid = t.online_id.trim();
            if src.is_empty() || oid.is_empty() {
                continue;
            }
            m.entry((src.to_ascii_lowercase(), oid.to_string()))
                .or_insert_with(|| t.id.clone());
        }
        m
    });
    let mut out: Vec<Option<String>> = Vec::with_capacity(tracks.len());
    let mut missing: Vec<VirtualTrack> = Vec::new();
    let mut missing_pos: Vec<usize> = Vec::new();
    for (i, (v, _)) in tracks.iter().enumerate() {
        let key = (v.source.trim().to_ascii_lowercase(), v.id.trim().to_string());
        if let Some(id) = existing.get(&key) {
            out.push(Some(id.clone()));
        } else {
            out.push(None);
            missing.push(v.clone());
            missing_pos.push(i);
        }
    }
    if !missing.is_empty() {
        let got = coll.register_virtual_tracks_aligned(&missing);
        for (pos, id) in missing_pos.into_iter().zip(got) {
            out[pos] = id;
        }
    }
    out.into_iter()
        .enumerate()
        .map(|(i, id)| {
            id.ok_or_else(|| format!("曲目入库失败：{}:{}", tracks[i].0.source, tracks[i].0.id))
        })
        .collect()
}

/// 下载终态后回填导入作业（三环之二）。
///
/// `Pending.token` 存的是队列 task id（导入时写入），`local_track_id` 存的是导入时
/// 就已登记进歌单的曲目 id（虚拟 Track 或已有本地曲目）。下载成功后若扫库已把文件
/// 收进库，就把 `local_track_id` 升级成真实曲目 id；拿不到也不算失败 ——
/// 虚拟曲目本来就在歌单里，作业照样算完成。
///
/// 扫库是异步的（`state.rs` 在终态里 `ops.start_scan`），所以这里最多等
/// ~6s 让 `db.tracks()` 出现该 path，避免「刚下完就判失败」。
pub(crate) async fn backfill_after_download(
    db: &Db,
    task_id: &str,
    path: &str,
    ok: bool,
    err: &str,
) -> usize {
    let mut real: Option<String> = None;
    if ok && !path.trim().is_empty() {
        for i in 0..10 {
            real = db
                .tracks()
                .into_iter()
                .find(|t| t.path == path)
                .map(|t| t.id);
            if real.is_some() {
                break;
            }
            if i < 9 {
                tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            }
        }
    }
    let now = crate::util::now_unix();
    let mut hit = 0usize;
    {
        let mut g = db.write();
        for p in g
            .data
            .pending
            .iter_mut()
            .filter(|p| p.token == task_id && p.status != Pending::STATUS_DONE)
        {
            if ok {
                let id = real.clone().unwrap_or_else(|| p.local_track_id.clone());
                if id.is_empty() {
                    continue;
                }
                pending::mark_done(p, &id, now);
            } else {
                pending::mark_failed(p, err, now);
            }
            hit += 1;
        }
    }
    if hit > 0 {
        db.save();
    }
    hit
}

/// 启动时补齐：已经下载落地的本地曲目没有封面时，按「标题 + 歌手」匹配曲库里
/// 同名的在线虚拟曲目，把它的 `online_cover` 补到本地曲目上（老版本下载的文件
/// 没走 `attach_online_cover_after_download`，靠这一步一次性补回来）。
/// 已有 `cover_key`（文件内嵌图 / 刮削图）的本地曲目不覆盖。
pub(crate) fn backfill_local_online_covers(db: &Db) -> usize {
    fn key(s: &str) -> String {
        s.trim().to_lowercase()
    }
    let tracks = db.tracks();
    let mut virt: std::collections::HashMap<(String, String), String> = std::collections::HashMap::new();
    for t in &tracks {
        if t.path.is_empty() && !t.online_cover.trim().is_empty() {
            virt.entry((key(&t.title), key(&t.artist)))
                .or_insert_with(|| t.online_cover.clone());
        }
    }
    if virt.is_empty() {
        return 0;
    }
    let mut n = 0usize;
    for t in tracks.iter().filter(|t| {
        !t.path.is_empty() && t.cover_key.is_empty() && t.online_cover.trim().is_empty()
    }) {
        if let Some(c) = virt.get(&(key(&t.title), key(&t.artist))) {
            let mut nt = t.clone();
            nt.online_cover = c.clone();
            db.upsert_track(nt);
            n += 1;
        }
    }
    if n > 0 {
        db.save();
    }
    n
}

/// 下载落地 / 扫描入库后，按文件实际内容回填本地曲目的元数据与内嵌封面。
///
/// 解决两类时序/历史问题：
/// - 扫库先于补标签或扩展名与真实容器不符时，`duration/bitrate/sample_rate`
///   落成 0、`format` 记成错的扩展名 —— 列表显示 0:00 与空白；
/// - 文件里嵌了封面，但 `cover_key` 还是空的（老版本扫的曲目、下载后没重扫）。
///
/// 只填空缺/错误的字段，不覆盖已有标签与已挂的封面。返回是否改动了曲目。
pub(crate) fn refresh_local_track_meta(db: &Db, covers: &CoverStore, path: &str) -> bool {
    let path = path.trim();
    if path.is_empty() {
        return false;
    }
    let Some(orig) = db.tracks().into_iter().find(|t| t.path == path) else {
        return false;
    };
    let p = std::path::Path::new(path);
    let fallback = orig
        .format
        .trim()
        .to_string();
    let fallback = if fallback.is_empty() {
        crate::domain::core_backend::file_format_of(path)
    } else {
        fallback
    };
    let Ok(m) = tingyu_core::meta::parse_audio(p, &fallback) else {
        return false;
    };

    let mut t = orig.clone();
    if m.duration > 0 {
        t.duration = m.duration;
    }
    if m.bitrate > 0 {
        t.bitrate = m.bitrate;
    }
    if m.sample_rate > 0 {
        t.sample_rate = m.sample_rate;
    }
    if m.channels > 0 {
        t.channels = m.channels;
    }
    if m.bits_per_sample > 0 {
        t.bits_per_sample = m.bits_per_sample;
    }
    if !m.format.trim().is_empty() {
        t.format = m.format.clone();
    }
    if t.title.trim().is_empty() && !m.title.trim().is_empty() {
        t.title = m.title.clone();
    }
    if t.artist.trim().is_empty() && !m.artist.trim().is_empty() {
        t.artist = m.artist.clone();
    }
    if t.album.trim().is_empty() && !m.album.trim().is_empty() {
        t.album = m.album.clone();
    }
    if t.album_artist.trim().is_empty() && !m.album_artist.trim().is_empty() {
        t.album_artist = m.album_artist.clone();
    }
    if t.genre.trim().is_empty() && !m.genre.trim().is_empty() {
        t.genre = m.genre.clone();
    }
    if t.year <= 0 && m.year > 0 {
        t.year = m.year;
    }
    if t.track_no <= 0 && m.track_no > 0 {
        t.track_no = m.track_no;
    }
    if t.disc_no <= 0 && m.disc_no > 0 {
        t.disc_no = m.disc_no;
    }
    if m.has_cover {
        t.has_cover = true;
    }
    if t.cover_key.trim().is_empty() && m.has_cover {
        if let Some(bytes) = tingyu_core::meta::extract_cover(p) {
            if let Some(key) = covers.put(&bytes) {
                t.cover_key = key;
                t.has_cover = true;
            }
        }
    }

    let changed = t.duration != orig.duration
        || t.bitrate != orig.bitrate
        || t.sample_rate != orig.sample_rate
        || t.channels != orig.channels
        || t.bits_per_sample != orig.bits_per_sample
        || t.format != orig.format
        || t.title != orig.title
        || t.artist != orig.artist
        || t.album != orig.album
        || t.album_artist != orig.album_artist
        || t.genre != orig.genre
        || t.year != orig.year
        || t.track_no != orig.track_no
        || t.disc_no != orig.disc_no
        || t.cover_key != orig.cover_key
        || t.has_cover != orig.has_cover;
    if !changed {
        return false;
    }
    db.upsert_track(t);
    db.save();
    true
}

/// 从路径扩展名推格式（仅作解析兜底，真实格式由 `parse_audio` 嗅探）。
fn file_format_of(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .and_then(tingyu_core::meta::detect_format)
        .unwrap_or("mp3")
        .to_string()
}

/// 「已按真实取链回填过音质元数据」的在线曲目 id 集合，落盘在
/// `<data>/quality-probed.json`。不放进 `Track` 模型：曲目 JSON 是对外协议
/// （键序 / 键数有字节级快照测试），内部状态单独存一份。
fn probed_quality_file(data_dir: &Path) -> PathBuf {
    data_dir.join("quality-probed.json")
}

pub(crate) fn load_probed_quality_ids(data_dir: &Path) -> std::collections::HashSet<String> {
    std::fs::read(probed_quality_file(data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .map(|v| v.into_iter().collect())
        .unwrap_or_default()
}

fn save_probed_quality_ids(
    data_dir: &Path,
    ids: &std::collections::HashSet<String>,
    extra: &[String],
) {
    let mut all: Vec<String> = ids.iter().cloned().collect();
    for id in extra {
        if !ids.contains(id) {
            all.push(id.clone());
        }
    }
    all.sort();
    all.dedup();
    if let Ok(bytes) = serde_json::to_vec(&all) {
        let path = probed_quality_file(data_dir);
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

/// 启动时把老库里按「MP3 128kbps」登记的在线虚拟曲目升级成最高音质口径
/// （FLAC 44.1kHz/16bit 999kbps）。在线层取链本来就优先无损，升级后飞牛 App
/// 的歌曲信息/音质标签才会显示无损而不是 MP3 128kbps。幂等，返回改写条数。
/// `probed`：已经按真实取链结果回填过的曲目 id，这些不动（真实音质可能是
/// mp3 320k，不能再被占位值覆盖）。
pub(crate) fn upgrade_virtual_track_quality(
    db: &Db,
    probed: &std::collections::HashSet<String>,
) -> usize {
    let mut n = 0usize;
    for t in db.tracks() {
        if t.path.is_empty()
            && !t.online_id.trim().is_empty()
            && !probed.contains(&t.id)
        {
            let mut nt = t.clone();
            if super::collections::fill_virtual_quality_meta(&mut nt) {
                db.upsert_track(nt);
                n += 1;
            }
        }
    }
    if n > 0 {
        db.save();
    }
    n
}

/// 把在线层取链结果（`Playable` JSON）折算成曲库要写的音质元数据：
/// `(format, bitrate kbps, size)`。码率按「大小 × 8 / 时长（秒）」计算，
/// 这是源站文件的真实平均码率；字段不够时返回 `None`（保留原值，下轮再试）。
pub(crate) fn parse_probed_quality(t: &Track, v: &Value) -> Option<(String, i32, i64)> {
    let s = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .map(|x| x.trim().to_ascii_lowercase())
            .unwrap_or_default()
    };
    let quality = s("quality");
    let ext = s("ext");
    let size = v.get("size").and_then(|x| x.as_i64()).unwrap_or(0);
    if quality.is_empty() && ext.is_empty() && size <= 0 {
        return None;
    }
    let mut format = if !ext.is_empty() {
        ext
    } else if !quality.is_empty()
        && !quality
            .chars()
            .all(|c| c.is_ascii_digit() || c == 'k' || c == ' ')
    {
        quality
    } else {
        t.format.trim().to_ascii_lowercase()
    };
    if let Some((_, f)) = format.rsplit_once('/') {
        format = f.to_string();
    }
    let format = format.trim_start_matches('.').to_string();
    if format.is_empty() {
        return None;
    }
    let dur = t.duration.max(0) as i64;
    let bitrate = if dur > 0 && size > 0 {
        let kbps = (size as f64 * 8.0 / dur as f64 / 1000.0).round() as i32;
        // 试听片段 / 预告：源站对无版权或需要付费的曲目只回一段几十秒的节选
        // （例如 20kbps 的 m4a），拿它回写会把整首歌的元数据写成假的低码率，
        // 而且该曲目会被记成「已探测」不再重试。低于 48kbps 视为节选，不登记。
        if kbps < 48 {
            return None;
        }
        if (1..=20_000).contains(&kbps) {
            kbps
        } else {
            t.bitrate
        }
    } else {
        t.bitrate
    };
    Some((format, bitrate, if size > 0 { size } else { t.size }))
}

/// 把虚拟曲目的占位音质元数据（FLAC / 999kbps）换成真实取链结果：逐首走在线层
/// （显式 `lossless`，与飞牛客户端取流同口径），把返回的格式、文件大小和按
/// 「大小 × 8 / 时长」折算的码率写回曲库。只处理还没探测过的虚拟曲目；
/// 探测失败留待下一轮（不记入 `quality-probed.json`）。
pub(crate) async fn probe_virtual_track_quality(st: &crate::state::AppState) -> usize {
    let probed = load_probed_quality_ids(&st.cfg.data_dir);
    let todo: Vec<Track> = st
        .db
        .tracks()
        .into_iter()
        .filter(|t| {
            t.path.is_empty()
                && !t.online_id.trim().is_empty()
                && !probed.contains(&t.id)
        })
        .collect();
    if todo.is_empty() {
        return 0;
    }
    tracing::info!("[online] 探测 {} 首在线曲目的真实音质", todo.len());
    let mut changed = 0usize;
    let mut done: Vec<String> = Vec::new();
    for t in todo {
        let reference = if t.online_source.trim().is_empty() || t.online_id.contains(':') {
            t.online_id.trim().to_string()
        } else {
            format!("{}:{}", t.online_source.trim(), t.online_id.trim())
        };
        let v = match st.online.url(&reference, "lossless").await {
            Ok(v) => v,
            Err(e) => {
                tracing::debug!("[online] 探测 {} 失败：{e}", t.id);
                continue;
            }
        };
        let Some((format, bitrate, size)) = parse_probed_quality(&t, &v) else {
            continue;
        };
        // 重新读一遍：曲目可能在探测期间被删掉/替换，不能 upsert 把已删曲目写回去。
        let Some(mut cur) = st.db.track(&t.id) else {
            continue;
        };
        if cur.path.is_empty() && !cur.online_id.trim().is_empty() {
            cur.format = format;
            cur.bitrate = bitrate;
            cur.size = size;
            if cur.sample_rate <= 0 {
                cur.sample_rate = 44100;
            }
            if cur.bits_per_sample <= 0 {
                cur.bits_per_sample = 16;
            }
            if cur.channels <= 0 {
                cur.channels = 2;
            }
            st.db.upsert_track(cur);
            changed += 1;
        }
        // 探测成功就记下 id（哪怕算出来的值和原值一样），下一轮不再重复打上游。
        done.push(t.id.clone());
    }
    if !done.is_empty() {
        save_probed_quality_ids(&st.cfg.data_dir, &probed, &done);
    }
    if changed > 0 {
        st.db.save();
        tracing::info!("[online] 已按真实取链结果更新 {changed} 首在线曲目的音质元数据");
    }
    changed
}

/// 下载落地并被扫进曲库后，把在线曲目带的封面补到本地曲目上（只补 `online_cover`，
/// `online_source` 保持为空 —— `local_track_for_online` 靠这个判定「这是本地文件」）。
///
/// 不补的话，网易/QQ 下载的 flac 多数没嵌封面，进了库就是一张张灰封面。
pub(crate) fn attach_online_cover_after_download(db: &Db, source: &str, track_id: &str, path: &str) {
    let (source, track_id, path) = (source.trim(), track_id.trim(), path.trim());
    if source.is_empty() || track_id.is_empty() || path.is_empty() {
        return;
    }
    let cover = db
        .tracks()
        .into_iter()
        .find(|t| {
            t.path.is_empty()
                && t.online_source == source
                && t.online_id == track_id
                && !t.online_cover.trim().is_empty()
        })
        .map(|t| t.online_cover)
        .unwrap_or_default();
    if cover.is_empty() {
        return;
    }
    if let Some(mut local) = db
        .tracks()
        .into_iter()
        .find(|t| t.path == path && t.online_source.is_empty())
    {
        if local.online_cover.trim() != cover.trim() {
            local.online_cover = cover;
            db.upsert_track(local);
            db.save();
        }
    }
}
/// 歌单导入作业的对外形状，与 `tingyu-web/src/api.rs` 的 `ImportJob` 逐字段对齐：
/// `{id, state, total, done, failed, added, error, playlistId}`。
///
/// `state`：`empty`(没有记录) / `running`(还有待办) / `done`(全成功) /
/// `partial`(有失败也有成功) / `failed`(全失败)。
fn import_job_value(pid: &str, list: &[Pending]) -> Value {
    let target = format!("playlist:{pid}");
    let (mut total, mut done, mut failed, mut added) = (0i64, 0i64, 0i64, 0i64);
    let mut error = String::new();
    for p in list.iter().filter(|p| p.target == target) {
        total += 1;
        match p.status.as_str() {
            Pending::STATUS_DONE => {
                done += 1;
                // 只有回填了本地曲目 id 才算真的进了歌单。
                if !p.local_track_id.trim().is_empty() {
                    added += 1;
                }
            }
            Pending::STATUS_FAILED => {
                failed += 1;
                if error.is_empty() {
                    error = p.error.clone();
                }
            }
            _ => {}
        }
    }
    let state = if total == 0 {
        "empty"
    } else if done + failed < total {
        "running"
    } else if failed == 0 {
        "done"
    } else if done == 0 {
        "failed"
    } else {
        "partial"
    };
    json!({
        "id": pid,
        "state": state,
        "total": total,
        "done": done,
        "failed": failed,
        "added": added,
        "error": error,
        "playlistId": pid,
    })
}

/// 把 `Song` 转成前端 `OnlineItem`。
fn song_value(s: &Song) -> Value {
    let bitrate_k = s.bitrate / 1000;
    json!({
        "source": s.source,
        "id": s.id,
        "token": "",
        "name": s.name,
        "singer": s.singer,
        "album": s.album,
        "cover": s.cover,
        "ext": s.ext,
        "duration": s.duration_s.unwrap_or(0) as i64,
        "duration_s": s.duration_s.unwrap_or(0) as f64,
        "quality": if bitrate_k > 0 { format!("{bitrate_k}k") } else { String::new() },
        "songmid": "",
    })
}

/// 演唱者字段可能挂多个名字：`A、B` / `A/B` / `A & B`。
fn split_singers(s: &str) -> Vec<String> {
    s.split(|c: char| matches!(c, '、' | '/' | '&' | ',' | ';' | '､' | '・') || c.is_whitespace())
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(str::to_string)
        .collect()
}

/// 歌词兜底源（与原版一致：先网易云，再按降级顺序）。
#[allow(dead_code)]
// ---------------------------------------------------------------- 刮削：纯函数部分

/// 把「没勾覆盖」的保守口径落到计划上。
///
/// Go 版 `scrapeOne`：已有值的标量标签一律不动，只报「已有 X，未覆盖」。
/// `tingyu_core::media::scrape::plan` 负责「有就纠正」（离线刮削要这个），
/// 保守与否由在线这一层决定 —— 两条路各自可控，互不牵连。
pub(crate) fn apply_overwrite_policy(plan: &mut ScrapePlan, overwrite: bool) {
    if overwrite {
        return;
    }
    for ch in plan.changes.iter_mut() {
        if matches!(ch.action, ChangeAction::Replace) && !matches!(ch.field, "cover" | "lyric") {
            ch.action = ChangeAction::KeepExisting;
        }
    }
}

/// 校验 + 归一 `/api/scrape` 的请求体。
///
/// 错误文案与 Go 版一致 —— `map_err` 会把它原样变成 400 的 body，前端直接展示。
pub(crate) fn scrape_parse(req: &Value) -> Result<ScrapeInput, String> {
    let raw: Vec<String> = req
        .get("fields")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    for f in raw.iter().filter(|f| !f.is_empty()) {
        if !core_scrape::FIELD_ORDER.contains(&f.as_str()) {
            return Err(format!(
                "不支持的字段：{f}（可选：{}）",
                core_scrape::FIELD_ORDER.join(", ")
            ));
        }
    }
    let fields = core_scrape::sanitize_fields(&raw);
    if fields.is_empty() {
        return Err("至少选一项要刮的信息".to_string());
    }

    let mut ids: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let list = req.get("ids").and_then(Value::as_array);
    for v in list.map(Vec::as_slice).unwrap_or(&[]) {
        let Some(s) = v.as_str() else { continue };
        let s = s.trim();
        if s.is_empty() || !seen.insert(s.to_string()) {
            continue;
        }
        ids.push(s.to_string());
    }
    if ids.is_empty() {
        return Err("没有选中曲目".to_string());
    }
    if ids.len() > SCRAPE_MAX_TRACKS {
        return Err(format!("一次最多 {SCRAPE_MAX_TRACKS} 首，请分批"));
    }

    Ok(ScrapeInput {
        ids,
        fields,
        overwrite: v_bool(req, "overwrite"),
        dry_run: dry_run_flag(req),
        // 与 dryRun 同口径：驼峰是主名，下划线是脚本化调用常见的写法。
        write_files: v_bool(req, "writeFiles") || v_bool(req, "write_files"),
    })
}

/// 库里那首歌的现状（供 `tingyu_core::media::scrape::plan` 比对）。
pub(crate) fn scrape_snapshot(track: &Track, deps: &ScrapeDeps) -> TrackSnapshot {
    TrackSnapshot {
        name: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        year: if track.year > 0 {
            track.year.to_string()
        } else {
            String::new()
        },
        genre: track.genre.clone(),
        has_cover: track.has_cover && !track.cover_key.trim().is_empty(),
        has_lyric: lyric_on_disk(track, deps),
    }
}

fn lyric_on_disk(track: &Track, deps: &ScrapeDeps) -> bool {
    let path = track.lyric_path.trim();
    if !path.is_empty() {
        return Path::new(path).is_file();
    }
    deps.lyrics_dir.join(format!("{}.lrc", track.id)).is_file()
}

/// 写回文件用的字段值：**写完库之后**再读一次库，保证文件里落的是「库的最终状态」，
/// 而不是计划里那堆 `to`（封面/歌词不参与，文件里没有对应位置）。
fn write_back_values(track: &Track, db: &Db, id: &str) -> tags_write::TagValues {
    let t = db.track(id).unwrap_or_else(|| track.clone());
    tags_write::TagValues {
        title: t.title,
        artist: t.artist,
        album: t.album,
        album_artist: t.album_artist,
        genre: t.genre,
        year: t.year,
        track_no: t.track_no,
        disc_no: t.disc_no,
    }
}

/// 真正落文件：`fs::copy` 备份 + lofty 全量读写都是同步阻塞的，必须离开 async 线程。
async fn write_back(path: &str, values: tags_write::TagValues) -> tags_write::WriteResult {
    let p = PathBuf::from(path);
    if !p.is_file() {
        return tags_write::WriteResult {
            ok: false,
            error: "音频文件不存在".to_string(),
            backup: String::new(),
        };
    }
    if !tags_write::is_writable(&p) {
        return tags_write::WriteResult {
            ok: false,
            error: format!("该格式暂不支持写回标签：{}", p.display()),
            backup: String::new(),
        };
    }
    match tokio::task::spawn_blocking(move || tags_write::write_tags(&p, &values)).await {
        Ok(r) => r,
        Err(e) => tags_write::WriteResult {
            ok: false,
            error: format!("写回任务失败：{e}"),
            backup: String::new(),
        },
    }
}

/// 搜索结果条目 → 刮削候选。源层没给年份/曲风就不猜（Go 版同口径，如实报「源未提供」）。
fn item_to_candidate(it: &tingyu_sources::Item) -> ScrapeCandidate {
    ScrapeCandidate {
        source: static_source_key(&it.source),
        name: it.name.clone(),
        artist: it.singer.clone(),
        album: it.album.clone(),
        year: String::new(),
        genre: String::new(),
        cover_url: it.cover.clone(),
        lyric: String::new(),
        duration: it.duration_s.unwrap_or(0) as f64,
    }
}

/// 源 key 收敛成 `&'static str`（`ScrapeCandidate.source` 是静态串）。
fn static_source_key(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "wy" => "wy",
        "kg" => "kg",
        "kw" => "kw",
        "tx" => "tx",
        "mg" => "mg",
        "local" => "local",
        _ => "unknown",
    }
}

/// 计划里「真要改」的标量字段一次写库；封面/歌词由调用方自己落盘。
pub(crate) fn write_plan_to_db(db: &Db, id: &str, plan: &ScrapePlan) -> usize {
    if plan.dry_run {
        return 0;
    }
    let mut n = 0usize;
    let mut g = db.write();
    let Some(t) = g.data.tracks.iter_mut().find(|t| t.id == id) else {
        return 0;
    };
    for ch in plan.changes.iter() {
        if !matches!(ch.action, ChangeAction::Fill | ChangeAction::Replace) {
            continue;
        }
        match ch.field {
            "album" => {
                t.album = ch.to.clone();
                n += 1;
            }
            "artist" => {
                t.artist = ch.to.clone();
                n += 1;
            }
            "year" => {
                t.year = ch.to.trim().parse().unwrap_or(0);
                n += 1;
            }
            "genre" => {
                t.genre = ch.to.clone();
                n += 1;
            }
            _ => {}
        }
    }
    n
}

/// 给曲目挂上封面 key。曲目在写盘中途被删 → 返回 false。
pub(crate) fn set_cover_key(db: &Db, id: &str, key: &str) -> bool {
    let key = key.trim();
    if key.is_empty() {
        return false;
    }
    let mut g = db.write();
    let Some(t) = g.data.tracks.iter_mut().find(|t| t.id == id) else {
        return false;
    };
    t.cover_key = key.to_string();
    t.has_cover = true;
    true
}

/// 给曲目挂上歌词文件路径。
pub(crate) fn set_lyric_path(db: &Db, id: &str, path: &str) -> bool {
    let path = path.trim();
    if path.is_empty() {
        return false;
    }
    let mut g = db.write();
    let Some(t) = g.data.tracks.iter_mut().find(|t| t.id == id) else {
        return false;
    };
    t.lyric_path = path.to_string();
    true
}

/// 原子写 `<lyrics_dir>/<id>.lrc`，返回最终路径。
pub(crate) fn write_lyric(dir: &Path, id: &str, text: &str) -> std::io::Result<String> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{id}.lrc"));
    let tmp = dir.join(format!("{id}.lrc.tmp"));
    std::fs::write(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, &path)?;
    Ok(path.to_string_lossy().to_string())
}

/// 一份歌词「能用」吗：太短、或者拿到的是错误页，都不算。
pub(crate) fn lyric_usable(text: &str) -> bool {
    let t = text.trim();
    t.chars().count() >= 16 && !t.to_ascii_lowercase().contains("<html")
}

/// 请求体里的布尔字段（也接受 `1` / `"true"` 这类写法）。
fn v_bool(v: &Value, key: &str) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Some(Value::String(s)) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        _ => false,
    }
}

/// `dryRun` 的**唯一**解析入口：驼峰与下划线都认。
///
/// Go 侧（`tingyu/scrape.go` 的 struct tag）只有驼峰 `dryRun`；下划线是 query /
/// 脚本化调用常见的写法，`/api/online/cover-backfill` 早就两种都认了，
/// `/api/scrape` 一度只认驼峰 —— 同一个仓库两套口径，就是下一处「前端说干了、
/// 服务端说没干」的温床。以后要改口径只改这一处。
///
/// 注意：**只给 `dryRun` 用**。`overwrite` 这类 Go 只有驼峰的名字不要顺手加
/// 下划线别名 —— 多认一个键等于给前端造一个 Go 里不存在的隐式契约。
fn dry_run_flag(req: &Value) -> bool {
    v_bool(req, "dryRun") || v_bool(req, "dry_run")
}

#[cfg(test)]
#[path = "tests_scrape.rs"]
mod tests_scrape;

impl CoreBackend {
    /// 主流程：校验 → 逐首（受总预算约束）→ 汇总 → 有真实写入才重归并落盘。
    async fn scrape_run(&self, req: &Value) -> Result<Value, String> {
        let input = scrape_parse(req)?;
        let deps = self.deps.clone().ok_or_else(|| SCRAPE_NO_DEPS.to_string())?;
        let deadline = std::time::Instant::now() + SCRAPE_BUDGET;

        let total = input.ids.len();
        let mut items: Vec<Value> = Vec::with_capacity(total);
        let mut touched = 0usize;
        let mut stopped = false;

        for id in input.ids.iter() {
            if std::time::Instant::now() >= deadline {
                stopped = true;
                break;
            }
            let item = self.scrape_one(id, &input, &deps, deadline).await;
            if item.get("changed").and_then(Value::as_u64).unwrap_or(0) > 0 {
                touched += 1;
            }
            items.push(item);
        }

        // 预算用尽的那些曲目也要在回执里出现，否则前端会以为「选中的都处理过了」
        if stopped {
            for id in input.ids.iter().skip(items.len()) {
                items.push(json!({
                    "id": id,
                    "title": "",
                    "name": "",
                    "artist": "",
                    "candidate": "",
                    "changed": 0,
                    "applied": [],
                    "skipped": [],
                    "errors": ["总预算用完，未处理"],
                    "error": "总预算用完，未处理",
                    "state": "stopped",
                    "reason": "stopped",
                    "reasonDetail": "总预算用完，未处理",
                    "appliedCount": 0,
                    "stopped": true,
                }));
            }
        }

        let changed: u64 = items
            .iter()
            .map(|it| it.get("changed").and_then(Value::as_u64).unwrap_or(0))
            .sum();

        // 按结局计数 + 一句人话汇总：前端顶部不用再自己猜「0 首变更」是什么意思
        let mut n_applied = 0usize;
        let mut n_up_to_date = 0usize;
        let mut n_no_candidate = 0usize;
        let mut n_no_match = 0usize;
        let mut n_search_failed = 0usize;
        let mut n_failed = 0usize;
        let mut n_stopped = 0usize;
        for it in items.iter() {
            match it.get("state").and_then(Value::as_str).unwrap_or("") {
                "applied" | "partial" => n_applied += 1,
                "up-to-date" => n_up_to_date += 1,
                "no-candidate" => n_no_candidate += 1,
                "no-match" => n_no_match += 1,
                "search-failed" => n_search_failed += 1,
                "stopped" => n_stopped += 1,
                _ => n_failed += 1,
            }
        }
        let mut notes: Vec<String> = Vec::new();
        if n_no_candidate > 0 {
            notes.push(format!(
                "{n_no_candidate} 首未能刮削：源搜索未返回候选（可换源，或核对曲目名/歌手）"
            ));
        }
        if n_no_match > 0 {
            notes.push(format!(
                "{n_no_match} 首搜到候选但都不匹配这首歌（可换源，或核对曲目名/歌手）"
            ));
        }
        if n_search_failed > 0 {
            notes.push(format!(
                "{n_search_failed} 首源搜索失败（超时/上游报错），可稍后重试"
            ));
        }
        if n_failed > 0 {
            notes.push(format!("{n_failed} 首处理失败"));
        }
        if n_stopped > 0 {
            notes.push(format!("{n_stopped} 首因总预算用完未处理"));
        }
        let note = notes.join("；");

        // 写回文件的成功数：`writeBack.ok=true` 的条目数（干跑/未开写回时恒 0）。
        let written = items
            .iter()
            .filter(|it| {
                it.get("writeBack")
                    .and_then(|w| w.get("ok"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            })
            .count();

        // 专辑/歌手墙从曲目重新归并；干跑一个字都不写。
        if !input.dry_run && changed > 0 {
            let _ = deps.db.reindex_and_save();
        }

        Ok(json!({
            "dryRun": input.dry_run,
            "writeFiles": input.write_files,
            "changed": changed,
            "written": written,
            "touched": touched,
            "total": total,
            "fields": input.fields,
            "counts": {
                "applied": n_applied,
                "upToDate": n_up_to_date,
                "noCandidate": n_no_candidate,
                "noMatch": n_no_match,
                "searchFailed": n_search_failed,
                "failed": n_failed,
                "stopped": n_stopped,
            },
            "notes": notes,
            "note": note,
            "items": items.clone(),
            "results": items,
            "stopped": stopped,
        }))
    }

    /// 单首。永远返回一条 item（错误也记在这条里），不因为一首失败中断整批。
    async fn scrape_one(
        &self,
        id: &str,
        input: &ScrapeInput,
        deps: &ScrapeDeps,
        deadline: std::time::Instant,
    ) -> Value {
        let mut applied: Vec<String> = Vec::new();
        let mut skipped: Vec<Value> = Vec::new();
        let mut errs: Vec<String> = Vec::new();
        let mut candidate_source = String::new();

        let Some(track) = deps.db.track(id) else {
            return json!({
                "id": id,
                "title": "",
                "name": "",
                "artist": "",
                "candidate": "",
                "changed": 0,
                "applied": [],
                "skipped": [],
                "errors": ["曲目不存在"],
                "error": "曲目不存在",
                "state": "error",
                "reason": "error",
                "reasonDetail": "曲目不存在",
                "appliedCount": 0,
            });
        };

        // 只有「要刮带候选的字段」才值得花一次搜索
        let want_cand = wants_candidates(&input.fields);
        let cands = if want_cand {
            self.scrape_candidates(&track, deadline).await
        } else {
            ScrapeCands::none()
        };
        if let Some(e) = cands.error.clone() {
            // 源搜索失败要在 errors[] 里留 kind，而不是悄悄变成「没候选」
            errs.push(e);
        }

        let snap = scrape_snapshot(&track, deps);
        let want = core_scrape::ScrapeRequest::new(&input.fields, input.dry_run)
            .with_overwrite(input.overwrite);
        let mut plan = core_scrape::plan(&snap, &cands.items, &want);
        apply_overwrite_policy(&mut plan, input.overwrite);
        if !plan.candidate_source.is_empty() {
            candidate_source = plan.candidate_source.to_string();
        }

        let mut writes = 0usize;
        for ch in plan.changes.iter() {
            let field = ch.field;
            match ch.action {
                ChangeAction::Fill | ChangeAction::Replace => match field {
                    "cover" => {
                        if input.dry_run {
                            applied.push(field.to_string());
                            continue;
                        }
                        match self.scrape_cover(ch.to.as_str(), deps, deadline).await {
                            Some(key) if set_cover_key(&deps.db, id, &key) => {
                                applied.push(field.to_string());
                                writes += 1;
                            }
                            Some(_) => errs.push("写库失败：封面".to_string()),
                            None => skipped.push(json!([field, "封面下载失败或不是图片"])),
                        }
                    }
                    "lyric" => {
                        if input.dry_run {
                            applied.push(field.to_string());
                            continue;
                        }
                        match self.scrape_lyric_text(&track).await {
                            Ok(text) => match write_lyric(&deps.lyrics_dir, &track.id, &text) {
                                Ok(path) if set_lyric_path(&deps.db, id, &path) => {
                                    applied.push(field.to_string());
                                    writes += 1;
                                }
                                Ok(_) => errs.push("写库失败：歌词".to_string()),
                                Err(e) => errs.push(format!("写歌词失败：{e}")),
                            },
                            Err(e) => skipped.push(json!([field, e])),
                        }
                    }
                    // album / artist / year / genre 由 write_plan_to_db 一次落库
                    other => applied.push(other.to_string()),
                },
                // `[字段, 原因]` 二元数组：Go 版就是这个形状，前端直接 map 成「字段：原因」
                ChangeAction::KeepExisting => skipped.push(json!([
                    field,
                    format!("已有{}，未覆盖：{}", field_label(field), ch.from),
                ])),
                ChangeAction::Keep => skipped.push(json!([
                    field,
                    format!("已经是这个{}", field_label(field)),
                ])),
            }
        }

        if !input.dry_run {
            writes += write_plan_to_db(&deps.db, id, &plan);
        }

        let verdict = scrape_verdict(want_cand, &cands, plan.matched, &errs, applied.len());
        // 「没有候选 / 候选不匹配」也要在 skipped 里留痕：老前端只认 skipped，
        // 不补这一层它在界面上仍然只显示「0 首变更」。
        if matches!(verdict.state, "no-candidate" | "no-match") {
            skipped.extend(candidate_miss_skips(&input.fields, &verdict.detail));
        }

        let applied_count = applied.len();
        let error = errs.join("；");
        let mut item = json!({
            "id": id,
            "title": track.title,
            "name": track.title,
            "artist": track.artist,
            "candidate": candidate_source,
            "changed": writes,
            "applied": applied,
            "skipped": skipped,
            "errors": errs.clone(),
            "error": error,
        });
        // `state` / `reason` / `reasonDetail` / `appliedCount`：响应自解释的稳定字段
        write_verdict(&mut item, &verdict, applied_count);

        // 写回文件标签：只在「库里真的改过」且不是干跑时做 —— 内容没变还去重写
        // 整个文件，既慢又平白多出一份 `.bak-*` 备份。
        if input.write_files && !input.dry_run && writes > 0 {
            let v = write_back_values(&track, deps.db.as_ref(), id);
            let res = write_back(&track.path, v).await;
            item["writeBack"] = json!({
                "ok": res.ok,
                "error": res.error,
                "backup": res.backup,
            });
        }
        item
    }

    /// 拿候选：一次多源搜索（`歌名 歌手`），返回最相似的那几个。
    ///
    /// 源层的搜索条目没有年份/曲风，`item_to_candidate` 就如实留空，
    /// 计划阶段会把这些字段记成「源未提供」而不是编一个值。
    ///
    /// 返回 [`ScrapeCands`] 而不是裸 `Vec`：**「搜到 0 条」与「搜索失败」必须分开**，
    /// 否则前端只能看到 `changed=0`，分不清「换源重试」还是「什么都不用做」。
    async fn scrape_candidates(&self, track: &Track, deadline: std::time::Instant) -> ScrapeCands {
        let q = format!("{} {}", track.title.trim(), track.artist.trim());
        let q = q.trim().to_string();
        if q.is_empty() {
            // 曲名和歌手都空：搜索无从发起。按「没有候选」上报，不算失败。
            return ScrapeCands::none();
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return ScrapeCands::none();
        }
        let wait = left.min(SCRAPE_SEARCH_TIMEOUT);
        let opts = SearchOptions::new(&q, &[], SCRAPE_SEARCH_LIMIT);
        let fut = sources_search::search_multi(&self.core.ctx, &self.core.registry, &opts);
        match tokio::time::timeout(wait, fut).await {
            Ok(Ok(res)) => {
                // 一条都没返回、但每个源都记了错：这是「搜索失败」，不是「没这首歌」。
                if res.items.is_empty() && !res.errors.is_empty() {
                    return ScrapeCands {
                        items: Vec::new(),
                        error: Some(format!(
                            "源搜索失败：{}",
                            summarize_source_errors(&res.errors)
                        )),
                    };
                }
                ScrapeCands {
                    items: res.items.iter().map(item_to_candidate).collect(),
                    error: None,
                }
            }
            // 整体报错（ctx/registry 层面）
            Ok(Err(e)) => ScrapeCands {
                items: Vec::new(),
                error: Some(format!("源搜索失败：{e}")),
            },
            Err(_) => ScrapeCands {
                items: Vec::new(),
                error: Some(format!("源搜索 {} 秒内没有结果", wait.as_secs())),
            },
        }
    }

    /// 下封面并入库，返回 cover key。
    async fn scrape_cover(
        &self,
        url: &str,
        deps: &ScrapeDeps,
        deadline: std::time::Instant,
    ) -> Option<String> {
        let url = url.trim();
        if url.is_empty() {
            return None;
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        let resp = self
            .core
            .ctx
            .http
            .get(url)
            .timeout(left.min(SCRAPE_COVER_TIMEOUT))
            // 源站的图床对 Referer 敏感，不带会被回一张占位图
            .header(reqwest::header::REFERER, "https://music.163.com/")
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        if let Some(len) = resp.content_length() {
            if len > SCRAPE_COVER_MAX_BYTES {
                return None;
            }
        }
        let bytes = resp.bytes().await.ok()?;
        let n = bytes.len() as u64;
        if n < SCRAPE_COVER_MIN_BYTES || n > SCRAPE_COVER_MAX_BYTES {
            return None;
        }
        // 写进**进程内共享**的封面库：`/api/cover` 读的是同一份索引。
        let store = deps.cover_store();
        store.put(&bytes)
    }

    /// 在线抓一份歌词文本（优先曲目自己的在线源，失败再退默认源）。
    async fn scrape_lyric_text(&self, track: &Track) -> Result<String, String> {
        let own = track.online_source.trim().to_ascii_lowercase();
        let mut tried: Vec<String> = Vec::with_capacity(2);
        if !own.is_empty() {
            tried.push(own);
        }
        let def = lyric_default_source();
        if !tried.iter().any(|s| *s == def) {
            tried.push(def);
        }

        let mut last = String::from("源站没有可用歌词");
        for source in tried {
            match self
                .lyric_value(&source, &track.title, &track.artist)
                .await
            {
                Ok(v) => {
                    let text = v
                        .get("lyric")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if lyric_usable(&text) {
                        return Ok(text);
                    }
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

/// 字段的中文名（回执里给用户看的）。
fn field_label(field: &str) -> &'static str {
    match field {
        "cover" => "封面",
        "album" => "专辑",
        "artist" => "艺术家",
        "year" => "年份",
        "genre" => "曲风",
        "lyric" => "歌词",
        _ => "信息",
    }
}

/// 必须靠一次源搜索才能拿到的字段（形状与 `core_scrape` 的候选强相关）。
const SCRAPE_CAND_FIELDS: &[&str] = &["cover", "album", "artist", "year", "genre"];

/// 这批字段里有没有「要候选」的。
fn wants_candidates<S: AsRef<str>>(fields: &[S]) -> bool {
    fields
        .iter()
        .any(|f| SCRAPE_CAND_FIELDS.contains(&f.as_ref()))
}

/// 一次源搜索的结局：候选 + 明确的失败原因（两者语义互斥，都空=真的没搜到）。
#[derive(Debug, Default)]
struct ScrapeCands {
    items: Vec<ScrapeCandidate>,
    /// 网络/上游明确的失败（超时、搜索接口报错）。`None` 表示搜索本身没出错，
    /// 所以「候选为空」才是真的「源里没有这首歌」，而不是「我们没问到」。
    error: Option<String>,
}

impl ScrapeCands {
    fn none() -> Self {
        Self::default()
    }
}

/// 源层逐条错误压成一行：`kg（network）：超时；wy（empty）：无结果`。
fn summarize_source_errors(errors: &[tingyu_sources::SourceErrorInfo]) -> String {
    if errors.is_empty() {
        return "没有可用音源".to_string();
    }
    let mut parts: Vec<String> = Vec::with_capacity(errors.len());
    let mut seen: Vec<String> = Vec::with_capacity(errors.len());
    for e in errors.iter() {
        if seen.iter().any(|s| s == &e.source) {
            continue;
        }
        seen.push(e.source.clone());
        let kind = e.kind.as_deref().unwrap_or("error");
        parts.push(format!("{}（{}）：{}", e.source, kind, e.error));
    }
    parts.join("；")
}

/// 一首曲目的结局分类。
///
/// `state` / `reason` 是给机器（和前端分支）看的稳定标记，中文说明另放
/// `reasonDetail`。三件最容易混淆的事在这里被彻底分开：
/// - `up-to-date`：源里查到了、本地也已经是同样的值 —— 什么都不用做；
/// - `no-candidate`：源搜索一条候选都没返回 —— 可以换源/核对歌名；
/// - `no-match`：有候选但都不像这首歌 —— 可以换源或改歌名；
/// - `search-failed`：源搜索本身失败（超时/上游报错）—— 稍后重试；
/// - `applied`：真的（或干跑下将要）改了东西；`partial` 改了一部分也有失败；
/// - `error`：其它失败（写库失败等）；`stopped`：总预算用完没处理。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScrapeVerdict {
    pub state: &'static str,
    pub reason: &'static str,
    pub detail: String,
}

fn scrape_verdict(
    want_cand: bool,
    cands: &ScrapeCands,
    matched: bool,
    errs: &[String],
    applied: usize,
) -> ScrapeVerdict {
    if applied > 0 && errs.is_empty() {
        return ScrapeVerdict {
            state: "applied",
            reason: "applied",
            detail: String::new(),
        };
    }
    if applied > 0 {
        return ScrapeVerdict {
            state: "partial",
            reason: "partial",
            detail: errs.join("；"),
        };
    }
    if !errs.is_empty() {
        let only_cand = cands
            .error
            .as_deref()
            .is_some_and(|e| errs.len() == 1 && errs[0] == e);
        if only_cand {
            return ScrapeVerdict {
                state: "search-failed",
                reason: "search-failed",
                detail: format!(
                    "{}：源搜索没有结果（可稍后重试或换源）",
                    errs[0].trim_end_matches('。')
                ),
            };
        }
        return ScrapeVerdict {
            state: "error",
            reason: "error",
            detail: errs.join("；"),
        };
    }
    if want_cand && !matched {
        if cands.items.is_empty() {
            return ScrapeVerdict {
                state: "no-candidate",
                reason: "no-candidate",
                detail: "源里查不到这首歌：源搜索没有返回候选（可换源，或核对曲目名/歌手）"
                    .to_string(),
            };
        }
        return ScrapeVerdict {
            state: "no-match",
            reason: "no-match",
            detail: format!(
                "搜到 {} 个候选，但都不像这首歌（可换源，或核对曲目名/歌手）",
                cands.items.len()
            ),
        };
    }
    ScrapeVerdict {
        state: "up-to-date",
        reason: "up-to-date",
        detail: "已经是最新的，无需改动".to_string(),
    }
}

/// 把结局写进 item：`state` / `reason` / `reasonDetail` / `appliedCount`。
///
/// `applied` 仍是数组（老前端按条数渲染），`appliedCount` 给新前端与脚本一个
/// 不会因为它是 `[]` 就变成 `-` 的稳定数字。
pub(super) fn write_verdict(item: &mut Value, v: &ScrapeVerdict, applied_count: usize) {
    item["state"] = json!(v.state);
    item["reason"] = json!(v.reason);
    item["reasonDetail"] = json!(v.detail);
    item["appliedCount"] = json!(applied_count);
}

/// 「无候选 / 无匹配」时补进 `skipped` 的条目：老前端只渲染 `skipped`，
/// 不会读新字段；这样即使在旧界面也能看到「源里查不到这首歌」，
/// 而不是只有一句「0 首变更」。
fn candidate_miss_skips<S: AsRef<str>>(fields: &[S], detail: &str) -> Vec<Value> {
    fields
        .iter()
        .filter(|f| SCRAPE_CAND_FIELDS.contains(&f.as_ref()))
        .map(|f| json!([f.as_ref(), detail]))
        .collect()
}

/// 裸 `source:id` 的封面取值链（e2e 报告 §5.2 的 F4）。
///
/// 旧实现先 `resolve()` —— 它要求源给出**可播放直链**，于是「拿不到播放链但确实有封面」的
/// 曲目（VIP / 无版权 / 源站限流）直接 400，而同一首换成 `source:歌名|歌手` 却能出图。
/// 现在按「能取到图就不要失败」排：
///
/// 1. `search(id)` 命中 → 优先复用结果里的 `cover`（search 给的本来就是可下载直链）；
/// 2. `resolve(id)` → `Playable.cover`（老路径，只补它独有的字段）；
/// 3. 有元数据没直链 → `cover(歌名, 歌手)`；
/// 4. 连「这首歌」都没查到、且是 kugou 的 hash → 只读 `getSongInfo` 补元数据（[`kugou_song_info`]）。
///
/// 纯读：不排下载、不写盘、不落库。全失败时错误语义要能区分「源里查不到这首歌」
/// （not_found 语义）与「查到了但没有封面」（源站缺图）。
fn cover_url_by_bare_id<'a>(
    ctx: &'a Ctx,
    key: &'a str,
    src: &'a Arc<dyn Source>,
    id: &'a str,
) -> BoxFut<'a, Result<String, String>> {
    Box::pin(async move {
        let mut tried: Vec<String> = Vec::new();
        // 是否查到过这首歌：决定最后是 not_found 还是「有歌没图」
        let mut found = false;
        // 关键词当 id 搜索回来的条目数：0 与「有但不匹配」是两种不同的失败语义
        let mut search_hits = 0usize;
        let mut meta: Option<Song> = None;
        let mut url = String::new();

        // 0) 网易云有按 id 取详情的接口：直接拿 `al.picUrl`。把数字 id 当关键词
        //    搜是搜不到这首歌的，而 `resolve` 回的 `cover` 可能为空 ⇒ 此前 404。
        if matches!(key, "wy" | "netease") {
            if let Some(u) = tingyu_sources::netease::cover_by_id(&ctx.http, id).await {
                url = u;
            }
        }

        // 1) search：结果里的 `cover` 往往就是可用直链
        if url.is_empty() {
            match src.search(ctx, id, COVER_SEARCH_LIMIT).await {
            Ok(items) => {
                search_hits = items.len();
                if let Some(hit) = pick_cover_candidate(&items, id) {
                    found = true;
                    if !hit.cover.trim().is_empty() {
                        url = hit.cover.clone();
                    }
                    meta = Some(hit.clone());
                } else {
                    tried.push(format!("search: {} 条结果里没有匹配这首 id 的", items.len()));
                }
            }
                Err(e) => tried.push(format!("search: {e}")),
            }
        }

        // 2) resolve：老路径，补 `Playable.cover`
        if url.is_empty() {
            match src
                .resolve(
                    ctx,
                    ResolveRequest {
                        id,
                        name: "",
                        singer: "",
                        album: "",
                        quality: quality::Quality::default(),
                    },
                )
                .await
            {
                Ok(song) => {
                    found = true;
                    if !song.cover.trim().is_empty() {
                        url = song.cover.clone();
                    }
                    if meta.is_none() {
                        meta = Some(song);
                    }
                }
                Err(e) => tried.push(format!("resolve: {e}")),
            }
        }

        // 3) 有歌名但没直链：按名字再问一次源站封面
        if url.is_empty() {
            if let Some(song) = meta.as_ref() {
                let (name, singer) = (song.name.trim(), song.singer.trim());
                if !name.is_empty() && name != id {
                    match src.cover(ctx, name, singer).await {
                        Ok(u) if !u.trim().is_empty() => url = u,
                        Ok(_) => tried.push("cover: 源站没有返回封面地址".to_string()),
                        Err(e) => tried.push(format!("cover: {e}")),
                    }
                }
            }
        }

        // 4) 连歌都没查到：kugou 的 hash 只能靠 `getSongInfo` 换元数据
        if url.is_empty() && meta.is_none() && is_kugou_key(key) {
            match kugou_song_info(ctx, id).await {
                Some((name, singer, cover)) => {
                    found = true;
                    if !cover.trim().is_empty() {
                        url = cover;
                    } else if !name.trim().is_empty() {
                        match src.cover(ctx, &name, &singer).await {
                            Ok(u) if !u.trim().is_empty() => url = u,
                            Ok(_) => tried.push("cover: 源站没有返回封面地址".to_string()),
                            Err(e) => tried.push(format!("cover: {e}")),
                        }
                    }
                }
                None => tried.push("songinfo: 按 id 也取不到元数据".to_string()),
            }
        }

        if url.trim().is_empty() {
            let detail = if tried.is_empty() {
                String::new()
            } else {
                format!("（{}）", tried.join("；"))
            };
            // 三种失败语义（都归 404「源里没有这张图」，不是本机参数错）：
            //   a) 查到了歌 → 该源没有封面地址
            //   b) 没查到歌、但关键词搜到别的条目 → 该源不支持「按 id 取图」
            //   c) 完全没查到 → 源里查不到这首歌
            let why = if found {
                format!("查到了这首歌，但该源没有可用的封面地址：{key}:{id}{detail}")
            } else if search_hits > 0 {
                format!("该源不支持按 id 取封面：{key}，请改用「{key}:歌名|歌手」{detail}")
            } else {
                format!("源里查不到这首歌：{key}:{id}{detail}")
            };
            return Err(UpstreamFault::NotFound(why).wire());
        }
        Ok(url)
    })
}

/// id 归一：大小写、空白与常见分隔符（`- _ . · （） () [] 【】‘’“”`）不参与比较。
///
/// 裸 id 当关键词搜索时，源站回显的 id 常带分隔符或大小写差异（`kw` 的
/// `212185056`、`kugou` 的 32 位大写 hash、`mg` 的 `60084607844`），
/// 逐字相等会把「其实就是这一首」错判成未命中。
fn cover_id_key(raw: &str) -> String {
    raw.chars()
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
                    | '\''
                    | '"'
                    | '“'
                    | '”'
                    | '‘'
                    | '’'
            )
        })
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 从搜索结果里挑「就是这个 id」的候选。
///
/// 判据（按顺序，doc 由 captain 在 t55 定）：
/// 1. **归一后相等**（trim + 小写 + 去分隔符）——常规命中；
/// 2. 关键词本身就是 id 时，源站的「按 id 搜」通常只回一条，**唯一一条即命中**。
///
/// 仍然拒绝「多条里挑一条名字像的」：拿错图比没图更糟，宁可让 `resolve` /
/// `songinfo` 兜底。
fn pick_cover_candidate<'a>(items: &'a [Song], id: &str) -> Option<&'a Song> {
    let want = cover_id_key(id);
    if want.is_empty() {
        return None;
    }
    if let Some(hit) = items.iter().find(|s| cover_id_key(&s.id) == want) {
        return Some(hit);
    }
    if items.len() == 1 {
        return items.first();
    }
    None
}

fn is_kugou_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("kugou") || key.eq_ignore_ascii_case("kg")
}

/// kugou 的 `hash` →（歌名, 歌手, 专辑图直链），只读 GET。
///
/// 为什么放在 server 而不是 `tingyu-sources`：本 task 的改动面限定在 `core_backend.rs`，
/// 而 `Source` trait 没有「按 id 取元数据」的能力，kugou 的 `resolve()` 又要求先拿到播放
/// 直链（VIP / 无版权曲目直接 not_found）。这里用 sources 已经公开的常量
/// （`kugou::REFERER` / `kugou::cover_sized`）拼一个最小桥接；
/// **等 sources 补出 `song_by_id` 之后应把本函数删掉。**
async fn kugou_song_info(ctx: &Ctx, hash: &str) -> Option<(String, String, String)> {
    let hash = hash.trim();
    if hash.is_empty() {
        return None;
    }
    let resp = ctx
        .http
        .get(KUGOU_SONG_INFO_API)
        .query(&[("cmd", "playInfo"), ("hash", hash)])
        .header(reqwest::header::REFERER, tingyu_sources::kugou::REFERER)
        .timeout(KUGOU_SONG_INFO_TIMEOUT)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let data: Value = resp.json().await.ok()?;
    let name = v_str(&data, "songName");
    let singer = {
        let s = v_str(&data, "author_name");
        if s.is_empty() {
            v_str(&data, "singername")
        } else {
            s
        }
    };
    let cover = {
        let raw = {
            let a = v_str(&data, "album_img");
            if a.is_empty() {
                v_str(&data, "imgUrl")
            } else {
                a
            }
        };
        if raw.is_empty() {
            String::new()
        } else {
            // 酷狗图片地址带 `{size}` 占位，复用 sources 的替换规则（400 与搜索结果一致）
            tingyu_sources::kugou::cover_sized(&raw, 400)
        }
    };
    if name.is_empty() && cover.is_empty() {
        None
    } else {
        Some((name, singer, cover))
    }
}

/// 封面/抓图这类「上游故障」的本机状态码。
///
/// 之前任何非 2xx 都被压成一句 `Err(String)`，再由 `api/online_api.rs::map_err` 一律折成
/// 400——用户看到「请求参数错误」，而源站 5xx 也被伪装成客户端错误，监控里永远看不到源站
/// 挂了。枚举把「谁的错」保留下来，`status()` 就是给 HTTP 层的那一对码。
///
/// 400 **只留给真正的参数错**（id 为空、`source:id` 写坏、未知音源）；其余一律 403/404/502/504。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamFault {
    /// 400：本机参数错，不是上游的事。
    BadRequest(String),
    /// 404：源站没有这张图（上游 404/410、候选里压根没有封面地址）。
    NotFound(String),
    /// 403：上游 401/403（防盗链、referer 校验、签名过期）。
    Forbidden(String),
    /// 502：上游 5xx 或其它非 2xx；`429` 限流单独折成 503。
    Upstream(u16, String),
    /// 504：连不上、读超时（网关拿不到上游）。
    Connect(String),
    /// 502：超过 8 MiB 硬上限。
    TooLarge(u64),
}

impl UpstreamFault {
    /// 给 HTTP 层的状态码。
    pub fn status(&self) -> u16 {
        match self {
            Self::BadRequest(_) => 400,
            Self::NotFound(_) => 404,
            Self::Forbidden(_) => 403,
            Self::Upstream(code, _) => {
                if *code == 429 {
                    503 // 源站限流是我们这边「暂时不可用」，不是上游写坏了
                } else {
                    502
                }
            }
            Self::Connect(_) => 504,
            Self::TooLarge(_) => 502,
        }
    }

    /// 人话（不含状态码前缀）。
    pub fn detail(&self) -> String {
        match self {
            Self::BadRequest(d) | Self::NotFound(d) | Self::Forbidden(d) | Self::Connect(d) => {
                d.clone()
            }
            Self::Upstream(code, d) => format!("源站返回 {code}：{d}"),
            Self::TooLarge(len) => format!("封面超过 8 MiB 上限：{len} 字节"),
        }
    }

    /// 过线形态：`"[404] 源站没有这张图（HTTP 404）"`。
    ///
    /// `api/online_api.rs::map_err` 按 `[code] detail` 解析并还原成真状态码（server 已在 t54
    /// 接上），所以 core 这边只要保证「所有封面路径的 Err 都带前缀」即可。
    pub fn wire(&self) -> String {
        format!("[{}] {}", self.status(), self.detail())
    }
}

impl std::fmt::Display for UpstreamFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.wire())
    }
}

/// 从 core 侧错误串还原状态码（`"[404] …"` → `Some(404)`）；无前缀 → `None`。
pub fn error_status(msg: &str) -> Option<u16> {
    let rest = msg.trim_start().strip_prefix('[')?;
    let (code, detail) = rest.split_once(']')?;
    if detail.is_empty() && !rest.contains(' ') {
        // 允许 "[404]" 这种只有码的串，但必须整段是数字
        return code.trim().parse::<u16>().ok();
    }
    if !detail.starts_with(' ') {
        return None;
    }
    code.trim().parse::<u16>().ok()
}

/// 去掉 `"[404] "` 前缀，只留人话。
pub fn strip_status_prefix(msg: &str) -> String {
    let trimmed = msg.trim_start();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((code, detail)) = rest.split_once(']') {
            if code.trim().parse::<u16>().is_ok() {
                return detail.trim_start().to_string();
            }
        }
    }
    trimmed.to_string()
}

/// 把 reqwest 的传输层错误归类：超时/连不上是「网关拿不到上游」→ 504。
fn fault_from_reqwest(e: &reqwest::Error, what: &str) -> UpstreamFault {
    let detail = if e.is_timeout() {
        format!("{what}超时：{e}")
    } else if e.is_connect() {
        format!("{what}连不上：{e}")
    } else {
        format!("{what}失败：{e}")
    };
    UpstreamFault::Connect(detail)
}

/// 把上游状态码归类成故障枚举（400 不在此列：那是本机参数错）。
fn fault_from_status(code: u16, what: &str) -> UpstreamFault {
    match code {
        401 | 403 => UpstreamFault::Forbidden(format!("{what}被源站拒绝（HTTP {code}）")),
        404 | 410 => UpstreamFault::NotFound(format!("{what}在源站不存在（HTTP {code}）")),
        _ => UpstreamFault::Upstream(code, format!("{what}失败")),
    }
}

/// 源层错误（`SourceError`）归类：没有 HTTP 码，只能按文案判断「查不到」还是「通话失败」。
fn fault_from_source_err(e: &SourceError, what: &str) -> UpstreamFault {
    let text = e.to_string();
    let low = text.to_ascii_lowercase();
    if low.contains("not_found") || low.contains("not found") || low.contains("查不到") {
        UpstreamFault::NotFound(format!("{what}：{text}"))
    } else if low.contains("timeout") || low.contains("timed out") || low.contains("connect") {
        UpstreamFault::Connect(format!("{what}：{text}"))
    } else {
        UpstreamFault::Upstream(0, format!("{what}：{text}"))
    }
}

/// 下载封面字节：`cap` 是硬上限（像素 `size` 不参与字节判定，见 `cover` 的说明）。
async fn fetch_cover_bytes(ctx: &Ctx, url: &str, cap: u64) -> Result<Vec<u8>, UpstreamFault> {
    let resp = ctx
        .http
        .get(url.trim())
        .send()
        .await
        .map_err(|e| fault_from_reqwest(&e, "下载封面"))?;
    if !resp.status().is_success() {
        return Err(fault_from_status(resp.status().as_u16(), "封面地址"));
    }
    if let Some(len) = resp.content_length() {
        if len > cap {
            return Err(UpstreamFault::TooLarge(len));
        }
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| fault_from_reqwest(&e, "读取封面"))?;
    if bytes.len() as u64 > cap {
        return Err(UpstreamFault::TooLarge(bytes.len() as u64));
    }
    if bytes.is_empty() {
        return Err(UpstreamFault::NotFound("封面为空（源站给了 0 字节）".to_string()));
    }
    Ok(bytes.to_vec())
}

/// 负缓存判定：命且没过期 → `true`（调用方立刻失败）；过期就地删掉，当没命中。
fn neg_cache_hit(
    cache: &mut std::collections::HashMap<String, std::time::Instant>,
    key: &str,
    ttl: Duration,
) -> bool {
    match cache.get(key).copied() {
        Some(at) if at.elapsed() < ttl => true,
        Some(_) => {
            cache.remove(key);
            false
        }
        None => false,
    }
}

pub(crate) fn lyric_default_source() -> String {
    tingyu_sources::FALLBACK_ORDER
        .first()
        .copied()
        .unwrap_or(tingyu_sources::KEY_WY)
        .to_string()
}

/// `源:id`（也认 `源:歌名|歌手`）拆成两段；裸 id 返回 `None`。
fn split_ref(raw: &str) -> Option<(String, String)> {
    let (source, rest) = raw.split_once(':')?;
    let source = source.trim();
    let rest = rest.trim();
    if source.is_empty() || rest.is_empty() {
        return None;
    }
    Some((source.to_ascii_lowercase(), rest.to_string()))
}

/// 请求体里的字符串字段（缺失 / 非字符串都当空串）。
fn v_str(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// 请求体里的整数字段（也接受数字字符串）。
fn v_i64(v: &Value, key: &str) -> i64 {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// 扩展名 → 质量档位（与 `api/online_api.rs::quality_from_ext` 同口径）。
#[allow(dead_code)]
fn quality_label_for_ext(ext: &str) -> String {
    match ext.trim().to_ascii_lowercase().as_str() {
        "flac" | "ape" | "wav" | "dsf" | "dff" | "aiff" => "flac".to_string(),
        "mp3" => "320k".to_string(),
        "m4a" | "aac" => "128k".to_string(),
        _ => String::new(),
    }
}

/// 请求体里的自定义请求头：对象 `{k:v}` 或数组 `[[k,v],..]`。
#[allow(dead_code)]
fn headers_from(v: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    match v.get("headers") {
        Some(Value::Object(map)) => {
            for (k, val) in map {
                if let Some(s) = val.as_str() {
                    out.push((k.clone(), s.to_string()));
                }
            }
        }
        Some(Value::Array(arr)) => {
            for pair in arr {
                if let Some(items) = pair.as_array() {
                    if items.len() == 2 {
                        if let (Some(k), Some(val)) = (items[0].as_str(), items[1].as_str()) {
                            out.push((k.to_string(), val.to_string()));
                        }
                    }
                }
            }
        }
        _ => {}
    }
    out
}

/// 榜单类型字符串 → [`charts::ChartKind`]。
fn parse_chart_kind(raw: &str) -> Option<charts::ChartKind> {
    use charts::ChartKind;
    Some(match raw.trim().to_ascii_lowercase().as_str() {
        "hot" | "top" | "热歌" => ChartKind::Hot,
        "new" => ChartKind::New,
        "rising" | "soar" => ChartKind::Rising,
        "original" => ChartKind::Original,
        "singer" | "artist" => ChartKind::Singer,
        _ => return None,
    })
}

/// 搜索源列表：只列 `tingyu-sources` **真的实现了搜索**的源。
///
/// `tx`（QQ 音乐）在 `SOURCE_KEYS`/`ALIASES` 里只是登记（榜单 id 归一要用），
/// 没有 `tx.rs` ⇒ 任何搜索都会回 `source not implemented: tx`。把它挂进搜索源
/// 列表，前端 chips 里就永远有一个点开必报错的源。
fn search_sources() -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = SOURCE_KEYS
        .iter()
        .copied()
        .filter(|k| tingyu_sources::SUPPORTED_KEYS.contains(&k))
        .collect();
    if tingyu_sources::SUPPORTED_KEYS.contains(&tingyu_sources::KEY_QS)
        && !keys.contains(&tingyu_sources::KEY_QS)
    {
        keys.push(tingyu_sources::KEY_QS);
    }
    keys
}

/// `/api/lx/scripts` 的 `sources` 字段：LX 路由的 5 个平台 + 直连新源（汽水音乐）。
fn lx_script_sources() -> Vec<String> {
    lx_script_sources_for(&[])
}

/// 固定 5 平台 + 汽水音乐 + 所有脚本声明的额外平台（规范 key 去重、字典序）。
fn lx_script_sources_for(scripts: &[ScriptEntry]) -> Vec<String> {
    let mut keys: Vec<String> = SOURCE_KEYS.iter().map(|k| k.to_string()).collect();
    if tingyu_sources::SUPPORTED_KEYS.contains(&tingyu_sources::KEY_QS)
        && !keys.iter().any(|k| k == tingyu_sources::KEY_QS)
    {
        keys.push(tingyu_sources::KEY_QS.to_string());
    }
    let mut extras: Vec<String> = Vec::new();
    for script in scripts {
        for raw in script.sources.keys() {
            let canonical = canonical_source(raw);
            if canonical.is_empty()
                || keys.contains(&canonical)
                || extras.contains(&canonical)
            {
                continue;
            }
            extras.push(canonical);
        }
    }
    extras.sort();
    keys.extend(extras);
    keys
}

/// 目录里的一个榜单 + 真取到的数据 → 前端 `OnlineChartEntry`。
///
/// `count` 是**本次真实取到的曲目数**（不是 0），`cover` 取源站榜单封面，
/// `tracks` 给前 3 首做首屏预览；`error` 只在这次没取到时出现。
fn chart_value(c: &charts::Chart, d: &chart_data::ChartData) -> Value {
    json!({
        "source": c.source,
        "id": c.id,
        "name": c.name,
        "kind": c.kind.as_str(),
        "cover": chart_cover(d),
        "count": d.items.len(),
        "tracks": chart_items(d).into_iter().take(3).collect::<Vec<_>>(),
        "error": d.error.clone().unwrap_or_default(),
    })
}

/// 榜单封面：优先 `ChartData.cover`，空则取第一首有封面的曲目。
fn chart_cover(d: &chart_data::ChartData) -> String {
    if d.cover.trim().is_empty() {
        d.items
            .iter()
            .map(|t| t.cover.trim())
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_string()
    } else {
        d.cover.clone()
    }
}

/// 榜单里的一首曲目 → 前端 `OnlineItem`。
fn chart_item_value(t: &chart_data::ChartItem) -> Value {
    json!({
        "source": t.source,
        "id": t.id,
        "token": "",
        "name": t.name,
        "singer": t.singer,
        "album": t.album,
        "cover": t.cover,
        "ext": "",
        "duration": t.duration,
        "duration_s": t.duration as f64,
        "quality": "",
        "songmid": "",
    })
}

/// 榜单曲目 → 前端 `OnlineItem`（与 [`playlist_tracks`] 同一形状，少 `token` 之外一致）。
fn chart_items(d: &chart_data::ChartData) -> Vec<Value> {
    d.items.iter().map(chart_item_value).collect()
}

/// 目录榜单的分页页体（形状同 `tingyu_sources::PlaylistTracksPage`）。
fn chart_playlist_page(
    c: &charts::Chart,
    source: &str,
    id: &str,
    d: &chart_data::ChartData,
    limit: usize,
    offset: usize,
) -> Value {
    let limit = limit.clamp(1, tingyu_core::online::PLAYLIST_TRACKS_MAX_LIMIT);
    let total = d.items.len();
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let items: Vec<Value> = d.items[start..end].iter().map(chart_item_value).collect();
    json!({
        "source": source,
        "id": id,
        "name": c.name,
        "cover": chart_cover(d),
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
        "has_more": end < total,
        "creator_nickname": "",
        "creator_avatar": "",
        "creator_id": "",
    })
}

/// 歌单曲目 → 前端 `OnlineItem`（与 `playlist_body` 同一形状）。
fn playlist_tracks(pl: &Playlist) -> Vec<Value> {
    pl.tracks
        .iter()
        .map(|t| {
            json!({
                "source": t.source,
                "id": t.id,
                "token": "",
                "name": t.name,
                "singer": t.singer,
                "album": t.album,
                "cover": t.cover,
                "ext": t.ext.clone().unwrap_or_default(),
                "duration": t.duration_s as i64,
                "duration_s": t.duration_s as f64,
                "quality": "",
                "songmid": "",
            })
        })
        .collect()
}

/// 搜索结果 → `/api/online/search` 的响应体。
///
/// typed `search()` 走的就是这条路，所以 HTTP 端与 typed 端字段完全一致。
fn shape_search(mut body: Value) -> Value {
    let ensure = |v: &mut Value, key: &str| {
        if !v.get(key).map(|x| !x.is_null()).unwrap_or(false) {
            v[key] = json!([]);
        }
    };
    ensure(&mut body, "items");
    ensure(&mut body, "errors");
    let total = body
        .get("items")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    if body.get("total").is_none() {
        body["total"] = json!(total);
    }
    if body.get("partial").is_none() {
        let partial = body
            .get("errors")
            .and_then(Value::as_array)
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        body["partial"] = json!(partial);
    }
    body
}

/// `/api/lx/search` 的 `via` 只有这一个取值。
///
/// LX 自定义源脚本的协议是 `musicUrl` / `lyric` / `pic` 三个 action（Go 树
/// `tingyu/lxhost/host.mjs:34` 与 rust 内嵌资产同文），宿主 `/invoke` 对未知
/// action 直接报「未知 action」，脚本侧没有任何「按关键词搜」的能力 ——
/// 所以这条路永远是「源级原生搜索」。等哪天 `ACTIONS` 里真的出现
/// `musicSearch`，才可能出现 `script-musicSearch` 这个值。
const LX_SEARCH_VIA_SOURCE: &str = "source-search";

/// 没有启用脚本时的 `/api/lx/search` 响应体（纯函数，便于单测）。
fn lx_search_body_no_scripts() -> Value {
    json!({
        "items": [],
        "errors": [],
        "count": 0,
        "total": 0,
        "partial": false,
        "lx": true,
        "enabled": false,
        "via": LX_SEARCH_VIA_SOURCE,
        "semantics": "enabled-sources-only",
        "note": "没有启用中的自定义源脚本",
    })
}

/// 把「这一次走的是源级搜索」标到结果体上（已有字段一律不改名、不清空）。
fn mark_lx_search_body(mut body: Value, sources: &[String]) -> Value {
    body["lx"] = json!(true);
    body["enabled"] = json!(true);
    body["via"] = json!(LX_SEARCH_VIA_SOURCE);
    body["semantics"] = json!("enabled-sources-only");
    body["lxSources"] = json!(sources);
    body
}

/// 在线曲目 JSON 条目上的「已下载到本地」标识。
///
/// 在线搜索 / 歌单 / 榜单 / 收藏 / 替代版本返回的每条曲目都带 `source` + `id`；
/// 只要该在线曲目已有落地文件（`online_refs` 映射，或库里同源同 id 且带本地文件
/// 的曲目），就给条目补上：
/// - `local: true`
/// - `localPath`: 本地文件路径
/// - `localId`: 已入库时的本地曲目 id
///
/// 前端据此在列表里打「本地」徽标；点击播放时先走 `/api/online/local` 解析本地
/// 曲目，命中就播本地文件而不是继续在线换链。
pub fn annotate_local_items(db: &Db, value: &mut Value) {
    // 没有任何 source+id 条目时不必整库建索引（大量接口只返回状态/配置）。
    if !has_track_pair(value) {
        return;
    }
    let index = LocalMarkerIndex::build(db);
    annotate_local_with(db, &index, value);
}

/// 在线曲目条目判定：JSON 对象上同时有非空 `source` 与 `id`。
fn has_track_pair(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            let pair = map.get("source").and_then(Value::as_str).map(str::trim);
            let id = map.get("id").and_then(Value::as_str).map(str::trim);
            if matches!((pair, id), (Some(s), Some(i)) if !s.is_empty() && !i.is_empty()) {
                return true;
            }
            map.values().any(has_track_pair)
        }
        Value::Array(arr) => arr.iter().any(has_track_pair),
        _ => false,
    }
}

/// 哪些 `op` 的响应体里会出现在线曲目条目（只有这些才需要补本地标识）。
fn op_returns_online_items(op: &str) -> bool {
    matches!(
        op,
        "search"
            | "charts"
            | "chart"
            | "playlist"
            | "playlist.search"
            | "playlist.tracks"
            | "user.playlists"
            | "artists"
            | "probe"
            | "meta"
            | "alternatives"
            | "enrich"
            | "cover_backfill"
            | "playlist.import"
            | "playlist.favorite"
    )
}

/// 一次请求内只建一次的快照索引：兜底匹配（本地曲目自己带 online_source/online_id）
/// 与 `online_refs` 路径 → 本地曲目 id 的对照，避免逐条 JSON 反复整库扫描。
struct LocalMarkerIndex {
    /// `(online_source 小写, online_id)` → `(本地曲目 id, 文件路径)`。
    by_online: std::collections::HashMap<(String, String), (String, String)>,
    /// `online_refs` 记下的文件路径 → 本地曲目 id（`local_track_for_online` 同口径：
    /// 只认 online_source 为空、路径完全相等的本地曲目）。
    by_path: std::collections::HashMap<String, String>,
}

impl LocalMarkerIndex {
    fn build(db: &Db) -> Self {
        let mut by_online = std::collections::HashMap::new();
        let mut by_path = std::collections::HashMap::new();
        for t in db.visible_tracks() {
            let p = t.path.trim();
            if p.is_empty() {
                continue;
            }
            if t.online_source.is_empty() {
                by_path.entry(p.to_string()).or_insert_with(|| t.id.clone());
            } else if !t.online_id.trim().is_empty() {
                by_online
                    .entry((t.online_source.trim().to_ascii_lowercase(), t.online_id.trim().to_string()))
                    .or_insert_with(|| (t.id.clone(), p.to_string()));
            }
        }
        Self { by_online, by_path }
    }

    /// 按在线身份（source + id）找本地落地文件，返回 `(本地曲目 id, 文件路径)`。
    ///
    /// 两条来源与 `Playback::local_for_online_pair` 一致：先查下载时记下的
    /// `online_refs` 映射，再兜底匹配库里同源同 id 且带本地文件的曲目；文件必须
    /// 真实存在，避免把已删文件的残留映射标成「本地」。
    fn lookup(&self, db: &Db, source: &str, id: &str) -> Option<(Option<String>, String)> {
        let raw = source.trim().to_string();
        let mut cands = vec![raw.clone()];
        if let Some(n) = tingyu_sources::normalize_source(&raw) {
            if !cands.iter().any(|c| c.eq_ignore_ascii_case(n)) {
                cands.push(n.to_string());
            }
        }
        let alias = tingyu_sources::alias_of(&raw);
        if !alias.trim().is_empty() && !cands.iter().any(|c| c.eq_ignore_ascii_case(alias.trim())) {
            cands.push(alias.trim().to_string());
        }
        for c in &cands {
            if let Some(path) = db.online_ref(c, id) {
                let p = path.trim();
                if !p.is_empty() && Path::new(p).is_file() {
                    return Some((self.by_path.get(p).cloned(), p.to_string()));
                }
            }
            if let Some((lid, p)) = self.by_online.get(&(c.to_ascii_lowercase(), id.to_string())) {
                if Path::new(p).is_file() {
                    return Some((Some(lid.clone()), p.clone()));
                }
            }
        }
        None
    }
}

fn annotate_local_with(db: &Db, index: &LocalMarkerIndex, value: &mut Value) {
    match value {
        Value::Object(map) => {
            let pair = match (
                map.get("source").and_then(Value::as_str),
                map.get("id").and_then(Value::as_str),
            ) {
                (Some(s), Some(i)) if !s.trim().is_empty() && !i.trim().is_empty() => {
                    Some((s.trim().to_string(), i.trim().to_string()))
                }
                _ => None,
            };
            if let Some((source, id)) = pair {
                if let Some((local_id, local_path)) = index.lookup(db, &source, &id) {
                    map.insert("local".to_string(), json!(true));
                    map.insert("localPath".to_string(), json!(local_path));
                    if let Some(lid) = local_id {
                        map.insert("localId".to_string(), json!(lid));
                    }
                }
            }
            for v in map.values_mut() {
                annotate_local_with(db, index, v);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                annotate_local_with(db, index, v);
            }
        }
        _ => {}
    }
}

impl OnlineBackend for CoreBackend {
    fn name(&self) -> &'static str {
        "tingyu-core"
    }

    fn call<'a>(&'a self, op: &'a str, req: &'a Value) -> BackendFuture<'a> {
        Box::pin(async move {
            let mut out = match op {
                "lx.scripts" => self.lx_scripts(),
                "lx.routing" => self.lx_routing(),
                "lx.scripts.save" => self.lx_save(req).await,
                "lx.scripts.export" => self.lx_export(),
                "lx.scripts.import" => self.lx_import(req).await,
                "lx.scripts.delete" => {
                    let id = req.get("id").and_then(Value::as_str).unwrap_or("");
                    self.lx_delete(id)
                }
                "lx.scripts.enable" => {
                    let id = req.get("id").and_then(Value::as_str).unwrap_or("");
                    self.lx_enable(id, req)
                }
                "lx.scripts.test" => {
                    let id = req.get("id").and_then(Value::as_str).unwrap_or("");
                    self.lx_test(id).await
                }
                "lx.scripts.update" => {
                    let id = req.get("id").and_then(Value::as_str).unwrap_or("");
                    self.lx_update(id).await
                }
                "lx.scripts.update.all" => self.lx_update_all().await,
                "lx.order" => self.lx_order(req),
                "lx.host.start" => self.lx_host_start().await,
                "lx.compat.check" => self.lx_compat_check(req).await,
                // 流式搜索是 HTTP 层语义（边搜边吐 NDJSON），拿不到 `Stream` 的地方
                // 只能走非流式 `search` —— 明确报路，别偷偷降级成一次性 JSON。
                "search.stream" => Err(SEARCH_STREAM_IS_HTTP_LAYER.to_string()),
                // 试听同理：分片代理 + Range 透传只有响应体才能表达。
                "preview" => Err(PREVIEW_IS_HTTP_LAYER.to_string()),
                // 封面/歌词增强：与 `cover_backfill` 同一套库内能力。
                "enrich" => self.covers_enrich(req_usize(req, "limit", 50, 500)).await,
                // 全量目录：`tingyu-web` 的在线页直接渲染这个列表。
                "charts" => self.charts("", 0).await,
                "chart" => self.chart(req).await,
                // 封面补齐：扫库挑出「缺封面」的曲目，复用 t15 的取值链抓图落盘。
                "cover_backfill" => self.cover_backfill_run(req).await,
                "playlist" => self.playlist(req).await,
                "playlist.search" => self.playlist_search(req).await,
                "playlist.tracks" => self.playlist_tracks(req).await,
                "user.search" => self.search_users(req).await,
                "user.playlists" => self.user_playlists(req).await,
                "artists" => self.artists(req).await,
                "probe" => self.probe(req).await,
                "meta" => self.meta(req).await,
                "alternatives" => self.alternatives(req).await,
                // 歌单导入三臂：写入臂建歌单/登记虚拟曲目/排下载并写 pending，
                // `import.get` 读同一份 pending 汇总成 ImportJob（见文件头「歌单导入」）。
                "playlist.import" => self.playlist_import(req).await,
                "playlist.import.get" => self.playlist_import_get(req).await,
                "playlist.favorite" => self.playlist_favorite(req).await,
                // 在线源自检 / 一键准备。`setup` 只读，`setup.install` 永远 200。
                "setup" => self.setup().await,
                "setup.install" => self.setup_install().await,
                "health" => Ok(json!({
                    "configured": true,
                    "backend": "tingyu-core",
                    "lx": { "backend": self.core.lx.backend() },
                    "sources": search_sources(),
                })),
                other => Err(format!("暂不支持的在线操作：{other}")),
            }?;
            // 所有返回在线曲目条目的操作统一补齐「本地已下载」标识（`local` 等），
            // 前端列表徽标与本地优先播放都读它。
            // 只对确实会返回在线曲目条目的操作做（lx.* / health / setup 等纯配置
            // 与状态接口不遍历、不建索引）。
            if op_returns_online_items(op) {
                if let Some(deps) = self.deps.as_ref() {
                    let db = deps.db.as_ref();
                    let index = self.cached_local_index(db);
                    annotate_local_with(db, &index, &mut out);
                }
            }
            Ok(out)
        })
    }

    // ----------------------------------------------------------------------
    // typed 方法：与 `call(op, req)` 共用同一套底层实现，
    // 区别只在「参数已经是强类型」而不必再解 JSON。
    // ----------------------------------------------------------------------

    // 这三个 typed 方法当前没有 HTTP 入口（`/api/online/search`、`/lyric`、
    // `/download` 由 api 层直连 core），保留实现供 Subsonic/fnos 之外的调用方使用。
    #[allow(dead_code)]
    fn search<'a>(
        &'a self,
        q: &'a str,
        kind: &'a str,
        limit: usize,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let term = q.trim();
            if term.is_empty() {
                return Err("缺少搜索关键词".to_string());
            }
            let limit = limit.clamp(1, 200);
            let kind_norm = kind.trim().to_ascii_lowercase();
            // 歌单搜索是另一条控制器（`PlaylistSearch`），单独分派。
            if matches!(kind_norm.as_str(), "playlist" | "playlists" | "pl" | "10") {
                return self.playlist_search_value(term, limit).await;
            }
            let req = SearchRequest::new(term).with_limit(limit);
            let outcome = search_collect(&self.core.ctx, &self.core.registry, &req)
                .await
                .map_err(|e| e.to_string())?;
            Ok(shape_search(outcome.to_json()))
        })
    }

    /// 取直链。
    ///
    /// * `id` 带源前缀（`wy:19723756`）→ 直接走 `Online::play`；
    /// * `id` 是裸 id（fnos / Subsonic 的 `online_id`）→ 按降级顺序逐源解析。
    fn url<'a>(&'a self, id: &'a str, quality: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let raw = id.trim();
            if raw.is_empty() {
                return Err("缺少 id".to_string());
            }
            match split_ref(raw) {
                Some((source, rest)) => {
                    let req = json!({
                        "source": source,
                        "id": rest,
                        "quality": quality.trim(),
                        "stream": true,
                    });
                    self.play_from(&req, false, 45).await
                }
                None => self.url_by_id(raw, quality).await,
            }
        })
    }

    /// 带元数据（歌名 / 歌手 / 专辑 / 时长）的取链：走 `play_from`，让时长参与
    /// 试听片段校验、并在主源全失败时触发 `Resolver` 的跨源兜底。
    fn url_meta<'a>(&'a self, req: &'a Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move { self.play_from(req, false, 45).await })
    }

    /// 取封面原始字节。`id` 三种形态：`http(s)://…`、`源:id`、`源:歌名|歌手`。
    fn cover<'a>(&'a self, id: &'a str, size: i64) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let raw = id.trim();
            if raw.is_empty() {
                return Err(UpstreamFault::BadRequest("缺少 id".to_string()).wire());
            }
            // `size` 是**像素提示**（客户端说「我想要大概 300px 的封面」），不是字节预算。
            // 早先按字节卡它，会让一张 6 KiB 的 PNG 在 `size=300` 时直接失败——客户端据此
            // 判定「协议坏了」。工作区没有图片解码器（三个 Cargo.toml 都没有 `image`），
            // 所以这里不做缩放：`size<=0` 与 `size>0` 都原样返回原始字节，未缩放这件事由
            // `api/online_api.rs` 用响应头 `X-Cover-Size-Applied: none` 告知。硬上限只有 8 MiB。
            let _ = size;
            let cap: u64 = SCRAPE_COVER_MAX_BYTES;
            let url = if raw.starts_with("http://") || raw.starts_with("https://") {
                raw.to_string()
            } else {
                let (source, rest) = split_ref(raw).ok_or_else(|| {
                    UpstreamFault::BadRequest(format!(
                        "封面 id 需要 `source:id`、`source:歌名|歌手` 或直链：{raw}"
                    ))
                    .wire()
                })?;
                let src = self
                    .core
                    .registry
                    .get(source.as_str())
                    .ok_or_else(|| UpstreamFault::BadRequest(format!("未知音源：{source}")).wire())?;
                if let Some((name, singer)) = rest.split_once('|') {
                    // (a) `source:歌名|歌手`：源内按名字查封面（一直可用，保留）。
                    src.cover(&self.core.ctx, name.trim(), singer.trim())
                        .await
                        .map_err(|e| fault_from_source_err(&e, "按名字查封面").wire())?
                } else {
                    // (b)/(c) 裸 id：不再一上来就 `resolve()`（它要求可播放直链，拿不到就 400），
                    // 改成「能取到图就不要失败」的顺序，见 [`cover_url_by_bare_id`]。
                    cover_url_by_bare_id(&self.core.ctx, source.as_str(), &src, rest.as_str()).await?
                }
            };
            if url.trim().is_empty() {
                return Err(UpstreamFault::NotFound("源站没有给出封面地址".to_string()).wire());
            }
            fetch_cover_bytes(&self.core.ctx, &url, cap)
                .await
                .map_err(|f| f.wire())
        })
    }

    /// 取歌词。`id` 支持 `源:id`、`源:歌名|歌手`；裸 id 无法判断源，直接报错。
    #[allow(dead_code)]
    fn lyric<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let raw = id.trim();
            if raw.is_empty() {
                return Err("缺少 id".to_string());
            }
            let (source, rest) = match split_ref(raw) {
                Some((s, r)) => (s, r),
                None => {
                    return Err(format!(
                        "歌词需要 `source:id` 或 `source:歌名|歌手`：{raw}"
                    ))
                }
            };
            // `歌名|歌手` 形态可以直接用，不必再解析一次。
            if let Some((name, singer)) = rest.split_once('|') {
                return self.lyric_value(&source, name.trim(), singer.trim()).await;
            }
            let src = self
                .core
                .registry
                .get(source.as_str())
                .ok_or_else(|| format!("未知音源：{source}"))?;
            let song = src
                .resolve(
                    &self.core.ctx,
                    ResolveRequest {
                        id: rest.as_str(),
                        name: "",
                        singer: "",
                        album: "",
                        quality: quality::Quality::default(),
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
            if song.name.trim().is_empty() {
                return Err("无法确定歌名".to_string());
            }
            self.lyric_value(&source, &song.name, &song.singer).await
        })
    }

    /// 榜单目录：`kind` 为空 / `all` 时全量。
    fn charts<'a>(&'a self, kind: &'a str, limit: usize) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move { self.charts_value(kind, limit).await })
    }

    /// 建下载任务（直链缺省时先取链，再入 `tingyu-core` 的下载队列）。
    #[allow(dead_code)]
    fn download<'a>(&'a self, req: &'a Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let source = v_str(req, "source");
            let id = v_str(req, "id");
            let mut url = v_str(req, "url");
            let mut quality_label = v_str(req, "quality");
            if url.is_empty() {
                if id.is_empty() {
                    return Err("缺少 url（也没有 id 可以取链）".to_string());
                }
                let played = self.play_from(req, false, 45).await?;
                url = played
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if quality_label.is_empty() {
                    quality_label = played
                        .get("quality")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                }
            }
            if url.trim().is_empty() {
                return Err("取链失败：没有拿到直链".to_string());
            }
            let name = {
                let n = v_str(req, "name");
                if n.is_empty() {
                    id.clone()
                } else {
                    n
                }
            };
            let ext_hint = v_str(req, "ext");
            if quality_label.is_empty() {
                quality_label = quality_label_for_ext(&ext_hint);
            }
            let mut dreq = DownloadRequest::new(&source, &id, &name, &v_str(req, "singer"), &url);
            dreq.user = v_str(req, "user");
            dreq.album = v_str(req, "album");
            dreq.headers = headers_from(req);
            dreq.ext = ext_hint;
            dreq.quality = quality_label;
            dreq.file_name = v_str(req, "file_name");
            dreq.dest_dir = self.core.queue.config().dir.clone();
            let task_id = self
                .core
                .queue
                .clone()
                .enqueue(dreq)
                .map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true, "task": task_id, "id": task_id, "url": url }))
        })
    }

    /// `/api/scrape`：按字段刮削（Go 版 `handleScrape` 的 Rust 搬法）。
    ///
    /// 口径（写死在这里，别在别处另立一套）：
    /// * `overwrite=false` 只填空字段，已有值一律不动；`true` 才覆盖；
    /// * 候选永远来自一次搜索的最相似项，搜不到就整首报「找不到候选」，
    ///   绝不拿别的歌的数据硬填；
    /// * `dryRun=true` 照样找候选、逐字段比对（否则界面上只有歌名，
    ///   用户看不出这次会改什么、值来自哪个源），但一个字不写库、不下载、不抓词；
    /// * 字段白名单 = `tingyu_core::media::scrape::FIELD_ORDER`，非法字段直接报错。
    fn scrape<'a>(&'a self, req: &'a Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move { self.scrape_run(req).await })
    }


    /// 自定义源搜索。
    ///
    /// LX 脚本协议里没有 `musicSearch`（只有 `musicUrl`/`lyric`/`pic`），
    /// 所以这里的语义是「只搜有启用脚本的源」，而不是「调脚本搜」。
    ///
    /// 返回体的 `via` 说明走了哪条路：当前恒为 `source-search`。等哪天宿主真的
    /// 支持了脚本侧搜索（`host.mjs` 的 `ACTIONS` 里出现 `musicSearch`），这里才会
    /// 出现 `script-musicSearch`；在那之前不要假装调过脚本。
    fn lx_search<'a>(&'a self, req: &'a Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let q = {
                let a = v_str(req, "q");
                if a.is_empty() {
                    let b = v_str(req, "keyword");
                    if b.is_empty() {
                        v_str(req, "name")
                    } else {
                        b
                    }
                } else {
                    a
                }
            };
            if q.is_empty() {
                return Err("缺少搜索关键词".to_string());
            }
            let limit = {
                let n = v_i64(req, "limit");
                if n <= 0 {
                    30usize
                } else {
                    (n as usize).clamp(1, 200)
                }
            };
            let sources = self.lx_sources();
            if sources.is_empty() {
                return Ok(lx_search_body_no_scripts());
            }
            let sreq = SearchRequest::new(&q)
                .with_limit(limit)
                .with_sources(sources.clone());
            let outcome = search_collect(&self.core.ctx, &self.core.registry, &sreq)
                .await
                .map_err(|e| e.to_string())?;
            // LX 脚本协议只有 musicUrl/lyric/pic，没有 musicSearch：
            // 这里的「搜」是搜**该源的原生搜索**，只覆盖有启用脚本的源，不是调脚本搜全网。
            Ok(mark_lx_search_body(
                shape_search(outcome.to_json()),
                &sources,
            ))
        })
    }

    /// 自定义源取链（`/api/lx/play`）。
    fn lx_play<'a>(&'a self, req: &'a Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move { self.play_from(req, true, 45).await })
    }

    /// 封面补齐：需要「曲库待办清单」驱动，本后端没有连池，交给 server 侧调度。
    fn cover_backfill<'a>(&'a self, limit: usize) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            Ok(json!({
                "ok": true,
                "backend": "tingyu-core",
                "limit": limit,
                "scanned": 0,
                "updated": 0,
                "skipped": 0,
                "items": [],
                "note": "封面补齐要按曲库待办清单驱动，本后端没有数据库连池，交由 server 侧调度",
            }))
        })
    }

    /// 封面增强：同上，等 server 侧把待办清单喂进来再落库。
    fn covers_enrich<'a>(&'a self, limit: usize) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            Ok(json!({
                "ok": true,
                "backend": "tingyu-core",
                "limit": limit,
                "scanned": 0,
                "enriched": 0,
                "skipped": 0,
                "items": [],
                "note": "封面增强同 cover_backfill：缺曲库待办清单，本后端只回结果形状",
            }))
        })
    }
}

// ---------------------------------------------------------------- 封面补齐的真链路

/// `cover_backfill` 的参数（`api/online_api.rs` 把 body 与 query 合并后交下来）。
#[derive(Debug, Clone)]
struct BackfillParams {
    limit: usize,
    dry_run: bool,
    /// 显式指定的源（`source=` 参数）。
    ///
    /// 语义是**覆盖**不是过滤：传了就用它去查封面（本地曲目大多没有 `online_source`，
    /// 拿它当过滤器会让 `source=kugou` 命中 0 首——t37 复跑就是栽在这里）。
    /// `None` 才按「曲目自身的 `online_source` → [`COVER_SOURCE_ORDER`]」逐个试。
    source: Option<String>,
}

impl BackfillParams {
    fn parse(req: &Value) -> Self {
        let limit = match req.get("limit") {
            Some(Value::Number(n)) => n.as_u64().unwrap_or(0) as usize,
            Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
            _ => 0,
        };
        let limit = if limit == 0 {
            COVER_BACKFILL_LIMIT_DEFAULT
        } else {
            limit.clamp(1, COVER_BACKFILL_LIMIT_MAX)
        };
        let source = req
            .get("source")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        Self {
            limit,
            dry_run: dry_run_flag(req),
            source,
        }
    }
}

/// 参数里的「整数」：数字原样，字符串按十进制解析，缺失/非法用 `default`，最后 clamp 到 `1..=max`。
///
/// `api` 层的 `merge_req` 会把 query 参数**一律当字符串**塞进请求对象，所以这里
/// 必须两种形态都认，否则 `?limit=10` 走 `call` 时会静默退回默认值。
fn req_usize(req: &Value, key: &str, default: usize, max: usize) -> usize {
    let raw = match req.get(key) {
        Some(Value::Number(n)) => n.as_u64().map(|v| v as usize),
        Some(Value::String(s)) => s.trim().parse::<usize>().ok(),
        _ => None,
    };
    raw.unwrap_or(default).clamp(1, max)
}

/// 分页偏移量：允许 0，缺失/非法按 0 处理（与 `req_usize` 的 `1..=max` 区分）。
fn req_offset(req: &Value, key: &str) -> usize {
    match req.get(key) {
        Some(Value::Number(n)) => n.as_u64().map(|v| v as usize).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<usize>().unwrap_or(0),
        _ => 0,
    }
}

/// 曲目是否已有**在盘**的封面：`cover_key` 非空且 `covers/` 里那张图还在。
///
/// 只认文件：`CoverStore` 的索引是扫目录建出来的，key 在而文件没了就是「图丢了」，
/// 这种曲目要重补，不能因为 `cover_key` 非空就跳过。
fn track_has_cover(t: &Track, store: &CoverStore) -> bool {
    let key = t.cover_key.trim();
    !key.is_empty() && store.path(key).is_some()
}

/// 取图这一步的抽象：生产走 `Registry`，单测塞假源（测试不联网、可复现）。
trait CoverFetcher {
    fn fetch<'a>(
        &'a self,
        track: &'a Track,
        source_hint: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Vec<u8>, String>>;
}

/// 生产实现：复用 t15 的两条取链。
///
/// * 曲目带 `online_id` 且源没被显式改过 → `cover_url_by_bare_id`（search → resolve →
///   `name|singer` → kugou songinfo，只认 id 完全相同）；
/// * 否则 → `Source::cover(name, singer)`（`name|singer` 形态）。
///
/// 两条链最后都落到 [`fetch_cover_bytes`]（硬上限 8 MiB）。
struct RegistryFetcher<'a> {
    ctx: &'a Ctx,
    registry: &'a Registry,
}

impl RegistryFetcher<'_> {
    /// 候选源顺序：显式 `source` → 曲目自身 `online_source` → [`COVER_SOURCE_ORDER`]。
    ///
    /// 显式值**只试它自己**（用户说「这次用 kugou」就该只问 kugou，失败原因也要如实是
    /// kugou 的）；不显式时先信曲目自带的源，再按封面专属顺序兜底。
    fn candidate_sources(track: &Track, source_hint: Option<&str>) -> Vec<String> {
        if let Some(raw) = source_hint.map(str::trim).filter(|s| !s.is_empty()) {
            return vec![raw.to_ascii_lowercase()];
        }
        let own = track.online_source.trim().to_ascii_lowercase();
        let mut out: Vec<String> = Vec::with_capacity(COVER_SOURCE_ORDER.len() + 1);
        if !own.is_empty() {
            out.push(own);
        }
        for key in COVER_SOURCE_ORDER {
            if !out.iter().any(|k| k.eq_ignore_ascii_case(key)) {
                out.push((*key).to_string());
            }
        }
        out
    }

    /// 用**指定源**取这一首的封面字节。
    ///
    /// `explicit` = 用户点名了这个源：此时曲目自带的 `online_id` 只有在它本来就属于这个源
    /// 时才敢用（否则等于拿 A 源的 id 去问 B 源，答出来必然是别的歌）。
    fn fetch_from<'a>(
        &'a self,
        track: &'a Track,
        source_key: &'a str,
        explicit: bool,
    ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let src = self
                .registry
                .get(source_key)
                .ok_or_else(|| UpstreamFault::BadRequest("未知音源".to_string()).wire())?;
            let bare = track.online_id.trim();
            let bare_ok = !bare.is_empty()
                && (!explicit || source_key.eq_ignore_ascii_case(track.online_source.trim()));
            let url = if bare_ok {
                cover_url_by_bare_id(self.ctx, source_key, &src, bare).await?
            } else {
                let name = track.title.trim();
                if name.is_empty() {
                    return Err(UpstreamFault::BadRequest(
                        "曲目没有歌名，无法按名字查封面".to_string(),
                    )
                    .wire());
                }
                src.cover(self.ctx, name, track.artist.trim())
                    .await
                    .map_err(|e| fault_from_source_err(&e, "按名字查封面").wire())?
            };
            if url.trim().is_empty() {
                return Err(UpstreamFault::NotFound("源站没有给出封面地址".to_string()).wire());
            }
            fetch_cover_bytes(self.ctx, &url, SCRAPE_COVER_MAX_BYTES)
                .await
                .map_err(|f| f.wire())
        })
    }
}

/// 把若干「源 → 失败原因」压成一句可读的错误，写进 `items[].reason`。
///
/// t37 复跑打回的原因之一就是这里只留了一句泛化文案：`processed=2 written=0` 却看不出
/// 卡在哪个源。现在无论成功失败，源名单与各自原因都必须能直接从响应里读到。
fn summarize_source_attempts(attempts: &[(String, String)]) -> String {
    if attempts.is_empty() {
        return UpstreamFault::NotFound("没有可用的音源".to_string()).wire();
    }
    let detail = attempts
        .iter()
        .map(|(src, reason)| format!("{src}（{reason}）"))
        .collect::<Vec<_>>()
        .join("；");
    // 整批的码取「第一个能归因的源」——多源时各源自己的码仍在括号里，逐个可读。
    let code = attempts
        .iter()
        .find_map(|(_, reason)| error_status(reason))
        .unwrap_or(404);
    format!("[{code}] 试过 {} 个源都没拿到封面：{detail}", attempts.len())
}

impl CoverFetcher for RegistryFetcher<'_> {
    fn fetch<'a>(
        &'a self,
        track: &'a Track,
        source_hint: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let explicit = source_hint
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_some();
            let candidates = Self::candidate_sources(track, source_hint);
            let mut attempts: Vec<(String, String)> = Vec::new();
            for key in candidates {
                match self.fetch_from(track, &key, explicit).await {
                    Ok(bytes) => return Ok(bytes),
                    Err(reason) => attempts.push((key, reason)),
                }
            }
            Err(summarize_source_attempts(&attempts))
        })
    }
}

impl CoreBackend {
    /// `/api/online/cover-backfill`：扫库 → 挑缺封面的曲目 → 取图 → 落盘 + 写库。
    ///
    /// 落盘口径与 [`Self::scrape_cover`] 完全一致（`CoverStore::put` + [`set_cover_key`]），
    /// 不另写一套写盘逻辑：`put` 按内容哈希做 key，索引里已有就原样返回 ⇒ 同一张图天然幂等。
    async fn cover_backfill_run(&self, req: &Value) -> Result<Value, String> {
        let p = BackfillParams::parse(req);
        let fetcher = RegistryFetcher {
            ctx: &self.core.ctx,
            registry: &self.core.registry,
        };
        self.cover_backfill_using(&p, &fetcher).await
    }

    /// 取图器可替换的版本：生产走 [`RegistryFetcher`]，单测喂假取图器。
    ///
    /// 共享封面库在这里**现取快照**（`deps.cover_store()`）：`reload_covers_at()`
    /// 之后 `deps.covers` 里已经是新实例，缓存住就会写回旧目录。
    async fn cover_backfill_using<F: CoverFetcher + Sync>(
        &self,
        p: &BackfillParams,
        fetcher: &F,
    ) -> Result<Value, String> {
        let deps = self
            .deps
            .clone()
            .ok_or_else(|| SCRAPE_NO_DEPS.to_string())?;
        let store = deps.cover_store();
        Ok(backfill_drive(p, &deps, store.as_ref(), fetcher).await)
    }
}

/// 补齐驱动：选批 → 并发取图 → 落盘写库 → 记账。
///
/// 与取图解耦（[`CoverFetcher`]），单测可以离线跑「dryRun 不写盘 / 有封面跳过 /
/// 单首失败不拖垮整批」这些语义。
async fn backfill_drive<F: CoverFetcher + Sync>(
    p: &BackfillParams,
    deps: &ScrapeDeps,
    store: &CoverStore,
    fetcher: &F,
) -> Value {
    let started = std::time::Instant::now();
    let all = deps.db.tracks();
    let scanned = all.len();
    // 显式 `source` 是**覆盖**：本地曲目大多没有 `online_source`（扫描入库时没人写这个字段），
    // 拿它做过滤会让 `source=kugou` 命中 0 首。传了就处理「所有缺封面的曲目」，用它取图。
    let explicit_source = p.source.is_some();
    let mut todo: Vec<Track> = all
        .into_iter()
        .filter(|t| !t.hidden)
        .filter(|t| !track_has_cover(t, store))
        .collect();
    // 曲库是 HashMap，遍历顺序每次都变；排序让「同一批」可复现，`limit` 才有意义。
    todo.sort_by(|a, b| a.id.cmp(&b.id));
    let candidates = todo.len();
    todo.truncate(p.limit);
    let processed = todo.len();
    let deadline = started + SCRAPE_BUDGET;

    let items: Vec<Value> = {
        use futures::StreamExt as _;
        futures::stream::iter(todo)
            .map(|t| async move { backfill_one(t, p, deps, store, fetcher, deadline).await })
            .buffer_unordered(COVER_BACKFILL_CONCURRENCY)
            .collect()
            .await
    };

    let mut written = 0usize;
    let mut skipped = 0usize;
    let mut missed = 0usize;
    let mut errors = 0usize;
    let mut stopped = false;
    for it in &items {
        match it.get("status").and_then(Value::as_str).unwrap_or("") {
            "written" | "would_write" => written += 1,
            "skipped" => skipped += 1,
            "missed" => missed += 1,
            "stopped" => stopped = true,
            _ => errors += 1,
        }
    }
    // 一批只落一次盘：`set_cover_key` 改的是内存库，中途崩了下次重跑会补上（幂等）。
    if written > 0 && !p.dry_run {
        deps.db.save();
    }
    // `processed>0 && written==0` 是「跑了但一张都没补上」，必须让人一眼看见，
    // 而不是只靠逐条 items 去数（t37 复跑就是被这个坑住的）。
    let note = if processed > 0 && written == 0 {
        Some(format!(
            "处理了 {processed} 首但一张封面都没补上：逐首原因见 items[].reason（含试过的源与各自原因）"
        ))
    } else {
        None
    };
    json!({
        "ok": true,
        "backend": "tingyu-core",
        "dryRun": p.dry_run,
        "limit": p.limit,
        // 显式覆盖时把语义写进值里，免得下游以为它是「过滤条件」。
        "source": p.source.as_deref().map(|s| {
            if explicit_source {
                format!("{s}(override)")
            } else {
                s.to_string()
            }
        }),
        "sourceMode": if explicit_source { "explicit" } else { "inherit" },
        "sourceFilter": if explicit_source { "bypassed" } else { "none" },
        "coverSources": COVER_SOURCE_ORDER,
        "scanned": scanned,
        "candidates": candidates,
        "pending": candidates.saturating_sub(processed),
        "processed": processed,
        "written": written,
        "skipped": skipped,
        "missed": missed,
        "errors": errors,
        "note": note,
        "stopped": stopped,
        "elapsedMs": started.elapsed().as_millis() as u64,
        "items": items,
    })
}

/// 补一首：取图（单首 ≤5s）→ 二次判重 → 落盘 → 写库。失败只记账，不中断整批。
async fn backfill_one<F: CoverFetcher + Sync>(
    t: Track,
    p: &BackfillParams,
    deps: &ScrapeDeps,
    store: &CoverStore,
    fetcher: &F,
    deadline: std::time::Instant,
) -> Value {
    let mut item = json!({ "id": t.id, "title": t.title, "artist": t.artist });
    if std::time::Instant::now() >= deadline {
        item["status"] = json!("stopped");
        item["reason"] = json!("整批预算用完（8 分钟），这首留到下一批");
        return item;
    }
    let bytes =
        match tokio::time::timeout(COVER_BACKFILL_TRACK_TIMEOUT, fetcher.fetch(&t, p.source.as_deref()))
            .await
        {
            Err(_) => {
                item["status"] = json!("error");
                // 单首超时是「网关等不到上游」→ 504 语义，写进 http 让人能直接归因。
                item["http"] = json!(504);
                item["reason"] = json!("单首超过 5s，先记一次失败");
                return item;
            }
            Ok(Err(e)) => {
                item["status"] = json!("error");
                // t52/S7：不能只少一个数，必须让人看到「为什么没补上」以及它是不是上游的错。
                item["http"] = json!(error_status(&e).unwrap_or(0));
                item["reason"] = json!(strip_status_prefix(&e));
                return item;
            }
            Ok(Ok(b)) => b,
        };
    if p.dry_run {
        item["status"] = json!("would_write");
        item["bytes"] = json!(bytes.len());
        item["reason"] = json!("dryRun：能补，但没落盘、没写库");
        return item;
    }
    // 二次判重：并发/上一批可能刚好把同一首补上了（幂等，不重复写）。
    if let Some(fresh) = deps.db.track(&t.id) {
        if track_has_cover(&fresh, store) {
            item["status"] = json!("skipped");
            item["reason"] = json!("处理前已有封面，跳过");
            return item;
        }
    }
    let Some(key) = store.put(&bytes) else {
        item["status"] = json!("missed");
        item["reason"] = json!("取到的图不是可用封面（太小或无法识别格式）");
        return item;
    };
    if !set_cover_key(deps.db.as_ref(), &t.id, &key) {
        item["status"] = json!("missed");
        item["reason"] = json!("写库时曲目已不在了（可能被移除/重扫）");
        return item;
    }
    item["status"] = json!("written");
    item["cover"] = json!(key);
    item["bytes"] = json!(bytes.len());
    item
}

#[cfg(test)]
mod import_tests {
    use super::*;
    use crate::domain::online::OnlineBackend;

    pub(super) fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("tingyu-cb-{tag}-{}-{stamp}", std::process::id()))
    }

    /// 建一份真 `CoreOnline`（不联网）+ 可选曲库句柄。
    pub(super) async fn backend(
        tag: &str,
        with_db: bool,
    ) -> (CoreBackend, std::path::PathBuf, Option<Arc<Db>>) {
        let dir = tmp_dir(tag);
        let online = CoreOnline::new(tingyu_core::online::OnlineConfig {
            data_dir: dir.join("data"),
            download_dir: dir.join("data").join("downloads"),
            concurrency: 1,
            lx: tingyu_core::online::LxConfig::default(),
        })
        .await
        .expect("建 CoreOnline");
        let mut backend = CoreBackend::new(Arc::new(online));
        let db = if with_db {
            let db = Arc::new(Db::open(dir.join("lib")).expect("建库"));
            backend = backend.with_deps(ScrapeDeps::new(
                db.clone(),
                super::tests_scrape::shared_covers(dir.join("covers")),
                dir.join("lyrics"),
            ));
            Some(db)
        } else {
            None
        };
        (backend, dir, db)
    }

    fn pending(id: &str, status: &str, local: &str, target: &str, err: &str) -> Pending {
        Pending {
            id: id.to_string(),
            track_id: id.to_string(),
            target: target.to_string(),
            status: status.to_string(),
            local_track_id: local.to_string(),
            error: err.to_string(),
            name: "歌".to_string(),
            ..Default::default()
        }
    }

    /// 脚本导入/导出包（`/api/lx/scripts/export|import`）：本地备份与迁机用。
    #[tokio::test]
    async fn lx_export_import_round_trip_restores_scripts_and_enabled_flags() {
        let (be, dir, _db) = backend("lxexport", false).await;
        let code = r#"/*!
 * @name 备份测试脚本
 * @version 1.0.0
 * @author test
 */
const sources = {
  wy: { name: '网易云音乐', actions: ['musicUrl'], qualitys: ['320k', 'flac'] },
  kw: { name: '酷我音乐', actions: ['musicUrl'], qualitys: ['320k'] },
};
lx.on(lx.EVENT_NAMES.request, ({ action }) => {
  if (action === 'musicUrl') return 'https://example.com/test.mp3';
  return null;
});
lx.send(lx.EVENT_NAMES.inited, { status: true, sources });
"#;
        let store = &be.core.lx.store;
        let entry = store
            .add_with_url(code, Some("备份测试脚本"), None, "https://example.com/s.js")
            .unwrap();
        let decl = be
            .core
            .lx
            .list_script(None, Some(code))
            .await
            .expect("测试脚本应能被宿主解析声明");
        store.update_decl(&entry.id, &decl).unwrap();
        store.set_enabled(&entry.id, "wy", true).unwrap();
        store.set_enabled(&entry.id, "kw", false).unwrap();

        let pack = be.call("lx.scripts.export", &json!({})).await.unwrap();
        assert_eq!(pack["format"], "tingyu-lx-scripts");
        assert_eq!(pack["count"], 1);
        let scripts = pack["scripts"].as_array().unwrap();
        assert_eq!(scripts.len(), 1);
        assert_eq!(scripts[0]["name"], "备份测试脚本");
        assert_eq!(scripts[0]["url"], "https://example.com/s.js");
        assert_eq!(scripts[0]["enabled"]["wy"], true);
        assert_eq!(scripts[0]["enabled"]["kw"], false);
        assert!(scripts[0]["script"].as_str().unwrap().contains("EVENT_NAMES"));

        // 删掉本地脚本后导入导出包 → 脚本正文、来源地址、启用平台都回来
        store.delete(&entry.id).unwrap();
        assert!(store.list().unwrap().is_empty());
        let imported = be.call("lx.scripts.import", &pack).await.unwrap();
        assert_eq!(imported["imported"], 1);
        assert_eq!(imported["updated"], 0);
        assert_eq!(imported["failed"].as_array().unwrap().len(), 0);
        let list = store.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "备份测试脚本");
        assert_eq!(list[0].url, "https://example.com/s.js");
        assert!(list[0].is_enabled("wy"));
        assert!(!list[0].is_enabled("kw"));
        assert!(store.script_path(&list[0].id).exists());

        // 同名脚本再次导入 → 替换正文而不是多出一份
        let again = be.call("lx.scripts.import", &pack).await.unwrap();
        assert_eq!(again["imported"], 0);
        assert_eq!(again["updated"], 1);
        assert_eq!(store.list().unwrap().len(), 1);

        // 空包要报错，不能静默成功
        let empty = be.call("lx.scripts.import", &json!({"scripts": []})).await;
        assert!(empty.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_job_shape_matches_web_import_job() {
        let list = vec![
            pending("a", Pending::STATUS_DONE, "t1", "playlist:pl-1", ""),
            pending("b", Pending::STATUS_FAILED, "", "playlist:pl-1", "403 防盗链"),
            pending("c", Pending::STATUS_PENDING, "", "playlist:pl-1", ""),
            // 别的歌单 / 别的目标不该被算进这条作业
            pending("d", Pending::STATUS_DONE, "t9", "playlist:pl-2", ""),
            pending("e", Pending::STATUS_DONE, "t9", "fav", ""),
        ];
        let v = import_job_value("pl-1", &list);
        // 字段与 tingyu-web/src/api.rs:819 的 ImportJob 一致（playlistId 是 rename）。
        for key in [
            "id",
            "state",
            "total",
            "done",
            "failed",
            "added",
            "error",
            "playlistId",
        ] {
            assert!(v.get(key).is_some(), "缺字段 {key}");
        }
        assert_eq!(v["id"], "pl-1");
        assert_eq!(v["playlistId"], "pl-1");
        assert_eq!(v["total"], 3, "只算 target=playlist:pl-1");
        assert_eq!(v["done"], 1);
        assert_eq!(v["failed"], 1);
        assert_eq!(v["added"], 1, "只有回填了本地 id 才算进歌单");
        assert_eq!(v["error"], "403 防盗链");
        assert_eq!(v["state"], "running", "还有一条 pending");
        assert!(v["total"].is_i64() && v["done"].is_i64() && v["failed"].is_i64());
    }

    #[test]
    fn import_job_states() {
        let empty: Vec<Pending> = Vec::new();
        assert_eq!(import_job_value("x", &empty)["state"], "empty");
        let done = vec![pending("a", Pending::STATUS_DONE, "t1", "playlist:x", "")];
        assert_eq!(import_job_value("x", &done)["state"], "done");
        let failed = vec![pending("a", Pending::STATUS_FAILED, "", "playlist:x", "e")];
        let v = import_job_value("x", &failed);
        assert_eq!(v["state"], "failed");
        assert_eq!(v["added"], 0);
        let partial = vec![
            pending("a", Pending::STATUS_DONE, "t1", "playlist:x", ""),
            pending("b", Pending::STATUS_FAILED, "", "playlist:x", "e"),
        ];
        assert_eq!(import_job_value("x", &partial)["state"], "partial");
    }

    #[tokio::test]
    async fn import_arms_are_dedicated_not_generic() {
        let (b, dir, _) = backend("arms", false).await;
        // 不再是「暂不支持的在线操作」，而是能照着做的专门说明。
        // 归属先决：没有身份就不猜是谁的歌单。
        let e = b
            .call("playlist.import", &json!({ "tracks": [{ "source": "wy", "id": "1" }] }))
            .await
            .expect_err("缺身份就该报错");
        assert!(e.contains("缺少登录用户"), "{e}");
        assert!(!e.contains("暂不支持的在线操作"), "不能落通用臂：{e}");

        // 有身份但没曲库句柄 → 说清缺什么（不是空 200）。
        let e = b
            .call(
                "playlist.import",
                &json!({ "user": "u1", "tracks": [{ "source": "wy", "id": "1" }] }),
            )
            .await
            .expect_err("无 deps 就该报错");
        assert!(e.contains("曲库句柄"), "{e}");

        let e = b
            .call(
                "playlist.favorite",
                &json!({ "user": "u1", "tracks": [{ "source": "wy", "id": "1" }] }),
            )
            .await
            .expect_err("无 deps 就该报错");
        assert!(e.contains("曲库句柄"), "{e}");
        assert!(!e.contains("暂不支持的在线操作"), "不能落通用臂：{e}");

        // 参数错走自己的校验（先校验再谈未接通）。
        let e = b
            .call("playlist.import", &json!({ "tracks": [] }))
            .await
            .expect_err("空 tracks");
        assert!(e.contains("没有要导入的曲目"), "{e}");
        let e = b
            .call("playlist.favorite", &json!({}))
            .await
            .expect_err("空 tracks");
        assert!(e.contains("没有要收藏的曲目"), "{e}");

        // 没有接线时 import.get 说明缺什么，而不是空 200。
        let e = b
            .call("playlist.import.get", &json!({ "id": "pl-1" }))
            .await
            .expect_err("无 deps");
        assert!(e.contains("曲库句柄"), "{e}");
        let e = b
            .call("playlist.import.get", &json!({}))
            .await
            .expect_err("缺 id");
        assert!(e.contains("缺少歌单 id"), "{e}");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn import_get_reads_pending_from_db() {
        let (b, dir, db) = backend("get", true).await;
        let db = db.expect("deps 里有库");
        // 没有记录 → 专门错误，不是 total=0 的空壳。
        let e = b
            .call("playlist.import.get", &json!({ "id": "pl-1" }))
            .await
            .expect_err("没有作业");
        assert!(e.contains("还没有导入任务"), "{e}");

        {
            let mut g = db.write();
            g.data.pending.push(pending(
                "a",
                Pending::STATUS_DONE,
                "track-1",
                "playlist:pl-1",
                "",
            ));
            g.data.pending.push(pending(
                "b",
                Pending::STATUS_FAILED,
                "",
                "playlist:pl-1",
                "直链 403",
            ));
        }
        let v = b
            .call("playlist.import.get", &json!({ "id": "pl-1" }))
            .await
            .expect("有记录就该回形状");
        assert_eq!(v["id"], "pl-1");
        assert_eq!(v["playlistId"], "pl-1");
        assert_eq!(v["total"], 2);
        assert_eq!(v["done"], 1);
        assert_eq!(v["failed"], 1);
        assert_eq!(v["added"], 1);
        assert_eq!(v["state"], "partial");
        assert_eq!(v["error"], "直链 403");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 真链路（三环之一 + 之三）：导入 → 建歌单 → 虚拟曲目注册 → 作业 done。
    #[tokio::test]
    async fn import_creates_playlist_with_virtual_tracks() {
        let (b, dir, db) = backend("import-run", true).await;
        let db = db.expect("deps 里有库");
        let req = json!({
            "user": "u1",
            "name": "我的导入",
            "tracks": [
                { "source": "wy", "id": "s1", "name": "第一首", "singer": "甲", "durationS": 180 },
                { "source": "wy", "id": "s2", "name": "第二首", "singer": "乙" },
            ],
        });
        // 不下载：虚拟曲目登记后本来就在歌单里 → 作业直接 done。
        let job = b.playlist_import(&req).await.expect("导入不该失败");
        assert_eq!(job["state"], "done", "{job}");
        assert_eq!(job["total"], 2);
        assert_eq!(job["added"], 2);
        let pid = job["playlistId"].as_str().unwrap_or("").to_string();
        assert!(pid.starts_with("pl"), "歌单 id 不对：{pid}");

        // 归属落在歌单上，曲目真的进了歌单（虚拟 Track 也能被 detail 查出来）。
        let p = db.playlist(&pid).expect("歌单要落库");
        assert_eq!(p.owner, "u1");
        assert_eq!(p.track_ids.len(), 2);
        let coll = Collections::new(db.clone());
        let detail = coll.detail(&pid, "u1", false).expect("歌单详情");
        assert_eq!(detail.tracks.len(), 2, "虚拟曲目要被歌单查得到");
        assert!(detail.tracks.iter().all(|t| t.path.is_empty()), "虚拟曲目 path 为空");

        // get 读的是同一份 pending
        let v = b.playlist_import_get(&json!({ "id": pid })).await.expect("有作业");
        assert_eq!(v["state"], "done");
        assert_eq!(v["added"], 2);

        // t17：导入作业按歌单归属校验，别人拿着 id 也查不到。
        let e = b
            .playlist_import_get(&json!({ "id": pid, "user": "u2", "admin": false }))
            .await
            .expect_err("非本人不该看到导入作业");
        assert!(e.contains("没有权限"), "{e}");
        b.playlist_import_get(&json!({ "id": pid, "user": "u1", "admin": false }))
            .await
            .expect("本人可查");
        b.playlist_import_get(&json!({ "id": pid, "user": "admin", "admin": true }))
            .await
            .expect("管理员可查");

        // 同一首再导一次：复用已有曲目，不重复登记（online_source+online_id 去重）
        let again = b
            .playlist_import(&json!({
                "user": "u1",
                "name": "我的导入 2",
                "tracks": [{ "source": "wy", "id": "s1", "name": "第一首" }],
            }))
            .await
            .expect("重复导入不该失败");
        assert_eq!(again["state"], "done");
        assert_eq!(db.tracks().len(), 2, "同一 source+id 只能有一条曲目");

        // 别人的歌单写不进去
        let e = b
            .playlist_import(&json!({
                "user": "u2",
                "playlistId": pid,
                "tracks": [{ "source": "wy", "id": "s3", "name": "偷塞" }],
            }))
            .await
            .expect_err("没有写权限");
        assert!(e.contains("没有权限"), "{e}");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 千首歌单一次导入：所有曲目都要进歌单（旧实现逐首重建索引 + 落盘，
    /// 前端 30s 超时后只留下部分曲目）。
    #[tokio::test]
    async fn import_large_playlist_keeps_all_tracks() {
        let (b, dir, db) = backend("import-large", true).await;
        let db = db.expect("deps 里有库");
        let tracks: Vec<Value> = (0..1109)
            .map(|i| {
                json!({
                    "source": "wy",
                    "id": format!("bulk-{i}"),
                    "name": format!("批量曲目 {i}"),
                    "singer": "批量歌手",
                })
            })
            .collect();
        let job = b
            .playlist_import(&json!({
                "user": "u1",
                "name": "千首歌单",
                "tracks": tracks,
            }))
            .await
            .expect("千首歌单导入不该失败");
        assert_eq!(job["state"], "done", "{job}");
        assert_eq!(job["total"], 1109);
        assert_eq!(job["added"], 1109);
        let pid = job["playlistId"].as_str().unwrap_or("").to_string();
        let p = db.playlist(&pid).expect("歌单要落库");
        assert_eq!(p.track_ids.len(), 1109, "歌单里不能只进一部分曲目");
        assert_eq!(db.tracks().len(), 1109, "虚拟曲目要全部登记");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 真链路（三环之二）：作业 running（下载在跑）→ 回填 → done 且 added=1。
    ///
    /// 假源用 `tingyu_core::online::mock`（真 TCP，127.0.0.1），不出网。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn import_download_job_runs_then_backfills() {
        let (b, dir, db) = backend("import-dl", true).await;
        let db = db.expect("deps 里有库");
        // `download_verify` 只认魔数：ID3 开头就算 mp3。
        let mut audio = b"ID3\x03\x00\x00\x00\x00\x00\x00".to_vec();
        audio.extend_from_slice(&[0x7f; 4096]);
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("audio/mpeg", &audio),
        ])
        .await;
        let url = format!("{}/a.mp3", srv.base());
        let job = b
            .playlist_import(&json!({
                "user": "u1",
                "name": "带下载的导入",
                "tracks": [{ "source": "wy", "id": "d1", "name": "要下载的", "singer": "甲", "url": url }],
            }))
            .await
            .expect("导入不该失败");
        assert_eq!(job["state"], "running", "下载在跑：{job}");
        assert_eq!(job["total"], 1);
        assert_eq!(job["added"], 0, "没回填前不算进歌单");
        let pid = job["playlistId"].as_str().unwrap_or("").to_string();

        // pending.token 存的是队列 task id（回填靠它反查）
        let task_id = db.read().data.pending[0].token.clone();
        assert!(!task_id.is_empty(), "pending 要记队列 task id");
        assert_eq!(
            b.core.queue.task(&task_id).map(|t| t.user),
            Some("u1".to_string()),
            "导入触发的下载任务要带发起人，供队列按用户过滤"
        );
        let mut terminal = false;
        for _ in 0..100 {
            if let Some(t) = b.core.queue.task(&task_id) {
                if t.state.is_terminal() {
                    terminal = true;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(terminal, "下载任务要走到终态");

        // state.rs 的订阅者调的就是这个函数（这里不传 path：不依赖扫库也能定 id）
        let n = backfill_after_download(&db, &task_id, "", true, "").await;
        assert_eq!(n, 1, "该回填一条 pending");
        let v = b.playlist_import_get(&json!({ "id": pid })).await.expect("有作业");
        assert_eq!(v["state"], "done", "{v}");
        assert_eq!(v["added"], 1);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 收藏：能 toggle，且按用户隔离（u1 / u2 互不可见）。
    #[tokio::test]
    async fn favorite_toggles_and_is_per_user() {
        let (b, dir, db) = backend("fav", true).await;
        let db = db.expect("deps 里有库");
        let coll = Collections::new(db.clone());
        let tracks = json!({
            "user": "u1",
            "tracks": [{ "source": "wy", "id": "f1", "name": "收藏歌" }],
        });
        let r = b.playlist_favorite(&tracks).await.expect("收藏不该失败");
        assert_eq!(r["added"], 1, "{r}");
        let id = r["ids"][0].as_str().unwrap_or("").to_string();
        assert!(coll.is_favorite("u1", &id));
        assert!(!coll.is_favorite("u2", &id), "u2 不该看到 u1 的收藏");

        // 再来一次 = 取消（逐首 toggle）
        let r = b.playlist_favorite(&tracks).await.expect("取消收藏不该失败");
        assert_eq!(r["removed"], 1, "{r}");
        assert!(!coll.is_favorite("u1", &id));

        // 显式 on=true 幂等
        let on = json!({
            "user": "u1",
            "on": true,
            "tracks": [{ "source": "wy", "id": "f1", "name": "收藏歌" }],
        });
        assert_eq!(b.playlist_favorite(&on).await.unwrap()["added"], 1);
        assert!(coll.is_favorite("u1", &id));
        // u2 收藏同一首：各存一条，互不覆盖
        let mut on2 = on.clone();
        on2["user"] = json!("u2");
        assert_eq!(b.playlist_favorite(&on2).await.unwrap()["added"], 1);
        assert!(coll.is_favorite("u1", &id) && coll.is_favorite("u2", &id));

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 在线条目「本地」标识：`online_refs` 映射（含对外源名 ↔ 短 key 写法）、
    /// 兜底同源同 id 本地曲目都能标出来；文件已删的残留映射不标；嵌套数组递归。
    #[tokio::test]
    async fn annotate_local_items_marks_downloaded_tracks() {
        let (_b, dir, db) = backend("annotate", true).await;
        let db = db.expect("deps 里有库");
        std::fs::create_dir_all(&dir).expect("建目录");

        // 正规下载入库：本地曲目 online_source 为空，靠 online_refs 映射命中；
        // 映射以短 key "kg" 记，在线条目给的是对外源名 "kugou"。
        let file = dir.join("local-9.mp3");
        std::fs::write(&file, b"mp3-bytes").expect("写本地文件");
        let path = file.to_string_lossy().to_string();
        db.upsert_track(Track {
            id: "local-9".to_string(),
            title: "本地歌".to_string(),
            path: path.clone(),
            format: "mp3".to_string(),
            ..Default::default()
        });
        db.set_online_ref("kg", "hash-1", &path);

        // 老数据 / 扫库：本地曲目自己带着 online_source/online_id，没有映射。
        let file2 = dir.join("local-10.mp3");
        std::fs::write(&file2, b"mp3-bytes-2").expect("写本地文件");
        let path2 = file2.to_string_lossy().to_string();
        db.upsert_track(Track {
            id: "local-10".to_string(),
            title: "老数据本地歌".to_string(),
            path: path2.clone(),
            format: "mp3".to_string(),
            online_source: "wy".to_string(),
            online_id: "w-2".to_string(),
            ..Default::default()
        });

        // 残留映射：文件已经删了，不能标「本地」。
        let gone = dir.join("gone.mp3").to_string_lossy().to_string();
        db.set_online_ref("kg", "hash-gone", &gone);

        let mut payload = json!({
            "list": [
                {"source": "kugou", "id": "hash-1", "name": "本地歌"},
                {"source": "netease", "id": "w-2", "name": "老数据本地歌"},
                {"source": "wy", "id": "w-3", "name": "没下载的歌"},
                {"source": "kg", "id": "hash-gone", "name": "文件已删"},
            ],
            "nested": {"items": [{"source": "kugou", "id": "hash-1"}]},
            "unrelated": {"source": "", "id": "hash-1"},
        });
        annotate_local_items(&db, &mut payload);

        let list = payload["list"].as_array().expect("list");
        assert_eq!(list[0]["local"], true, "{list:?}");
        assert_eq!(list[0]["localId"], "local-9", "{list:?}");
        assert_eq!(list[0]["localPath"], path.as_str(), "{list:?}");
        assert_eq!(list[1]["local"], true, "兜底同源同 id 也应标本地: {list:?}");
        assert_eq!(list[1]["localId"], "local-10", "{list:?}");
        assert!(list[2].get("local").is_none(), "没下载的歌不应带 local: {list:?}");
        assert!(
            list[3].get("local").is_none(),
            "文件已删的残留映射不应标本地: {list:?}"
        );
        assert_eq!(payload["nested"]["items"][0]["local"], true, "{payload}");
        assert!(payload["unrelated"].get("local").is_none(), "{payload}");

        // 一首都没下载：整棵 JSON 原样返回（不插任何字段）。
        let mut empty = json!({"list": [{"source": "wy", "id": "nope", "name": "没下"}]});
        let before = empty.clone();
        annotate_local_items(&db, &mut empty);
        assert_eq!(empty, before);

        let _ = std::fs::remove_dir_all(dir);
    }
}

/// `/api/lx/search` 的语义锁定：LX 脚本协议没有 `musicSearch`，
/// 所以这条路由只能是「只搜有启用脚本的源」，返回体用 `via` 如实标注。
#[cfg(test)]
mod lx_search_tests {
    use super::*;
    use crate::domain::online::OnlineBackend;

    /// 没有启用脚本 → 空结果 + `enabled:false`，但 `via` 照样要说清走的是哪条路。
    #[test]
    fn no_script_body_keeps_existing_fields_and_marks_via() {
        let v = lx_search_body_no_scripts();
        assert_eq!(v["enabled"], json!(false));
        assert_eq!(v["via"], json!("source-search"));
        assert_eq!(v["semantics"], json!("enabled-sources-only"));
        assert_eq!(v["lx"], json!(true));
        assert_eq!(v["items"], json!([]));
        assert_eq!(v["count"], json!(0));
        assert!(v["note"].as_str().unwrap_or("").contains("没有启用"));
    }

    /// 有启用脚本 → 只加扩展字段，原有字段（items/errors/count/total/partial）不许动。
    #[test]
    fn with_script_body_marks_source_search_and_keeps_items() {
        let base = json!({
            "items": [{"source":"kw","id":"1","name":"x"}],
            "errors": [],
            "count": 1,
            "total": 1,
            "cached": false,
        });
        let v = mark_lx_search_body(base, &["kw".to_string(), "tx".to_string()]);
        assert_eq!(v["via"], json!("source-search"));
        assert_eq!(v["enabled"], json!(true));
        assert_eq!(v["lxSources"], json!(["kw", "tx"]));
        // 前端 OnlineSearch 依赖的字段原样保留
        assert_eq!(v["items"][0]["id"], json!("1"));
        assert_eq!(v["count"], json!(1));
        assert_eq!(v["total"], json!(1));
        assert_eq!(v["cached"], json!(false));
    }

    /// 真调用：没有脚本时回落分支立刻返回（不外呼），`via` 已就位。
    #[tokio::test]
    async fn lx_search_without_scripts_returns_branch_shape() {
        let (be, dir, _db) = super::import_tests::backend("t38-lx-search", false).await;
        let v = be
            .lx_search(&json!({"keyword":"晴天","limit":3}))
            .await
            .expect("没有脚本也不该报错");
        assert_eq!(v["via"], json!("source-search"));
        assert_eq!(v["enabled"], json!(false));
        assert_eq!(v["items"], json!([]));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 关键词缺失 → 业务错误（不是 500、不是兜底臂）。
    #[tokio::test]
    async fn lx_search_requires_keyword() {
        let (be, dir, _db) = super::import_tests::backend("t38-lx-kw", false).await;
        let e = be
            .lx_search(&json!({}))
            .await
            .expect_err("缺关键词应报错");
        assert!(e.contains("关键词"), "{e}");
        assert!(!e.contains("暂不支持的在线操作"), "{e}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 没有启用脚本时取链 → 业务错误（带脚本侧原因），不能是 500。
    #[tokio::test]
    async fn lx_play_without_script_is_business_error() {
        let (be, dir, _db) = super::import_tests::backend("t38-lx-play", false).await;
        let e = be
            .lx_play(&json!({"source":"kugou","id":"deadbeef"}))
            .await
            .expect_err("没有脚本应当失败");
        assert!(
            e.contains("自定义源") || e.contains("脚本"),
            "错误文案要说明脚本侧原因：{e}"
        );
        assert!(!e.contains("500"), "业务错误不该带 500：{e}");
        assert!(!e.contains("暂不支持的在线操作"), "{e}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests_charts {
    use super::*;

    fn catalog_chart(source: &str, id: &str) -> &'static charts::Chart {
        charts::find(source, id).expect("目录里应有这个榜单")
    }

    #[test]
    fn search_sources_never_lists_the_unimplemented_tx() {
        let keys = search_sources();
        assert!(!keys.contains(&"tx"), "tx 没有搜索实现，不该挂进搜索源列表：{keys:?}");
        assert!(keys.contains(&"wy") && keys.contains(&"kw") && keys.contains(&"mg"));
        // 归一表里 qq/tx 仍在（榜单 id 与别名解析要用）
        assert_eq!(tingyu_sources::normalize_source("qq"), Some("tx"));
        // 但目录里 qq 榜单能取数
        assert!(chart_data::fetchable("qq"));
    }

    #[test]
    fn qs_is_listed_in_search_and_lx_script_sources() {
        let keys = search_sources();
        assert!(keys.contains(&"qs"), "汽水音乐应出现在搜索源列表：{keys:?}");
        let lx = lx_script_sources();
        assert!(
            lx.iter().any(|k| k == "qs"),
            "汽水音乐应出现在 /api/lx/scripts 源列表：{lx:?}"
        );
        // LX 原有 5 个平台保持不变
        for k in ["wy", "tx", "kw", "kg", "mg"] {
            assert!(lx.iter().any(|x| x == k), "缺 LX 源 {k}：{lx:?}");
        }
        assert_eq!(tingyu_sources::normalize_source("汽水音乐"), Some("qs"));
        assert_eq!(tingyu_sources::alias_of("qs"), "soda");
        assert_eq!(tingyu_sources::key_label("qs"), "汽水音乐");
    }

    #[test]
    fn lx_script_sources_include_declared_extra_platforms() {
        let mut entry = ScriptEntry::default();
        for k in [
            "bilibili",
            "qishui",
            "xmly",
            "kuaishou",
            "youtube",
            "qmkg",
        ] {
            entry.sources.insert(k.to_string(), Default::default());
        }
        let keys = lx_script_sources_for(&[entry]);
        for k in [
            "wy",
            "tx",
            "kw",
            "kg",
            "mg",
            "qs",
            "bili",
            "xmly",
            "kuaishou",
            "youtube",
            "qmkg",
        ] {
            assert!(keys.iter().any(|x| x == k), "缺源 {k}：{keys:?}");
        }
        assert_eq!(
            keys.iter().filter(|x| *x == "qs").count(),
            1,
            "qishui 应归一到 qs，不重复"
        );
    }

    #[test]
    fn chart_value_carries_real_count_cover_and_preview_tracks() {
        let c = catalog_chart("wy", "3778678");
        let mut d = chart_data::ChartData {
            source: "wy".to_string(),
            id: "3778678".to_string(),
            name: "飙升榜".to_string(),
            cover: "https://p1.music.126.net/cover.jpg".to_string(),
            ..Default::default()
        };
        for i in 1..=5 {
            d.items.push(chart_data::ChartItem {
                source: "wy".to_string(),
                id: format!("{i}"),
                name: format!("歌{i}"),
                singer: "歌手".to_string(),
                album: "专辑".to_string(),
                cover: format!("https://p2.music.126.net/{i}.jpg"),
                duration: 200 + i,
                rank: i,
            });
        }
        let v = chart_value(c, &d);
        assert_eq!(v["count"], json!(5));
        assert_eq!(v["cover"], json!("https://p1.music.126.net/cover.jpg"));
        assert_eq!(v["name"], json!(c.name));
        assert_eq!(v["kind"], json!(c.kind.as_str()));
        assert_eq!(v["tracks"].as_array().unwrap().len(), 3);
        assert_eq!(v["tracks"][0]["id"], json!("1"));
        assert_eq!(v["tracks"][0]["source"], json!("wy"));
        assert_eq!(v["error"], json!(""));
    }

    #[test]
    fn chart_value_falls_back_to_first_track_cover_and_reports_error() {
        let c = catalog_chart("tx", "26");
        let mut d = chart_data::ChartData {
            source: "tx".to_string(),
            id: "26".to_string(),
            error: Some("取数超时（6s）".to_string()),
            ..Default::default()
        };
        let v = chart_value(c, &d);
        assert_eq!(v["count"], json!(0));
        assert_eq!(v["cover"], json!(""));
        assert_eq!(v["error"], json!("取数超时（6s）"));

        d.error = None;
        d.items.push(chart_data::ChartItem {
            source: "tx".to_string(),
            id: "aaa".to_string(),
            name: "晴天".to_string(),
            cover: "https://y.gtimg.cn/alb1.jpg".to_string(),
            ..Default::default()
        });
        let v = chart_value(c, &d);
        assert_eq!(v["count"], json!(1));
        assert_eq!(v["cover"], json!("https://y.gtimg.cn/alb1.jpg"));
    }

    #[test]
    fn chart_items_share_the_playlist_item_shape() {
        let d = chart_data::ChartData {
            source: "kg".to_string(),
            id: "8888".to_string(),
            items: vec![chart_data::ChartItem {
                source: "kg".to_string(),
                id: "H1".to_string(),
                name: "晴天".to_string(),
                singer: "周杰伦".to_string(),
                album: "叶惠美".to_string(),
                cover: "https://x/1.jpg".to_string(),
                duration: 269,
                rank: 1,
            }],
            ..Default::default()
        };
        let items = chart_items(&d);
        assert_eq!(items.len(), 1);
        for key in ["source", "id", "token", "name", "singer", "album", "cover", "ext", "duration", "duration_s", "quality", "songmid"] {
            assert!(items[0].get(key).is_some(), "缺字段 {key}");
        }
        assert_eq!(items[0]["duration"], json!(269));
        assert_eq!(items[0]["duration_s"], json!(269.0));
    }

    #[test]
    fn catalog_chart_page_total_matches_list_count_and_paginates() {
        let c = catalog_chart("wy", "3778678");
        let mut d = chart_data::ChartData {
            source: "wy".to_string(),
            id: "3778678".to_string(),
            name: "热歌榜".to_string(),
            cover: "https://p1.music.126.net/cover.jpg".to_string(),
            ..Default::default()
        };
        for i in 1..=200 {
            d.items.push(chart_data::ChartItem {
                source: "wy".to_string(),
                id: format!("{i}"),
                name: format!("歌{i}"),
                singer: "歌手".to_string(),
                album: "专辑".to_string(),
                cover: String::new(),
                duration: 200,
                rank: i,
            });
        }
        // 列表卡片 count 与详情页 total 必须同数（主诉：列表 100 / 详情 200）。
        assert_eq!(chart_value(c, &d)["count"], json!(200));

        let p0 = chart_playlist_page(c, "wy", "3778678", &d, 50, 0);
        assert_eq!(p0["name"], json!(c.name));
        assert_eq!(p0["total"], json!(200));
        assert_eq!(p0["items"].as_array().unwrap().len(), 50);
        assert_eq!(p0["items"][0]["id"], json!("1"));
        assert_eq!(p0["items"][0]["duration"], json!(200));
        assert_eq!(p0["has_more"], json!(true));

        let p3 = chart_playlist_page(c, "wy", "3778678", &d, 50, 150);
        assert_eq!(p3["total"], json!(200));
        assert_eq!(p3["items"].as_array().unwrap().len(), 50);
        assert_eq!(p3["items"][0]["id"], json!("151"));
        assert_eq!(p3["has_more"], json!(false));

        // 越界页：total 不变、空页、无更多，不会出现「显示 2036 首却翻不到」。
        let p9 = chart_playlist_page(c, "wy", "3778678", &d, 50, 999);
        assert_eq!(p9["total"], json!(200));
        assert_eq!(p9["items"].as_array().unwrap().len(), 0);
        assert_eq!(p9["has_more"], json!(false));
    }
}

#[cfg(test)]
mod playlist_cache_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type TestCache = std::sync::Mutex<tingyu_sources::cache::LruTtl<PlaylistBody>>;

    fn cache(ttl_ms: u64) -> TestCache {
        std::sync::Mutex::new(tingyu_sources::cache::LruTtl::new(
            PLAYLIST_CACHE_CAP,
            Some(Duration::from_millis(ttl_ms)),
        ))
    }

    fn body(name: &str, n: usize) -> PlaylistBody {
        let tracks: Vec<Value> = (0..n)
            .map(|i| json!({ "id": i.to_string(), "name": format!("歌{i}") }))
            .collect();
        PlaylistBody {
            name: name.to_string(),
            cover: "https://cover/x.jpg".to_string(),
            tracks,
            ..Default::default()
        }
    }

    async fn call<R>(
        cache: &TestCache,
        key: &str,
        fresh: bool,
        calls: &AtomicUsize,
        make: R,
    ) -> Result<PlaylistBody, String>
    where
        R: Fn() -> Result<PlaylistBody, String>,
    {
        cached_playlist(cache, key, fresh, || async {
            calls.fetch_add(1, Ordering::SeqCst);
            make()
        })
        .await
    }

    #[tokio::test]
    async fn two_consecutive_calls_hit_upstream_once() {
        let c = cache(60_000);
        let calls = AtomicUsize::new(0);
        let first = call(&c, "wy:3778678", false, &calls, || Ok(body("飙升榜", 2)))
            .await
            .expect("首次应成功");
        let second = call(&c, "wy:3778678", false, &calls, || Ok(body("别打上游", 1)))
            .await
            .expect("二次应命中缓存");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "第二次必须走缓存，不再打上游");
        assert_eq!(first, second, "两次返回同一份缓存内容");
        assert_eq!(second.name, "飙升榜");
        assert_eq!(second.tracks.len(), 2);
    }

    #[tokio::test]
    async fn fresh_bypasses_read_but_refills_cache() {
        let c = cache(60_000);
        let calls = AtomicUsize::new(0);
        let old = call(&c, "wy:3778678", false, &calls, || Ok(body("旧版", 1)))
            .await
            .unwrap();
        assert_eq!(old.name, "旧版");
        let new = call(&c, "wy:3778678", true, &calls, || Ok(body("新版", 3)))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "fresh=true 必须回源");
        assert_eq!(new.name, "新版");
        let after = call(&c, "wy:3778678", false, &calls, || Ok(body("不该出现", 1)))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "fresh 回源结果应已回填缓存");
        assert_eq!(after.name, "新版");
        assert_eq!(after.tracks.len(), 3);
    }

    #[tokio::test]
    async fn expired_entry_is_refetched() {
        let c = cache(25);
        let calls = AtomicUsize::new(0);
        let a = call(&c, "wy:1", false, &calls, || Ok(body("第一版", 1)))
            .await
            .unwrap();
        assert_eq!(a.name, "第一版");
        tokio::time::sleep(Duration::from_millis(45)).await;
        let b = call(&c, "wy:1", false, &calls, || Ok(body("第二版", 2)))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "TTL 过期后必须重取上游");
        assert_eq!(b.name, "第二版");
    }

    #[tokio::test]
    async fn failed_result_is_not_cached() {
        let c = cache(60_000);
        let calls = AtomicUsize::new(0);
        let e = call(&c, "wy:404", false, &calls, || Err("上游限流".to_string()))
            .await
            .expect_err("首次返回错误");
        assert_eq!(e, "上游限流");
        assert_eq!(c.lock().unwrap().len(), 0, "失败结果不得入缓存");
        let ok = call(&c, "wy:404", false, &calls, || Ok(body("恢复", 1)))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "失败后下一次必须重试上游");
        assert_eq!(ok.name, "恢复");
        assert_eq!(c.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn empty_tracks_result_is_not_cached() {
        let c = cache(60_000);
        let calls = AtomicUsize::new(0);
        let empty = call(&c, "qq:26", false, &calls, || Ok(body("空榜单", 0)))
            .await
            .unwrap();
        assert_eq!(empty.tracks.len(), 0);
        assert_eq!(c.lock().unwrap().len(), 0, "曲目为空的结果不得入缓存");
        let full = call(&c, "qq:26", false, &calls, || Ok(body("有歌了", 2)))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "空结果后下一次必须回源");
        assert_eq!(full.tracks.len(), 2);
        assert_eq!(c.lock().unwrap().len(), 1);
    }

    #[test]
    fn wants_fresh_parses_query_and_body_flags() {
        assert!(!wants_fresh(&json!({})));
        assert!(!wants_fresh(&json!({ "fresh": "" })));
        assert!(!wants_fresh(&json!({ "fresh": "0" })));
        assert!(!wants_fresh(&json!({ "fresh": false })));
        assert!(!wants_fresh(&json!({ "force": "false" })));
        assert!(wants_fresh(&json!({ "fresh": "1" })));
        assert!(wants_fresh(&json!({ "fresh": "true" })));
        assert!(wants_fresh(&json!({ "fresh": "TRUE" })));
        assert!(wants_fresh(&json!({ "fresh": true })));
        assert!(wants_fresh(&json!({ "force": "yes" })));
        assert!(wants_fresh(&json!({ "force": "on" })));
        assert!(wants_fresh(&json!({ "force": 1 })));
        assert!(wants_fresh(&json!({ "fresh": "1", "force": "0" })));
    }
}

#[cfg(test)]
mod setup_tests {
    use super::import_tests::backend;
    use super::*;
    use crate::domain::online::OnlineBackend;

    /// 起一个只回一次的本地 HTTP 服务，返回它 + 可当封面直链用的 URL。
    ///
    /// 用 `tingyu_core::online::mock`（真 TCP，回放原始响应字节）：封面这条路
    /// 的风险全在 HTTP 语义上，mock 掉 reqwest 就测不出真实的 `Content-Length`。
    async fn one_shot(
        body: Vec<u8>,
        ctype: &str,
        times: usize,
    ) -> (tingyu_core::online::mock::MockServer, String) {
        // mock 是「每个连接回一条」：同一个 URL 要请求几次就排几条。
        let responses: Vec<Vec<u8>> = (0..times)
            .map(|_| tingyu_core::online::mock::full_body(ctype, &body))
            .collect();
        let srv = tingyu_core::online::mock::MockServer::start(responses).await;
        let url = format!("{}/cover.png", srv.base());
        (srv, url)
    }

    #[tokio::test]
    async fn setup_returns_self_check_shape() {
        let (b, dir, _) = backend("setup", false).await;
        let v = b.call("setup", &json!({})).await.expect("setup 不该失败");
        println!("setup => {v}");
        for key in ["ready", "sources", "scripts", "host", "missing", "hints"] {
            assert!(v.get(key).is_some(), "缺字段 {key}");
        }
        assert!(v["ready"].is_boolean(), "ready 必须是 bool：{v}");
        // 直连源（wy/kw/mg…）构造时就注册了，不该是 0。
        assert!(
            v["sources"].as_i64().unwrap_or(0) > 0,
            "已注册源数应为正：{v}"
        );
        assert!(v["scripts"].is_i64(), "scripts 是数字：{v}");
        // host 段自 t14 起反映**解析结果**：路径 / 来源 / 是否在盘上都要有。
        let host = &v["host"];
        assert!(host.get("installed").is_some(), "host.installed 必填");
        assert!(
            host["path"]
                .as_str()
                .map(|p| p.ends_with("lxhost\\host.mjs") || p.ends_with("lxhost/host.mjs"))
                .unwrap_or(false),
            "host.path 应指向 host.mjs：{host}"
        );
        let source = host["source"].as_str().unwrap_or_default();
        assert!(
            ["env", "data", "exe", "embedded"].contains(&source),
            "host.source 取值异常：{source}"
        );
        assert!(
            host["installed"].as_bool().unwrap_or(false),
            "内嵌资产应保证 installed=true：{host}"
        );
        let path = std::path::Path::new(host["path"].as_str().unwrap_or_default());
        assert!(path.is_file(), "host.path 必须真的存在：{}", path.display());
        // 能自动解决的项不该再出现在 missing 里。
        let missing = v["missing"].to_string();
        assert!(
            !missing.contains("host.mjs"),
            "宿主脚本已自带，missing 不该再报：{missing}"
        );
        assert!(v["missing"].is_array() && v["hints"].is_array());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// t14：宿主真的能被拉起来 —— `/api/lx/host/start` 走的就是这个 op。
    #[tokio::test]
    async fn lx_host_start_reports_base() {
        let (b, dir, _) = backend("host-start", false).await;
        let before = b.setup().await.expect("自检");
        assert_eq!(
            before["host"]["running"],
            json!(false),
            "起来之前 running 应为 false"
        );
        let v = b.call("lx.host.start", &json!({})).await.expect("拉起宿主");
        assert_eq!(v["ok"], json!(true), "op 应报 ok：{v}");
        let base = v["base"].as_str().unwrap_or_default().to_string();
        let after = b.setup().await.expect("自检");
        if after["host"]["backend"] == json!("embedded") {
            // 内嵌后端（`--features lx-rquickjs`）没有 node 子进程也没有端口：
            // `host.start` 仍报 ok，但 base 为空、running 恒为 false。
            assert!(base.is_empty(), "内嵌后端不该给出 http base：{v}");
            assert_eq!(
                after["host"]["running"],
                json!(false),
                "内嵌后端没有子进程，running 应保持 false：{after}"
            );
        } else {
            assert!(base.starts_with("http://"), "base 应是 http 地址：{v}");
            assert_eq!(
                after["host"]["running"],
                json!(true),
                "拉起之后 running 应为 true：{after}"
            );
            assert_eq!(after["host"]["base"].as_str().unwrap_or_default(), base);
        }
        b.core.lx.shutdown().await;
        let _ = std::fs::remove_dir_all(dir);
    }

    /// t14：宿主脚本随二进制自带 —— 临时 data dir 下应走「内嵌」分支并落盘。
    #[tokio::test]
    async fn host_script_is_embedded_into_data_dir() {
        let (b, dir, _) = backend("host-script", false).await;
        let hs = b.core.lx.host_script().clone();
        println!("host-script => {}", hs.describe());

        assert_eq!(
            hs.source,
            tingyu_core::online::lx::HostSource::Embedded,
            "空 data dir 应走内嵌分支"
        );
        assert_eq!(
            hs.path,
            dir.join("data").join("lxhost").join("host.mjs"),
            "落盘位置应为 <data_dir>/lxhost/host.mjs"
        );
        assert!(hs.installed(), "脚本应已在盘上");
        let bytes = std::fs::read(&hs.path).expect("读回脚本");
        assert_eq!(
            bytes.len(),
            tingyu_core::online::lx::host_script::EMBEDDED_HOST_SCRIPT.len(),
            "落盘字节数应等于内嵌长度"
        );
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.starts_with("#!/usr/bin/env node"),
            "首行应是 node shebang"
        );
        // 引擎 cfg 与解析结果必须同一处真值（NodeBackend 只读 cfg.host_script）
        assert_eq!(
            b.core.lx.cfg.host_script,
            hs.path.to_string_lossy(),
            "cfg.host_script 应同步为解析后的路径"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn setup_install_always_ok() {
        let (b, dir, _) = backend("setup-install", false).await;
        let v = b
            .call("setup.install", &json!({}))
            .await
            .expect("install 永远成功后返回形状");
        println!("setup.install => {v}");
        assert!(v["installed"].is_array(), "缺 installed：{v}");
        assert!(v["skipped"].is_array(), "缺 skipped：{v}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 回归 e2e FAIL-2：6617 字节的 PNG 在 `size=300` 时曾被按字节上限判死。
    #[tokio::test]
    async fn cover_size_is_pixel_hint_not_byte_cap() {
        let (b, dir, _) = backend("cover", false).await;
        let mut png = vec![0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.resize(6617, 0x41);
        let (srv, url) = one_shot(png.clone(), "image/png", 2).await;

        let zero = b.cover(&url, 0).await.expect("size<=0 原样返回");
        assert_eq!(zero.len(), png.len());
        assert_eq!(&zero[..8], &png[..8], "PNG 魔数要在");

        let hint = b
            .cover(&url, 300)
            .await
            .expect("size>0 必须成功，不再当字节上限");
        assert_eq!(hint.len(), png.len(), "没有图片解码器，不缩放，原图返回");
        assert_eq!(&hint[..8], &png[..8], "返回的仍是可解码的 PNG");

        drop(srv);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 真正的硬上限只有 8 MiB。
    #[tokio::test]
    async fn cover_hard_cap_is_eight_mib() {
        let (b, dir, _) = backend("cover-big", false).await;
        let big = vec![0x41u8; SCRAPE_COVER_MAX_BYTES as usize + 16];
        let (srv, url) = one_shot(big, "image/png", 1).await;
        let e = b.cover(&url, 300).await.expect_err("超过 8 MiB 才拒绝");
        println!("cover big => {e}");
        assert!(e.contains("8 MiB"), "文案要说清上限：{e}");
        assert!(!e.contains("300"), "不能再把像素值当上限：{e}");
        drop(srv);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod cover_tests {
    use super::*;

    /// 假源：`resolve` 一律失败（模拟 VIP / 无版权拿不到播放链），`search`/`cover` 按配置返回。
    struct FakeSource {
        rows: Vec<Song>,
        cover: String,
    }

    impl Source for FakeSource {
        fn key(&self) -> &'static str {
            "kugou"
        }

        fn label(&self) -> &'static str {
            "酷狗"
        }

        fn search<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _keyword: &'a str,
            _limit: usize,
        ) -> BoxFut<'a, Result<Vec<Song>, SourceError>> {
            let rows = self.rows.clone();
            Box::pin(async move { Ok(rows) })
        }

        fn resolve<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _req: ResolveRequest<'a>,
        ) -> BoxFut<'a, Result<Song, SourceError>> {
            Box::pin(async move {
                Err(SourceError::not_found(
                    "kugou: no playable url for fake".to_string(),
                ))
            })
        }

        fn cover<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _name: &'a str,
            _singer: &'a str,
        ) -> BoxFut<'a, Result<String, SourceError>> {
            let c = self.cover.clone();
            Box::pin(async move { Ok(c) })
        }
    }

    fn song(id: &str, name: &str, singer: &str, cover: &str) -> Song {
        Song {
            source: "kugou".to_string(),
            id: id.to_string(),
            name: name.to_string(),
            singer: singer.to_string(),
            album: String::new(),
            ext: "mp3".to_string(),
            duration_s: None,
            cover: cover.to_string(),
            download_url: String::new(),
            bitrate: 0,
            size: None,
            lyric: String::new(),
            headers: Vec::new(),
        }
    }

    fn ctx() -> Ctx {
        Ctx::new(tingyu_sources::Config::default()).expect("建 Ctx")
    }

    /// 起一个只回一次的本地 HTTP 服务（真 TCP），返回它 + 可当封面直链用的 URL。
    async fn one_shot(
        body: Vec<u8>,
        ctype: &str,
    ) -> (tingyu_core::online::mock::MockServer, String) {
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body(ctype, &body),
        ])
        .await;
        let url = format!("{}/cover.jpg", srv.base());
        (srv, url)
    }

    /// F4 主场景：`resolve` 拿不到播放链，但 search 结果里有 `cover` 直链 → 必须能出图。
    #[tokio::test]
    async fn bare_id_reuses_search_cover_when_resolve_fails() {
        let mut png = vec![0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.resize(6617, 0x41);
        let (srv, url) = one_shot(png.clone(), "image/jpeg").await;
        let hash = "CBFA7DDE592B23322E21E4BDAA9BE9F9";
        let src: Arc<dyn Source> = Arc::new(FakeSource {
            rows: vec![song(hash, "最佳损友", "陈奕迅", &url)],
            cover: String::new(),
        });
        let c = ctx();

        let got = cover_url_by_bare_id(&c, "kugou", &src, hash)
            .await
            .expect("resolve 失败也不该 400：search 的 cover 要能用");
        assert_eq!(got, url, "应优先复用 search 的 cover 直链");
        let bytes = fetch_cover_bytes(&c, &got, SCRAPE_COVER_MAX_BYTES)
            .await
            .expect("按该地址取回字节");
        assert!(!bytes.is_empty(), "字节必须非空");
        assert_eq!(&bytes[..8], &png[..8], "PNG 魔数要在");
        drop(srv);
    }

    /// 查不到歌 → 错误必须是「源里查不到这首歌」（404 语义），不是 500 语义。
    #[tokio::test]
    async fn bare_id_without_any_hit_is_not_found_not_internal() {
        // key 用非 kugou：这条路径不该为取封面去外呼 songinfo
        let src: Arc<dyn Source> = Arc::new(FakeSource {
            rows: Vec::new(),
            cover: String::new(),
        });
        let c = ctx();
        let e = cover_url_by_bare_id(&c, "kuwo", &src, "12345")
            .await
            .expect_err("既查不到歌也没有封面，必须失败");
        println!("bare id miss => {e}");
        assert!(e.contains("源里查不到这首歌"), "要 not_found 语义：{e}");
        assert!(!e.contains("500"), "不能是内部错误语义：{e}");
        assert!(
            e.contains("search") && e.contains("resolve"),
            "错误里要能看到试过哪几步：{e}"
        );
    }

    /// 查到了歌但源站没图 → 错误要能和「查不到这首歌」区分开。
    #[tokio::test]
    async fn bare_id_found_but_no_cover_says_so() {
        let src: Arc<dyn Source> = Arc::new(FakeSource {
            rows: vec![song("12345", "最佳损友", "陈奕迅", "")],
            cover: String::new(),
        });
        let c = ctx();
        let e = cover_url_by_bare_id(&c, "kuwo", &src, "12345")
            .await
            .expect_err("有歌没图仍然要失败");
        println!("bare id no cover => {e}");
        assert!(
            e.contains("查到了这首歌，但该源没有可用的封面地址"),
            "要和 not_found 分开：{e}"
        );
    }

    /// id 归一：大小写与分隔符不参与比较（captain 在 t55 定的判据 1）。
    #[test]
    fn cover_id_key_ignores_case_and_separators() {
        assert_eq!(cover_id_key(" B3A52A7A958BF0AED0EBFBA2E9A818B7 "), "b3a52a7a958bf0aed0ebfba2e9a818b7");
        assert_eq!(cover_id_key("晴天（周杰伦）"), cover_id_key("晴天 周杰伦"));
        assert_eq!(cover_id_key("212185056"), "212185056");
        assert_eq!(cover_id_key("a-b_c.d·e"), "abcde");
        assert!(cover_id_key("   ").is_empty());
    }

    /// 判据 1 + 2：归一后相等优先；唯一一条即命中；多条都不像则不猜。
    #[test]
    fn pick_cover_candidate_normalizes_then_accepts_single() {
        let rows = vec![
            song("B3A52A7A958BF0AED0EBFBA2E9A818B7", "晴天", "周杰伦", "http://x/1.jpg"),
            song("OTHER", "晴天 (Live)", "周杰伦", "http://x/2.jpg"),
        ];
        let hit = pick_cover_candidate(&rows, " b3a52a7a958bf0aed0ebfba2e9a818b7 ")
            .expect("归一后应命中");
        assert_eq!(hit.id, "B3A52A7A958BF0AED0EBFBA2E9A818B7");

        // 唯一一条：即使 id 形态完全不像也认定命中（源按 id 精确搜的常见回包）。
        let one = vec![song("999", "晴天", "周杰伦", "http://x/1.jpg")];
        assert_eq!(pick_cover_candidate(&one, "kw-999").map(|s| s.id.as_str()), Some("999"));

        // 多条且没有一条像 ⇒ 不猜（拿错图比没图更糟）。
        let many = vec![
            song("11", "晴天", "周杰伦", ""),
            song("22", "晴天 (Live)", "周杰伦", ""),
        ];
        assert!(pick_cover_candidate(&many, "33").is_none());
        assert!(pick_cover_candidate(&many, "  ").is_none());
    }

    /// 假源：不支持按 id 取图（search 能搜到别的歌、resolve 也查不到）。
    struct UnsupportedSource;

    impl Source for UnsupportedSource {
        fn key(&self) -> &'static str {
            "kuwo"
        }

        fn label(&self) -> &'static str {
            "酷我"
        }

        fn search<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _keyword: &'a str,
            _limit: usize,
        ) -> BoxFut<'a, Result<Vec<Song>, SourceError>> {
            Box::pin(async move {
                Ok(vec![
                    song("212185056", "晴天（周杰伦）", "十二月", ""),
                    song("201476729", "晴天（周杰伦）", "青崖", ""),
                ])
            })
        }

        fn resolve<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _req: ResolveRequest<'a>,
        ) -> BoxFut<'a, Result<Song, SourceError>> {
            Box::pin(async move {
                Err(SourceError::not_found("kuwo: no such id".to_string()))
            })
        }

        fn cover<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _name: &'a str,
            _singer: &'a str,
        ) -> BoxFut<'a, Result<String, SourceError>> {
            Box::pin(async move { Ok(String::new()) })
        }
    }

    /// 第四步：搜到条目但没一条匹配 ⇒ 明确的「该源不支持按 id 取封面」。
    #[tokio::test]
    async fn bare_id_on_unsupported_source_says_so() {
        let src: Arc<dyn Source> = Arc::new(UnsupportedSource);
        let c = ctx();
        let e = cover_url_by_bare_id(&c, "kuwo", &src, "999999999")
            .await
            .expect_err("没有图必须失败");
        println!("unsupported => {e}");
        assert!(
            e.contains("该源不支持按 id 取封面"),
            "要单独一种语义：{e}"
        );
        assert!(e.contains("歌名|歌手"), "要给出替代形态：{e}");
        assert!(!e.contains("源里查不到这首歌"), "这不是查不到：{e}");
    }
}

/// t55/S4：封面抓图的「上游码 → 本机码」语义。
///
/// 断言三件事：①枚举的状态码与 `[code] detail` 过线格式；②`fetch_cover_bytes` 真的按上游
/// 状态归类（404→404 / 403→403 / 500→502 / 429→503 / 连不上→504）；③`cover()` 这条
/// 用户路径吐出去的错误串一定带前缀（否则 api 的 `map_err` 又会折回 400）。
#[cfg(test)]
mod fault_tests {
    use super::*;
    use crate::domain::online::OnlineBackend;

    async fn one_shot_status(
        code: u16,
        reason: &str,
    ) -> (tingyu_core::online::mock::MockServer, String) {
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::status(code, reason),
        ])
        .await;
        let url = format!("{}/cover.jpg", srv.base());
        (srv, url)
    }

    #[test]
    fn fault_status_codes_and_wire_format() {
        let cases = [
            (UpstreamFault::BadRequest("坏参数".into()), 400u16),
            (UpstreamFault::NotFound("没这张图".into()), 404),
            (UpstreamFault::Forbidden("防盗链".into()), 403),
            (UpstreamFault::Upstream(500, "源站炸了".into()), 502),
            (UpstreamFault::Upstream(429, "限流".into()), 503),
            (UpstreamFault::Connect("超时".into()), 504),
            (UpstreamFault::TooLarge(9 * 1024 * 1024), 502),
        ];
        for (f, want) in cases {
            assert_eq!(f.status(), want, "状态码错：{f:?}");
            let wire = f.wire();
            assert!(
                wire.starts_with(&format!("[{want}] ")),
                "过线串必须以 `[{want}] ` 开头：{wire}"
            );
            // 与 api 侧 map_err 的解析互为逆运算
            assert_eq!(error_status(&wire), Some(want), "反解状态码失败：{wire}");
            assert_eq!(strip_status_prefix(&wire), f.detail(), "去前缀后应是人话");
        }
        // 无前缀 / 怪串不误判
        assert_eq!(error_status("缺少 id"), None);
        assert_eq!(error_status("[abc] x"), None);
        assert_eq!(strip_status_prefix("缺少 id"), "缺少 id");
        assert_eq!(strip_status_prefix("[abc] x"), "[abc] x");
    }

    #[tokio::test]
    async fn fetch_cover_bytes_maps_upstream_status() {
        for (upstream, want) in [(404u16, 404u16), (403, 403), (500, 502), (429, 503)] {
            let (srv, url) = one_shot_status(upstream, "x").await;
            let ctx = Ctx::new(tingyu_sources::Config::default()).expect("建 Ctx");
            let err = fetch_cover_bytes(&ctx, &url, SCRAPE_COVER_MAX_BYTES)
                .await
                .expect_err("上游非 2xx 必须失败");
            assert_eq!(
                err.status(),
                want,
                "上游 {upstream} 应映射到 {want}，实际 {:?}",
                err
            );
            drop(srv);
        }
    }

    #[tokio::test]
    async fn cover_user_path_error_carries_status_prefix() {
        let (be, _dir, _db) = super::import_tests::backend("fault-cover", false).await;
        let (srv, url) = one_shot_status(404, "Not Found").await;
        let e = be.cover(&url, 0).await.expect_err("404 必须失败");
        println!("cover(404) => {e}");
        assert!(e.starts_with("[404] "), "必须带 404 前缀：{e}");
        assert!(!e.contains("[400]"), "不能折成参数错：{e}");
        drop(srv);
    }
}

#[cfg(test)]
mod backfill_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// 一张「JPEG」：魔数对、体积过 `SCRAPE_COVER_MIN_BYTES`，内容随便。
    fn jpeg(n: usize) -> Vec<u8> {
        let mut b = vec![0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F'];
        b.resize(n.max(9 * 1024), 0x41);
        b
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        p.push(format!("tingyu-bf-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&p).expect("建临时目录");
        p
    }

    fn track(id: &str, title: &str) -> Track {
        Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: "周杰伦".to_string(),
            ..Default::default()
        }
    }

    fn seed(tag: &str, tracks: Vec<Track>) -> (ScrapeDeps, PathBuf) {
        let dir = temp_dir(tag);
        let db = Arc::new(Db::open(dir.join("lib")).expect("建库"));
        for t in tracks {
            db.upsert_track(t);
        }
        let deps = ScrapeDeps::new(
            db,
            super::tests_scrape::shared_covers(dir.join("covers")),
            dir.join("lyrics"),
        );
        (deps, dir)
    }

    /// 假取图器：命中 `fail` 的曲目直接报错；其余打真 HTTP 到 MockServer。
    struct FakeFetcher {
        url: String,
        fail: Vec<String>,
        calls: AtomicUsize,
    }

    impl FakeFetcher {
        fn new(url: String, fail: Vec<String>) -> Self {
            Self {
                url,
                fail,
                calls: AtomicUsize::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl CoverFetcher for FakeFetcher {
        fn fetch<'a>(
            &'a self,
            t: &'a Track,
            _hint: Option<&'a str>,
        ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let bad = self.fail.iter().any(|id| id == &t.id);
            let url = self.url.clone();
            Box::pin(async move {
                if bad {
                    // 与生产同形状：错误串带 `[code] ` 前缀（这里是「源里没有这张图」= 404）。
                    return Err(UpstreamFault::NotFound(
                        "源里查不到这首歌：fake（search 无命中）".to_string(),
                    )
                    .wire());
                }
                let ctx = Ctx::new(tingyu_sources::Config::default()).expect("建 Ctx");
                fetch_cover_bytes(&ctx, &url, SCRAPE_COVER_MAX_BYTES)
                    .await
                    .map_err(|f| f.wire())
            })
        }
    }

    fn params(limit: usize, dry_run: bool) -> BackfillParams {
        BackfillParams {
            limit,
            dry_run,
            source: None,
        }
    }

    #[test]
    fn params_parse_clamps_and_reads_flags() {
        let p = BackfillParams::parse(&json!({"limit": 9999, "dryRun": "true", "source": " KuGou "}));
        assert_eq!(p.limit, COVER_BACKFILL_LIMIT_MAX);
        assert!(p.dry_run);
        assert_eq!(p.source.as_deref(), Some("kugou"));
        let p = BackfillParams::parse(&json!({"limit": 0, "dry_run": 1}));
        assert_eq!(p.limit, COVER_BACKFILL_LIMIT_DEFAULT, "0/缺省 → 默认 50");
        assert!(p.dry_run, "`dry_run: 1` 也算真");
        assert!(!BackfillParams::parse(&json!({"dryRun": false})).dry_run);
    }

    /// t84：`dryRun` / `dry_run` 走同一个解析入口，两种拼写的干跑都不落盘。
    #[tokio::test]
    async fn dry_run_alias_spellings_both_skip_writes() {
        for spelling in ["dryRun", "dry_run"] {
            let body = jpeg(12288);
            let srv = tingyu_core::online::mock::MockServer::start(vec![
                tingyu_core::online::mock::full_body("image/jpeg", &body),
            ])
            .await;
            let url = format!("{}/c.jpg", srv.base());
            let (deps, dir) = seed("alias", vec![track("a", "晴天")]);
            let store = deps.cover_store();
            let f = FakeFetcher::new(url, Vec::new());

            let mut req = json!({});
            req[spelling] = json!(true);
            let p = BackfillParams::parse(&req);
            assert!(p.dry_run, "{spelling} 必须被认成 dry-run");

            let out = backfill_drive(&p, &deps, &store, &f).await;
            assert_eq!(out["written"], json!(1), "{spelling} 也要报能补几首：{out}");
            assert_eq!(store.count(), 0, "{spelling} 不许落盘");
            assert!(
                deps.db.track("a").expect("曲目还在").cover_key.is_empty(),
                "{spelling} 不许写 cover_key"
            );
            drop(srv);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// dryRun：该统计的都统计，但一张图都不落盘、一个字段都不写库。
    #[tokio::test]
    async fn dry_run_counts_but_writes_nothing() {
        let body = jpeg(12288);
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &body),
            tingyu_core::online::mock::full_body("image/jpeg", &body),
        ])
        .await;
        let url = format!("{}/c.jpg", srv.base());
        let (deps, dir) = seed("dry", vec![track("a", "晴天"), track("b", "稻香")]);
        let store = deps.cover_store();
        let f = FakeFetcher::new(url, Vec::new());
        let out = backfill_drive(&params(10, true), &deps, &store, &f).await;
        assert_eq!(out["dryRun"], json!(true));
        assert_eq!(out["written"], json!(2), "dryRun 也要报「能补几首」：{out}");
        assert_eq!(out["errors"], json!(0), "{out}");
        assert_eq!(f.calls(), 2);
        assert_eq!(store.count(), 0, "dryRun 不许落盘");
        for id in ["a", "b"] {
            let t = deps.db.track(id).expect("曲目还在");
            assert!(t.cover_key.is_empty(), "dryRun 不许写 cover_key");
            assert!(!t.has_cover, "dryRun 不许翻 has_cover");
        }
        drop(srv);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 已经有在盘封面的曲目不进待办：不取图、不改 key、不重复写文件。
    #[tokio::test]
    async fn already_covered_track_is_not_refetched() {
        let (deps, dir) = seed("skip", vec![track("a", "晴天")]);
        let store = deps.cover_store();
        let key = store.put(&jpeg(12288)).expect("先塞一张图");
        assert!(set_cover_key(deps.db.as_ref(), "a", &key));
        let f = FakeFetcher::new("http://127.0.0.1:1/none.jpg".to_string(), Vec::new());
        let out = backfill_drive(&params(10, false), &deps, &store, &f).await;
        assert_eq!(out["candidates"], json!(0), "有封面就不该进待办：{out}");
        assert_eq!(out["processed"], json!(0));
        assert_eq!(f.calls(), 0, "有封面就不该再取图");
        assert_eq!(deps.db.track("a").expect("在").cover_key, key, "不许改已有 key");
        assert_eq!(store.count(), 1, "不许重复写同一张图");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 单首失败只记账，整批继续；失败那首不留半张图。
    #[tokio::test]
    async fn fetch_error_is_counted_and_batch_continues() {
        let body = jpeg(12288);
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &body),
            tingyu_core::online::mock::full_body("image/jpeg", &body),
        ])
        .await;
        let url = format!("{}/c.jpg", srv.base());
        let (deps, dir) = seed(
            "err",
            vec![track("a", "晴天"), track("b", "坏歌"), track("c", "稻香")],
        );
        let store = deps.cover_store();
        let f = FakeFetcher::new(url, vec!["b".to_string()]);
        let out = backfill_drive(&params(10, false), &deps, &store, &f).await;
        assert_eq!(out["processed"], json!(3));
        assert_eq!(out["errors"], json!(1), "失败要记账：{out}");
        assert_eq!(out["written"], json!(2), "剩下两首要照补：{out}");
        assert_eq!(out["stopped"], json!(false));
        assert_eq!(f.calls(), 3);
        // S7：失败项要带可检索的原因（http 状态 + 文案），空 reason 不算。
        let items = out["items"].as_array().expect("items 必须是数组");
        let bad = items
            .iter()
            .find(|it| it["id"] == json!("b"))
            .expect("b 必须在 items 里");
        assert_eq!(bad["status"], json!("error"));
        assert_eq!(bad["http"], json!(404), "失败项要带归因状态码：{bad}");
        assert!(
            bad["reason"]
                .as_str()
                .is_some_and(|r| r.contains("源里查不到这首歌") && !r.starts_with('[')),
            "失败项要带原因文案：{bad}"
        );
        for ok in items.iter().filter(|it| it["status"] == json!("written")) {
            assert!(ok["http"].is_null(), "成功项不该带 http 码：{ok}");
        }
        for id in ["a", "c"] {
            let t = deps.db.track(id).expect("在");
            assert!(!t.cover_key.is_empty(), "{id} 应该补上了封面");
            assert!(t.has_cover);
        }
        assert!(
            deps.db.track("b").expect("在").cover_key.is_empty(),
            "失败的不许留 key"
        );
        // 两张图内容一样 ⇒ 内容哈希相同 ⇒ 只落一份文件、两条曲目共用同一个 key。
        let ka = deps.db.track("a").expect("在").cover_key;
        let kc = deps.db.track("c").expect("在").cover_key;
        assert_eq!(ka, kc, "同内容封面共用一个 key");
        assert_eq!(store.count(), 1, "内容寻址：同一张图只落一份");
        drop(srv);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 同一批重复跑：第二次全部跳过（幂等）。
    #[tokio::test]
    async fn second_run_is_idempotent() {
        let body = jpeg(12288);
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &body),
        ])
        .await;
        let url = format!("{}/c.jpg", srv.base());
        let (deps, dir) = seed("idem", vec![track("a", "晴天")]);
        let store = deps.cover_store();
        let f = FakeFetcher::new(url, Vec::new());
        let first = backfill_drive(&params(10, false), &deps, &store, &f).await;
        assert_eq!(first["written"], json!(1), "{first}");
        let second = backfill_drive(&params(10, false), &deps, &store, &f).await;
        assert_eq!(second["candidates"], json!(0), "第二遍没有待办：{second}");
        assert_eq!(f.calls(), 1, "第二遍不许再取图");
        assert_eq!(store.count(), 1);
        drop(srv);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `call("cover_backfill")` 必须真的落到实现上，而不是通用臂的「暂不支持」。
    ///
    /// 这条是回归测试：真机探针第一次跑出来的正是通用臂（`暂不支持的在线操作：
    /// cover_backfill`）——`fn cover_backfill` 与 `cover_backfill_run` 都在，唯独
    /// `call` 的分派表漏了这一臂，单测全绿也发现不了。
    #[tokio::test]
    async fn dispatch_arm_answers_cover_backfill() {
        let (be, dir, _db) = super::import_tests::backend("t31call", true).await;
        let v = be
            .call("cover_backfill", &json!({"limit": 5, "dryRun": true}))
            .await
            .expect("分派表要认得 cover_backfill");
        assert_eq!(v["ok"], json!(true), "{v}");
        assert_eq!(v["dryRun"], json!(true), "{v}");
        assert_eq!(v["scanned"], json!(0), "空库没有可扫的曲目：{v}");
        let _ = std::fs::remove_dir_all(dir);
    }

    // ---------------------------------------------------------------- t46 回归

    /// 记下每首被问到时用的 `source_hint`，用来证明「显式 source 真的传下去了」。
    struct HintFetcher {
        body: Vec<u8>,
        hints: std::sync::Mutex<Vec<String>>,
    }

    impl CoverFetcher for HintFetcher {
        fn fetch<'a>(
            &'a self,
            _t: &'a Track,
            hint: Option<&'a str>,
        ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
            self.hints
                .lock()
                .expect("锁")
                .push(hint.unwrap_or("<inherit>").to_string());
            let body = self.body.clone();
            Box::pin(async move { Ok(body) })
        }
    }

    /// 源顺序：显式值只信它自己；不显式时「曲目自带源」优先，再按封面专属顺序补齐。
    #[test]
    fn cover_source_order_is_decoupled_from_search_fallback() {
        let mut t = track("a", "晴天");
        // 显式：只试这一个，且大小写/空白都归一
        assert_eq!(
            RegistryFetcher::candidate_sources(&t, Some(" KuGou ")),
            vec!["kugou".to_string()]
        );
        // 不显式 + 本地曲目（无 online_source）：走封面专属顺序，不跟着 FALLBACK_ORDER 去 wy
        let inherit = RegistryFetcher::candidate_sources(&t, None);
        assert_eq!(inherit.first().map(String::as_str), Some(COVER_SOURCE_ORDER[0]));
        assert_eq!(inherit.len(), COVER_SOURCE_ORDER.len());
        // 不显式 + 曲目自带源：自带源排第一，且不重复
        t.online_source = "mg".to_string();
        let inherit = RegistryFetcher::candidate_sources(&t, None);
        assert_eq!(inherit.first().map(String::as_str), Some("mg"));
        assert_eq!(inherit.iter().filter(|k| k.as_str() == "mg").count(), 1);
        assert_eq!(
            inherit.len(),
            COVER_SOURCE_ORDER.len(),
            "`mg` 本来就在封面顺序里，自带源要合并而不是重复：{inherit:?}"
        );
    }

    /// 失败文案必须带「源名 + 原因」，而不是一句泛化话（t37 复跑正是被它挡住的）。
    #[test]
    fn summarize_attempts_names_each_source() {
        let s = summarize_source_attempts(&[
            ("kg".to_string(), "源站没有给出封面地址".to_string()),
            ("wy".to_string(), "未知音源".to_string()),
        ]);
        assert!(s.contains("试过 2 个源"), "{s}");
        assert!(s.contains("kg（源站没有给出封面地址）"), "{s}");
        assert!(s.contains("wy（未知音源）"), "{s}");
    }

    /// 显式 `source` 绕过 `online_source` 过滤：本地曲目（该字段为空）照样进待办，
    /// 并把「覆盖」语义写进响应体；同时 `source=hint` 真的传给了取图实现。
    #[tokio::test]
    async fn explicit_source_bypasses_filter_and_is_labelled() {
        let (deps, dir) = seed(
            "explicit",
            vec![track("a", "晴天"), track("b", "稻香")],
        );
        let store = deps.cover_store();
        for t in deps.db.tracks() {
            assert!(
                t.online_source.is_empty(),
                "夹具必须是「没有 online_source 的本地曲目」"
            );
        }
        let f = HintFetcher {
            body: jpeg(12288),
            hints: std::sync::Mutex::new(Vec::new()),
        };
        let mut p = params(10, false);
        p.source = Some("kugou".to_string());
        let out = backfill_drive(&p, &deps, &store, &f).await;
        assert_eq!(out["processed"], json!(2), "显式 source 不许把曲目过滤掉：{out}");
        assert_eq!(out["written"], json!(2), "{out}");
        assert_eq!(out["source"], json!("kugou(override)"), "{out}");
        assert_eq!(out["sourceMode"], json!("explicit"), "{out}");
        assert_eq!(out["sourceFilter"], json!("bypassed"), "{out}");
        assert_eq!(out["coverSources"], json!(COVER_SOURCE_ORDER), "{out}");
        let hints = f.hints.lock().expect("锁").clone();
        assert_eq!(hints.len(), 2);
        assert!(
            hints.iter().all(|h| h == "kugou"),
            "显式源必须一路传到取图实现：{hints:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `processed>0 && written==0` 要在顶层留一句可见的失败说明（颗粒度到源在 items 里）。
    #[tokio::test]
    async fn zero_written_batch_is_visible() {
        let (deps, dir) = seed("zero", vec![track("a", "晴天"), track("b", "稻香")]);
        let store = deps.cover_store();
        let f = FakeFetcher::new(
            "http://127.0.0.1:1/none.jpg".to_string(),
            vec!["a".to_string(), "b".to_string()],
        );
        let out = backfill_drive(&params(10, false), &deps, &store, &f).await;
        assert_eq!(out["processed"], json!(2), "{out}");
        assert_eq!(out["written"], json!(0), "{out}");
        assert_eq!(out["errors"], json!(2), "{out}");
        let note = out["note"].as_str().unwrap_or("");
        assert!(note.contains("一张封面都没补上"), "顶层要说明白：{out}");
        let reason = out["items"][0]["reason"].as_str().unwrap_or("");
        assert!(reason.contains("fake（"), "逐条要带源名与原因：{reason}");
        let _ = std::fs::remove_dir_all(dir);
    }

    // ------------------------------------------------ t60：共享封面库（同一实例）

    /// `AppState::boot` 用的那份 cfg（临时 data_dir + 弱口令管理员）。
    fn state_cfg(tag: &str) -> crate::config::Config {
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = temp_dir(&format!("state-{tag}"));
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        cfg
    }

    /// 用 boot 出来的真 `AppState` 装一个 `CoreBackend`：`ScrapeDeps` 拿的是**同一份**
    /// 封面句柄（`st.covers`），与 `/api/cover` 读索引用的是同一个 `Arc`。
    async fn state_backend(tag: &str) -> (crate::state::AppState, CoreBackend) {
        let st = crate::state::AppState::boot(state_cfg(tag))
            .await
            .expect("boot 应成功");
        let core = st.core_online.clone().expect("在线后端应就绪");
        let deps = ScrapeDeps::new(
            st.db.clone(),
            st.covers.clone(),
            st.cfg.lyrics_dir(),
        );
        let be = CoreBackend::new(core).with_deps(deps);
        (st, be)
    }

    /// t60 回归①：`cover_backfill` 写出的封面必须**立刻**出现在进程内共享库里。
    ///
    /// 改前 `cover_backfill_run` 自己 open 一份 `CoverStore`：文件写进磁盘，
    /// 索引只留在那个临时实例的内存里 → `AppState::covers().read(key)` 拿不到，
    /// `GET /api/cover/<新key>` 404，要等 `reload_covers()` 或重启（t35 那个 P0 的形状）。
    #[tokio::test]
    async fn backfill_write_is_visible_to_shared_store() {
        let (st, be) = state_backend("share").await;
        st.db.upsert_track(track("a", "晴天"));
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(12288)),
        ])
        .await;
        let url = format!("{}/c.jpg", srv.base());
        let f = FakeFetcher::new(url, Vec::new());
        let out = be
            .cover_backfill_using(&params(1, false), &f)
            .await
            .expect("回填应成功");
        assert_eq!(out["written"], json!(1), "{out}");
        let key = out["items"][0]["cover"]
            .as_str()
            .expect("回执里要有 cover key")
            .to_string();

        // 关键断言：共享实例（正是 `/api/cover` 用的那个）立刻能读到
        let bytes = st
            .covers()
            .read(&key)
            .expect("共享封面库里必须立刻能读到刚写的图");
        assert_eq!(bytes.len(), 12288, "读到的字节数应与写盘一致");
        assert!(
            st.covers().path(&key).expect("文件在盘").starts_with(st.covers_dir()),
            "文件应落在共享库目录里"
        );
        // core 侧拿到的也是同一实例（不是「碰巧扫到同一个目录」）
        assert!(
            Arc::ptr_eq(&st.covers(), &be.deps.as_ref().unwrap().cover_store()),
            "core 侧快照与 AppState 必须是同一个 CoverStore"
        );
        drop(srv);
        let _ = std::fs::remove_dir_all(st.cfg.data_dir.clone());
    }

    /// t60 回归②：`reload_covers_at()`（coversDir 热更新）之后，core 侧写入必须落到新目录。
    ///
    /// 这条同时钉死「不许在 `CoreBackend::new` 里缓存一份 `Arc<CoverStore>` 常驻」：
    /// 缓存住就会继续写旧目录，而 AppState 已经换成新实例。
    #[tokio::test]
    async fn reload_covers_switches_where_writes_land() {
        let (st, be) = state_backend("reload").await;
        st.db.upsert_track(track("a", "晴天"));
        // 第一次 1 条，热更新后「a（旧 key 已不在新索引里）+ b」各 1 条 ⇒ 多备几条，
        // MockServer 是「一连接一条响应」，备少了会让 b 落到 errors 里。
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(12288)),
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(13312)),
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(13312)),
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(13312)),
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(13312)),
        ])
        .await;
        let f = FakeFetcher::new(format!("{}/c.jpg", srv.base()), Vec::new());
        let first = be
            .cover_backfill_using(&params(1, false), &f)
            .await
            .expect("第一次回填");
        let k1 = first["items"][0]["cover"].as_str().unwrap().to_string();

        let other = st.covers_dir().join("hot");
        st.reload_covers_at(&other);
        assert_eq!(
            be.deps.as_ref().unwrap().cover_store().dir(),
            other.as_path(),
            "reload 之后 core 侧必须现取快照（拿到新实例）"
        );

        st.db.upsert_track(track("b", "稻香"));
        let second = be
            .cover_backfill_using(&params(10, false), &f)
            .await
            .expect("第二次回填");
        let item_b = second["items"]
            .as_array()
            .expect("items 数组")
            .iter()
            .find(|i| i["id"] == json!("b"))
            .expect("second 里应有 b");
        let k2 = item_b["cover"].as_str().expect("b 要有 cover key").to_string();
        assert!(
            st.covers().path(&k2).expect("新图在盘").starts_with(&other),
            "热更新后的写入必须落到新目录：{k2}"
        );
        assert!(
            st.covers().read(&k1).is_none(),
            "旧 key 不该出现在新目录的索引里"
        );
        drop(srv);
        let _ = std::fs::remove_dir_all(st.cfg.data_dir.clone());
    }

    /// t60 回归③：`scrape_cover`（刮削写封面）落盘后同样立刻对共享库可见。
    #[tokio::test]
    async fn scrape_cover_write_is_visible_to_shared_store() {
        let (st, be) = state_backend("scrape").await;
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(12288)),
        ])
        .await;
        let url = format!("{}/c.jpg", srv.base());
        let deps = be.deps.as_ref().expect("deps 已注入").clone();
        let key = be
            .scrape_cover(
                &url,
                &deps,
                std::time::Instant::now() + Duration::from_secs(20),
            )
            .await
            .expect("抓封面应成功");
        let bytes = st
            .covers()
            .read(&key)
            .expect("共享封面库里必须立刻能读到刮削写下的图");
        assert_eq!(bytes.len(), 12288);
        drop(srv);
        let _ = std::fs::remove_dir_all(st.cfg.data_dir.clone());
    }
}

/// `call` 分派表的机械闸门。
///
/// 背景：`cover_backfill`（t31）与 `search.stream` / `preview` / `enrich`（t34）
/// 都是**函数写好了、路由也挂了，唯独 `call` 的 `match op` 少一臂**，HTTP 返回
/// 400「暂不支持的在线操作：xxx」。单测只测 typed 方法，所以全绿也发现不了。
///
/// 这里用三个互相独立的检查把这类漏臂钉死：
/// 1. 源码里的臂名集合 == `DISPATCH_OPS`（增删臂不改常量就红）；
/// 2. `api/online_api.rs` 里所有能走到 `call(op)` 的 op 都在 `DISPATCH_OPS` 里
///    （「handler 有、臂没有」当场红）；
/// 3. 每个 op 真跑一次 `call`，不允许落到兜底臂的错误串上。
#[cfg(test)]
mod dispatch_table_tests {
    use super::*;

    /// 分派表里的全部 op：**唯一真源**。增删 `call` 的臂必须同步改这里。
    const DISPATCH_OPS: &[&str] = &[
        // 洛雪脚本宿主
        "lx.scripts",
        "lx.routing",
        "lx.scripts.save",
        "lx.scripts.export",
        "lx.scripts.import",
        "lx.scripts.delete",
        "lx.scripts.enable",
        "lx.scripts.test",
        "lx.scripts.update",
        "lx.scripts.update.all",
        "lx.order",
        "lx.host.start",
        "lx.compat.check",
        // 搜索 / 试听 / 增强
        "search.stream",
        "preview",
        "enrich",
        // 榜单与发现
        "charts",
        "chart",
        "artists",
        "playlist",
        "playlist.search",
        "playlist.tracks",
        // 用户 / 用户歌单（网易云）
        "user.search",
        "user.playlists",
        "alternatives",
        "meta",
        "probe",
        // 库内维护
        "cover_backfill",
        // 歌单导入
        "playlist.import",
        "playlist.import.get",
        "playlist.favorite",
        // 自检 / 准备 / 健康
        "setup",
        "setup.install",
        "health",
    ];

    /// 兜底臂的错误串（出现即说明 op 没被分派到实现上）。
    const GENERIC_ARM: &str = "暂不支持的在线操作";

    /// 从源码文本里抠出 `match op { "a" => ... }` 的臂名。
    ///
    /// 不引 `regex`：逐行扫足够稳，臂的形态是固定的「行首引号字面量 + `=>`」。
    fn arms_in(src: &str) -> Vec<String> {
        let start = src.find("fn call<'a>").expect("源码里找不到 call");
        let tail = &src[start..];
        let end = tail.find(GENERIC_ARM).expect("源码里找不到兜底臂");
        let mut out = Vec::new();
        for line in tail[..end].lines() {
            let t = line.trim_start();
            if !t.starts_with('"') {
                continue;
            }
            let Some(close) = t[1..].find('"') else {
                continue;
            };
            let name = &t[1..1 + close];
            let rest = t[1 + close + 1..].trim_start();
            if rest.starts_with("=>") && !name.is_empty() {
                out.push(name.to_string());
            }
        }
        out
    }

    /// `api/online_api.rs` 里所有能打到 `call(op)` 的 op 名：
    /// `online_op!(handler, "op", guard[, form])` 的第二参 + 手写 `call("op", &req)` 的字面量。
    fn ops_reachable_from_api() -> Vec<String> {
        let src = include_str!("../api/online_api.rs");
        let mut out: Vec<String> = Vec::new();
        let push = |name: &str, out: &mut Vec<String>| {
            let name = name.trim();
            if !name.is_empty() && !out.iter().any(|x| x == name) {
                out.push(name.to_string());
            }
        };
        for line in src.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("online_op!(") {
                let mut parts = rest.split(',');
                let _handler = parts.next();
                if let Some(op) = parts.next() {
                    push(op.trim().trim_matches('"'), &mut out);
                }
            }
            // 手写臂：`st.online.call("cover_backfill", &req)`
            let mut cursor = t;
            while let Some(i) = cursor.find(".call(\"") {
                let after = &cursor[i + 7..];
                if let Some(close) = after.find('"') {
                    push(&after[..close], &mut out);
                    cursor = &after[close + 1..];
                } else {
                    break;
                }
            }
        }
        out
    }

    #[test]
    fn dispatch_table_matches_source() {
        let src = include_str!("core_backend.rs");
        let mut arms = arms_in(src);
        arms.sort();
        arms.dedup();
        let mut want: Vec<String> = DISPATCH_OPS.iter().map(|s| s.to_string()).collect();
        want.sort();
        want.dedup();
        assert_eq!(arms, want, "分派表的臂与 DISPATCH_OPS 不一致（增删臂要同步改常量）");
    }

    #[test]
    fn api_reachable_ops_all_have_arms() {
        let reachable = ops_reachable_from_api();
        assert!(
            reachable.len() >= 20,
            "只解析出 {} 个 op，解析逻辑坏了：{reachable:?}",
            reachable.len()
        );
        let mut missing: Vec<&String> = reachable
            .iter()
            .filter(|op| !DISPATCH_OPS.contains(&op.as_str()))
            .collect();
        missing.sort();
        assert!(
            missing.is_empty(),
            "api 层能打到、但 `call` 没有对应臂（会 400「暂不支持的在线操作」）：{missing:?}"
        );
    }

    /// 逐个 op 真跑：允许业务错误（缺参数/未配置/网络失败），**只禁止**兜底臂。
    ///
    /// 少数 op 会摸真实网络（`probe` / `setup` / `search.stream` 有 term 时），
    /// 所以给每个 op 一个 9s 上限；超时也算「确实进了实现」（兜底臂是立即返回的）。
    #[tokio::test]
    async fn every_op_answers_instead_of_generic_arm() {
        let (be, dir, _db) = super::import_tests::backend("t34dispatch", true).await;
        let mut generic: Vec<(String, String)> = Vec::new();
        let mut timed_out: Vec<String> = Vec::new();
        for op in DISPATCH_OPS {
            let req = json!({});
            match tokio::time::timeout(
                std::time::Duration::from_secs(9),
                be.call(op, &req),
            )
            .await
            {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    if e.contains(GENERIC_ARM) {
                        generic.push((op.to_string(), e));
                    }
                }
                Err(_) => timed_out.push(op.to_string()),
            }
        }
        assert!(
            generic.is_empty(),
            "这些 op 落到了兜底臂（函数在但分派表漏了）：{generic:?}"
        );
        assert!(
            timed_out.is_empty(),
            "这些 op 9s 内没有返回（可能是挂住的实现，需要单独看）：{timed_out:?}"
        );
        // 哨兵：确认兜底臂真的会吐出那个串，否则上面的负向断言就是空转。
        let e = be
            .call("no.such.op", &json!({}))
            .await
            .expect_err("未知 op 必须报错");
        assert!(e.contains(GENERIC_ARM), "哨兵失效，负向断言不可信：{e}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `search.stream` / `preview` 是 HTTP 层语义，`enrich` 的入参还要兼容字符串。
    #[tokio::test]
    async fn string_params_are_accepted_like_query_merge() {
        let (be, dir, _db) = super::import_tests::backend("t34str", true).await;
        // 流式搜索 / 试听不走 `call`：必须明确报「去 HTTP 端点」，不能静默降级。
        let e = be
            .call("search.stream", &json!({"q": "  ", "limit": "10"}))
            .await
            .expect_err("call 里不该实现流式搜索");
        assert!(e.contains("HTTP"), "{e}");
        assert!(!e.contains(GENERIC_ARM), "{e}");
        let e = be
            .call("preview", &json!({"quality": "128k"}))
            .await
            .expect_err("call 里不该实现字节代理");
        assert!(e.contains("HTTP"), "{e}");
        assert!(!e.contains(GENERIC_ARM), "{e}");
        // enrich：字符串 limit 也要能解析（落到 covers_enrich，未装 deps 时报未配置）
        let v = be.call("enrich", &json!({"limit": "7"})).await;
        match v {
            Ok(val) => assert_eq!(val["limit"], json!(7), "{val}"),
            Err(e) => assert!(!e.contains(GENERIC_ARM), "{e}"),
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod download_cover_tests {
    use super::*;

    #[test]
    fn downloaded_track_inherits_online_cover_from_virtual() {
        let dir = std::env::temp_dir().join(format!("tingyu-dlcover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir).unwrap();
        // 在线歌单里的虚拟曲目（带在线封面）
        db.upsert_track(Track {
            id: "on-virtual".into(),
            title: "夜曲".into(),
            artist: "周杰伦".into(),
            album: "十一月的萧邦".into(),
            online_source: "wy".into(),
            online_id: "186016".into(),
            online_cover: "https://p1.music.126.net/a.jpg".into(),
            ..Default::default()
        });
        db.reindex();
        // 下载落地后被扫进曲库的本地曲目（文件没嵌封面）
        let path = dir.join("周杰伦 - 夜曲.flac");
        std::fs::write(&path, b"fake").unwrap();
        let pstr = path.to_string_lossy().to_string();
        db.upsert_track(Track {
            id: "local-1".into(),
            path: pstr.clone(),
            rel_path: "周杰伦 - 夜曲.flac".into(),
            title: "夜曲".into(),
            artist: "周杰伦".into(),
            album: "十一月的萧邦".into(),
            ..Default::default()
        });
        db.reindex();

        attach_online_cover_after_download(&db, "wy", "186016", &pstr);

        let local = db.track("local-1").unwrap();
        assert_eq!(local.online_cover, "https://p1.music.126.net/a.jpg");
        assert!(local.online_source.is_empty(), "本地曲目不能带 online_source");

        // 对不上 id 的调用不覆盖已有封面
        attach_online_cover_after_download(&db, "wy", "999", &pstr);
        assert_eq!(db.track("local-1").unwrap().online_cover, "https://p1.music.126.net/a.jpg");
    }

    #[test]
    fn boot_backfill_matches_local_track_by_title_and_artist() {
        let dir = std::env::temp_dir().join(format!("tingyu-dlcover2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir).unwrap();
        db.upsert_track(Track {
            id: "on-virtual".into(),
            title: "剑魂 (DJ版)".into(),
            artist: "鱼多余".into(),
            online_source: "wy".into(),
            online_id: "1930863429".into(),
            online_cover: "https://p1.music.126.net/jh.jpg".into(),
            ..Default::default()
        });
        let path = dir.join("鱼多余 - 剑魂 (DJ版).flac");
        std::fs::write(&path, b"fake").unwrap();
        db.upsert_track(Track {
            id: "local-a".into(),
            path: path.to_string_lossy().to_string(),
            title: " 剑魂 (DJ版) ".into(),
            artist: "鱼多余".into(),
            ..Default::default()
        });
        // 已有刮削封面的本地曲目不动
        let path2 = dir.join("鱼多余 - 剑魂2.flac");
        std::fs::write(&path2, b"fake").unwrap();
        db.upsert_track(Track {
            id: "local-b".into(),
            path: path2.to_string_lossy().to_string(),
            title: "剑魂 (DJ版)".into(),
            artist: "鱼多余".into(),
            cover_key: "scraped-key".into(),
            ..Default::default()
        });

        assert_eq!(backfill_local_online_covers(&db), 1);
        assert_eq!(db.track("local-a").unwrap().online_cover, "https://p1.music.126.net/jh.jpg");
        assert!(db.track("local-b").unwrap().online_cover.is_empty());
        // 再跑一遍幂等
        assert_eq!(backfill_local_online_covers(&db), 0);
    }

    /// 下载落地后按真实内容修复残缺元数据：扩展名与内容不符（flac 存成 .mp3）
    /// 时 format/bitrate/sample_rate 要按魔数解析回填，而不是保留 0/错格式。
    #[test]
    fn refresh_local_track_meta_repairs_zero_metadata_from_content() {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-refresh-meta-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.mp3");
        std::fs::write(
            &path,
            include_bytes!("../../../tingyu-core/src/media/testdata/tone.flac"),
        )
        .unwrap();
        let db = Db::open(dir.join("data")).unwrap();
        let pstr = path.to_string_lossy().to_string();
        db.upsert_track(Track {
            id: "local-x".into(),
            path: pstr.clone(),
            title: "晴天".into(),
            artist: "周杰伦".into(),
            duration: 0,
            bitrate: 0,
            sample_rate: 0,
            format: "mp3".into(),
            ..Default::default()
        });
        let covers = CoverStore::open(dir.join("covers")).unwrap();

        assert!(refresh_local_track_meta(&db, &covers, &pstr));
        let t = db.track("local-x").unwrap();
        assert_eq!(t.format, "flac", "格式应按真实内容回填");
        assert!(t.sample_rate > 0, "采样率应回填");
        assert!(t.bitrate > 0, "码率应回填");
        assert_eq!(t.title, "晴天", "已有标题不能被覆盖");
        // 幂等：没有可修的了。
        assert!(!refresh_local_track_meta(&db, &covers, &pstr));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn boot_upgrade_rewrites_old_virtual_tracks_to_lossless_meta() {
        let dir = std::env::temp_dir().join(format!("tingyu-vq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir).unwrap();
        db.upsert_track(Track {
            id: "on-old".into(),
            duration: 200,
            format: "mp3".into(),
            bitrate: 128,
            sample_rate: 44100,
            channels: 2,
            bits_per_sample: 16,
            size: 200 * 16000,
            online_source: "wy".into(),
            online_id: "12345".into(),
            ..Default::default()
        });
        // 本地曲目不动
        let path = dir.join("a.mp3");
        std::fs::write(&path, b"x").unwrap();
        db.upsert_track(Track {
            id: "local-1".into(),
            path: path.to_string_lossy().to_string(),
            duration: 200,
            format: "mp3".into(),
            bitrate: 128,
            size: 200 * 16000,
            ..Default::default()
        });
        let none: std::collections::HashSet<String> = std::collections::HashSet::new();
        assert_eq!(upgrade_virtual_track_quality(&db, &none), 1);
        let t = db.track("on-old").unwrap();
        assert_eq!(t.format, "flac");
        assert_eq!(t.bitrate, 999);
        assert_eq!(t.sample_rate, 44100);
        assert_eq!(t.bits_per_sample, 16);
        assert_eq!(t.size, 200 * 124_875);
        let l = db.track("local-1").unwrap();
        assert_eq!(l.format, "mp3");
        assert_eq!(l.bitrate, 128);
        // 再跑一遍幂等
        assert_eq!(upgrade_virtual_track_quality(&db, &none), 0);
    }

    #[test]
    fn parse_probed_quality_uses_real_size_and_format() {
        let t = Track {
            duration: 231,
            format: "flac".into(),
            bitrate: 999,
            ..Default::default()
        };
        // 无损 FLAC 27,980,588B / 231s ≈ 969kbps
        let (fmt, br, size) = parse_probed_quality(
            &t,
            &json!({"quality": "flac", "ext": "flac", "size": 27_980_588}),
        )
        .unwrap();
        assert_eq!(fmt, "flac");
        assert_eq!(br, 969);
        assert_eq!(size, 27_980_588);
        // 源站没有无损 → mp3 320k
        let (fmt, br, size) =
            parse_probed_quality(&t, &json!({"quality": "320k", "ext": "mp3", "size": 9_247_391}))
                .unwrap();
        assert_eq!(fmt, "mp3");
        assert_eq!(br, 320);
        assert_eq!(size, 9_247_391);
        // 空结果不写回
        assert!(parse_probed_quality(&t, &json!({})).is_none());
        // 源站只回了试听节选（20kbps m4a）→ 不登记，留待以后重探
        assert!(parse_probed_quality(
            &t,
            &json!({"quality": "128k", "ext": "m4a", "size": 825_227})
        )
        .is_none());
    }

    #[test]
    fn boot_upgrade_skips_probed_tracks() {
        let dir = std::env::temp_dir().join(format!("tingyu-vq-probed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir).unwrap();
        db.upsert_track(Track {
            id: "on-probed".into(),
            duration: 200,
            format: "mp3".into(),
            bitrate: 320,
            size: 8_000_000,
            online_source: "wy".into(),
            online_id: "999".into(),
            ..Default::default()
        });
        let mut probed: std::collections::HashSet<String> = std::collections::HashSet::new();
        probed.insert("on-probed".to_string());
        assert_eq!(upgrade_virtual_track_quality(&db, &probed), 0);
        let t = db.track("on-probed").unwrap();
        assert_eq!(t.format, "mp3");
        assert_eq!(t.bitrate, 320);
        assert_eq!(t.size, 8_000_000);
    }
}
