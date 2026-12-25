//! 直链探测、音质计划、可播性判定。
//!
//! 旧版把「这条 URL 到底是不是整首、是什么格式、多大」散在三个函数里各探一次，
//! 一次播放要打三四遍 Range 请求。这里收成一个 [`StreamClient`]：
//!
//! * [`StreamClient::probe`] 一次 `Range: bytes=0-0` 拿到大小 + Content-Type；
//! * [`StreamClient::check_playable`] 判「试听片段」（码率过低）；
//! * [`merge_probe`] 是纯逻辑，负责把探测结果并进条目字段（可单测）。
//!
//! 音质档位沿用 `tingyu_sources::quality`：`flac24bit / flac / 320k / 128k`，
//! 降级顺序由 `quality_plan` 决定，这里只包一层「拿不到就退下一档」的状态机。

use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderValue, CONTENT_RANGE, CONTENT_TYPE, RANGE, REFERER};
use tingyu_sources::budget::Budget;
use tingyu_sources::quality::{self, Quality};

use super::budget::within_cap;
use super::error::{OnlineError, OnlineResult};
use super::link::{
    bitrate_kbps, ext_from_ctype, is_audio_ctype, parse_content_range_total, play_referer,
    quality_from_size, DirectPolicy,
};

/// 探测用的 UA（与 Go 版 `fillLinkMeta` 一致）。
pub const PROBE_UA: &str = "tingyu/1.0";

/// 探测拿到的元信息。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinkMeta {
    /// 总字节数，0 表示未知。
    pub size: i64,
    /// 后缀（不含点）。
    pub ext: String,
    /// 音质档位文案（`无损` / `320k` / `192k` / `128k`）。
    pub quality: String,
    /// 原始 Content-Type。
    pub ctype: String,
    /// 最终 URL（跟随重定向之后）。
    pub final_url: String,
}

impl LinkMeta {
    /// 是否需要探测：已经有体积和音质就不用再打一次。
    pub fn needs_probe(size: i64, quality: &str) -> bool {
        !(size > 0 && !quality.trim().is_empty())
    }

    pub fn bitrate_kbps(&self, duration_sec: i64) -> f64 {
        bitrate_kbps(self.size, duration_sec)
    }
}

/// 把探测结果并进条目（纯逻辑，等价于 Go 的 `fillLinkMeta` 收尾段）。
///
/// 顺序很关键，别调换：
/// 1. 体积：Content-Range 的总长度优先；
/// 2. 后缀：**以真正发过来的 Content-Type 为准**——搜索接口标的 ext 只是声明，
///    换到 flac 直链时它仍写着 mp3，列表就会出现「格式 MP3 / 音质 无损」；
/// 3. 有些中转把 flac 也标成 `audio/mpeg`，但音质字段写 flac/flac24bit：
///    这种以音质为准把后缀改回来；
/// 4. 音质空着就用体积÷时长估一档；
/// 5. 还是空但后缀已是无损：直接标「无损」，比留空诚实。
pub fn merge_probe(meta: &mut LinkMeta, duration_sec: i64) {
    if let Some(ext) = ext_from_ctype(&meta.ctype) {
        meta.ext = ext.to_string();
    }
    // 网易云等 CDN 对 `.flac` 直链回 `audio/mpeg`：URL 明确是无损后缀时，
    // 别让 Content-Type 把无损覆盖成 mp3（否则后续会按码率虚标成 320k）。
    let url_ext = super::download_meta::ext_of(&meta.final_url);
    let is_lossless = |e: &str| {
        matches!(e, "flac" | "wav" | "ape" | "alac" | "aiff" | "dsf" | "dff")
    };
    if is_lossless(&url_ext) && !is_lossless(meta.ext.trim()) {
        meta.ext = url_ext;
    }
    let q_low = meta.quality.trim().to_lowercase();
    let lossless_hint = q_low.starts_with("flac") || q_low.contains("lossless");
    if lossless_hint {
        let ext = meta.ext.trim().to_lowercase();
        if ext.is_empty() || ext == "mp3" {
            meta.ext = "flac".to_string();
        }
    }
    if meta.quality.trim().is_empty() {
        if let Some(q) = quality_from_size(meta.size, duration_sec) {
            meta.quality = q.to_string();
        }
    }
    if meta.quality.trim().is_empty() {
        if matches!(
            meta.ext.trim().to_lowercase().as_str(),
            "flac" | "wav" | "ape" | "alac" | "dsf" | "dff"
        ) {
            meta.quality = "无损".to_string();
        }
    }
}

