//! 统一取链入口：把「一首在线歌」变成「一个能播的直链」。
//!
//! 旧版把这条链散在 `online.go` / `online_stream.go` / `lx.go` 三个文件里，
//! 每个 handler 自己拼一遍「先查源、失败再查脚本」。这里收成一个入口，
//! 三件事固定下来：
//!
//! 1. **冷却**：某个源刚连着失败，就别再让每个请求都去撞一次；
//! 2. **降级**：原生源取不到时，若装了自定义源就试一次（脚本能兜住不少版权歌）；
//! 3. **预算**：整条链共用一个 [`Budget`]，超时/取消时子任务一起停。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use tingyu_sources::quality::Quality;
use tingyu_sources::{Ctx, Item, Registry, ResolveRequest};

use crate::online::budget::{within_budget, Budget};
use crate::online::error::{ErrKind, OnlineError, OnlineResult};
use crate::online::lx::{LinkQuery, LxEngine};
use crate::online::matching::{self, MatchMode};
use crate::online::memo::{Flight, Link, LINK_MEMO_TTL};
use crate::online::search::{self, SearchRequest};
use crate::online::warm::{self, WarmKey, WarmPolicy, WarmStats, Warmed};
use crate::online::LruTtl;

/// 默认冷却时长：源刚挂的时候，5 分钟内不再优先试它。
pub const DEFAULT_COOLDOWN: Duration = Duration::from_secs(300);
/// 整首 `Playable` 的记忆容量（15 分钟 TTL，见 [`LINK_MEMO_TTL`]）。
pub const PLAY_MEMO_CAP: usize = 1024;
/// 单次取链（`Resolver::play`，含主源 + 跨源兜底）的硬上限。
///
/// 调用方给的 `Budget` 可能更大（例如旧的 60s），子阶段也可能各自把预算用满；
/// 这里兜一层墙钟超时，保证失败/慢源最多等这么久就带明确文案返回。
pub const RESOLVE_HARD_LIMIT: Duration = Duration::from_secs(45);
/// 廉价阶段（前 `cheap_top` 个脚本）的预算上限：快速出结果，失败再由全量补位。
///
/// 需不小于单脚本超时（8s），否则廉价阶段超时的脚本会带着冷却进入全量阶段、
/// 再也拿不到第二次机会。
const FAST_LINK_BUDGET: Duration = Duration::from_secs(10);
/// 低于这个剩余预算就不再进入全量阶段。
const MIN_WAVE_BUDGET: Duration = Duration::from_millis(500);
/// 跨源兜底：按歌名 + 歌手去其它源搜同曲的总预算上限。
const CROSS_SEARCH_BUDGET: Duration = Duration::from_secs(8);
/// 跨源兜底：最多拿几条候选去试链（按匹配分排序）。
const CROSS_TRY_LIMIT: usize = 3;
/// 跨源兜底：单条候选的取链预算上限。
const CROSS_TRY_BUDGET: Duration = Duration::from_secs(12);
/// 原生结果不够好时，最多再花这么久让自定义源遍历同平台全部渠道挑最高音质。
/// 升级失败不影响原生结果；与 `LxConfig::link_budget` 的默认值一致。
const LX_QUALITY_UPGRADE_BUDGET: Duration = Duration::from_secs(20);
/// 取词：按 id 精确取词的阶段上限。整条取词链仍受调用方 `Budget` 约束，
/// 这里只是把「按 id」阶段截短，给按歌名 + 歌手兜底留出剩余预算（两段
/// 共用同一个预算，不会叠加超时）。
const LYRIC_ID_PHASE_CAP: Duration = Duration::from_secs(6);

/// 取链请求。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayRequest {
    /// 源 key：`wy`/`kw`/`kg`/`tx`/`mg`，或 `local`。
    pub source: String,
    /// 源站曲目 id。
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub singer: String,
    #[serde(default)]
    pub album: String,
    /// 时长（秒），0 = 未知。脚本和质量判定都要用。
    #[serde(default)]
    pub duration: i64,
    /// 期望质量：`flac`/`320k`/`128k`，空 = 源决定。
    #[serde(default)]
    pub quality: String,
    /// 是否试听/播放链路（true）而非下载取链（false）。试听时「自动」音质按
    /// 流畅优先取低档并接受首个可用链接，且与下载分开记取链缓存。
    #[serde(default)]
    pub stream: bool,
    /// 只走自定义源（设置里的「仅用自定义源」）。
    #[serde(default)]
    pub lx_only: bool,
    /// 自定义源取链策略（设置页的三个开关：优先脚本 / 固定顺序 / 只用首选脚本）。
    #[serde(default)]
    pub lx_policy: LxPolicy,
}

/// 「在线源取链策略」三个开关（设置 → 在线源）：
///
/// * `first`：优先自定义脚本 —— 先试 LX 脚本，取不到再回退内置原生解析；
///   关闭时保持旧行为：先原生，原生失败或超时才走 LX 脚本。
/// * `fixed_order`：固定脚本顺序 —— 只用用户排序权（rank，越小越先）排，
///   不再被成功率统计重排，脚本顺序不会自己跳来跳去。
/// * `top_only`：只用排最前的脚本 —— 每个平台只尝试排序第 1 的脚本，后面的不参与。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LxPolicy {
    pub first: bool,
    pub fixed_order: bool,
    pub top_only: bool,
}

impl PlayRequest {
    pub fn new(source: &str, id: &str, name: &str) -> Self {
        PlayRequest {
            source: source.to_string(),
            id: id.to_string(),
            name: name.to_string(),
            ..Default::default()
        }
    }

    pub fn with_singer(mut self, singer: &str) -> Self {
        self.singer = singer.to_string();
        self
    }

    pub fn with_album(mut self, album: &str) -> Self {
        self.album = album.to_string();
        self
    }

    pub fn with_duration(mut self, secs: i64) -> Self {
        self.duration = secs;
        self
    }

    pub fn with_quality(mut self, q: &str) -> Self {
        self.quality = q.to_string();
        self
    }

    pub fn with_stream(mut self, on: bool) -> Self {
        self.stream = on;
        self
    }

    pub fn lx_only(mut self, on: bool) -> Self {
        self.lx_only = on;
        self
    }

    pub fn lx_policy(mut self, p: LxPolicy) -> Self {
        self.lx_policy = p;
        self
    }

    /// 缓存键里的策略位：lx_only / first / fixed_order / top_only 各占一位，
    /// 不同策略的结果不能互相复用（否则改了开关仍命中旧缓存）。
    fn mode_bits(&self) -> u8 {
        (self.lx_only as u8)
            | ((self.lx_policy.first as u8) << 1)
            | ((self.lx_policy.fixed_order as u8) << 2)
            | ((self.lx_policy.top_only as u8) << 3)
            | ((self.stream as u8) << 4)
    }

    pub fn is_empty(&self) -> bool {
        self.source.trim().is_empty() || self.id.trim().is_empty()
    }
}

/// 取到的可播放项。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playable {
    pub source: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub singer: String,
    #[serde(default)]
    pub album: String,
    /// 直链（带签名，通常几十分钟后失效，别缓存太久）。
    pub url: String,
    /// 实际拿到的质量。
    #[serde(default)]
    pub quality: String,
    #[serde(default)]
    pub ext: String,
    /// 实测码率（kbps；0 = 未知）。用于在同平台多渠道之间比较实际音质。
    #[serde(default)]
    pub bitrate: u32,
    /// 文件大小，0 = 未知（源没给 Content-Length）。
    #[serde(default)]
    pub size: u64,
    /// 出自哪个自定义源脚本（空 = 原生源）。
    #[serde(default)]
    pub script: String,
    /// 是否来自自定义源。
    #[serde(default)]
    pub direct: bool,
    /// 播放时要带的请求头（Referer/UA 缺一个就 403）。
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// 跨源兜底：主源（原生 + 该源自定义脚本）都没取到，改从其它源取到。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fallback: bool,
    /// 兜底说明（给前端提示用）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// 自定义源（LX）报错摘要。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lx_error: String,
}

impl Playable {
    pub fn is_empty(&self) -> bool {
        self.url.trim().is_empty()
    }

    /// 转成下载请求要用的头（只保留下载也用得上的）。
    pub fn download_headers(&self) -> Vec<(String, String)> {
        self.headers.clone()
    }
}

/// 质量标签 → 源侧枚举。
pub fn quality_of(raw: &str) -> Quality {
    match raw.trim().to_ascii_lowercase().as_str() {
        "flac" | "lossless" | "无损" => Quality::Lossless,
        "320" | "320k" => Quality::K320,
        "128" | "128k" => Quality::K128,
        _ => Quality::Auto,
    }
}

/// 质量是否交给源决定（空 / auto / default / best）。
pub fn is_auto_quality(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "" | "auto" | "default" | "best"
    )
}

/// 自定义源是否走「廉价快试 → 全量补位」两段式：仅自动音质、非 top_only、
/// 且配置了 cheap_top 时走。显式点名音质（320k/flac）直接全量筛选。
fn lx_cheap_eligible(quality: &str, top_only: bool, cheap_top: usize) -> bool {
    !top_only && cheap_top > 0 && is_auto_quality(quality)
}

/// 码率（bps）→ 展示用质量标签。
pub fn quality_label(bitrate_bps: u32) -> String {
    if bitrate_bps == 0 {
        return String::new();
    }
    let kbps = (bitrate_bps as f64 / 1000.0).round() as u32;
    if kbps >= 900 {
        "flac".to_string()
    } else if kbps >= 256 {
        "320k".to_string()
    } else if kbps >= 160 {
        "192k".to_string()
    } else if kbps >= 96 {
        "128k".to_string()
    } else {
        format!("{kbps}k")
    }
}

/// 音质标签的粗粒度档位：0=低/未知，1=192k，2=320k，3=无损及以上。
/// 只用于「同样匹配时优先更高音质」和自动音质的升级判断。
fn quality_tier_of_label(raw: &str) -> u8 {
    let s = raw.trim().to_ascii_lowercase();
    if s.contains("lossless") || s.contains("flac") || s.contains("hires") || s.contains("master") {
        3
    } else if s.contains("320") {
        2
    } else if s.contains("192") {
        1
    } else {
        0
    }
}

fn playable_quality_tier(p: &Playable) -> u8 {
    let lossless = matches!(
        p.ext.trim().to_ascii_lowercase().as_str(),
        "flac" | "wav" | "ape" | "alac" | "aiff" | "dsf" | "dff"
    );
    if p.bitrate > 0 {
        if lossless || p.bitrate >= 500 {
            3
        } else if p.bitrate >= 256 {
            2
        } else if p.bitrate >= 150 {
            1
        } else {
            0
        }
    } else {
        let by_label = quality_tier_of_label(&p.quality);
        if lossless {
            by_label.max(3)
        } else {
            by_label
        }
    }
}

/// 同平台多渠道候选的优先级：实测档位 → 码率 → 体积（同曲时长一致时更大通常更好）。
fn playable_rank(p: &Playable) -> (u8, u32, u64) {
    (playable_quality_tier(p), p.bitrate, p.size)
}

fn better_playable(cand: &Playable, cur: &Playable) -> bool {
    playable_rank(cand) > playable_rank(cur)
}

fn item_quality_tier(item: &Item) -> u8 {
    let by_label = item.quality.as_deref().map(quality_tier_of_label).unwrap_or(0);
    if item.ext.eq_ignore_ascii_case("flac") || item.ext.eq_ignore_ascii_case("alac") {
        by_label.max(3)
    } else {
        by_label
    }
}

