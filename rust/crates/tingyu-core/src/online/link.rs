//! 直链放行策略、Referer、Content-Type → 后缀、体积估码率。
//!
//! 这些是「拿到一条 URL 之后」的纯判定逻辑，跟网络无关，所以单独放一层：
//! 服务端代理播放要先过 [`DirectPolicy::check`]（否则本站就成了任意 URL 跳板），
//! 而 `preview` 探针要按域名补 Referer（部分 CDN 校验来源）。

/// 允许服务端转发的源站域名。用「等于或后缀 `.域名`」匹配，防止
/// `evil-kugou.com` 这种后缀冒充。
pub const DIRECT_HOSTS: &[&str] = &[
    "kugou.com",
    "migu.cn",
    "dmhmusic.com",
    "taihe.com",
    "music.126.net",
    "qq.com",
    "sodaapi.com",
    "kuwo.cn",
];

/// 直链白名单策略。
///
/// `any` 对应 env `SY_ONLINE_DIRECT_ANY=1`（自建/测试放行全部），
/// `extra` 对应 env `SY_ONLINE_DIRECT_HOSTS=a.com,b.com`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectPolicy {
    pub any: bool,
    pub extra: Vec<String>,
}

impl DirectPolicy {
    /// 从环境变量读（读一次即可，调用方自行缓存）。
    pub fn from_env() -> Self {
        let any = std::env::var("SY_ONLINE_DIRECT_ANY")
            .map(|v| {
                let v = v.trim().to_lowercase();
                v == "1" || v == "true"
            })
            .unwrap_or(false);
        let extra = std::env::var("SY_ONLINE_DIRECT_HOSTS")
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        DirectPolicy { any, extra }
    }

    /// 默认策略 + 追加域名。
    pub fn with_extra(extra: impl IntoIterator<Item = impl Into<String>>) -> Self {
        DirectPolicy {
            any: false,
            extra: extra
                .into_iter()
                .map(|s| s.into().trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect(),
        }
    }

    /// 生效的完整域名表（内置 + 追加）。
    pub fn hosts(&self) -> Vec<&str> {
        let mut v: Vec<&str> = DIRECT_HOSTS.to_vec();
        v.extend(self.extra.iter().map(|s| s.as_str()));
        v
    }

    /// 判定这条直链能否由服务端转发。
    ///
    /// 成功返回小写主机名（调用方拿去补 Referer），失败返回**给用户看的原因**
    /// ——前端要把它显示成「为什么播不了」，所以措辞是中文而不是错误码。
    pub fn check(&self, raw: &str) -> Result<String, String> {
        let parts = split_url(raw).ok_or_else(|| "直链格式不对".to_string())?;
        if parts.scheme != "http" && parts.scheme != "https" {
            return Err(format!("不支持的协议 {}", parts.scheme));
        }
        if parts.host.is_empty() {
            return Err("直链缺少域名".to_string());
        }
        if self.any {
            return Ok(parts.host);
        }
        for d in self.hosts() {
            if host_matches(&parts.host, d) {
                return Ok(parts.host);
            }
        }
        Err(format!("域名 {} 不在直链白名单", parts.host))
    }

    /// 只要布尔结论（内部探测用，不需要原因文案）。
    pub fn allows(&self, raw: &str) -> bool {
        self.check(raw).is_ok()
    }
}

/// `host` 是否等于 `domain` 或它的子域。
pub fn host_matches(host: &str, domain: &str) -> bool {
    let host = host.trim().to_lowercase();
    let domain = domain.trim().to_lowercase();
    if domain.is_empty() || host.is_empty() {
        return false;
    }
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// 解析出的 URL 片段（只取判定需要的部分，不引 URL 库）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlParts {
    pub scheme: String,
    pub host: String,
    /// `host` 之后的原始串（含路径与查询）。
    pub rest: String,
}

/// 极简 URL 拆分：scheme / host / 其余。
///
/// 只处理判定必需的部分：剥 userinfo、支持 IPv6 方括号、丢端口。解析不了返回
/// `None`——调用方统一按「直链格式不对」处理。
pub fn split_url(raw: &str) -> Option<UrlParts> {
    let raw = raw.trim();
    let (scheme, after) = raw.split_once("://")?;
    if scheme.is_empty() {
        return None;
    }
    let scheme = scheme.to_lowercase();
    let end = after
        .find(|c: char| c == '/' || c == '?' || c == '#')
        .unwrap_or(after.len());
    let authority = &after[..end];
    let rest = after[end..].to_string();
    // 剥 userinfo（`user:pass@host`）
    let host_port = match authority.rsplit_once('@') {
        Some((_, hp)) => hp,
        None => authority,
    };
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        // IPv6：[::1]:8080
        let close = stripped.find(']')?;
        &stripped[..close]
    } else {
        match host_port.split_once(':') {
            Some((h, _port)) => h,
            None => host_port,
        }
    };
    Some(UrlParts {
        scheme,
        host: host.trim().to_lowercase(),
        rest,
    })
}

