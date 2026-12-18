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
use tingyu_sources::{Ctx, Registry, ResolveRequest};

use crate::online::budget::{within_budget, Budget};
use crate::online::error::{ErrKind, OnlineError, OnlineResult};
use crate::online::lx::{LinkQuery, LxEngine};
use crate::online::memo::{Flight, Link, LINK_MEMO_TTL};
use crate::online::LruTtl;

/// 默认冷却时长：源刚挂的时候，5 分钟内不再优先试它。
pub const DEFAULT_COOLDOWN: Duration = Duration::from_secs(300);
/// 整首 `Playable` 的记忆容量（15 分钟 TTL，见 [`LINK_MEMO_TTL`]）。
pub const PLAY_MEMO_CAP: usize = 1024;
/// 廉价阶段（前 `cheap_top` 个脚本）的预算上限：快速出结果，失败再由全量补位。
const FAST_LINK_BUDGET: Duration = Duration::from_secs(5);
/// 低于这个剩余预算就不再进入全量阶段。
const MIN_WAVE_BUDGET: Duration = Duration::from_millis(500);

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

/// 取链器。
pub struct Resolver {
    ctx: Ctx,
    registry: Arc<Registry>,
    lx: Option<Arc<LxEngine>>,
    cooldown: Mutex<BTreeMap<String, Instant>>,
    cooldown_ttl: Duration,
    /// 整首取链结果（原生 + 自定义源）的 15 分钟记忆：重复播放同一首秒回。
    play_memo: Mutex<LruTtl<String, Playable>>,
    /// 同一 `source:id+音质` 的并发请求只解析一次（single-flight）。
    flights: Flight<Playable>,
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
            flights: Flight::new(),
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
        self.play_via(req, || self.play_uncached(req, budget))
            .await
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
        // 默认（关闭）保持旧行为：先原生，失败或超时才走 LX 兜底。
        if req.lx_policy.first && self.lx.is_some() {
            match self.play_lx(req, budget).await {
                Ok(p) => return Ok(p),
                Err(lx_err) => {
                    let native_ok =
                        self.registry.is_supported(&req.source) && !self.cooling(&key);
                    if !native_ok {
                        return Err(lx_err);
                    }
                    return match self.play_native(req, budget).await {
                        Ok(p) => Ok(p),
                        Err(err) => {
                            if matches!(
                                err.kind(),
                                ErrKind::Network
                                    | ErrKind::Http5xx
                                    | ErrKind::Budget
                                    | ErrKind::Parse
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
            }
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
            Ok(p) => Ok(p),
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
        let r = ResolveRequest {
            id: &req.id,
            name: &req.name,
            singer: &req.singer,
            album: &req.album,
            quality: quality_of(&req.quality),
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
        let quality = if !raw_q.is_empty() && !raw_q.eq_ignore_ascii_case("auto") {
            raw_q.to_string()
        } else {
            quality_label(song.bitrate)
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
            size: song.size.unwrap_or(0),
            script: String::new(),
            direct: false,
            headers: song.headers.clone(),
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
        // 整链预算：`LxConfig::link_budget`（默认 12s）必须真正生效，不能拿请求
        // 的外层预算（resolve 60s / url 45s）让波浪一轮轮跑到 20–40s。
        let user_quality =
            !req.quality.trim().is_empty() && !req.quality.trim().eq_ignore_ascii_case("auto");
        let link: Link = if req.lx_policy.top_only {
            // 只用排最前的脚本：一次机会，不做「廉价→全量」两段补位。
            let cap = budget.remaining().min(lx.cfg.link_budget);
            if cap <= Duration::from_millis(100) {
                return Err(OnlineError::budget("取链预算用完"));
            }
            lx.resolve_link(&q, &Budget::new(cap)).await?
        } else if !user_quality && lx.cfg.cheap_top > 0 {
            // 先廉价模式（前 cheap_top 个脚本）快速出结果（默认上限 5s）；
            // 失败再让全量脚本补位：廉价阶段失败的脚本已进短冷却，不会被重打。
            let fast_cap = lx
                .cfg
                .link_budget
                .min(FAST_LINK_BUDGET)
                .min(budget.remaining());
            let fast = lx.resolve_link(&q.clone().cheap(), &Budget::new(fast_cap)).await;
            match fast {
                Ok(l) => l,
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
        Ok(Playable {
            source: req.source.clone(),
            id: req.id.clone(),
            name: req.name.clone(),
            singer: req.singer.clone(),
            album: req.album.clone(),
            url: link.url.clone(),
            quality: link.quality.clone(),
            ext: crate::online::download_meta::ext_of(&link.url),
            size: link.size.max(0) as u64,
            script: link.script.clone(),
            direct: true,
            headers: Vec::new(),
        })
    }

    /// 取歌词：已知所播曲目的源内 id 时，先按 id 精确取（得到与这一版音频对齐的时间轴）；
    /// 源没有按 id 取词能力或取不到时，再按歌名 + 歌手搜索兜底。
    pub async fn lyric_by_id(
        &self,
        source: &str,
        id: &str,
        name: &str,
        singer: &str,
        budget: &Budget,
    ) -> OnlineResult<String> {
        let id = id.trim();
        if !id.is_empty() {
            if let Some(src) = self.registry.get(source) {
                let label = format!("lyric:{source}:id");
                if let Ok(text) = within_budget(budget, &label, src.lyric_by_id(&self.ctx, id)).await
                {
                    if !text.trim().is_empty() {
                        return Ok(text);
                    }
                }
            }
        }
        self.lyric(source, name, singer, budget).await
    }

    /// 取歌词：按源走，失败由调用方决定要不要换源。
    pub async fn lyric(
        &self,
        source: &str,
        name: &str,
        singer: &str,
        budget: &Budget,
    ) -> OnlineResult<String> {
        let src = self
            .registry
            .get(source)
            .ok_or_else(|| OnlineError::not_found(format!("未知在线音源：{source}")))?;
        let label = format!("lyric:{source}");
        let text = within_budget(budget, &label, src.lyric(&self.ctx, name, singer)).await?;
        if text.trim().is_empty() {
            return Err(OnlineError::not_found("歌词为空"));
        }
        Ok(text)
    }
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
            size: 1024,
            script: "星海音乐源".into(),
            direct: true,
            headers: vec![],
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
}