/// 音质降级计划。
#[derive(Debug, Clone, PartialEq)]
pub struct QualityPlan {
    /// 用户/设置要求的目标档位。
    pub target: Quality,
    /// 依次尝试的档位（已按目标展开）。
    pub order: Vec<Quality>,
    /// 下一个待试下标。
    next: usize,
}

impl QualityPlan {
    /// 当前该试的档位。
    pub fn current(&self) -> Quality {
        self.order
            .get(self.next)
            .copied()
            .unwrap_or(self.target)
    }

    /// 退到下一档；没有下一档返回 `None`。
    pub fn degrade(&mut self) -> Option<Quality> {
        if self.next + 1 >= self.order.len() {
            self.next = self.order.len();
            return None;
        }
        self.next += 1;
        Some(self.order[self.next])
    }

    /// 拿到的实际档位是否已满足目标。
    pub fn satisfied(&self, got: Quality) -> bool {
        quality::meets_target(got, self.target)
    }

    /// 已经退到底了吗。
    pub fn exhausted(&self) -> bool {
        self.next >= self.order.len()
    }
}

/// 由原始字符串（`auto` / `flac` / `320k` / `128k`）生成降级计划。
pub fn plan_quality(raw: &str) -> OnlineResult<QualityPlan> {
    let (target, order) = quality::quality_plan(raw).map_err(OnlineError::from)?;
    Ok(QualityPlan {
        target,
        order,
        next: 0,
    })
}

/// 直链探测 + 可播性判定的客户端。
pub struct StreamClient {
    http: reqwest::Client,
    pub policy: DirectPolicy,
    /// 判定「试听片段」的码率下限（kbps）。
    pub min_kbps: f64,
    /// 判定「太小不是整首」的字节下限；0 表示不判。
    pub min_bytes: i64,
}

impl StreamClient {
    pub fn new(http: reqwest::Client, policy: DirectPolicy) -> Self {
        StreamClient {
            http,
            policy,
            min_kbps: 64.0,
            min_bytes: 0,
        }
    }

    pub fn with_limits(mut self, min_kbps: f64, min_bytes: i64) -> Self {
        self.min_kbps = min_kbps;
        self.min_bytes = min_bytes;
        self
    }

