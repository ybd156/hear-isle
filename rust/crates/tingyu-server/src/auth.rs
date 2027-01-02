//! 认证与来源校验。
//!
//! 和 Go 版逐字对齐的三件事：
//! 1. token 的四个来源顺序（Authorization → X-Auth-Token → ?token= → cookie ty_token）；
//! 2. 写请求的 Origin 校验（缺 Origin 放行，有不匹配 403）；
//! 3. 401/403 的文案（前端按文案做提示）。

use axum::http::{header, HeaderMap, Method};
use std::collections::HashMap;
use std::net::IpAddr;

use crate::envelope::ApiError;

/// 通过认证后的调用者身份。
#[derive(Debug, Clone)]
pub struct Ctx {
    pub user: String,
    pub token: String,
    pub admin: bool,
    /// 管理员分配给他的设置分组权限（见 `PERM_GROUPS`）。
    pub perms: Vec<String>,
}

impl Ctx {
    /// 是否有权管理某个设置分组（管理员恒为 true）。
    pub fn can(&self, group: &str) -> bool {
        self.admin || self.perms.iter().any(|p| p == group)
    }
}

/// 可分配权限的设置分组（与前端设置页的 group 一致）。
pub const PERM_GROUPS: &[&str] = &[
    "general",
    "storage",
    "sources",
    "fnos",
    "playback",
    "appearance",
    "network",
];

/// 设置键 → 所属分组。未列出的键只有管理员能改。
pub fn setting_group(key: &str) -> &'static str {
    match key {
        "scanInterval" | "dedupe" | "filenameRule" | "transcodeBitrate" | "transcodeFormat"
        | "deleteMode" | "trashOff" | "trashDays" | "coverEnrichOff" | "lyricEnrichOff"
        | "autosave_preview" => "general",
        "preferSource" | "preferFormat" | "sourceTimeout" | "sourceLimit" | "previewQuality"
        | "lyricPrefer" | "crossOff" | "crossOrder" | "lxOnly" | "lxFirst" | "lxFixedOrder"
        | "lxTopOnly" | "lxAutoUpdate" => "sources",
        "chartsInLibrary" | "scrapeFields" => "storage",
        "downloadConcurrency" | "downloadRateKbps" => "playback",
        k if k.starts_with("fnos") => "fnos",
        _ => "admin",
    }
}

pub fn token_from(headers: &HeaderMap, q: &HashMap<String, String>) -> String {
    if let Some(v) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        let v = v.trim();
        if let Some(rest) = v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")) {
            let t = rest.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    if let Some(v) = headers.get("x-auth-token").and_then(|v| v.to_str().ok()) {
        let t = v.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Some(t) = q.get("token") {
        let t = t.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    cookie(headers, "ty_token")
}

pub fn cookie(headers: &HeaderMap, name: &str) -> String {
    let mut out = String::new();
    for hv in headers.get_all(header::COOKIE).iter() {
        let Ok(raw) = hv.to_str() else { continue };
        for part in raw.split(';') {
            let part = part.trim();
            if let Some((k, v)) = part.split_once('=') {
                if k.trim() == name {
                    out = v.trim().to_string();
                }
            }
        }
    }
    out
}

fn host_of(headers: &HeaderMap) -> String {
    for key in ["x-forwarded-host", "host"] {
        if let Some(v) = headers.get(key).and_then(|v| v.to_str().ok()) {
            let v = v.split(',').next().unwrap_or(v).trim();
            if !v.is_empty() {
                return v.to_ascii_lowercase();
            }
        }
    }
    String::new()
}

/// `originOK`：GET/HEAD/OPTIONS 直接放行；其余若带 Origin，必须与 Host 或
/// X-Forwarded-Host 相等。没有 Origin（原生 App、curl）也放行。
pub fn origin_ok(headers: &HeaderMap, method: &Method) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return true;
    }
    // 飞牛统一网关会改写 Host（Unix Socket 上游看到的是本地地址），外部
    // Origin 与 Host 自然不相等；只对经 Unix Socket 注入随机标记的请求放行，
    // TCP 直连伪造该头无法通过随机值校验。
    if headers
        .get(crate::state::GATEWAY_MARKER_HEADER)
        .and_then(|v| v.to_str().ok())
        == Some(crate::state::gateway_marker())
    {
        return true;
    }
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if origin.is_empty() || origin == "null" {
        // "null" 是 file:// / 沙箱 iframe 的来源，Go 版按「无来源」放行。
        return true;
    }
    let host = host_of(headers);
    if host.is_empty() {
        return true;
    }
    let bare = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
        .unwrap_or(&origin);
    bare == host
}