/// 部分 CDN 校验 Referer，按域名给一个能过的值。
pub fn play_referer(host: &str) -> Option<&'static str> {
    let h = host.to_lowercase();
    if h.contains("kugou.com") {
        Some("https://www.kugou.com/")
    } else if h.contains("migu.cn") {
        Some("https://music.migu.cn/")
    } else if h.contains("dmhmusic.com") || h.contains("taihe.com") {
        Some("http://music.taihe.com/")
    } else if h.contains("kuwo.cn") {
        Some("http://www.kuwo.cn/")
    } else {
        None
    }
}

/// 常见音频 Content-Type → 后缀。
pub fn ext_from_ctype(ct: &str) -> Option<&'static str> {
    let ct = ct.to_lowercase();
    if ct.contains("mpeg") || ct.contains("mp3") {
        Some("mp3")
    } else if ct.contains("flac") {
        Some("flac")
    } else if ct.contains("ogg") || ct.contains("opus") {
        Some("ogg")
    } else if ct.contains("mp4") || ct.contains("m4a") || ct.contains("aac") {
        Some("m4a")
    } else if ct.contains("wav") {
        Some("wav")
    } else {
        None
    }
}

/// 这个 Content-Type 看起来是不是音频（探测「直链返回的不是音频」用）。
///
/// `application/octet-stream` 放行：很多源站不标类型，真拿这个挡会把正常直链
/// 判死。真正要挡的是 `text/html`（脚本站返回的报错页）这类。
pub fn is_audio_ctype(ct: &str) -> bool {
    let ct = ct.to_lowercase();
    if ct.is_empty() || ct.contains("octet-stream") {
        return true;
    }
    ct.starts_with("audio/")
        || ct.contains("video/")
        || ct.contains("mpeg")
        || ct.contains("flac")
        || ct.contains("ogg")
        || ct.contains("mp4")
        || ct.contains("m4a")
        || ct.contains("aac")
        || ct.contains("wav")
        || ct.contains("octet")
}

/// 用「体积 ÷ 时长」估一档码率，只在解析不到码率时兜底展示。
pub fn quality_from_size(size: i64, duration_sec: i64) -> Option<&'static str> {
    if size <= 0 || duration_sec <= 0 {
        return None;
    }
    let kbps = size * 8 / duration_sec / 1000;
    if kbps >= 900 {
        Some("无损")
    } else if kbps >= 256 {
        Some("320k")
    } else if kbps >= 160 {
        Some("192k")
    } else if kbps >= 96 {
        Some("128k")
    } else {
        None
    }
}

/// 从 `Content-Range: bytes 0-0/12345678` 里取总长度。
pub fn parse_content_range_total(v: &str) -> Option<i64> {
    let total = v.rsplit('/').next()?.trim();
    total.parse::<i64>().ok().filter(|n| *n > 0)
}