    /// 白名单校验 + 探针头构造。
    fn headers(&self, url: &str, referer: Option<&str>) -> OnlineResult<HeaderMap> {
        let host = self
            .policy
            .check(url)
            .map_err(|e| OnlineError::new(super::error::ErrKind::Validation, e))?;
        let mut h = HeaderMap::new();
        h.insert(RANGE, HeaderValue::from_static("bytes=0-0"));
        h.insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_str(PROBE_UA).unwrap_or_else(|_| HeaderValue::from_static("tingyu")),
        );
        let rf = referer
            .map(|s| s.to_string())
            .or_else(|| play_referer(&host).map(|s| s.to_string()));
        if let Some(rf) = rf {
            if let Ok(v) = HeaderValue::from_str(&rf) {
                h.insert(REFERER, v);
            }
        }
        Ok(h)
    }

    /// 打一次 `Range: bytes=0-0`，拿大小与类型。
    ///
    /// 只接受 200/206；其余状态码按分类报错（4xx 不重试）。
    pub async fn probe(
        &self,
        url: &str,
        referer: Option<&str>,
        budget: &Budget,
    ) -> OnlineResult<LinkMeta> {
        let headers = self.headers(url, referer)?;
        let http = self.http.clone();
        let target = url.to_string();
        within_cap(budget, Duration::from_secs(8), "直链探测", async move {
            let resp = http
                .get(&target)
                .headers(headers)
                .send()
                .await
                .map_err(|e| OnlineError::network(e.to_string()))?;
            let status = resp.status().as_u16();
            if status != 200 && status != 206 {
                return Err(OnlineError::http_status(
                    status,
                    format!("直链返回 HTTP {status}"),
                ));
            }
            let final_url = resp.url().to_string();
            let ctype = resp
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_lowercase();
            if !is_audio_ctype(&ctype) {
                return Err(OnlineError::validation(format!(
                    "直链返回的不是音频（Content-Type: {ctype}）"
                )));
            }
            let mut size = resp.content_length().unwrap_or(0) as i64;
            if let Some(cr) = resp.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()) {
                if let Some(total) = parse_content_range_total(cr) {
                    size = total;
                }
            }
            // 丢掉 body（Range 0-0 只有 1 字节，但别让连接挂着）
            let _ = resp.bytes().await;
            Ok(LinkMeta {
                size,
                ext: probe_ext(&ctype, &final_url),
                quality: String::new(),
                ctype,
                final_url,
            })
        })
        .await
    }

    /// 探一次并算出平均码率（kbps）。
    pub async fn bitrate_kbps(
        &self,
        url: &str,
        duration_sec: i64,
        budget: &Budget,
    ) -> OnlineResult<f64> {
        let meta = self.probe(url, None, budget).await?;
        Ok(meta.bitrate_kbps(duration_sec))
    }

    /// 判「这条直链能不能当整首播」。
    ///
    /// 两个判据：码率太低（试听片段）、体积太小（截断文件）。时长未知时跳过
    /// 码率判据——宁可放过也不要误杀。
    pub async fn check_playable(
        &self,
        url: &str,
        duration_sec: i64,
        budget: &Budget,
    ) -> OnlineResult<LinkMeta> {
        let mut meta = self.probe(url, None, budget).await?;
        if self.min_bytes > 0 && meta.size > 0 && meta.size < self.min_bytes {
            return Err(OnlineError::validation(format!(
                "直链只有 {} KB，多半不是整首",
                meta.size / 1024
            )));
        }
        if duration_sec > 0 {
            let kbps = meta.bitrate_kbps(duration_sec);
            if kbps > 0.0 && kbps < self.min_kbps {
                return Err(OnlineError::validation(format!(
                    "直链只有 {kbps:.0}kbps，多半是试听片段（整首 {duration_sec} 秒）"
                )));
            }
            merge_probe(&mut meta, duration_sec);
        }
        Ok(meta)
    }
}