/// `auth` 包装器：先 origin，再 token。
pub fn guard(headers: &HeaderMap, method: &Method) -> Result<(), ApiError> {
    if !origin_ok(headers, method) {
        return Err(ApiError::forbidden("跨站请求被拒绝"));
    }
    Ok(())
}

pub fn unauthorized() -> ApiError {
    ApiError::unauthorized("未登录或登录已过期")
}

/// 反代信任策略，逐条对齐 Go `tingyu/proxytrust.go`。
///
/// 默认（`SY_TRUST_PROXY` 未设）= **不采信任何转发头**：客户端 IP 只取 TCP 对端。
/// 这既是 Go 的默认值，也是唯一安全的默认值——`X-Forwarded-For` 是客户端可以
/// 随便写的，无条件相信它等于让人伪造来源 IP 绕开登录失败限流。
#[derive(Debug, Clone)]
pub struct ProxyTrust {
    enabled: bool,
    nets: Vec<(IpAddr, u8)>,
    /// Cloudflare 公开边缘段：始终视为可信代理（仍受 enabled 总开关约束）。
    cf_nets: Vec<(IpAddr, u8)>,
}

/// Go 的默认信任网段（`defaultTrustedCIDRs`）：本机 + 三段私有地址。
const DEFAULT_TRUSTED_CIDRS: [&str; 5] = [
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "127.0.0.1/32",
    "::1/128",
];

impl ProxyTrust {
    /// 完全不信转发头（默认策略）。
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            nets: Vec::new(),
            cf_nets: Vec::new(),
        }
    }

    /// 由 `SY_TRUST_PROXY` / `SY_TRUSTED_CIDRS` 构造。`cidrs` 为空时用 Go 的默认私有网段。
    ///
    /// 任一项解析失败就整体失败（返回 `Err`）——调用方会退化成「不信转发头」，
    /// 与 Go 的「配置无效则忽略 X-Forwarded-*」一致，绝不半信半疑地放行一部分。
    pub fn from_config(enabled: bool, cidrs: &str) -> Result<Self, String> {
        if !enabled {
            return Ok(Self::disabled());
        }
        let raw: Vec<String> = if cidrs.trim().is_empty() {
            DEFAULT_TRUSTED_CIDRS.iter().map(|s| s.to_string()).collect()
        } else {
            cidrs
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        if raw.is_empty() {
            return Err("SY_TRUSTED_CIDRS 里没有有效网段".to_string());
        }
        let mut nets = Vec::with_capacity(raw.len());
        for item in &raw {
            nets.push(parse_trusted_net(item)?);
        }
        let mut cf_nets = Vec::new();
        for item in tingyu_core::infra::proxytrust::CLOUDFLARE_IPV4_CIDRS
            .iter()
            .chain(tingyu_core::infra::proxytrust::CLOUDFLARE_IPV6_CIDRS.iter())
        {
            cf_nets.push(parse_trusted_net(item)?);
        }
        Ok(Self {
            enabled: true,
            nets,
            cf_nets,
        })
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// 规范化后的信任网段（启动日志与设置页展示用）。
    pub fn cidrs(&self) -> Vec<String> {
        self.nets
            .iter()
            .map(|(ip, bits)| format!("{ip}/{bits}"))
            .collect()
    }

    fn trusted(&self, ip: IpAddr) -> bool {
        self.nets
            .iter()
            .any(|(net, bits)| ip_in_net(ip, *net, *bits))
            || self
                .cf_nets
                .iter()
                .any(|(net, bits)| ip_in_net(ip, *net, *bits))
    }

    /// 对端是否属于 Cloudflare 边缘段（决定是否优先采信 `CF-Connecting-IP`）。
    fn is_cloudflare(&self, ip: IpAddr) -> bool {
        self.cf_nets
            .iter()
            .any(|(net, bits)| ip_in_net(ip, *net, *bits))
    }

    /// 客户端 IP。采信条件与 Go 完全一致：**开启 + 对端落在可信网段**；
    /// 取值时从右往左跳过可信跳，第一个非可信地址才是真实客户端
    /// （更左侧的条目可以被客户端伪造，一律忽略）。
    pub fn client_ip(&self, headers: &HeaderMap, peer: Option<IpAddr>) -> String {
        let peer_str = peer
            .map(|p| p.to_string())
            .unwrap_or_else(|| "127.0.0.1".to_string());
        let Some(peer_ip) = peer else {
            // 拿不到对端地址时无法判断来源是否可信，宁可不采信。
            return peer_str;
        };
        if !self.enabled || !self.trusted(peer_ip) {
            return peer_str;
        }
        let from_cf = || {
            headers
                .get("cf-connecting-ip")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(',').next())
                .and_then(parse_ip_loose)
                .map(|ip| ip.to_string())
        };
        let from_xff = || {
            let v = headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())?;
            for part in v.rsplit(',') {
                if let Some(ip) = parse_ip_loose(part) {
                    if self.trusted(ip) {
                        continue;
                    }
                    return Some(ip.to_string());
                }
            }
            None
        };
        // 对端是 Cloudflare：优先 CF-Connecting-IP（CF 会覆盖该头），缺失/非法再走 XFF；
        // 对端是普通可信反代（本机/私网）：XFF 优先，缺失时退 CF-Connecting-IP。
        let picked = if self.is_cloudflare(peer_ip) {
            from_cf().or_else(from_xff)
        } else {
            from_xff().or_else(from_cf)
        };
        if let Some(ip) = picked {
            return ip;
        }
        peer_str
    }
}

