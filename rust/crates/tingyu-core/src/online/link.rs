//! 直链放行策略、Referer、Content-Type → 后缀、体积估码率。
//!
//! 这些是「拿到一条 URL 之后」的纯判定逻辑，跟网络无关，所以单独放一层：
//! 服务端代理播放要先过 [`DirectPolicy::check`]（否则本站就成了任意 URL 跳板），
//! 而 `preview` 探针要按域名补 Referer（部分 CDN 校验来源）。

/// 允许服务端转发的源站域名。用「等于或后缀 `.域名`」匹配，防止
/// `evil-kugou.com` 这种后缀冒充。
pub const DIRECT_HOSTS: &[&str] = &[
    "kugou.com",
    // 酷狗图片 CDN（`c1.kgimg.com` 等）与 `kugou.com` 不同域：歌单封面走
    // `/api/proxy/image?url=…` 时被主机白名单 400 挡回（2026-12-16 线上
    // 「搜歌单」结果封面全裂）。
    "kgimg.com",
    "migu.cn",
    "dmhmusic.com",
    "taihe.com",
    "music.126.net",
    // 网易云官方直链域名（LX 脚本常见返回 `music.163.com/song/media/outer/url?id=…`，
    // 如屿溪-终章、K×H测试）；官方网页域，不是第三方代理。
    "music.163.com",
    // QQ 音乐图床（榜单/专辑封面 `y.gtimg.cn`）与 `qq.com` 不同域：不单独放行时
    // `/api/proxy/image` 会 400，榜单卡片封面全裂（线上真机复现）。
    "gtimg.cn",
    "qq.com",
    "sodaapi.com",
    // 汽水音乐封面 CDN（`p3-luna.douyinpic.com` 等）：不在白名单时
    // `/api/proxy/image` 会 400，播放器/正在播放/歌单里的汽水封面全裂。
    "douyinpic.com",
    "kuwo.cn",
];