/// 取链器。
pub struct Resolver {
    ctx: Ctx,
    registry: Arc<Registry>,
    lx: Option<Arc<LxEngine>>,
    cooldown: Mutex<BTreeMap<String, Instant>>,
    cooldown_ttl: Duration,
    /// 整首取链结果（原生 + 自定义源）的 15 分钟记忆：重复播放同一首秒回。
    play_memo: Mutex<LruTtl<String, Playable>>,
    /// 每个 `source:id` 最近一次实际取到的播放结果（跨源兜底时与实际音频一致），
    /// 供歌词等后续查询跟随实际播放的版本。
    recent: Mutex<LruTtl<String, Playable>>,
    /// 同一 `source:id+音质` 的并发请求只解析一次（single-flight）。
    flights: Flight<Playable>,
    /// 预热策略（往后看几首 / TTL / 并发上限）。
    warm_policy: WarmPolicy,
    /// 已预热集合（带 TTL；warm.rs 的 [`Warmed`]）。
    warmed: Mutex<Warmed>,
    /// 预热统计（planned / warmed / failed / hit）。
    warm_stats: Mutex<WarmStats>,
}

impl Resolver {
    pub fn new(ctx: Ctx, registry: Arc<Registry>) -> Self {
        Resolver {
            ctx,
            registry,
            lx: None,
            cooldown: Mutex::new(BTreeMap::new()),
            cooldown_ttl: DEFAULT_COOLDOWN,
            play_memo: Mutex::new(LruTtl::new(PLAY_MEMO_CAP, LINK_MEMO_TTL)),
            recent: Mutex::new(LruTtl::new(512, LINK_MEMO_TTL)),
            flights: Flight::new(),
            warm_policy: WarmPolicy::default(),
            warmed: Mutex::new(Warmed::default()),
            warm_stats: Mutex::new(WarmStats::default()),
        }
    }

    pub fn with_lx(mut self, lx: Arc<LxEngine>) -> Self {
        self.lx = Some(lx);
        self
    }

    pub fn with_cooldown_ttl(mut self, ttl: Duration) -> Self {
        self.cooldown_ttl = ttl;
        self
    }

    /// 换预热策略（已预热集合的 TTL 同步跟着换）。
    pub fn with_warm_policy(mut self, p: WarmPolicy) -> Self {
        self.warmed = Mutex::new(Warmed::new(warm::DEFAULT_CAP, p.ttl));
        self.warm_policy = p;
        self
    }

    pub fn warm_policy(&self) -> &WarmPolicy {
        &self.warm_policy
    }

    fn warm_key_of(&self, source: &str, id: &str) -> WarmKey {
        let source = tingyu_sources::normalize_source(source)
            .map(str::to_string)
            .unwrap_or_else(|| source.trim().to_ascii_lowercase());
        WarmKey::new(&source, id.trim())
    }