/// `a.b.c.d/n`、`a.b.c.d`、`[::1]/128`、`::1` 都接受；单个 IP 按 /32 或 /128 处理。
fn parse_trusted_net(raw: &str) -> Result<(IpAddr, u8), String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("空字符串".to_string());
    }
    let (ip_part, bits) = match s.rsplit_once('/') {
        Some((a, b)) => {
            let bits: u8 = b
                .trim()
                .parse()
                .map_err(|_| format!("无效的信任网段 \"{s}\"：掩码不是 0-128 的数字"))?;
            (a.trim(), Some(bits))
        }
        None => (s, None),
    };
    let ip = parse_ip_loose(ip_part)
        .ok_or_else(|| format!("无效的信任网段 \"{s}\"：既不是 CIDR 也不是 IP"))?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    let bits = bits.unwrap_or(max);
    if bits > max {
        return Err(format!("无效的信任网段 \"{s}\"：掩码超过 {max}"));
    }
    Ok((ip, bits))
}

/// 宽松解析 IP：`1.2.3.4`、`1.2.3.4:80`、`[::1]:80`、`[::1]`、`::1`。
fn parse_ip_loose(raw: &str) -> Option<IpAddr> {
    let s = raw.trim().trim_matches('"');
    if s.is_empty() {
        return None;
    }
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some(ip);
    }
    if let Some(rest) = s.strip_prefix('[') {
        let host = rest.split(']').next().unwrap_or(rest);
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Some(ip);
        }
    }
    // `ip:port` 形态（IPv4 只可能是最后一个冒号）
    if let Some((host, port)) = s.rsplit_once(':') {
        if port.parse::<u16>().is_ok() {
            if let Ok(ip) = host.parse::<IpAddr>() {
                return Some(ip);
            }
        }
    }
    None
}