/// 放行任意 http(s) 直链的开关（与 Go `SY_ONLINE_DIRECT_ANY` 同名）。
pub const DIRECT_ANY_ENV: &str = "SY_ONLINE_DIRECT_ANY";
/// 追加放行的主机名/域名，逗号分隔（与 Go `SY_ONLINE_DIRECT_HOSTS` 同名）。
pub const DIRECT_HOSTS_ENV: &str = "SY_ONLINE_DIRECT_HOSTS";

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
        let any = std::env::var(DIRECT_ANY_ENV)
            .map(|v| {
                let v = v.trim().to_lowercase();
                v == "1" || v == "true"
            })
            .unwrap_or(false);
        let extra = std::env::var(DIRECT_HOSTS_ENV)
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        DirectPolicy { any, extra }
    }

    /// 把配置/环境里的字符串表规范化（小写、去空白、丢空项）。
    ///
    /// 只做规范化，不做合法性判定 —— 判定在 [`DirectPolicy::validate_extra`]。
    pub fn normalize<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for raw in items {
            let v = raw.as_ref().trim().to_lowercase();
            if v.is_empty() || out.contains(&v) {
                continue;
            }
            out.push(v);
        }
        out
    }

    /// 校验一批「追加放行」项，返回规范化后的列表。
    ///
    /// Go 版这里只是 `strings.Split` + 丢空项，非法项会被当成一个永远匹配不上的
    /// 字面量静默忽略。配置化以后静默忽略太容易让人摸黑（写 `*.mydomain.com`
    /// 以为通配生效），所以这里显式拒绝并给出可操作的原因 —— 判定**只收紧不放宽**：
    /// 合法项仍然走 Go 的「等于或后缀 `.域名`」匹配，不引入任何通配/正则/CIDR。
    pub fn validate_extra<S: AsRef<str>>(items: &[S]) -> Result<Vec<String>, String> {
        let mut out: Vec<String> = Vec::new();
        for raw in items {
            let v = raw.as_ref().trim().to_lowercase();
            if v.is_empty() {
                continue;
            }
            if let Some(c) = v
                .chars()
                .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_')))
            {
                return Err(format!(
                    "直链白名单里的 {v:?} 含非法字符 {c:?}：只接受主机名（如 192.168.1.5 或 nas.example.com），不支持通配符/协议/路径"
                ));
            }
            if v.starts_with('.') || v.ends_with('.') || v.starts_with('-') || v.ends_with('-') {
                return Err(format!(
                    "直链白名单里的 {v:?} 不是合法主机名：不能以 . 或 - 开头/结尾"
                ));
            }
            if v.contains("..") {
                return Err(format!("直链白名单里的 {v:?} 不是合法主机名：出现连续的点"));
            }
            if !out.contains(&v) {
                out.push(v);
            }
        }
        Ok(out)
    }

    /// 逐项校验：返回（合法项, 被拒项）。配置加载用这个 —— 一项写错不该让整张表失效。
    pub fn clean_extra<S: AsRef<str>>(items: &[S]) -> (Vec<String>, Vec<String>) {
        let mut ok: Vec<String> = Vec::new();
        let mut bad: Vec<String> = Vec::new();
        for raw in items {
            let v = raw.as_ref().trim().to_string();
            if v.is_empty() {
                continue;
            }
            match DirectPolicy::validate_extra(std::slice::from_ref(&v)) {
                Ok(list) => {
                    for h in list {
                        if !ok.contains(&h) {
                            ok.push(h);
                        }
                    }
                }
                Err(_) => bad.push(v),
            }
        }
        (ok, bad)
    }

    /// 配置 + 环境变量合并后的生效策略（Go 只有环境变量，Rust 多一层配置文件）。
    ///
    /// 合并规则：`any` 取或；域名表 = 配置文件项 + 环境变量项（同一张表，去重）。
    pub fn resolve<S: AsRef<str>>(any: bool, extra: &[S]) -> Self {
        let env = DirectPolicy::from_env();
        let mut list = DirectPolicy::normalize(extra.iter());
        for h in DirectPolicy::normalize(env.extra) {
            if !list.contains(&h) {
                list.push(h);
            }
        }
        DirectPolicy {
            any: any || env.any,
            extra: list,
        }
    }

    /// 给 `/api/online/status` 用的人类可读说明（别让人摸黑）。
    pub fn describe(&self) -> String {
        if self.any {
            return format!(
                "直链白名单已放开：允许任意 http(s) 直链（{} 为真，自建/测试用，注意 SSRF 风险）",
                DIRECT_ANY_ENV
            );
        }
        if self.extra.is_empty() {
            return format!(
                "直链白名单为空：只允许官方源站直链（{} 个域名）。自建 NAS 请把主机名加进 config.json 的 onlineDirectHosts 或环境变量 {}",
                DIRECT_HOSTS.len(),
                DIRECT_HOSTS_ENV
            );
        }
        return format!(
            "官方源站 + {} 个自定义域名：{}（等号或子域匹配，不支持通配符）",
            self.extra.len(),
            self.extra.join(", ")
        );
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
        // 汽水音乐封面 CDN：代理封面不能因白名单缺域名而 400。
        assert!(p
            .check("https://p3-luna.douyinpic.com/img/a~tplv-x-crop-center:500:500.jpg")
            .is_ok());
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

    /// 空配置 = Go 的默认口径（只有内置 8 个源站域名）：内网/自建 NAS 默认拒。
    #[test]
    fn empty_config_still_rejects_private_targets() {
        let p = DirectPolicy::resolve(false, &[] as &[&str]);
        for bad in [
            "http://192.168.1.9/x.mp3",
            "http://10.0.0.5/x.mp3",
            "http://127.0.0.1/x.mp3",
            "http://nas.local/x.mp3",
        ] {
            let err = p.check(bad).unwrap_err();
            assert!(err.contains("不在直链白名单"), "{bad} → {err}");
        }
        assert!(p.extra.is_empty(), "空配置不该有追加项");
        assert!(p.describe().contains("直链白名单为空"), "{}", p.describe());
        // 内置源站照旧放行
        assert!(p.check("https://webfs.tx.kugou.com/a.mp3").is_ok());
    }

    /// 配了具体主机名就只放行那台（等于 Go 的 `host == d`）。
    #[test]
    fn configured_host_allows_exactly_that_nas() {
        let p = DirectPolicy::resolve(false, &["192.168.1.5"]);
        assert_eq!(
            p.check("http://192.168.1.5:8080/music/a.mp3").unwrap(),
            "192.168.1.5"
        );
        assert!(
            p.check("http://192.168.1.6/a.mp3").is_err(),
            "同网段其它主机不该被顺带放行"
        );
        assert!(p.check("http://192.168.1.50/a.mp3").is_err());
        assert!(p.describe().contains("192.168.1.5"), "{}", p.describe());
    }

    /// 子域通配由「后缀匹配」实现（Go 同款），不需要也不支持 `*`。
    #[test]
    fn configured_domain_covers_subdomains() {
        let p = DirectPolicy::resolve(false, &["mydomain.com"]);
        assert!(p.check("https://media.mydomain.com/a.mp3").is_ok());
        assert!(p.check("https://a.b.mydomain.com/a.mp3").is_ok());
        assert!(p.check("https://mydomain.com/a.mp3").is_ok());
        assert!(
            p.check("https://evil-mydomain.com/a.mp3").is_err(),
            "后缀冒充必须仍然挡掉"
        );
    }

    /// 非法配置项被拒（`*` 不支持，写通配要报错而不是静默无效）。
    #[test]
    fn invalid_entries_are_rejected_with_reason() {
        for bad in [
            "*.mydomain.com",
            "http://nas.local",
            "nas.local/a.mp3",
            "user@nas.local",
            ".leading.dot",
            "trailing.dot.",
        ] {
            let err = DirectPolicy::validate_extra(&[bad]).unwrap_err();
            assert!(err.contains("直链白名单"), "{bad} → {err}");
        }
        // 合法项（含端口写法）通过，并且去重、小写化
        let ok = DirectPolicy::validate_extra(&[" NAS.Local ", "nas.local", ""]).unwrap();
        assert_eq!(ok, vec!["nas.local".to_string()]);

        // 逐项清洗：坏项只丢自己，好项照用
        let (ok, bad) = DirectPolicy::clean_extra(&["192.168.1.5", "*.x.com", " Example.COM "]);
        assert_eq!(ok, vec!["192.168.1.5".to_string(), "example.com".to_string()]);
        assert_eq!(bad, vec!["*.x.com".to_string()]);
    }

    /// `resolve` 把配置项与环境变量合成同一张表，`any` 取或。
    #[test]
    fn resolve_merges_config_and_env() {
        let p = DirectPolicy::resolve(true, &["cfg.example"]);
        assert!(p.any, "配置里 any=true 必须生效");
        assert!(p.check("http://anything.test/a.mp3").is_ok());

        let p = DirectPolicy::resolve(false, &["cfg.example"]);
        assert!(p.check("https://x.cfg.example/a.mp3").is_ok());
        // 环境变量若也配了，两边都在表里（CI 里通常为空，断言只需包含配置项）
        assert!(p.extra.iter().any(|h| h == "cfg.example"));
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