    /// 这首是否已经预热过（TTL 内）。
    pub fn is_warmed(&self, source: &str, id: &str) -> bool {
        let key = self.warm_key_of(source, id);
        self.warmed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&key)
    }

    pub fn warm_stats(&self) -> WarmStats {
        self.warm_stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 当前实际使用的前瞻距离（按命中率自适应，供面板与 `warm_plan` 共用）。
    pub fn effective_warm_ahead(&self) -> usize {
        self.warm_policy.adaptive_ahead(&self.warm_stats())
    }

    /// 规划这一轮该预热哪些（跳过当前这首 / 已预热 / 空 key，绕回队首）。
    pub fn warm_plan(&self, queue: &[WarmKey], current: usize) -> Vec<WarmKey> {
        let normalized: Vec<WarmKey> = queue
            .iter()
            .map(|k| self.warm_key_of(&k.source, &k.id))
            .collect();
        let policy = WarmPolicy {
            ahead: self.effective_warm_ahead(),
            ..self.warm_policy.clone()
        };
        let out = {
            let mut w = self.warmed.lock().unwrap_or_else(|e| e.into_inner());
            warm::plan(&normalized, current, &policy, &mut w)
        };
        if !out.is_empty() {
            self.warm_stats
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record_plan(out.len());
        }
        out
    }

    /// 预热一首：命中 play_memo 直接返回（零网络），否则完整取一次链并写入
    /// play_memo（跨源兜底同样生效）。成功后标记已预热并计入 warmed。
    pub async fn warm(&self, req: &PlayRequest, budget: &Budget) -> OnlineResult<Playable> {
        if req.is_empty() {
            return Err(OnlineError::validation("在线曲目缺少 source 或 id"));
        }
        let key = self.warm_key_of(&req.source, &req.id);
        let (msrc, mid, mq, mmode) = self.memo_key(req);
        if let Some(hit) = self.memo_get(&msrc, &mid, &mq, mmode) {
            self.warmed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .mark(&key);
            self.warm_stats
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record_warmed();
            return Ok(hit);
        }
        match self.play(req, budget).await {
            Ok(p) => {
                self.warmed
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .mark(&key);
                self.warm_stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .record_warmed();
                Ok(p)
            }
            Err(e) => {
                self.warm_stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .record_failed();
                Err(e)
            }
        }
    }

    /// 播放用上了预热结果：记一次 hit 并移出已预热集合（下一次切走再切回会重新预热）。
    fn note_warm_hit(&self, key: &WarmKey) {
        self.warmed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget(key);
        self.warm_stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record_hit();
    }

    pub fn ctx(&self) -> &Ctx {
        &self.ctx
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    pub fn lx(&self) -> Option<&Arc<LxEngine>> {
        self.lx.as_ref()
    }

    /// 原生源列表（给前端展示用）。
    pub fn native_sources(&self) -> Vec<&'static str> {
        self.registry.supported()
    }

    fn cool(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Instant>> {
        match self.cooldown.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        }
    }

    /// 这个源是不是还在冷却。
    pub fn cooling(&self, source: &str) -> bool {
        let mut g = self.cool();
        match g.get(source) {
            Some(at) => {
                if at.elapsed() >= self.cooldown_ttl {
                    g.remove(source);
                    false
                } else {
                    true
                }
            }
            None => false,
        }
    }

    /// 记一次失败，进入冷却。
    pub fn cool_down(&self, source: &str) {
        self.cool().insert(source.to_string(), Instant::now());
    }

    pub fn clear_cooldown(&self, source: &str) {
        self.cool().remove(source);
    }

    /// 整首结果记忆的命中次数（观测/测试用）。
    pub fn memo_len(&self) -> usize {
        self.play_memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// 当前在飞的整首取链数（观测/测试用）。
    pub fn in_flight(&self) -> usize {
        self.flights.len()
    }

    fn memo_key(&self, req: &PlayRequest) -> (String, String, String, u8) {
        // 别名归一，避免 wy / netease 各记一份；音质归一（空=auto）。
        let source = tingyu_sources::normalize_source(&req.source)
            .map(str::to_string)
            .unwrap_or_else(|| req.source.trim().to_ascii_lowercase());
        let id = req.id.trim().to_string();
        let q = req.quality.trim().to_ascii_lowercase();
        let q = if q.is_empty() { "auto".to_string() } else { q };
        // 策略位必须进键：普通播放缓存的「原生直链」与「只用自定义源」「优先脚本」
        // 等结果语义互斥，混用会让设置被记忆绕过。
        (source, id, q, req.mode_bits())
    }

    fn memo_get(&self, source: &str, id: &str, quality: &str, mode: u8) -> Option<Playable> {
        let mut g = self.play_memo.lock().unwrap_or_else(|e| e.into_inner());
        let exact = format!("{source}\u{0}{id}\u{0}{quality}\u{0}{}", mode);
        if let Some(p) = g.get(&exact) {
            if !p.is_empty() {
                return Some(p);
            }
        }
        // 音质必须严格匹配：auto 取到的 320k 直链不能冒充 flac 请求的结果，
        // 否则设成无损后拿回来的还是低档直链（且 15 分钟内一直复用）。
        None
    }

    fn memo_put(&self, source: &str, id: &str, quality: &str, mode: u8, p: &Playable) {
        if p.is_empty() {
            return;
        }
        let key = format!("{source}\u{0}{id}\u{0}{quality}\u{0}{}", mode);
        self.play_memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(key, p.clone());
    }

    /// 冷却中的源列表（观测用）。
    pub fn cooling_sources(&self) -> Vec<String> {
        let mut g = self.cool();
        g.retain(|_, at| at.elapsed() < self.cooldown_ttl);
        g.keys().cloned().collect()
    }

    /// 取链主入口。
    pub async fn play(&self, req: &PlayRequest, budget: &Budget) -> OnlineResult<Playable> {
        if req.is_empty() {
            return Err(OnlineError::validation("在线曲目缺少 source 或 id"));
        }
        self.play_with_limit(req, budget, RESOLVE_HARD_LIMIT).await
    }

    /// [`Self::play`] 的硬上限实现；`hard_limit` 单独传参便于单测缩短等待。
    async fn play_with_limit(
        &self,
        req: &PlayRequest,
        budget: &Budget,
        hard_limit: Duration,
    ) -> OnlineResult<Playable> {
        if req.is_empty() {
            return Err(OnlineError::validation("在线曲目缺少 source 或 id"));
        }
        // 整次取链硬上限：主源与跨源兜底共用同一份墙钟预算，到点即停，
        // 不再让「cheap 10s + 全量 20s + 跨源每候选 12s」叠成用户干等一两分钟。
        let cap = budget.remaining().min(hard_limit);
        match tokio::time::timeout(cap, self.play_inner(req, budget)).await {
            Ok(result) => result,
            Err(_) => Err(OnlineError::budget(format!(
                "取链超时（已等 {}s，达到单次取链总时长上限 {}s），已停止继续尝试",
                cap.as_secs(),
                hard_limit.as_secs()
            ))),
        }
    }

    /// [`Self::play`] 的实际取链流程；墙钟硬上限由外层 `play` 负责。
    async fn play_inner(&self, req: &PlayRequest, budget: &Budget) -> OnlineResult<Playable> {
        let warm_key = self.warm_key_of(&req.source, &req.id);
        let prewarmed = self
            .warmed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&warm_key);
        match self.play_via(req, || self.play_uncached(req, budget)).await {
            Ok(p) => {
                if prewarmed {
                    self.note_warm_hit(&warm_key);
                }
                self.remember_play(req, &p);
                Ok(p)
            }
            // 没有自定义源却要求「只走自定义源」：跨源兜底同样无路可走，别白搜一轮。
            Err(primary) if req.lx_only && self.lx.is_none() => Err(primary),
            Err(primary) => {
                // 主源（原生 + 该源自定义脚本）全都没取到链：按歌名 + 歌手去其它源
                // 搜同一首再取链。用户点的是「网易云」，但酷狗/酷我/QQ 有这首歌时
                // 不该直接报失败。成功结果同样写进主源键的记忆，重复播放秒回。
                match self.play_cross_source(req, budget).await {
                    Ok(alt) => {
                        let (msrc, mid, mq, mmode) = self.memo_key(req);
                        self.memo_put(&msrc, &mid, &mq, mmode, &alt);
                        if prewarmed {
                            self.note_warm_hit(&warm_key);
                        }
                        self.remember_play(req, &alt);
                        Ok(alt)
                    }
                    Err(alt_err) => Err(primary.context(format!(
                        "跨源兜底也未取到（{}）",
                        alt_err.message()
                    ))),
                }
            }
        }
    }

    /// 记住最近一次为 `req.source:id` 取到的实际播放结果（供歌词等后续查询跟随）。
    fn remember_play(&self, req: &PlayRequest, p: &Playable) {
        if p.is_empty() || req.id.trim().is_empty() {
            return;
        }
        let source = tingyu_sources::normalize_source(&req.source)
            .map(str::to_string)
            .unwrap_or_else(|| req.source.trim().to_ascii_lowercase());
        let key = format!("{source}\u{0}{}", req.id.trim());
        self.recent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .put(key, p.clone());
    }

    /// 最近一次为 `source:id` 取到的实际播放结果（未知返回 None）。
    pub fn recent_play(&self, source: &str, id: &str) -> Option<Playable> {
        if id.trim().is_empty() {
            return None;
        }
        let source = tingyu_sources::normalize_source(source)
            .map(str::to_string)
            .unwrap_or_else(|| source.trim().to_ascii_lowercase());
        let key = format!("{source}\u{0}{}", id.trim());
        self.recent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
    }

    /// 跨源兜底：按 `name` + `singer` 在全部源里搜同曲，按匹配分挑候选逐条取链。
    ///
    /// 只尝试标题确实对得上的候选（归一化后相等 / 主干包含），最多
    /// [`CROSS_TRY_LIMIT`] 条；每条候选走完整的「原生 + 自定义脚本」链路
    /// （`play_uncached`，不再递归兜底）。
    async fn play_cross_source(
        &self,
        req: &PlayRequest,
        budget: &Budget,
    ) -> OnlineResult<Playable> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(OnlineError::validation("缺少歌名，无法跨源搜索"));
        }
        if budget.remaining() <= MIN_WAVE_BUDGET {
            return Err(OnlineError::budget("预算用完，无法跨源兜底"));
        }
        // 同时用「歌名 歌手」和「歌名」各搜一轮再合并：
        //  * 带歌手的查询把原唱顶到前面 —— 只搜「晴天」前 24 条全是翻唱/DJ 版，
        //    「晴天 周杰伦」才搜得到周杰伦原版；
        //  * 只搜歌名兜住原唱不在该源、或歌手字段写法不一致的情况。
        let singer = req.singer.trim();
        let mut keywords: Vec<String> = Vec::new();
        if !singer.is_empty() {
            keywords.push(format!("{name} {singer}"));
        }
        keywords.push(name.to_string());
        let cap = budget.remaining().min(CROSS_SEARCH_BUDGET);
        let sreqs: Vec<SearchRequest> = keywords
            .iter()
            .map(|kw| {
                SearchRequest::new(kw)
                    .with_limit(24)
                    .with_quality(&req.quality)
            })
            .collect();
        let futs = sreqs.iter().map(|sreq| {
            search::collect(&self.ctx, &self.registry, sreq)
        });
        let results = match tokio::time::timeout(cap, futures::future::join_all(futs)).await {
            Ok(list) => list,
            Err(_) => return Err(OnlineError::budget("跨源搜索超时")),
        };
        let mut merged: Vec<Item> = Vec::new();
        let mut seen: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        let mut last_search_err: Option<OnlineError> = None;
        for res in results {
            match res {
                Ok(o) => {
                    for item in o.items {
                        if seen.insert((source_key(&item.source), item.id.clone())) {
                            merged.push(item);
                        }
                    }
                }
                Err(e) => last_search_err = Some(e),
            }
        }
        if merged.is_empty() {
            if let Some(e) = last_search_err {
                return Err(e);
            }
        }

        let orig_key = source_key(&req.source);
        let nq = matching::norm_match(name);
        // 原唱优先：同歌手且不是版本变体（DJ/伴奏/Live…）的候选严格排在最前。
        // 歌手对不上的同名曲默认直接丢掉 —— 同名翻唱/另一位歌手的作品不是这一首，
        // 自动换过去会让用户听到「歌名对、内容不对」的音频（探故知 → 八七七）。
        // 仅当歌名一字不差、不是版本变体、且时长对得上时，才当作别名条目保留。
        // 例外：请求歌名本身带版本词（DJ/弹鼓/0.8x/Remix/伴奏…）时，各源对
        // 「谁唱的/谁 remix 的」写法经常对不上（DJ 版常署 DJ 名字而非原唱），
        // 只要标题（含版本词）对得上就接受，不再被歌手不一致一票否决。
        let mut ranked: Vec<(u8, f64, Item)> = merged
            .into_iter()
            .filter_map(|item| {
                let key = source_key(&item.source);
                // 主源同一首已经在前面试过了，不重复试。
                if key == orig_key && item.id == req.id {
                    return None;
                }
                let score = cross_match_score(&item, name, &req.singer)?;
                let variant = is_variant_name(&item.name) || is_variant_name(&item.singer);
                let title_exact = matching::norm_match(&item.name) == nq && !nq.is_empty();
                let variant_ok = variant_title_match(name, &item.name);
                let dur_ok = duration_close(
                    item.duration_s.map(|v| v as i64).unwrap_or(0),
                    req.duration,
                );
                let tier = match match_singer(&item.singer, singer) {
                    Some(false) => {
                        if variant_ok {
                            1
                        } else if title_exact && !variant && dur_ok {
                            0
                        } else {
                            return None;
                        }
                    }
                    _ if variant_ok => 0,
                    _ if variant => 1,
                    _ => 2,
                };
                Some((tier, score, item))
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
                // 同名同歌手同分时，优先拿搜索结果里标称音质更高的那条；
                // 例如同样匹配到的 320k/FLAC 不应被排在前面的 128k 条目挤掉。
                .then_with(|| item_quality_tier(&b.2).cmp(&item_quality_tier(&a.2)))
        });

        let mut last_err: Option<OnlineError> = None;
        for (_, _, item) in ranked.into_iter().take(CROSS_TRY_LIMIT) {
            let remain = budget.remaining();
            if remain <= MIN_WAVE_BUDGET {
                break;
            }
            let key = source_key(&item.source);
            let alt = PlayRequest {
                source: key.clone(),
                id: item.id.clone(),
                name: item.name.clone(),
                singer: item.singer.clone(),
                album: item.album.clone(),
                duration: item.duration_s.map(|v| v as i64).unwrap_or(0),
                quality: req.quality.clone(),
                stream: req.stream,
                lx_only: req.lx_only,
                lx_policy: req.lx_policy,
            };
            let sub = Budget::new(remain.min(CROSS_TRY_BUDGET));
            match self.play_uncached(&alt, &sub).await {
                Ok(mut p) => {
                    p.fallback = true;
                    let same_singer = match_singer(&item.singer, singer).unwrap_or(false);
                    p.note = cross_note(&orig_key, &key, &item.singer, same_singer);
                    return Ok(p);
                }
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err
            .or(last_search_err)
            .unwrap_or_else(|| OnlineError::not_found("跨源没有匹配到同一首歌")))
    }

    /// `play` 的骨架：记忆 → 单飞 → 取链 → 回写记忆。
    ///
    /// 抽出来是为了让「记忆命中秒回 / 同曲并发只解析一次」这两条不变量能脱离
    /// 网络被单测直接锁死（`work` 可注入慢取链）。
    async fn play_via<F, Fut>(&self, req: &PlayRequest, work: F) -> OnlineResult<Playable>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = OnlineResult<Playable>>,
    {
        let (msrc, mid, mq, mmode) = self.memo_key(req);
        if let Some(hit) = self.memo_get(&msrc, &mid, &mq, mmode) {
            return Ok(hit);
        }
        // 单飞：同一首（同源同 id 同音质）的并发请求只解析一次，其余等结果。
        let flight_key = format!("play\u{0}{msrc}\u{0}{mid}\u{0}{mq}\u{0}{mmode}");
        let played = self.flights.run(flight_key, work).await?;
        if !played.is_empty() {
            self.memo_put(&msrc, &mid, &mq, mmode, &played);
        }
        Ok(played)
    }

    /// 未命中记忆/单飞时的真实取链（原 `play` 逻辑）。
    async fn play_uncached(
        &self,
        req: &PlayRequest,
        budget: &Budget,
    ) -> OnlineResult<Playable> {
        // 只走自定义源
        if req.lx_only {
            return self.play_lx(req, budget).await;
        }
        // 冷却表按内部短 key（wy/kg/kw…）记；请求里可能带对外别名（netease/kuwo…），
        // 不归一的话别名与短 key 各记一份，冷却形同虚设。
        let key = tingyu_sources::normalize_source(&req.source)
            .map(str::to_string)
            .unwrap_or_else(|| req.source.clone());
        // 优先自定义脚本（设置开关）：先试 LX 脚本，取不到再回退原生解析。
        // 默认（关闭）保持旧行为：先原生，失败或音质不够高时再走 LX。
        if req.lx_policy.first && self.lx.is_some() {
            let lx_res = self.play_lx(req, budget).await;
            let native_ok = self.registry.is_supported(&req.source) && !self.cooling(&key);
            if !native_ok {
                return lx_res;
            }
            let native_res = self.play_native(req, budget).await;
            return match (lx_res, native_res) {
                (Ok(lx), Ok(native)) => Ok(if better_playable(&lx, &native) { lx } else { native }),
                (Ok(lx), Err(_)) => Ok(lx),
                (Err(_), Ok(native)) => Ok(native),
                (Err(lx_err), Err(err)) => {
                    if matches!(
                        err.kind(),
                        ErrKind::Network | ErrKind::Http5xx | ErrKind::Budget | ErrKind::Parse
                    ) {
                        self.cool_down(&key);
                    }
                    Err(err.context(format!(
                        "自定义源也未取到（{}）",
                        lx_err.message()
                    )))
                }
            };
        }
        let native_ok = self.registry.is_supported(&req.source) && !self.cooling(&key);
        if !native_ok {
            if self.lx.is_some() {
                return self.play_lx(req, budget).await;
            }
            if !self.registry.is_supported(&req.source) {
                return Err(OnlineError::unsupported(format!(
                    "不支持的在线音源：{}",
                    req.source
                )));
            }
            return Err(OnlineError::network(format!(
                "音源 {} 刚失败过，稍后再试",
                req.source
            )));
        }

        match self.play_native(req, budget).await {
            Ok(p) => {
                // 自动音质、或原生实际没达到请求档位时，用同一份预算问一次 LX：
                // LX 内部会遍历同平台全部渠道并选实测音质最高的；只有确实更好才替换。
                // 这样不会为了「快」直接接受 128k，也不会在 LX 失败时丢掉原生结果。
                let want_tier = super::lx::resolve::wanted_tier(&req.quality);
                let should_try_lx = is_auto_quality(&req.quality)
                    || playable_quality_tier(&p) < want_tier;
                if should_try_lx
                    && self.lx.is_some()
                    && budget.remaining() > MIN_WAVE_BUDGET
                {
                    let cap = budget.remaining().min(LX_QUALITY_UPGRADE_BUDGET);
                    if cap > MIN_WAVE_BUDGET {
                        if let Ok(better) = self.play_lx(req, &Budget::new(cap)).await {
                            if better_playable(&better, &p) {
                                return Ok(better);
                            }
                        }
                    }
                }
                Ok(p)
            }
            Err(err) => {
                if matches!(
                    err.kind(),
                    ErrKind::Network | ErrKind::Http5xx | ErrKind::Budget | ErrKind::Parse
                ) {
                    self.cool_down(&key);
                }
                // 原生失败 → 自定义源兜一次
                if self.lx.is_some() && budget.remaining() > Duration::from_millis(300) {
                    match self.play_lx(req, budget).await {
                        Ok(p) => return Ok(p),
                        Err(lx_err) => {
                            return Err(err.context(format!(
                                "自定义源也未取到（{}）",
                                lx_err.message()
                            )));
                        }
                    }
                }
                Err(err)
            }
        }
    }

    /// 只走原生源。
    pub async fn play_native(&self, req: &PlayRequest, budget: &Budget) -> OnlineResult<Playable> {
        let src = self.registry.get(&req.source).ok_or_else(|| {
            OnlineError::not_found(format!("未知在线音源：{}", req.source))
        })?;
        if !src.supported() {
            return Err(OnlineError::unsupported(format!(
                "音源 {} 暂不可用",
                req.source
            )));
        }
        // 自动音质 = 优先最高可用档：原生源（网易云）请求无损，源内部再按
        // 320k → 128k 自行降级；不再为「流畅」直接把自动音质压成 128k。
        let native_quality = if is_auto_quality(&req.quality) {
            "flac"
        } else {
            &req.quality
        };
        let r = ResolveRequest {
            id: &req.id,
            name: &req.name,
            singer: &req.singer,
            album: &req.album,
            quality: quality_of(native_quality),
        };
        let label = format!("resolve:{}", req.source);
        let song = within_budget(budget, &label, src.resolve(&self.ctx, r)).await?;
        if song.download_url.trim().is_empty() {
            return Err(OnlineError::not_found(format!(
                "{} 没有返回直链：{} - {}",
                req.source, req.singer, req.name
            )));
        }
        let raw_q = req.quality.trim();
        let measured = quality_label(song.bitrate);
        let ext_lower = song.ext.trim().to_ascii_lowercase();
        let lossless_ext = matches!(
            ext_lower.as_str(),
            "flac" | "wav" | "ape" | "alac" | "aiff" | "dsf"
        );
        let quality = if !measured.is_empty() {
            measured
        } else if lossless_ext {
            "flac".to_string()
        } else if !raw_q.is_empty() && !raw_q.eq_ignore_ascii_case("auto") {
            raw_q.to_string()
        } else {
            String::new()
        };
        Ok(Playable {
            source: if song.source.is_empty() {
                req.source.clone()
            } else {
                song.source.clone()
            },
            id: if song.id.is_empty() {
                req.id.clone()
            } else {
                song.id.clone()
            },
            name: if song.name.is_empty() {
                req.name.clone()
            } else {
                song.name.clone()
            },
            singer: if song.singer.is_empty() {
                req.singer.clone()
            } else {
                song.singer.clone()
            },
            album: if song.album.is_empty() {
                req.album.clone()
            } else {
                song.album.clone()
            },
            url: song.download_url.clone(),
            quality,
            ext: song.ext.clone(),
            bitrate: (song.bitrate as f64 / 1000.0).round().max(0.0) as u32,
            size: song.size.unwrap_or(0),
            script: String::new(),
            direct: false,
            headers: song.headers.clone(),
            fallback: false,
            note: String::new(),
            lx_error: String::new(),
        })
    }

    /// 只走自定义源。
    pub async fn play_lx(&self, req: &PlayRequest, budget: &Budget) -> OnlineResult<Playable> {
        let lx = self
            .lx
            .as_ref()
            .ok_or_else(|| OnlineError::unsupported("没有启用自定义源"))?;
        // 洛雪脚本只认内部短 key（wy/kg/kw/tx/mg）；前端搜索结果、歌单链接解析
        // 带的是对外别名（netease/kugou/kuwo/qq/migu），原样下发会被脚本判
        // `[request] 不支持的平台`，取链直接失败。这里归一后再查脚本。
        let source = tingyu_sources::normalize_source(&req.source)
            .map(str::to_string)
            .unwrap_or_else(|| req.source.clone());
        let mut q = LinkQuery::new(&source, &req.id, &req.name, &req.singer)
            .with_duration(req.duration);
        if !req.quality.trim().is_empty() {
            q = q.with_quality(&req.quality);
        }
        if !req.album.trim().is_empty() {
            q.album = req.album.clone();
        }
        q.fixed_order = req.lx_policy.fixed_order;
        q.top_only = req.lx_policy.top_only;
        // 同平台多渠道最高音质：非 top_only 时遍历全部启用脚本，不按序号早退。
        q.prefer_highest = !req.lx_policy.top_only;
        // 自动音质不再走「流畅优先」：统一按脚本声明的最高档请求，
        // 先拿无损，拿不到再在 link_for 里按降级候选兜底。
        let smooth = false;
        q.smooth = smooth;
        let need_tier = super::lx::resolve::wanted_tier(&q.quality);
        // 整链预算：`LxConfig::link_budget`（默认 20s）必须真正生效，不能拿请求
        // 的外层预算（resolve 60s / url 45s）让波浪一轮轮跑到 20–40s。
        let link: Link = if req.lx_policy.top_only {
            // 只用排最前的脚本：一次机会，不做「廉价→全量」两段补位。
            let cap = budget.remaining().min(lx.cfg.link_budget);
            if cap <= Duration::from_millis(100) {
                return Err(OnlineError::budget("取链预算用完"));
            }
            lx.resolve_link(&q, &Budget::new(cap)).await?
        } else if !q.prefer_highest
            && lx_cheap_eligible(&req.quality, req.lx_policy.top_only, lx.cfg.cheap_top)
        {
            // 先廉价模式（前 cheap_top 个脚本）快速出结果（默认上限 10s，单脚本仍可跑满 8s）；
            // 失败再让全量脚本补位：廉价阶段失败的脚本已进短冷却，不会被重打。
            let fast_cap = lx
                .cfg
                .link_budget
                .min(FAST_LINK_BUDGET)
                .min(budget.remaining());
            let fast = lx.resolve_link(&q.clone().cheap(), &Budget::new(fast_cap)).await;
            match fast {
                Ok(l)
                    if super::lx::resolve::actual_tier(&l.ext, l.kbps as f64)
                        .map(|t| t >= need_tier)
                        .unwrap_or(true) =>
                {
                    l
                }
                // 廉价阶段拿到的是降级音质（要无损却只给 128k）：记下它，
                // 再用剩余预算跑全量脚本找更好的；全量也没更好的就回退到它。
                Ok(l) => {
                    let remain = budget.remaining().min(lx.cfg.link_budget);
                    if remain <= MIN_WAVE_BUDGET {
                        l
                    } else {
                        match lx.resolve_link(&q, &Budget::new(remain)).await {
                            Ok(better)
                                if super::lx::resolve::actual_tier(
                                    &better.ext,
                                    better.kbps as f64,
                                )
                                .map(|t| t >= need_tier)
                                .unwrap_or(true) =>
                            {
                                better
                            }
                            _ => l,
                        }
                    }
                }
                Err(first) => {
                    let remain = budget.remaining().min(lx.cfg.link_budget);
                    if remain <= MIN_WAVE_BUDGET {
                        return Err(first);
                    }
                    let full = lx.resolve_link(&q, &Budget::new(remain)).await;
                    match full {
                        Ok(l) => l,
                        Err(second) => {
                            // 全量阶段若因「刚失败过」被冷却挡下，返回廉价阶段带明细的错。
                            if second.message().contains("刚失败过") {
                                return Err(first);
                            }
                            return Err(second);
                        }
                    }
                }
            }
        } else {
            let cap = budget.remaining().min(lx.cfg.link_budget);
            if cap <= Duration::from_millis(100) {
                return Err(OnlineError::budget("取链预算用完"));
            }
            lx.resolve_link(&q, &Budget::new(cap)).await?
        };
        if link.url.trim().is_empty() {
            return Err(OnlineError::not_found("自定义源没有返回直链"));
        }
        let ext = if link.ext.trim().is_empty() {
            crate::online::download_meta::ext_of(&link.url)
        } else {
            link.ext.trim().to_ascii_lowercase()
        };
        // 脚本声明的音质只是「打算给」的档位；测到的容器/码率才是实际拿到的。
        // 声明 flac 实为 mp3 时按实测码率标 128k/192k/320k，不再虚标无损。
        let lossless = matches!(
            ext.as_str(),
            "flac" | "wav" | "ape" | "alac" | "aiff" | "dsf"
        );
        let quality = if lossless {
            if link.quality.trim().is_empty() {
                "flac".to_string()
            } else {
                link.quality.clone()
            }
        } else if link.kbps > 0 {
            let k = link.kbps;
            if k >= 256 {
                "320k".to_string()
            } else if k >= 160 {
                "192k".to_string()
            } else if k >= 96 {
                "128k".to_string()
            } else {
                format!("{k}k")
            }
        } else {
            match link.quality.trim().to_ascii_lowercase().as_str() {
                "320k" | "320" | "hq" | "high" => "320k".to_string(),
                "192k" => "192k".to_string(),
                "128k" | "128" => "128k".to_string(),
                _ => String::new(),
            }
        };
        Ok(Playable {
            source: req.source.clone(),
            id: req.id.clone(),
            name: req.name.clone(),
            singer: req.singer.clone(),
            album: req.album.clone(),
            url: link.url.clone(),
            quality,
            ext,
            bitrate: link.kbps.max(0) as u32,
            size: link.size.max(0) as u64,
            script: link.script.clone(),
            direct: true,
            headers: Vec::new(),
            fallback: false,
            note: String::new(),
            lx_error: String::new(),
        })
    }

    /// 取歌词（含翻译）：已知所播曲目的源内 id 时，先按 id 精确取（得到与这一版音频对齐的时间轴）；
    /// 源没有按 id 取词能力或取不到时，再按歌名 + 歌手搜索兜底。
    pub async fn lyric_full_by_id(
        &self,
        source: &str,
        id: &str,
        name: &str,
        singer: &str,
        budget: &Budget,
    ) -> OnlineResult<tingyu_sources::LyricText> {
        let id = id.trim();
        if !id.is_empty() {
            if let Some(src) = self.registry.get(source) {
                let label = format!("lyric:{source}:id");
                // 子预算与父预算共享 deadline / 取消旗标，最多再花 `LYRIC_ID_PHASE_CAP`：
                // 按 id 查词慢或挂起时，剩余时间仍够按歌名兜底一次。
                let id_budget = budget.shrink(LYRIC_ID_PHASE_CAP);
                if let Ok(got) =
                    within_budget(&id_budget, &label, src.lyric_by_id_full(&self.ctx, id)).await
                {
                    if !got.lyric.trim().is_empty() {
                        return Ok(got);
                    }
                }
            }
        }
        self.lyric_full(source, name, singer, budget).await
    }

    /// 取歌词（含翻译）：按源走，失败由调用方决定要不要换源。
    ///
    /// 非网易源（酷狗 / 酷我 / 咪咕 / LX 源）自己取不到词或取到空时，
    /// 统一回退到网易云按「歌名 + 歌手」找一首再取词（含翻译）。
    pub async fn lyric_full(
        &self,
        source: &str,
        name: &str,
        singer: &str,
        budget: &Budget,
    ) -> OnlineResult<tingyu_sources::LyricText> {
        let key = source_key(source);
        let mut src_err: Option<OnlineError> = None;
        if let Some(src) = self.registry.get(source) {
            let label = format!("lyric:{source}");
            match within_budget(budget, &label, src.lyric_full(&self.ctx, name, singer)).await {
                Ok(got) if !got.lyric.trim().is_empty() => return Ok(got),
                Ok(_) => src_err = Some(OnlineError::not_found("该版本没有歌词")),
                Err(e) => src_err = Some(e),
            }
        } else {
            src_err = Some(OnlineError::not_found(format!("未知在线音源：{source}")));
        }
        if !matches!(key.as_str(), "wy" | "netease") {
            if let Ok(got) = self.lyric_wy_fallback(name, singer, budget).await {
                return Ok(got);
            }
        }
        Err(src_err.unwrap_or_else(|| OnlineError::not_found("该版本没有歌词")))
    }

    /// 跨源歌词兜底：用网易云按「歌名 + 歌手」搜一首并取词（含翻译）。
    async fn lyric_wy_fallback(
        &self,
        name: &str,
        singer: &str,
        budget: &Budget,
    ) -> OnlineResult<tingyu_sources::LyricText> {
        let Some(src) = self.registry.get(tingyu_sources::KEY_WY) else {
            return Err(OnlineError::not_found("未知在线音源：wy"));
        };
        let name = name.trim();
        let singer = singer.trim();
        if name.is_empty() && singer.is_empty() {
            return Err(OnlineError::not_found("缺少歌名，无法跨源获取歌词"));
        }
        // 先让网易云自己按名 + 歌手搜歌取词。
        if let Ok(got) = within_budget(
            budget,
            "lyric:wy:fallback",
            src.lyric_full(&self.ctx, name, singer),
        )
        .await
        {
            if !got.lyric.trim().is_empty() {
                return Ok(got);
            }
        }
        // 再兜一层：显式搜网易云拿首条歌曲 id，按 id 精确取词。
        let keyword = match (name.is_empty(), singer.is_empty()) {
            (false, false) => format!("{name} {singer}"),
            (false, true) => name.to_string(),
            (true, false) => singer.to_string(),
            (true, true) => unreachable!(),
        };
        let req = SearchRequest::new(&keyword)
            .with_sources([tingyu_sources::KEY_WY])
            .with_limit(5)
            .with_prefer(tingyu_sources::KEY_WY);
        let outcome = search::collect(&self.ctx, &self.registry, &req).await?;
        let Some(sid) = outcome
            .items
            .iter()
            .find(|it| {
                it.source.eq_ignore_ascii_case(tingyu_sources::KEY_WY)
                    && !it.id.trim().is_empty()
            })
            .map(|it| it.id.trim().to_string())
        else {
            return Err(OnlineError::not_found("网易云也没有找到可用的歌词"));
        };
        let got = within_budget(
            budget,
            "lyric:wy:fallback:id",
            src.lyric_by_id_full(&self.ctx, &sid),
        )
        .await?;
        if got.lyric.trim().is_empty() {
            return Err(OnlineError::not_found("该版本没有歌词"));
        }
        Ok(got)
    }

    /// 取歌词（仅原文）：已知所播曲目的源内 id 时先按 id 精确取，否则按歌名 + 歌手兜底。
    pub async fn lyric_by_id(
        &self,
        source: &str,
        id: &str,
        name: &str,
        singer: &str,
        budget: &Budget,
    ) -> OnlineResult<String> {
        Ok(self
            .lyric_full_by_id(source, id, name, singer, budget)
            .await?
            .lyric)
    }

    /// 取歌词（仅原文）：按源走，失败由调用方决定要不要换源。
    pub async fn lyric(
        &self,
        source: &str,
        name: &str,
        singer: &str,
        budget: &Budget,
    ) -> OnlineResult<String> {
        Ok(self
            .lyric_full(source, name, singer, budget)
            .await?
            .lyric)
    }

    /// 只读评论：返回 `(items, has_more)`。
    ///
    /// - 有源内歌曲 id 且源支持评论（网易云 `wy`/`netease`、QQ 音乐 `tx`/`qq`、
    ///   酷我 `kw`/`kuwo`、酷狗 `kg`/`kugou`）：统一走
    ///   `tingyu_sources::comments::fetch_comments` 分发到对应平台原生评论接口；
    /// - 咪咕（`mg`/`migu`）没有公开评论能力：直接返回空且不报错；
    /// - 其它源，或 `id` 为空：保留既有逻辑——先用搜索（限定并优先网易云源）按
    ///   `name + singer` 找到第一首匹配歌曲的 id，再按该 id 取网易云评论；
    /// - `limit` 默认 20、上限 50，`offset` 负数按 0。
    pub async fn comments(
        &self,
        source: &str,
        id: &str,
        name: &str,
        singer: &str,
        limit: i64,
        offset: i64,
        budget: &Budget,
    ) -> OnlineResult<(Vec<tingyu_sources::comments::CommentItem>, bool)> {
        let limit = if limit <= 0 {
            tingyu_sources::comments::COMMENTS_DEFAULT_LIMIT
        } else {
            (limit as usize).min(tingyu_sources::comments::COMMENTS_MAX_LIMIT)
        };
        let offset = offset.max(0) as usize;

        let key = source_key(source);
        let id_trim = id.trim();

        // 咪咕等没有公开评论能力的源：返回空结果且不报错。
        if matches!(key.as_str(), "mg" | "migu") {
            return Ok((Vec::new(), false));
        }

        // 网易云 / QQ 音乐 / 酷我 / 酷狗：有源内歌曲 id 时走统一入口分发（best-effort）。
        if !id_trim.is_empty()
            && !matches!(
                tingyu_sources::comments::comment_platform(&key),
                tingyu_sources::comments::CommentPlatform::Unsupported
            )
        {
            let label = format!("comments:{key}:{id_trim}");
            let (items, has_more) = within_budget(
                budget,
                &label,
                tingyu_sources::comments::fetch_comments(&self.ctx, &key, id_trim, limit, offset),
            )
            .await?;
            return Ok((items, has_more));
        }

        let sid = if matches!(key.as_str(), "wy" | "netease") && !id_trim.is_empty() {
            id_trim.to_string()
        } else {
            let name = name.trim();
            let singer = singer.trim();
            if name.is_empty() && singer.is_empty() {
                return Err(OnlineError::validation("缺少歌曲 id 或歌名，无法获取评论"));
            }
            let keyword = match (name.is_empty(), singer.is_empty()) {
                (false, false) => format!("{name} {singer}"),
                (false, true) => name.to_string(),
                (true, false) => singer.to_string(),
                (true, true) => unreachable!(),
            };
            // 网易云搜索硬限制 60 字（超了直接 `q is too long`）。歌名+歌手拼起来
            // 经常超长，这里按字符截断，保证评论兜底能发出请求。
            let keyword: String = keyword.chars().take(60).collect();
            let keyword = keyword.trim().to_string();
            let req = SearchRequest::new(&keyword)
                .with_sources([tingyu_sources::KEY_WY])
                .with_limit(5)
                .with_prefer(tingyu_sources::KEY_WY);
            let outcome = search::collect(&self.ctx, &self.registry, &req).await?;
            outcome
                .items
                .iter()
                .find(|it| {
                    it.source.eq_ignore_ascii_case(tingyu_sources::KEY_WY)
                        && !it.id.trim().is_empty()
                })
                .map(|it| it.id.trim().to_string())
                .ok_or_else(|| OnlineError::not_found("未找到可用的网易云歌曲，无法获取评论"))?
        };

        let label = format!("comments:wy:{sid}");
        let (items, has_more) = within_budget(
            budget,
            &label,
            tingyu_sources::comments::fetch_comments(
                &self.ctx,
                tingyu_sources::KEY_WY,
                &sid,
                limit,
                offset,
            ),
        )
        .await?;
        Ok((items, has_more))
    }
}