/// 由「总字节 / 时长」算平均码率（kbps）。0 表示算不出来。
pub fn bitrate_kbps(total_bytes: i64, duration_sec: i64) -> f64 {
    if total_bytes <= 0 || duration_sec <= 0 {
        return 0.0;
    }
    total_bytes as f64 * 8.0 / duration_sec as f64 / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelist_accepts_exact_and_subdomain() {
        let p = DirectPolicy::default();
        assert_eq!(
            p.check("https://webfs.tx.kugou.com/abc.mp3").unwrap(),
            "webfs.tx.kugou.com"
        );
        assert_eq!(p.check("http://kugou.com/a.mp3").unwrap(), "kugou.com");
        assert!(p.check("https://music.126.net/x.flac").is_ok());
    }

    #[test]
    fn whitelist_rejects_suffix_spoofing() {
        let p = DirectPolicy::default();
        let err = p.check("https://evil-kugou.com/a.mp3").unwrap_err();
        assert!(err.contains("不在直链白名单"), "{err}");
        // 域名是路径的一部分不算
        assert!(p.check("https://evil.test/kugou.com/a.mp3").is_err());
    }

    #[test]
    fn rejects_bad_scheme_and_missing_host() {
        let p = DirectPolicy::default();
        assert_eq!(p.check("ftp://kugou.com/a").unwrap_err(), "不支持的协议 ftp");
        assert_eq!(p.check("file:///etc/passwd").unwrap_err(), "不支持的协议 file");
        assert_eq!(p.check("kugou.com/a.mp3").unwrap_err(), "直链格式不对");
        assert_eq!(p.check("http:///a.mp3").unwrap_err(), "直链缺少域名");
    }

    #[test]
    fn any_and_extra_hosts_open_the_gate() {
        let any = DirectPolicy {
            any: true,
            extra: vec![],
        };
        assert!(any.check("https://example.test/a.mp3").is_ok());

        let extra = DirectPolicy::with_extra(["My-CDN.test", "  "]);
        assert_eq!(
            extra.check("https://x.my-cdn.test/a").unwrap(),
            "x.my-cdn.test"
        );
        assert!(extra.check("https://other.test/a").is_err());
        assert_eq!(extra.extra.len(), 1, "空项应被丢弃");
    }

    #[test]
    fn split_url_handles_userinfo_port_and_ipv6() {
        let p = split_url("https://user:pa@Host.TEST:8080/a/b?x=1").unwrap();
        assert_eq!(p.scheme, "https");
        assert_eq!(p.host, "host.test");
        assert_eq!(p.rest, "/a/b?x=1");

        let p = split_url("http://[::1]:9000/x").unwrap();
        assert_eq!(p.host, "::1");
        assert_eq!(p.rest, "/x");
    }

    #[test]
    fn referer_mapping_is_per_domain() {
        assert_eq!(
            play_referer("webfs.tx.kugou.com"),
            Some("https://www.kugou.com/")
        );
        assert_eq!(play_referer("music.migu.cn"), Some("https://music.migu.cn/"));
        assert_eq!(
            play_referer("music.taihe.com"),
            Some("http://music.taihe.com/")
        );
        assert_eq!(play_referer("m10.music.126.net"), None);
    }

    #[test]
    fn ctype_maps_to_extension() {
        assert_eq!(ext_from_ctype("audio/mpeg"), Some("mp3"));
        assert_eq!(ext_from_ctype("audio/x-flac"), Some("flac"));
        assert_eq!(ext_from_ctype("audio/mp4"), Some("m4a"));
        assert_eq!(ext_from_ctype("audio/ogg; codecs=opus"), Some("ogg"));
        assert_eq!(ext_from_ctype("audio/wav"), Some("wav"));
        assert_eq!(ext_from_ctype("text/html"), None);
    }

    #[test]
    fn audio_ctype_gate_allows_octet_stream_but_blocks_html() {
        assert!(is_audio_ctype(""));
        assert!(is_audio_ctype("application/octet-stream"));
        assert!(is_audio_ctype("audio/mpeg"));
        assert!(!is_audio_ctype("text/html; charset=utf-8"));
        assert!(!is_audio_ctype("application/json"));
    }

    #[test]
    fn quality_from_size_thresholds() {
        // 每档刚好在阈值上
        assert_eq!(quality_from_size(900_000 * 1000 / 8, 1000), Some("无损"));
        assert_eq!(quality_from_size(256_000 * 1000 / 8, 1000), Some("320k"));
        assert_eq!(quality_from_size(160_000 * 1000 / 8, 1000), Some("192k"));
        assert_eq!(quality_from_size(96_000 * 1000 / 8, 1000), Some("128k"));
        assert_eq!(quality_from_size(10_000, 1000), None);
        assert_eq!(quality_from_size(0, 1000), None);
        assert_eq!(quality_from_size(1000, 0), None);
    }

    #[test]
    fn content_range_and_bitrate() {
        assert_eq!(
            parse_content_range_total("bytes 0-0/5234567"),
            Some(5_234_567)
        );
        assert_eq!(parse_content_range_total("bytes 0-0/*"), None);
        assert_eq!(parse_content_range_total("garbage"), None);
        // 4MB / 200s ≈ 160kbps
        let kbps = bitrate_kbps(4_000_000, 200);
        assert!((kbps - 160.0).abs() < 1.0, "{kbps}");
        assert_eq!(bitrate_kbps(0, 200), 0.0);
        assert_eq!(bitrate_kbps(100, 0), 0.0);
    }
}
