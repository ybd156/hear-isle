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
use crate::online::memo::Link;

/// 默认冷却时长：源刚挂的时候，5 分钟内不再优先试它。
pub const DEFAULT_COOLDOWN: Duration = Duration::from_secs(300);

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
}

impl Resolver {
    pub fn new(ctx: Ctx, registry: Arc<Registry>) -> Self {
        Resolver {
            ctx,
            registry,
            lx: None,
            cooldown: Mutex::new(BTreeMap::new()),
            cooldown_ttl: DEFAULT_COOLDOWN,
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
        // 只走自定义源
        if req.lx_only {
            return self.play_lx(req, budget).await;
        }
        // 冷却表按内部短 key（wy/kg/kw…）记；请求里可能带对外别名（netease/kuwo…），
        // 不归一的话别名与短 key 各记一份，冷却形同虚设。
        let key = tingyu_sources::normalize_source(&req.source)
            .map(str::to_string)
            .unwrap_or_else(|| req.source.clone());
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
        let quality = if !req.quality.trim().is_empty() {
            req.quality.trim().to_string()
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
        let link: Link = lx.resolve_link(&q, budget).await?;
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
}