/// 源名归一成内部短 key（`wy`/`kw`/`kg`/`tx`/`mg`）；认不出时原样小写返回。
fn source_key(raw: &str) -> String {
    tingyu_sources::normalize_source(raw)
        .map(str::to_string)
        .unwrap_or_else(|| raw.trim().to_ascii_lowercase())
}

/// 源 key → 展示名（跨源兜底的 `note` 文案用）。
fn source_label(key: &str) -> &'static str {
    match key.trim().to_ascii_lowercase().as_str() {
        "wy" | "netease" => "网易云",
        "kw" | "kuwo" => "酷我",
        "kg" | "kugou" => "酷狗",
        "tx" | "qq" | "tencent" => "QQ 音乐",
        "mg" | "migu" => "咪咕",
        "qs" | "soda" => "汽水音乐",
        _ => "其它源",
    }
}

/// 跨源候选的匹配分：标题必须对得上（归一化相等，或一方包含另一方），
/// 歌手不沾边时降权（避免换到同名不同人的翻唱）。不够像的返回 `None`。
fn cross_match_score(item: &Item, name: &str, singer: &str) -> Option<f64> {
    let nq = matching::norm_match(name);
    if nq.is_empty() {
        return None;
    }
    let nt = matching::norm_match(&item.name);
    let core = matching::title_core(&item.name);
    let variant_ok = variant_title_match(name, &item.name);
    let title_hit = nt == nq || core == nq || core.contains(&nq) || nt.contains(&nq) || variant_ok;
    if !title_hit {
        return None;
    }
    let cand = matching::Candidate::new(item.clone());
    let mut score = matching::score_inner(&cand, &nq, MatchMode::Smart).unwrap_or(0.0);
    // 标题一字不差（不带任何括号注释）比「主干相同」更贴近原曲。
    if nt == nq {
        score += 0.15;
    }
    if let Some(same_singer) = match_singer(&item.singer, singer) {
        if same_singer {
            score += 0.1;
        } else {
            score -= 0.5;
        }
    }
    // 同名的 DJ 版 / 伴奏 / 现场 / 翻唱 / 加速降调之类是另一个版本：
    // 换源时优先拿原曲，这些排到后面（歌手也不对时基本被筛掉）。
    if is_variant_name(&item.name) || is_variant_name(&item.singer) {
        score -= 0.35;
    }
    // 请求本身就是版本曲（DJ/弹鼓/0.8x…）：标题（含版本词）对得上即通过。
    // 歌手署名不一致是常态（DJ 版署 DJ 名、0.8x 版署搬运者），不再用歌手扣分
    // 把它压到门槛下；给一个保底分，仍低于同名同歌手的候选，只作兜底。
    if variant_ok {
        let floor = if nt == nq { 0.6 } else { 0.5 };
        if score < floor {
            score = floor;
        }
    }
    if score < 0.25 {
        return None;
    }
    Some(score)
}