/// 前 `bits` 位相同即视为同一个网段。
fn ip_in_net(ip: IpAddr, net: IpAddr, bits: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            let bits = bits.min(32);
            let mask = if bits == 0 {
                0u32
            } else {
                u32::MAX << (32 - bits as u32)
            };
            (u32::from(a) & mask) == (u32::from(n) & mask)
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => {
            let bits = bits.min(128) as usize;
            let (ab, nb) = (a.octets(), n.octets());
            let full = bits / 8;
            if ab[..full] != nb[..full] {
                return false;
            }
            let rest = bits % 8;
            if rest == 0 {
                return true;
            }
            let mask = 0xffu8 << (8 - rest as u32);
            (ab[full] & mask) == (nb[full] & mask)
        }
        _ => false,
    }
}

/// `isLocalIP`：解析失败按本机处理（Go 版同样宽容）。
pub fn is_local_ip(raw: &str) -> bool {
    let raw = raw.trim();
    if raw.is_empty() {
        return true;
    }
    let candidate = raw
        .strip_prefix('[')
        .and_then(|s| s.split(']').next())
        .unwrap_or(raw);
    let candidate = candidate.split('%').next().unwrap_or(candidate);
    match candidate.parse::<IpAddr>() {
        Ok(ip) => match ip {
            IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unique_local()
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
                    || v6
                        .to_ipv4_mapped()
                        .map(|v4| v4.is_loopback() || v4.is_private())
                        .unwrap_or(false)
            }
        },
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn xff(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", HeaderValue::from_str(v).expect("头部合法"));
        h
    }

    fn ip(s: &str) -> Option<IpAddr> {
        Some(s.parse().expect("IP 字面量"))
    }

    /// 默认（SY_TRUST_PROXY 未开）：X-Forwarded-For 一律不看，只认 TCP 对端。
    /// 这条是防伪造的核心：客户端自己写 XFF 不能把自己变成 127.0.0.1。
    #[test]
    fn disabled_policy_ignores_forwarded_for() {
        let p = ProxyTrust::disabled();
        assert_eq!(
            p.client_ip(&xff("1.1.1.1"), ip("192.168.1.20")),
            "192.168.1.20",
            "没开 SY_TRUST_PROXY 时不能采信 XFF"
        );
        // 连「对端是回环」也不采信：回环恰恰是最容易被伪造目标的那一段。
        assert_eq!(p.client_ip(&xff("1.1.1.1"), ip("127.0.0.1")), "127.0.0.1");
    }

    /// 开启后：只信可信网段对端发来的 XFF，且从右往左跳过可信跳。
    #[test]
    fn trusted_peer_uses_rightmost_untrusted_hop() {
        let p = ProxyTrust::from_config(true, "10.0.0.0/8").expect("合法网段");
        assert_eq!(
            p.client_ip(&xff("6.6.6.6, 10.0.0.9"), ip("10.0.0.5")),
            "6.6.6.6",
            "右侧 10.0.0.9 是可信跳应跳过，真实客户端是 6.6.6.6"
        );
        // XFF 里全是可信跳 → 退回对端，不瞎猜。
        assert_eq!(p.client_ip(&xff("10.0.0.7"), ip("10.0.0.5")), "10.0.0.5");
    }

    /// 对端不在可信网段：即便开了也不采信（防「内网口子」被外部直连滥用）。
    #[test]
    fn untrusted_peer_is_ignored_even_when_enabled() {
        let p = ProxyTrust::from_config(true, "10.0.0.0/8").expect("合法网段");
        assert_eq!(p.client_ip(&xff("6.6.6.6"), ip("8.8.8.8")), "8.8.8.8");
    }

    /// 拿不到对端地址时无法判断来源是否可信 —— 宁可不采信。
    #[test]
    fn missing_peer_never_trusts_headers() {
        let p = ProxyTrust::from_config(true, "127.0.0.1/32").expect("合法网段");
        assert_eq!(p.client_ip(&xff("1.1.1.1"), None), "127.0.0.1");
    }

    /// 空 `SY_TRUSTED_CIDRS` = Go 的默认私有网段；非法项整体失败（调用方退化成不信）。
    #[test]
    fn default_cidrs_and_invalid_config() {
        let p = ProxyTrust::from_config(true, "").expect("空串用默认网段");
        assert!(p.cidrs().contains(&"10.0.0.0/8".to_string()));
        assert!(
            ProxyTrust::from_config(true, "10.0.0.0/8,nonsense").is_err(),
            "有任何一项非法就必须整体失败，不能半信半疑"
        );
        assert_eq!(
            ProxyTrust::from_config(true, "192.168.1.5").expect("单个 IP 按 /32").cidrs(),
            vec!["192.168.1.5/32"]
        );
    }

    fn cf(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("cf-connecting-ip", HeaderValue::from_str(v).expect("头部合法"));
        h
    }

    /// Cloudflare 橙云回源：对端是 CF 段 → 采信转发头，且 CF-Connecting-IP 优先。
    #[test]
    fn cloudflare_peer_prefers_cf_connecting_ip() {
        let p = ProxyTrust::from_config(true, "").expect("合法网段");
        // 自定义网段里没有 CF，但 CF 段始终可信（enabled 时）。
        let p_custom = ProxyTrust::from_config(true, "10.0.0.0/8").expect("合法网段");
        assert_eq!(
            p_custom.client_ip(&xff("1.2.3.4, 172.64.1.2"), ip("172.64.1.2")),
            "1.2.3.4"
        );
        assert_eq!(
            p_custom.client_ip(&cf("9.9.9.9"), ip("172.64.1.2")),
            "9.9.9.9"
        );
        let mut both = xff("1.2.3.4, 172.64.1.2");
        both.insert("cf-connecting-ip", HeaderValue::from_str("9.9.9.9").unwrap());
        assert_eq!(
            p.client_ip(&both, ip("172.64.1.2")),
            "9.9.9.9",
            "CF 对端时 CF-Connecting-IP 优先于 XFF"
        );
        // CF-Connecting-IP 非法 → 退回 XFF。
        let mut bad = xff("1.2.3.4, 172.64.1.2");
        bad.insert("cf-connecting-ip", HeaderValue::from_str("nope").unwrap());
        assert_eq!(p.client_ip(&bad, ip("172.64.1.2")), "1.2.3.4");
        // IPv6 CF 段同样可信。
        assert_eq!(p.client_ip(&cf("9.9.9.9"), ip("2606:4700::1")), "9.9.9.9");
        // 非可信对端伪造 CF-Connecting-IP：忽略，退回对端。
        assert_eq!(
            p.client_ip(&cf("9.9.9.9"), ip("8.8.8.8")),
            "8.8.8.8",
            "只有可信代理段（原网段 + CF 段）才采信 CF-Connecting-IP"
        );
        // 私网反代：XFF 优先；XFF 缺失时退 CF-Connecting-IP。
        assert_eq!(p.client_ip(&cf("9.9.9.9"), ip("10.0.0.5")), "9.9.9.9");
        let mut priv_both = xff("1.2.3.4, 10.0.0.5");
        priv_both.insert("cf-connecting-ip", HeaderValue::from_str("9.9.9.9").unwrap());
        assert_eq!(p.client_ip(&priv_both, ip("10.0.0.5")), "1.2.3.4");
        // 关闭总开关：CF 段也不采信。
        assert_eq!(
            ProxyTrust::disabled().client_ip(&cf("9.9.9.9"), ip("172.64.1.2")),
            "172.64.1.2"
        );
    }
}

#[cfg(test)]
mod gateway_origin_tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn gateway_marker_allows_rewritten_host_origin() {
        let mut h = HeaderMap::new();
        h.insert("host", HeaderValue::from_static("localhost"));
        h.insert("origin", HeaderValue::from_static("https://nas.example:5667"));
        assert!(!origin_ok(&h, &Method::POST));
        h.insert(
            crate::state::GATEWAY_MARKER_HEADER,
            HeaderValue::from_str(crate::state::gateway_marker()).unwrap(),
        );
        assert!(origin_ok(&h, &Method::POST));
        h.insert(
            crate::state::GATEWAY_MARKER_HEADER,
            HeaderValue::from_static("forged"),
        );
        assert!(!origin_ok(&h, &Method::POST));
    }
}