/// 探测得到的扩展名：Content-Type 优先，但网易云等 CDN 对 `.flac` 直链也会回
/// `audio/mpeg`（实测 206 且总长 28MB）。URL 明确是无损后缀时以 URL 为准，
/// 避免把无损标成 mp3、进而按码率虚标成 320k。
fn probe_ext(ctype: &str, final_url: &str) -> String {
    let mut ext = ext_from_ctype(ctype).unwrap_or_default().to_string();
    let url_ext = super::download_meta::ext_of(final_url);
    let lossless = |e: &str| matches!(e, "flac" | "wav" | "ape" | "alac" | "aiff" | "dsf" | "dff");
    if lossless(&url_ext) && !lossless(&ext) {
        ext = url_ext;
    }
    ext
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(size: i64, ext: &str, quality: &str, ctype: &str) -> LinkMeta {
        LinkMeta {
            size,
            ext: ext.to_string(),
            quality: quality.to_string(),
            ctype: ctype.to_string(),
            final_url: String::new(),
        }
    }

    #[test]
    fn needs_probe_only_when_info_missing() {
        assert!(LinkMeta::needs_probe(0, ""));
        assert!(LinkMeta::needs_probe(100, ""));
        assert!(LinkMeta::needs_probe(0, "320k"));
        assert!(!LinkMeta::needs_probe(100, "320k"));
    }

    #[test]
    fn ctype_overrides_declared_ext() {
        // 声明 mp3、实际 flac
        let mut m = meta(1000, "mp3", "", "audio/flac");
        merge_probe(&mut m, 200);
        assert_eq!(m.ext, "flac");
    }

    #[test]
    fn lossless_url_ext_beats_audio_mpeg_ctype() {
        // 网易云 CDN：.flac 直链回 audio/mpeg
        assert_eq!(
            probe_ext("audio/mpeg; charset=UTF-8", "http://m801.music.126.net/a/b/c.flac?x=1"),
            "flac"
        );
        // 普通 mp3 链接仍按 Content-Type
        assert_eq!(probe_ext("audio/mpeg", "http://x/a.mp3"), "mp3");
        // URL 是 mp3 但实际 Content-Type 为 flac：仍以 Content-Type 为准
        assert_eq!(probe_ext("audio/flac", "http://x/a.mp3"), "flac");
    }

    #[test]
    fn lossless_quality_forces_flac_ext() {
        // 中转把 flac 标成 audio/mpeg
        let mut m = meta(1000, "mp3", "flac24bit", "audio/mpeg");
        merge_probe(&mut m, 200);
        assert_eq!(m.ext, "flac", "音质字段是 flac 时应改回 flac");
    }

    #[test]
    fn quality_from_size_when_blank() {
        // 4MB / 200s = 160kbps → 192k
        let mut m = meta(4_000_000, "", "", "");
        merge_probe(&mut m, 200);
        assert_eq!(m.quality, "192k");
    }

    #[test]
    fn lossless_ext_without_quality_is_marked_lossless() {
        let mut m = meta(0, "flac", "", "");
        merge_probe(&mut m, 0);
        assert_eq!(m.quality, "无损");
        // 有损后缀不会被标无损
        let mut m = meta(0, "mp3", "", "");
        merge_probe(&mut m, 0);
        assert_eq!(m.quality, "");
    }

    #[test]
    fn netease_flac_url_survives_audio_mpeg_ctype() {
        let mut m = meta(27_980_588, "mp3", "", "audio/mpeg; charset=UTF-8");
        m.final_url = "http://m701.music.126.net/a/b/c.flac?x=1".into();
        merge_probe(&mut m, 231);
        assert_eq!(m.ext, "flac", "URL 是无损后缀时不被 audio/mpeg 覆盖");
        assert_eq!(m.quality, "无损", "28MB/231s ≈ 969kbps → 无损");
    }

    #[test]
    fn declared_quality_is_kept() {
        let mut m = meta(4_000_000, "mp3", "320k", "audio/mpeg");
        merge_probe(&mut m, 200);
        assert_eq!(m.quality, "320k", "已有音质不该被体积估算覆盖");
        assert_eq!(m.ext, "mp3");
    }

    #[test]
    fn plan_quality_parses_and_degrades() {
        let mut p = plan_quality("flac").unwrap();
        assert_eq!(p.target, Quality::Lossless);
        assert_eq!(p.current(), p.order[0]);
        // 一路降到底
        let mut steps = 0;
        while p.degrade().is_some() {
            steps += 1;
            assert!(steps < 8, "降级链不应无限");
        }
        assert!(p.exhausted());
        assert!(p.degrade().is_none());
    }

    #[test]
    fn plan_quality_rejects_garbage() {
        assert!(plan_quality("不存在的档位").is_err());
    }

    #[test]
    fn satisfied_uses_target_rank() {
        let p = plan_quality("320k").unwrap();
        assert!(p.satisfied(Quality::K320));
        assert!(p.satisfied(Quality::Lossless), "更高档也算满足");
        assert!(!p.satisfied(Quality::K128));
    }

    // ---- 本地 mock server：真发一次 HTTP，不碰公网 ----
    #[tokio::test]
    async fn probe_reads_content_range_from_local_server() {
        let addr = super::super::mock::serve_once(
            "HTTP/1.1 206 Partial Content\r\n\
             Content-Type: audio/flac\r\n\
             Content-Range: bytes 0-0/123456\r\n\
             Content-Length: 1\r\n\
             Connection: close\r\n\r\n\
             X",
        )
        .await;
        let http = reqwest::Client::new();
        let policy = DirectPolicy {
            any: true,
            extra: vec![],
        };
        let client = StreamClient::new(http, policy);
        let budget = Budget::new(Duration::from_secs(5));
        let meta = client
            .probe(&format!("http://{addr}/song.flac"), None, &budget)
            .await
            .unwrap();
        assert_eq!(meta.size, 123_456, "Content-Range 的总长度优先");
        assert_eq!(meta.ext, "flac");
        assert!(meta.ctype.contains("flac"));
    }

    #[tokio::test]
    async fn probe_rejects_non_audio_and_4xx() {
        let addr = super::super::mock::serve_once(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: text/html\r\n\
             Content-Length: 5\r\n\
             Connection: close\r\n\r\n\
             <html>",
        )
        .await;
        let client = StreamClient::new(
            reqwest::Client::new(),
            DirectPolicy {
                any: true,
                extra: vec![],
            },
        );
        let budget = Budget::new(Duration::from_secs(5));
        let err = client
            .probe(&format!("http://{addr}/x.mp3"), None, &budget)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), super::super::error::ErrKind::Validation);
        assert!(err.message().contains("不是音频"), "{}", err.message());

        let addr = super::super::mock::serve_once(
            "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        let err = client
            .probe(&format!("http://{addr}/x.mp3"), None, &budget)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), super::super::error::ErrKind::Http4xx);
        assert!(!err.retryable(), "4xx 不该重试");
    }

    #[tokio::test]
    async fn probe_refuses_host_outside_whitelist() {
        let client = StreamClient::new(reqwest::Client::new(), DirectPolicy::default());
        let budget = Budget::new(Duration::from_secs(5));
        let err = client
            .probe("http://127.0.0.1:1/x.mp3", None, &budget)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), super::super::error::ErrKind::Validation);
        assert!(err.message().contains("白名单"), "{}", err.message());
    }

    #[tokio::test]
    async fn check_playable_flags_tiny_clip() {
        // 100 秒的歌只给 100KB → 8kbps，明显是试听片段
        let addr = super::super::mock::serve_once(
            "HTTP/1.1 206 Partial Content\r\n\
             Content-Type: audio/mpeg\r\n\
             Content-Range: bytes 0-0/102400\r\n\
             Content-Length: 1\r\n\
             Connection: close\r\n\r\n\
             X",
        )
        .await;
        let client = StreamClient::new(
            reqwest::Client::new(),
            DirectPolicy {
                any: true,
                extra: vec![],
            },
        );
        let budget = Budget::new(Duration::from_secs(5));
        let err = client
            .check_playable(&format!("http://{addr}/clip.mp3"), 100, &budget)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), super::super::error::ErrKind::Validation);
        assert!(err.message().contains("试听片段"), "{}", err.message());
    }

    #[tokio::test]
    async fn check_playable_accepts_full_song() {
        // 200 秒 8MB ≈ 320kbps
        let addr = super::super::mock::serve_once(
            "HTTP/1.1 206 Partial Content\r\n\
             Content-Type: audio/mpeg\r\n\
             Content-Range: bytes 0-0/8000000\r\n\
             Content-Length: 1\r\n\
             Connection: close\r\n\r\n\
             X",
        )
        .await;
        let client = StreamClient::new(
            reqwest::Client::new(),
            DirectPolicy {
                any: true,
                extra: vec![],
            },
        );
        let budget = Budget::new(Duration::from_secs(5));
        let meta = client
            .check_playable(&format!("http://{addr}/full.mp3"), 200, &budget)
            .await
            .unwrap();
        assert_eq!(meta.size, 8_000_000);
        assert_eq!(meta.quality, "320k");
    }

    #[tokio::test]
    #[ignore = "需要外网：真去探一首公网直链"]
    async fn probe_live_public_url() {
        let client = StreamClient::new(
            reqwest::Client::new(),
            DirectPolicy {
                any: true,
                extra: vec![],
            },
        );
        let budget = Budget::new(Duration::from_secs(10));
        let url = std::env::var("PROBE_URL").expect("设 PROBE_URL 再跑");
        let meta = client.probe(&url, None, &budget).await.unwrap();
        assert!(meta.size > 0);
    }
}