/// 候选歌手是否就是请求里的那位歌手。
///
/// 请求没写歌手时返回 `None`（无从比较）；否则返回 `Some(是否同一人)`。
/// 多歌手字段（「周杰伦、方文山」）按包含 / 覆盖率判定。
fn match_singer(cand: &str, want: &str) -> Option<bool> {
    let ns = matching::norm_match(want);
    if ns.is_empty() {
        return None;
    }
    let cs = matching::norm_match(cand);
    let same = !cs.is_empty()
        && (cs.contains(&ns)
            || ns.contains(&cs)
            || matching::char_coverage(&ns, &cs) >= 0.6
            || matching::char_coverage(&cs, &ns) >= 0.6);
    Some(same)
}

/// 跨源兜底的提示文案：区分「取到原唱版本」与「只取到别歌手的版本」。
fn cross_note(orig_key: &str, key: &str, singer: &str, same_singer: bool) -> String {
    let who = singer.trim();
    if same_singer {
        if key == orig_key {
            format!(
                "{}原曲未取到，已换用同平台另一版本",
                source_label(orig_key)
            )
        } else {
            format!(
                "{}未取到，已从{}换源（原唱版本）",
                source_label(orig_key),
                source_label(key)
            )
        }
    } else if key == orig_key {
        let who = if who.is_empty() {
            "其他歌手".to_string()
        } else {
            format!("{} 的", who)
        };
        format!(
            "{}原曲未取到，已换用同平台{}版本",
            source_label(orig_key),
            who
        )
    } else {
        let who = if who.is_empty() {
            String::new()
        } else {
            format!("（{}）", who)
        };
        format!(
            "{}未取到，已从{}换源{}",
            source_label(orig_key),
            source_label(key),
            who
        )
    }
}

/// 两段时长是否视为同一段录音（允许 3 秒误差；任何一方未知都算对不上）。
fn duration_close(a: i64, b: i64) -> bool {
    a > 0 && b > 0 && (a - b).abs() <= 3
}

/// 歌名里带「版本修饰」：DJ / remix / 伴奏 / 现场 / 翻唱 / 加速降调…
fn is_variant_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    const WORDS: [&str; 26] = [
        "dj", "remix", "伴奏", "纯音乐", "现场", "live", "翻唱", "cover", "加速", "降速",
        "降调", "升调", "慢摇", "铃声", "弹鼓", "咚鼓", "0.8x", "0.9x", "1.1x", "1.2x",
        "speed up", "sped up", "slowed", "nightcore", "8d", "串烧",
    ];
    // 「…版」（戏曲版 / 女声版 / Live版 / 钢琴版…）同样是另一个版本。
    n.contains('版') || WORDS.iter().any(|w| n.contains(w))
}

/// 请求歌名本身是版本曲（DJ/弹鼓/0.8x/Remix/伴奏…）时，候选标题是否对得上：
/// 归一化后完全一致（含版本词），或去掉括号注释后的主干一致且候选同样带版本词。
///
/// 例：请求「卜卦 (DJ弹鼓)」↔ 候选「卜卦 (DJ弹鼓版)」/「卜卦 (DJ版)」/「卜卦 (弹鼓)」
/// 都算对得上；候选只是裸歌名「卜卦」时交给正常的同名规则处理。
fn variant_title_match(req_name: &str, cand_name: &str) -> bool {
    if !is_variant_name(req_name) {
        return false;
    }
    let nq = matching::norm_match(req_name);
    let nt = matching::norm_match(cand_name);
    if nq.is_empty() || nt.is_empty() {
        return false;
    }
    if nt == nq {
        return true;
    }
    let cq = matching::title_core(req_name);
    let ct = matching::title_core(cand_name);
    !cq.is_empty() && cq == ct && is_variant_name(cand_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Ctx {
        Ctx::new(tingyu_sources::Config::from_env()).expect("ctx")
    }

    fn resolver() -> Resolver {
        let c = ctx();
        let reg = Arc::new(Registry::new(&c).expect("registry"));
        Resolver::new(c, reg)
    }

    #[test]
    fn auto_and_stream_keep_lx_cheap_path() {
        assert!(lx_cheap_eligible("auto", false, 4));
        assert!(lx_cheap_eligible("", false, 4));
        assert!(lx_cheap_eligible("default", false, 4));
        assert!(lx_cheap_eligible("best", false, 4));
        assert!(!lx_cheap_eligible("320k", false, 4));
        assert!(!lx_cheap_eligible("flac", false, 4));
        assert!(!lx_cheap_eligible("auto", true, 4), "top_only 只有一次机会");
        assert!(!lx_cheap_eligible("auto", false, 0));

        let streaming = PlayRequest::new("wy", "1", "x")
            .with_quality("auto")
            .with_stream(true);
        assert!(
            lx_cheap_eligible(&streaming.quality, streaming.lx_policy.top_only, 4),
            "播放链路 stream=true 且 auto 时仍走廉价快试"
        );
        let plain = PlayRequest::new("wy", "1", "x").with_quality("auto");
        assert_ne!(
            streaming.mode_bits(),
            plain.mode_bits(),
            "stream 必须进缓存键，防止试听与下载共享 play_memo"
        );
    }

    #[test]
    fn quality_mapping() {
        assert_eq!(quality_of("flac"), Quality::Lossless);
        assert_eq!(quality_of(" 320K "), Quality::K320);
        assert_eq!(quality_of("128k"), Quality::K128);
        assert_eq!(quality_of(""), Quality::Auto);
        assert_eq!(quality_of("随便"), Quality::Auto);
    }

    #[test]
    fn quality_label_thresholds() {
        assert_eq!(quality_label(0), "");
        assert_eq!(quality_label(1_000_000), "flac");
        assert_eq!(quality_label(320_000), "320k");
        assert_eq!(quality_label(192_000), "192k");
        assert_eq!(quality_label(128_000), "128k");
        assert_eq!(quality_label(64_000), "64k");
    }

    #[test]
    fn quality_tiers_rank_lossless_over_low_bitrate() {
        let low = Playable {
            quality: "128k".into(),
            ext: "mp3".into(),
            ..Default::default()
        };
        let mid = Playable {
            quality: "320k".into(),
            ext: "mp3".into(),
            ..Default::default()
        };
        let lossless = Playable {
            quality: String::new(),
            ext: "flac".into(),
            ..Default::default()
        };
        assert!(playable_quality_tier(&low) < 2);
        assert_eq!(playable_quality_tier(&mid), 2);
        assert_eq!(playable_quality_tier(&lossless), 3);
        let measured_320 = Playable {
            quality: "128k".into(), // 旧标签不可信，以实测码率为准
            ext: "mp3".into(),
            bitrate: 320,
            ..Default::default()
        };
        let measured_low = Playable {
            quality: "flac".into(),
            ext: "mp3".into(),
            bitrate: 128,
            ..Default::default()
        };
        assert_eq!(playable_quality_tier(&measured_320), 2);
        assert_eq!(playable_quality_tier(&measured_low), 0);
        assert!(better_playable(&measured_320, &measured_low));
        let mut higher_bitrate = measured_320.clone();
        higher_bitrate.bitrate = 300;
        assert!(better_playable(&measured_320, &higher_bitrate));
        assert!(!better_playable(&higher_bitrate, &measured_320));
        let item = Item {
            quality: Some("320k".into()),
            ext: "mp3".into(),
            ..Default::default()
        };
        assert_eq!(item_quality_tier(&item), 2);
        let flac_item = Item {
            quality: Some("128k".into()),
            ext: "flac".into(),
            ..Default::default()
        };
        assert_eq!(item_quality_tier(&flac_item), 3);
    }

    #[test]
    fn request_builders() {
        let r = PlayRequest::new("wy", "42", "歌")
            .with_singer("某人")
            .with_album("专辑")
            .with_duration(200)
            .with_quality("flac")
            .lx_only(true);
        assert_eq!(r.singer, "某人");
        assert_eq!(r.duration, 200);
        assert!(r.lx_only);
        assert!(!r.is_empty());
        assert!(PlayRequest::new("", "42", "歌").is_empty());
        assert!(PlayRequest::new("wy", "  ", "歌").is_empty());
    }

    #[test]
    fn cooldown_roundtrip() {
        let r = resolver().with_cooldown_ttl(Duration::from_millis(40));
        assert!(!r.cooling("wy"));
        r.cool_down("wy");
        assert!(r.cooling("wy"));
        assert_eq!(r.cooling_sources(), vec!["wy".to_string()]);
        std::thread::sleep(Duration::from_millis(60));
        assert!(!r.cooling("wy"), "过了 TTL 自动解除");
        assert!(r.cooling_sources().is_empty());
        r.cool_down("kw");
        r.clear_cooldown("kw");
        assert!(!r.cooling("kw"));
    }

    #[tokio::test]
    async fn empty_request_is_validation_error() {
        let r = resolver();
        let b = Budget::new(Duration::from_secs(1));
        let err = r.play(&PlayRequest::default(), &b).await.unwrap_err();
        assert_eq!(err.kind(), ErrKind::Validation);
    }

    #[tokio::test]
    async fn unknown_source_is_not_found() {
        let r = resolver();
        let b = Budget::new(Duration::from_secs(1));
        let req = PlayRequest::new("nosuch", "1", "x");
        let err = r.play_native(&req, &b).await.unwrap_err();
        assert_eq!(err.kind(), ErrKind::NotFound);
    }

    #[tokio::test]
    async fn lx_only_without_lx_is_unsupported() {
        let r = resolver();
        let b = Budget::new(Duration::from_secs(1));
        let req = PlayRequest::new("wy", "1", "x").lx_only(true);
        let err = r.play(&req, &b).await.unwrap_err();
        assert_eq!(err.kind(), ErrKind::Unsupported);
    }

    #[tokio::test]
    async fn cooling_source_skips_native() {
        let r = resolver().with_cooldown_ttl(Duration::from_secs(60));
        r.cool_down("wy");
        let b = Budget::new(Duration::from_secs(1));
        let req = PlayRequest::new("wy", "1", "x");
        let err = r.play(&req, &b).await.unwrap_err();
        // 没装自定义源 → 直接告诉用户「刚失败过」，不打网络
        assert_eq!(err.kind(), ErrKind::Network);
        assert!(err.message().contains("稍后再试"));
    }

    #[test]
    fn playable_helpers() {
        let mut p = Playable::default();
        assert!(p.is_empty());
        p.url = "https://x/y.mp3".into();
        p.headers = vec![("Referer".into(), "https://x".into())];
        assert!(!p.is_empty());
        assert_eq!(p.download_headers().len(), 1);
    }

    fn sample_playable() -> Playable {
        Playable {
            source: "wy".into(),
            id: "42".into(),
            name: "歌".into(),
            singer: "某人".into(),
            album: "专辑".into(),
            url: "https://m10.music.126.net/a.mp3".into(),
            quality: "320k".into(),
            ext: "mp3".into(),
            bitrate: 320,
            size: 1024,
            script: "星海音乐源".into(),
            direct: true,
            headers: vec![],
            fallback: false,
            note: String::new(),
            lx_error: String::new(),
        }
    }

    /// 整首结果 15 分钟记忆：seed 之后 play 直接秒回，不打网络、不碰自定义源。
    #[tokio::test]
    async fn play_hits_memo_before_any_source() {
        let r = resolver();
        let (src, id, q, lx) =
            r.memo_key(&PlayRequest::new("wy", "42", "歌").with_quality("320k"));
        r.memo_put(&src, &id, &q, lx, &sample_playable());
        let b = Budget::new(Duration::from_secs(1));
        let p = r
            .play(&PlayRequest::new("wy", "42", "歌").with_quality("320k"), &b)
            .await
            .expect("应命中记忆");
        assert_eq!(p.url, sample_playable().url);
        assert_eq!(r.memo_len(), 1);
    }

    /// 别名归一 + 音质兜底：auto 记住的直链，128k 试听请求也能命中（反之亦然）。
    #[tokio::test]
    async fn memo_normalizes_source_alias_and_quality() {
        let r = resolver();
        let (src, id, q, mode) =
            r.memo_key(&PlayRequest::new("netease", "42", "歌").with_quality("auto"));
        assert_eq!(mode, 0);
        assert_eq!((src.as_str(), id.as_str(), q.as_str()), ("wy", "42", "auto"));
        r.memo_put("wy", "42", "auto", 0, &sample_playable());
        assert!(
            r.memo_get("wy", "42", "128k", 0).is_none(),
            "128k 请求不能复用 auto 记住的直链"
        );
        assert!(
            r.memo_get("wy", "42", "flac", 0).is_none(),
            "flac 请求不能复用 auto 记住的直链"
        );
        assert!(r.memo_get("wy", "42", "auto", 0).is_some());
        assert!(r.memo_get("wy", "99", "128k", 0).is_none());
        assert!(
            r.memo_get("wy", "42", "auto", 1).is_none(),
            "lx_only 的结果与普通结果不共享记忆"
        );
        // 空 Playable 不写记忆
        r.memo_put("wy", "7", "auto", 0, &Playable::default());
        assert_eq!(r.memo_len(), 1);
    }

    /// lx_only 隔离：普通播放缓存的（原生）结果，不能被「只用自定义源」的请求复用。
    #[tokio::test]
    async fn memo_does_not_leak_between_lx_only_modes() {
        let r = resolver();
        let normal = PlayRequest::new("wy", "888", "歌").with_quality("320k");
        let lx_req = normal.clone().lx_only(true);

        let p = r
            .play_via(&normal, || async {
                Ok(Playable {
                    script: String::new(),
                    direct: false,
                    ..sample_playable()
                })
            })
            .await
            .expect("普通播放");
        assert!(!p.direct);
        // lx_only=true 不得命中上一份缓存：这里不装 LxEngine，走真实 play 会报
        // Unsupported（没有自定义源），证明没有复用普通结果。
        let b = Budget::new(Duration::from_secs(1));
        let err = r.play(&lx_req, &b).await.unwrap_err();
        assert_eq!(err.kind(), ErrKind::Unsupported, "{err}");
        // 而普通请求仍然命中记忆
        let again = r
            .play(&normal, &b)
            .await
            .expect("普通请求命中记忆");
        assert_eq!(again.url, sample_playable().url);
    }

    /// 同一首（同源同 id 同音质）并发请求只解析一次；之后的请求直接命中记忆。
    #[tokio::test]
    async fn concurrent_play_resolves_once_and_then_memoizes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let r = Arc::new(resolver());
        let calls = Arc::new(AtomicUsize::new(0));
        let req = PlayRequest::new("wy", "777", "并发").with_quality("320k");

        let mk = |calls: Arc<AtomicUsize>| {
            move || {
                calls.fetch_add(1, Ordering::SeqCst);
                async {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    Ok(sample_playable())
                }
            }
        };

        let (a, b) = tokio::join!(
            r.play_via(&req, mk(calls.clone())),
            r.play_via(&req, mk(calls.clone()))
        );
        assert_eq!(a.unwrap().url, sample_playable().url);
        assert_eq!(b.unwrap().url, sample_playable().url);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "并发同曲只应解析一次");
        assert_eq!(r.in_flight(), 0);

        let third = r
            .play_via(&req, mk(calls.clone()))
            .await
            .expect("第三次应走记忆");
        assert_eq!(third.url, sample_playable().url);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "命中记忆后不再打上游");
    }

    fn item(name: &str, singer: &str, source: &str) -> Item {
        Item {
            source: source.to_string(),
            id: "1".to_string(),
            name: name.to_string(),
            singer: singer.to_string(),
            ..Default::default()
        }
    }

    /// 跨源候选匹配：同名同歌手得分最高；同名不同人降权；不同名直接不要。
    #[test]
    fn cross_match_score_prefers_same_title_and_singer() {
        let same = cross_match_score(&item("探故知", "吉泽树", "kuwo"), "探故知", "吉泽树")
            .expect("同名同歌手应命中");
        let other_singer = cross_match_score(&item("探故知", "别人", "kugou"), "探故知", "吉泽树")
            .expect("同名不同人仍可候选但分数更低");
        assert!(same > other_singer, "{same} 应大于 {other_singer}");
        assert!(cross_match_score(&item("完全不同的歌", "吉泽树", "qq"), "探故知", "吉泽树").is_none());
        assert!(cross_match_score(&item("探故知 (Live版)", "吉泽树", "qq"), "探故知", "吉泽树").is_some());
        // 同名不同人 + DJ/伴奏版：换源时不该拿它冒充原曲
        assert!(cross_match_score(&item("探故知 (DJ版)", "别人", "kugou"), "探故知", "吉泽树").is_none());
        let dj_same = cross_match_score(&item("探故知 (DJ版)", "吉泽树", "kugou"), "探故知", "吉泽树")
            .expect("同歌手的版本仍可候选");
        assert!(same > dj_same, "{same} 应大于 {dj_same}");
    }

    /// 版本曲（DJ/弹鼓/0.8x…）跨源匹配：请求本身带版本词时，标题（含版本词）
    /// 对得上即通过，即使各源歌手署名不同（DJ 版常署 DJ 名而非原唱）。
    #[test]
    fn cross_match_score_accepts_variant_title_with_different_artist() {
        let req = "卜卦 (DJ弹鼓)";
        let exact = cross_match_score(&item("卜卦 (DJ弹鼓)", "DJ阿远", "kuwo"), req, "陈瑞")
            .expect("同名同版本、歌手署名不同应可候选");
        assert!(exact >= 0.5, "{exact}");
        let edition = cross_match_score(&item("卜卦 (DJ弹鼓版)", "DJ阿远", "kugou"), req, "陈瑞")
            .expect("版本词写法差一个「版」应可候选");
        assert!(edition >= 0.5, "{edition}");
        let other_dj = cross_match_score(&item("卜卦 (DJ版)", "别人", "qq"), req, "陈瑞")
            .expect("同主干的版本曲应可候选");
        assert!(other_dj >= 0.5, "{other_dj}");
        // 同名同歌手仍排在最前
        let same_singer = cross_match_score(&item("卜卦 (DJ弹鼓)", "陈瑞", "kuwo"), req, "陈瑞")
            .expect("同名同歌手应命中");
        assert!(same_singer > exact, "{same_singer} 应大于 {exact}");
        // 裸歌名（无版本词）与无关歌曲仍不冒充版本曲
        assert!(cross_match_score(&item("卜卦", "别人", "qq"), req, "陈瑞").is_none());
        assert!(cross_match_score(&item("另一首歌 (DJ弹鼓)", "别人", "qq"), req, "陈瑞").is_none());
        // 非版本请求维持原有严格规则：别家歌手的 DJ 版不能冒充原曲
        assert!(
            cross_match_score(&item("探故知 (DJ版)", "别人", "kugou"), "探故知", "吉泽树").is_none()
        );
        // 0.8x 版本同样放宽
        assert!(
            cross_match_score(&item("晴天 (0.8x)", "慢放君", "kw"), "晴天 (0.8x)", "周杰伦")
                .is_some()
        );
    }

    /// 「只走自定义源」且没装自定义源：直接返回原错误，不发起跨源搜索。
    #[tokio::test]
    async fn lx_only_without_engine_skips_cross_source() {
        let r = resolver();
        let mut req = PlayRequest::new("wy", "42", "探故知");
        req.singer = "吉泽树".to_string();
        req.lx_only = true;
        let b = Budget::new(Duration::from_secs(2));
        let err = r.play(&req, &b).await.unwrap_err();
        assert_eq!(err.kind(), ErrKind::Unsupported, "{err}");
        assert!(!err.message().contains("跨源"), "{err}");
    }

    /// 假源：`fail_resolve` 时 resolve 必失败；search 返回固定命中（用于跨源兜底）。
    struct FakeSource {
        key: &'static str,
        fail_resolve: bool,
        hits: Vec<tingyu_sources::Song>,
    }

    /// 记录原生解析收到的质量档位，验证 stream 自动档/下载自动档的差异。
    struct QualityEchoSource {
        seen: Arc<std::sync::Mutex<Vec<tingyu_sources::quality::Quality>>>,
    }

    impl tingyu_sources::Source for QualityEchoSource {
        fn key(&self) -> &'static str {
            "wy"
        }
        fn label(&self) -> &'static str {
            "wy"
        }
        fn search<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _keyword: &'a str,
            _limit: usize,
        ) -> tingyu_sources::BoxFut<
            'a,
            std::result::Result<Vec<tingyu_sources::Song>, tingyu_sources::SourceError>,
        > {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn resolve<'a>(
            &'a self,
            _ctx: &'a Ctx,
            req: ResolveRequest<'a>,
        ) -> tingyu_sources::BoxFut<
            'a,
            std::result::Result<tingyu_sources::Song, tingyu_sources::SourceError>,
        > {
            self.seen.lock().unwrap().push(req.quality);
            let id = req.id.to_string();
            let name = req.name.to_string();
            Box::pin(async move {
                Ok(tingyu_sources::Song {
                    source: "wy".to_string(),
                    id,
                    name,
                    download_url: "https://example.invalid/a.mp3".to_string(),
                    ext: "mp3".to_string(),
                    bitrate: 320_000,
                    ..Default::default()
                })
            })
        }
    }

    /// 试听与下载链路的自动音质都优先取无损（由源再按 320k/128k 降级）。
    #[tokio::test]
    async fn auto_quality_requests_lossless_for_stream_and_download() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let src: Arc<dyn tingyu_sources::Source> = Arc::new(QualityEchoSource {
            seen: seen.clone(),
        });
        let r = Resolver::new(ctx(), Arc::new(Registry::with_sources(vec![src])));
        let b = Budget::new(Duration::from_secs(5));

        let stream_req = PlayRequest::new("wy", "1", "歌")
            .with_quality("auto")
            .with_stream(true);
        r.play_native(&stream_req, &b).await.expect("试听取链");
        let download_req = PlayRequest::new("wy", "2", "歌")
            .with_quality("auto")
            .with_stream(false);
        r.play_native(&download_req, &b).await.expect("下载取链");

        let got = seen.lock().unwrap().clone();
        assert_eq!(
            got[0],
            tingyu_sources::quality::Quality::Lossless,
            "试听自动档优先按无损取"
        );
        assert_eq!(
            got[1],
            tingyu_sources::quality::Quality::Lossless,
            "下载自动档同样优先按无损取"
        );
    }

    impl tingyu_sources::Source for FakeSource {
        fn key(&self) -> &'static str {
            self.key
        }
        fn label(&self) -> &'static str {
            self.key
        }
        fn search<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _keyword: &'a str,
            _limit: usize,
        ) -> tingyu_sources::BoxFut<
            'a,
            std::result::Result<Vec<tingyu_sources::Song>, tingyu_sources::SourceError>,
        > {
            let hits = self.hits.clone();
            Box::pin(async move { Ok(hits) })
        }
        fn resolve<'a>(
            &'a self,
            _ctx: &'a Ctx,
            req: ResolveRequest<'a>,
        ) -> tingyu_sources::BoxFut<
            'a,
            std::result::Result<tingyu_sources::Song, tingyu_sources::SourceError>,
        > {
            let fail = self.fail_resolve;
            let id = req.id.to_string();
            let hits = self.hits.clone();
            Box::pin(async move {
                if fail {
                    return Err(tingyu_sources::SourceError::http("模拟主源取链失败"));
                }
                let mut s = hits
                    .into_iter()
                    .next()
                    .ok_or_else(|| tingyu_sources::SourceError::not_found("没有这首歌"))?;
                if !id.is_empty() {
                    s.id = id;
                }
                Ok(s)
            })
        }
    }

    /// 主源（原生 + LX 脚本）全失败后，按歌名 + 歌手跨源搜同曲并取到链。
    #[tokio::test]
    async fn play_falls_back_to_other_source_when_primary_fails() {
        let c = ctx();
        let wy: Arc<dyn tingyu_sources::Source> = Arc::new(FakeSource {
            key: "wy",
            fail_resolve: true,
            hits: vec![],
        });
        let kw: Arc<dyn tingyu_sources::Source> = Arc::new(FakeSource {
            key: "kw",
            fail_resolve: false,
            hits: vec![tingyu_sources::Song {
                source: "kw".to_string(),
                id: "777".to_string(),
                name: "探故知".to_string(),
                singer: "吉泽树".to_string(),
                download_url: "https://example.invalid/a.mp3".to_string(),
                ext: "mp3".to_string(),
                bitrate: 320_000,
                duration_s: Some(332),
                ..Default::default()
            }],
        });
        let reg = Arc::new(Registry::with_sources(vec![wy, kw]));
        let r = Resolver::new(c, reg);
        let mut req = PlayRequest::new("wy", "2613724903", "探故知");
        req.singer = "吉泽树".to_string();
        req.duration = 332;
        let b = Budget::new(Duration::from_secs(10));
        let p = r.play(&req, &b).await.expect("应跨源兜底成功");
        assert!(p.fallback, "{p:?}");
        assert_eq!(p.source, "kw");
        assert_eq!(p.url, "https://example.invalid/a.mp3");
        assert!(p.note.contains("换源"), "{}", p.note);
        // 兜底结果写进主源键的记忆：再播一次直接命中（不再搜索/取链）。
        let again = r.play(&req, &b).await.expect("第二次应命中记忆");
        assert_eq!(again.url, "https://example.invalid/a.mp3");
        assert!(again.fallback);
        // 实际取链结果按原始 `source:id` 记住：歌词等后续查询跟着换源后的那一版走。
        let recent = r
            .recent_play("wy", "2613724903")
            .expect("跨源兜底后应记住实际播放版本");
        assert_eq!(recent.source, "kw");
        assert_eq!(recent.id, "777");
        assert_eq!(recent.name, "探故知");
        assert_eq!(recent.singer, "吉泽树");
        assert!(r.recent_play("wy", "不存在").is_none());
    }

    /// 假源：按搜索关键词返回不同命中，取链按 id 找对应歌曲。
    struct KeywordFakeSource {
        key: &'static str,
        by_kw: Vec<(&'static str, Vec<tingyu_sources::Song>)>,
    }

    impl tingyu_sources::Source for KeywordFakeSource {
        fn key(&self) -> &'static str {
            self.key
        }
        fn label(&self) -> &'static str {
            self.key
        }
        fn search<'a>(
            &'a self,
            _ctx: &'a Ctx,
            keyword: &'a str,
            _limit: usize,
        ) -> tingyu_sources::BoxFut<
            'a,
            std::result::Result<Vec<tingyu_sources::Song>, tingyu_sources::SourceError>,
        > {
            let hit = self
                .by_kw
                .iter()
                .find(|(k, _)| *k == keyword)
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            Box::pin(async move { Ok(hit) })
        }
        fn resolve<'a>(
            &'a self,
            _ctx: &'a Ctx,
            req: ResolveRequest<'a>,
        ) -> tingyu_sources::BoxFut<
            'a,
            std::result::Result<tingyu_sources::Song, tingyu_sources::SourceError>,
        > {
            let id = req.id.to_string();
            let song = self
                .by_kw
                .iter()
                .flat_map(|(_, v)| v.iter())
                .find(|s| s.id == id)
                .cloned();
            Box::pin(async move {
                let mut s = song
                    .ok_or_else(|| tingyu_sources::SourceError::not_found("没有这首歌"))?;
                s.download_url = format!("https://example.invalid/{}.mp3", s.id);
                Ok(s)
            })
        }
    }

    fn song(id: &str, name: &str, singer: &str) -> tingyu_sources::Song {
        tingyu_sources::Song {
            source: "kg".to_string(),
            id: id.to_string(),
            name: name.to_string(),
            singer: singer.to_string(),
            ext: "mp3".to_string(),
            bitrate: 320_000,
            duration_s: Some(269),
            ..Default::default()
        }
    }

    /// 跨源兜底同时搜「歌名 歌手」与「歌名」：原唱版本优先于翻唱版本。
    #[tokio::test]
    async fn cross_source_prefers_original_artist_over_cover() {
        let c = ctx();
        let wy: Arc<dyn tingyu_sources::Source> = Arc::new(FakeSource {
            key: "wy",
            fail_resolve: true,
            hits: vec![],
        });
        let kg: Arc<dyn tingyu_sources::Source> = Arc::new(KeywordFakeSource {
            key: "kg",
            by_kw: vec![
                ("晴天 周杰伦", vec![song("orig", "晴天", "周杰伦")]),
                ("晴天", vec![song("cover", "晴天", "杨乐")]),
            ],
        });
        let reg = Arc::new(Registry::with_sources(vec![wy, kg]));
        let r = Resolver::new(c, reg);
        let mut req = PlayRequest::new("wy", "186016", "晴天");
        req.singer = "周杰伦".to_string();
        let b = Budget::new(Duration::from_secs(10));
        let p = r.play(&req, &b).await.expect("应跨源兜底成功");
        assert_eq!(p.id, "orig", "应优先取原唱歌手版本：{p:?}");
        assert_eq!(p.singer, "周杰伦");
        assert!(p.note.contains("原唱版本"), "{}", p.note);
    }

    /// 只有别的歌手版本、且时长对不上时：丢掉候选，不拿别人的歌冒充原唱。
    #[tokio::test]
    async fn cross_source_skips_other_artist_versions() {
        let c = ctx();
        let wy: Arc<dyn tingyu_sources::Source> = Arc::new(FakeSource {
            key: "wy",
            fail_resolve: true,
            hits: vec![],
        });
        let kg: Arc<dyn tingyu_sources::Source> = Arc::new(KeywordFakeSource {
            key: "kg",
            by_kw: vec![("晴天", vec![song("cover", "晴天", "杨乐")])],
        });
        let reg = Arc::new(Registry::with_sources(vec![wy, kg]));
        let r = Resolver::new(c, reg);
        let mut req = PlayRequest::new("wy", "186016", "晴天");
        req.singer = "周杰伦".to_string();
        req.duration = 300;
        let b = Budget::new(Duration::from_secs(10));
        let err = r.play(&req, &b).await.expect_err("别的歌手的晴天不能自动顶上");
        assert!(err.message().contains("跨源"), "{err}");
    }

    /// 歌手字段写法不同（别名条目）时：歌名一字不差 + 非版本变体 + 时长对得上，才允许兜底。
    #[tokio::test]
    async fn cross_source_accepts_alias_artist_when_title_and_duration_match() {
        let c = ctx();
        let wy: Arc<dyn tingyu_sources::Source> = Arc::new(FakeSource {
            key: "wy",
            fail_resolve: true,
            hits: vec![],
        });
        let kg: Arc<dyn tingyu_sources::Source> = Arc::new(KeywordFakeSource {
            key: "kg",
            by_kw: vec![("晴天", vec![song("alias", "晴天", "杨乐")])],
        });
        let reg = Arc::new(Registry::with_sources(vec![wy, kg]));
        let r = Resolver::new(c, reg);
        let mut req = PlayRequest::new("wy", "186016", "晴天");
        req.singer = "周杰伦".to_string();
        req.duration = 269; // song() 默认时长
        let b = Budget::new(Duration::from_secs(10));
        let p = r.play(&req, &b).await.expect("时长与歌名都对得上应可兜底");
        assert_eq!(p.id, "alias");
        assert!(p.note.contains("杨乐"), "{}", p.note);
    }

    /// 跨源兜底：请求是版本曲「卜卦 (DJ弹鼓)」时，其它源只搜到署名不同的同版本曲
    /// 也应取到链，而不是报「跨源没有匹配到同一首歌」。
    #[tokio::test]
    async fn cross_source_accepts_variant_title_with_different_artist() {
        let c = ctx();
        let wy: Arc<dyn tingyu_sources::Source> = Arc::new(FakeSource {
            key: "wy",
            fail_resolve: true,
            hits: vec![],
        });
        let kg: Arc<dyn tingyu_sources::Source> = Arc::new(KeywordFakeSource {
            key: "kg",
            by_kw: vec![
                ("卜卦 (DJ弹鼓) 陈瑞", vec![]),
                (
                    "卜卦 (DJ弹鼓)",
                    vec![
                        song("unrelated", "另一首歌 (DJ弹鼓)", "别人"),
                        song("dj", "卜卦 (DJ弹鼓版)", "DJ阿远"),
                    ],
                ),
            ],
        });
        let reg = Arc::new(Registry::with_sources(vec![wy, kg]));
        let r = Resolver::new(c, reg);
        let mut req = PlayRequest::new("wy", "186016", "卜卦 (DJ弹鼓)");
        req.singer = "陈瑞".to_string();
        req.duration = 200;
        let b = Budget::new(Duration::from_secs(10));
        let p = r.play(&req, &b).await.expect("版本曲应可跨源兜底");
        assert_eq!(p.id, "dj", "应命中同版本曲而非无关歌曲：{p:?}");
        assert!(p.fallback);
    }

    /// 预热：完整取链并写入 play_memo；再次预热命中记忆零网络；真正播放命中时记 hit。
    #[tokio::test]
    async fn warm_writes_memo_and_play_counts_hit() {
        let c = ctx();
        let wy: Arc<dyn tingyu_sources::Source> = Arc::new(FakeSource {
            key: "wy",
            fail_resolve: false,
            hits: vec![tingyu_sources::Song {
                source: "wy".to_string(),
                id: "42".to_string(),
                name: "探故知".to_string(),
                singer: "吉泽树".to_string(),
                download_url: "https://example.invalid/a.mp3".to_string(),
                ext: "mp3".to_string(),
                bitrate: 320_000,
                duration_s: Some(332),
                ..Default::default()
            }],
        });
        let r = Resolver::new(c, Arc::new(Registry::with_sources(vec![wy])));
        let req = PlayRequest::new("wy", "42", "探故知").with_duration(332);
        let b = Budget::new(Duration::from_secs(5));

        let p = r.warm(&req, &b).await.expect("预热应成功");
        assert_eq!(p.url, "https://example.invalid/a.mp3");
        assert_eq!(r.memo_len(), 1, "预热结果要写进 play_memo");
        assert!(r.is_warmed("wy", "42"));
        let s = r.warm_stats();
        assert_eq!((s.planned, s.warmed, s.failed, s.hit), (0, 1, 0, 0));

        // 再次预热：命中记忆，不再取链，warmed 再 +1。
        let p2 = r.warm(&req, &b).await.expect("第二次预热命中记忆");
        assert_eq!(p2.url, p.url);
        assert_eq!(r.warm_stats().warmed, 2);

        // 真正播放：命中预热记忆 → hit+1，并从已预热集合移除。
        let played = r.play(&req, &b).await.expect("播放应命中记忆");
        assert_eq!(played.url, p.url);
        let s = r.warm_stats();
        assert_eq!(s.hit, 1, "命中率 {:.2}", s.hit_rate());
        assert!(!r.is_warmed("wy", "42"), "命中后移出预热集合");

        // 预热失败：计入 failed，不污染 play_memo。
        let bad = PlayRequest::new("nosuch", "1", "x");
        let err = r.warm(&bad, &b).await.unwrap_err();
        assert_eq!(err.kind(), ErrKind::Unsupported);
        assert_eq!(r.warm_stats().failed, 1);
    }

    /// 预热规划：跳过当前这首与已预热曲目；ahead=2 只往后看两步。
    #[tokio::test]
    async fn warm_plan_skips_current_and_warmed() {
        let queue = vec![
            WarmKey::new("wy", "1"),
            WarmKey::new("wy", "2"),
            WarmKey::new("wy", "3"),
            WarmKey::new("wy", "4"),
        ];
        let c = ctx();
        let wy: Arc<dyn tingyu_sources::Source> = Arc::new(FakeSource {
            key: "wy",
            fail_resolve: false,
            hits: vec![tingyu_sources::Song {
                source: "wy".to_string(),
                id: "2".to_string(),
                name: "歌2".to_string(),
                singer: "某人".to_string(),
                download_url: "https://example.invalid/2.mp3".to_string(),
                ext: "mp3".to_string(),
                bitrate: 320_000,
                ..Default::default()
            }],
        });
        let r = Resolver::new(c, Arc::new(Registry::with_sources(vec![wy])))
            .with_warm_policy(WarmPolicy::default().with_ahead(2));
        assert_eq!(
            r.warm_plan(&queue, 0),
            vec![WarmKey::new("wy", "2"), WarmKey::new("wy", "3")]
        );
        assert_eq!(r.warm_stats().planned, 2);

        let b = Budget::new(Duration::from_secs(5));
        r.warm(&PlayRequest::new("wy", "2", "歌2"), &b)
            .await
            .expect("预热 2");
        assert_eq!(r.warm_plan(&queue, 0), vec![WarmKey::new("wy", "3")]);
        assert_eq!(r.warm_stats().planned, 3);
    }

    struct SlowSource {
        delay: Duration,
    }

    impl tingyu_sources::Source for SlowSource {
        fn key(&self) -> &'static str {
            "wy"
        }
        fn label(&self) -> &'static str {
            "wy"
        }
        fn search<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _keyword: &'a str,
            _limit: usize,
        ) -> tingyu_sources::BoxFut<
            'a,
            std::result::Result<Vec<tingyu_sources::Song>, tingyu_sources::SourceError>,
        > {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn resolve<'a>(
            &'a self,
            _ctx: &'a Ctx,
            req: ResolveRequest<'a>,
        ) -> tingyu_sources::BoxFut<
            'a,
            std::result::Result<tingyu_sources::Song, tingyu_sources::SourceError>,
        > {
            let delay = self.delay;
            let id = req.id.to_string();
            Box::pin(async move {
                tokio::time::sleep(delay).await;
                Ok(tingyu_sources::Song {
                    source: "wy".to_string(),
                    id,
                    name: "慢歌".to_string(),
                    singer: "某人".to_string(),
                    download_url: "https://example.invalid/slow.mp3".to_string(),
                    ext: "mp3".to_string(),
                    bitrate: 320_000,
                    ..Default::default()
                })
            })
        }
    }

    /// 整次取链的墙钟硬上限：慢源超过上限立即停下并返回明确的超时文案，
    /// 不跟着调用方给的更长预算（或子阶段叠加预算）一直等。
    #[tokio::test]
    async fn play_hard_limit_stops_slow_source_with_budget_error() {
        let wy: Arc<dyn tingyu_sources::Source> = Arc::new(SlowSource {
            delay: Duration::from_millis(600),
        });
        let r = Resolver::new(ctx(), Arc::new(Registry::with_sources(vec![wy])));
        let req = PlayRequest::new("wy", "1", "慢歌");
        let b = Budget::new(Duration::from_secs(10));
        let started = std::time::Instant::now();
        let err = r
            .play_with_limit(&req, &b, Duration::from_millis(80))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrKind::Budget, "{err}");
        assert!(err.message().contains("取链超时"), "{err}");
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "硬上限到点应立即返回：{:?}",
            started.elapsed()
        );
    }
}
