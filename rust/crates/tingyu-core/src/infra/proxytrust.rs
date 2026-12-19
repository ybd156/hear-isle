//! 反向代理信任策略（对应 Go 的 proxytrust.go）。
//!
//! 只有**来源 IP 命中信任网段**时才采信 `X-Forwarded-For` / `-Proto` / `-Host`，
//! 否则这些头一律忽略 —— 否则任何人都能自带 `X-Forwarded-For: 127.0.0.1`
//! 冒充本机，直接绕过「仅本机可管理」这类判断。
//!
//! XFF 取值从**右往左**扫：右侧是最近一跳，左侧可能被客户端伪造。

use std::fmt;
use std::net::IpAddr;

use crate::infra::InfraError;

/// 未显式配置时默认信任的本机/私有网段。
pub const DEFAULT_TRUSTED_CIDRS: [&str; 5] = [
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "127.0.0.1/32",
    "::1/128",
];

/// Cloudflare 公开边缘段（IPv4，https://www.cloudflare.com/ips-v4）。
///
/// 走 Cloudflare 代理（橙云）时，回源请求的 TCP 对端是 CF 边缘节点，真实
/// 客户端在 `CF-Connecting-IP` / `X-Forwarded-For` 里。只有对端落在这些段
/// （或原可信网段）时才采信转发头。
pub const CLOUDFLARE_IPV4_CIDRS: [&str; 15] = [
    "173.245.48.0/20",
    "103.21.244.0/22",
    "103.22.200.0/22",
    "103.31.4.0/22",
    "141.101.64.0/18",
    "108.162.192.0/18",
    "190.93.240.0/20",
    "188.114.96.0/20",
    "197.234.240.0/22",
    "198.41.128.0/17",
    "162.158.0.0/15",
    "104.16.0.0/13",
    "104.24.0.0/14",
    "172.64.0.0/13",
    "131.0.72.0/22",
];

/// Cloudflare 公开边缘段（IPv6，https://www.cloudflare.com/ips-v6）。
pub const CLOUDFLARE_IPV6_CIDRS: [&str; 7] = [
    "2400:cb00::/32",
    "2606:4700::/32",
    "2803:f800::/32",
    "2405:b500::/32",
    "2405:8100::/32",
    "2a06:98c0::/29",
    "2c0f:f248::/32",
];

/// 一个 CIDR 段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpNet {
    pub addr: IpAddr,
    pub prefix: u8,
}

fn mask_v4(v: u32, prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        v & (u32::MAX << (32 - prefix))
    }
}

fn mask_v6(v: u128, prefix: u8) -> u128 {
    if prefix == 0 {
        0
    } else {
        v & (u128::MAX << (128 - prefix))
    }
}

impl IpNet {
    /// 解析 `a.b.c.d/n` 或单个 IP（自动补 /32、/128）。
    pub fn parse(s: &str) -> Result<Self, InfraError> {
        let s = s.trim();
        if s.is_empty() {
            return Err(InfraError::msg("空字符串"));
        }
        if let Some((host, bits)) = s.split_once('/') {
            let addr: IpAddr = host
                .trim()
                .parse()
                .map_err(|_| InfraError::msg(format!("无效的网段 {s}")))?;
            let prefix: u8 = bits
                .trim()
                .parse()
                .map_err(|_| InfraError::msg(format!("无效的前缀长度 {s}")))?;
            let max = if addr.is_ipv4() { 32 } else { 128 };
            if prefix > max {
                return Err(InfraError::msg(format!("前缀长度越界 {s}")));
            }
            return Ok(Self { addr, prefix });
        }
        let ip = parse_addr_ip(s).ok_or_else(|| InfraError::msg(format!("既不是 CIDR 也不是 IP：{s}")))?;
        let prefix = if ip.is_ipv4() { 32 } else { 128 };
        Ok(Self { addr: ip, prefix })
    }

    /// 网络地址（掩码之后），与 Go 的 `net.IPNet.String()` 一致。
    pub fn network(&self) -> IpAddr {
        match self.addr {
            IpAddr::V4(v4) => IpAddr::V4(mask_v4(u32::from(v4), self.prefix).into()),
            IpAddr::V6(v6) => IpAddr::V6(mask_v6(u128::from(v6), self.prefix).into()),
        }
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        // v4-mapped v6 归一成 v4 再比，否则 `::ffff:10.0.0.1` 会漏判
        let ip = match ip {
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(v6),
            },
            other => other,
        };
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(cand)) => {
                mask_v4(u32::from(cand), self.prefix) == mask_v4(u32::from(net), self.prefix)
            }
            (IpAddr::V6(net), IpAddr::V6(cand)) => {
                mask_v6(u128::from(cand), self.prefix) == mask_v6(u128::from(net), self.prefix)
            }
            _ => false,
        }
    }
}

impl fmt::Display for IpNet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.network(), self.prefix)
    }
}

/// 解析 `ip`、`ip:port`、`[v6]:port`、`[v6]` 等形态。
pub fn parse_addr_ip(s: &str) -> Option<IpAddr> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some(ip);
    }
    // [v6]:port / [v6]
    if let Some(stripped) = s.strip_prefix('[') {
        if let Some(end) = stripped.find(']') {
            let host = &stripped[..end];
            let after = &stripped[end + 1..];
            if after.is_empty() || after.starts_with(':') {
                if let Ok(ip) = host.parse::<IpAddr>() {
                    return Some(ip);
                }
            }
        }
    }
    // ip:port
    if let Some((host, port)) = s.rsplit_once(':') {
        if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
                return Some(ip);
            }
        }
    }
    let trimmed = s.trim_matches(['[', ']']);
    trimmed.parse::<IpAddr>().ok()
}

/// 请求来源 IP（解析失败时原样返回，便于排查异常形态）。
pub fn client_ip(remote_addr: &str) -> String {
    let addr = remote_addr.trim();
    if addr.is_empty() {
        return String::new();
    }
    if let Some(ip) = parse_addr_ip(addr) {
        return ip.to_string();
    }
    addr.to_string()
}

/// 反向代理信任策略。
#[derive(Debug, Clone, Default)]
pub struct ProxyTrust {
    pub enabled: bool,
    /// 规范化后的网段字符串（掩码后），用于展示/回写设置。
    pub trusted_cidrs: Vec<String>,
    networks: Vec<IpNet>,
    /// Cloudflare 公开边缘段：始终视为可信代理（仍受 `enabled` 总开关约束）。
    cf_networks: Vec<IpNet>,
}

impl ProxyTrust {
    /// `cidrs` 为空时使用默认私有网段；单个 IP 自动按 /32 或 /128 处理。
    pub fn new(enabled: bool, cidrs: &str) -> Result<Self, InfraError> {
        let raw = cidrs.trim();
        let items: Vec<String> = if raw.is_empty() {
            DEFAULT_TRUSTED_CIDRS.iter().map(|s| s.to_string()).collect()
        } else {
            raw.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        let mut networks = Vec::with_capacity(items.len());
        let mut trusted_cidrs = Vec::with_capacity(items.len());
        for item in items {
            let net = IpNet::parse(&item)
                .map_err(|e| InfraError::msg(format!("proxytrust: 无效的信任网段 {item:?}: {e}")))?;
            networks.push(net);
            trusted_cidrs.push(net.to_string());
        }
        Ok(Self {
            enabled,
            trusted_cidrs,
            networks,
            cf_networks: cloudflare_networks(),
        })
    }

    /// 默认（仅本机 + 私有网段）且启用。
    pub fn local_default() -> Self {
        Self::new(true, "").expect("默认网段必须可解析")
    }

    pub fn trusted(&self, ip: IpAddr) -> bool {
        self.networks.iter().any(|n| n.contains(ip))
            || self.cf_networks.iter().any(|n| n.contains(ip))
    }

    /// 对端是否属于 Cloudflare 边缘段（决定是否优先采信 `CF-Connecting-IP`）。
    pub fn is_cloudflare(&self, ip: IpAddr) -> bool {
        self.cf_networks.iter().any(|n| n.contains(ip))
    }

    /// 从 `X-Forwarded-For` 里取真实客户端：
    /// 从右往左跳过可信跳，遇到的第一个非信任地址即客户端。
    pub fn client_from_xff(&self, xff: &str) -> Option<String> {
        let parts: Vec<&str> = xff.split(',').collect();
        for part in parts.iter().rev() {
            let s = part.trim();
            if s.is_empty() {
                continue;
            }
            let ip = match parse_addr_ip(s) {
                Some(ip) => ip,
                None => continue,
            };
            if self.trusted(ip) {
                continue;
            }
            return Some(ip.to_string());
        }
        None
    }

    /// 是否应该采信转发头：来源必须可信。
    pub fn should_trust_remote(&self, remote_addr: &str) -> bool {
        if !self.enabled {
            return false;
        }
        match parse_addr_ip(remote_addr) {
            Some(ip) => self.trusted(ip),
            None => false,
        }
    }

    /// 从转发头里取真实客户端（仅当对端是可信代理：原网段或 Cloudflare 段）。
    ///
    /// * 对端是 Cloudflare：优先 `CF-Connecting-IP`，缺失/非法再走 XFF；
    /// * 对端是普通可信反代（本机/私网）：优先 XFF，缺失再退 `CF-Connecting-IP`
    ///   （常见拓扑：本机 nginx 再转发到 Cloudflare）。
    /// * 对端不可信或未启用：返回 `None`，调用方应退回 TCP 对端。
    pub fn client_ip(
        &self,
        remote_addr: &str,
        xff: Option<&str>,
        cf_connecting_ip: Option<&str>,
    ) -> Option<String> {
        if !self.should_trust_remote(remote_addr) {
            return None;
        }
        let remote_ip = parse_addr_ip(remote_addr)?;
        let from_cf = || {
            cf_connecting_ip
                .and_then(|v| v.split(',').next())
                .and_then(parse_addr_ip)
                .map(|ip| ip.to_string())
        };
        let from_xff = || xff.and_then(|v| self.client_from_xff(v));
        if self.is_cloudflare(remote_ip) {
            from_cf().or_else(from_xff)
        } else {
            from_xff().or_else(from_cf)
        }
    }
}

fn cloudflare_networks() -> Vec<IpNet> {
    CLOUDFLARE_IPV4_CIDRS
        .iter()
        .chain(CLOUDFLARE_IPV6_CIDRS.iter())
        .map(|s| IpNet::parse(s).expect("Cloudflare 网段字面量必须合法"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn default_cidrs_when_empty() {
        let p = ProxyTrust::new(true, "").unwrap();
        assert_eq!(p.trusted_cidrs.len(), DEFAULT_TRUSTED_CIDRS.len());
        assert_eq!(p.trusted_cidrs[0], "10.0.0.0/8");
        assert_eq!(p.trusted_cidrs[3], "127.0.0.1/32");
        assert_eq!(p.trusted_cidrs[4], "::1/128");
        assert!(p.trusted(ip("127.0.0.1")));
        assert!(p.trusted(ip("192.168.1.30")));
        assert!(p.trusted(ip("172.16.0.9")));
        assert!(p.trusted(ip("::1")));
        assert!(!p.trusted(ip("8.8.8.8")));
        assert!(!p.trusted(ip("172.32.0.1")));
    }

    #[test]
    fn custom_cidrs_and_bare_ip() {
        let p = ProxyTrust::new(true, " 10.0.0.0/8 , 192.168.1.0/24, 127.0.0.1 ,").unwrap();
        assert_eq!(
            p.trusted_cidrs,
            vec!["10.0.0.0/8", "192.168.1.0/24", "127.0.0.1/32"]
        );
        assert!(p.trusted(ip("10.9.9.9")));
        assert!(p.trusted(ip("192.168.1.255")));
        assert!(!p.trusted(ip("192.168.2.1")));
        assert!(p.trusted(ip("127.0.0.1")));
    }

    #[test]
    fn invalid_cidrs_are_rejected() {
        assert!(ProxyTrust::new(true, "10.0.0.0/33").is_err());
        assert!(ProxyTrust::new(true, "abc").is_err());
        assert!(ProxyTrust::new(true, "10.0.0.0/8, nope").is_err());
        assert!(IpNet::parse("::1/129").is_err());
        assert!(IpNet::parse("").is_err());
    }

    #[test]
    fn network_is_masked() {
        let n = IpNet::parse("192.168.1.77/24").unwrap();
        assert_eq!(n.to_string(), "192.168.1.0/24");
        assert!(n.contains(ip("192.168.1.1")));
        assert!(!n.contains(ip("192.168.2.1")));
        let n = IpNet::parse("10.1.2.3").unwrap();
        assert_eq!(n.to_string(), "10.1.2.3/32");
    }

    #[test]
    fn v4_mapped_v6_is_matched() {
        let p = ProxyTrust::new(true, "127.0.0.1/32").unwrap();
        assert!(p.trusted(ip("::ffff:127.0.0.1")));
    }

    #[test]
    fn xff_walks_right_to_left() {
        let p = ProxyTrust::new(true, "10.0.0.0/8, 127.0.0.1").unwrap();
        // 最右是可信反代，左边第一个非信任才是客户端
        assert_eq!(
            p.client_from_xff("1.2.3.4, 10.0.0.5").as_deref(),
            Some("1.2.3.4")
        );
        // 只有可信跳 → 没有客户端
        assert_eq!(p.client_from_xff("10.0.0.5, 10.0.0.6"), None);
        // 空段与不可解析段跳过
        assert_eq!(
            p.client_from_xff(" , 8.8.8.8 , , unknown , 10.0.0.1").as_deref(),
            Some("8.8.8.8")
        );
        assert_eq!(p.client_from_xff(""), None);
    }

    #[test]
    fn addr_parsing_shapes() {
        assert_eq!(parse_addr_ip("1.2.3.4"), Some(ip("1.2.3.4")));
        assert_eq!(parse_addr_ip("1.2.3.4:52100"), Some(ip("1.2.3.4")));
        assert_eq!(parse_addr_ip("[::1]:52100"), Some(ip("::1")));
        assert_eq!(parse_addr_ip("[::1]"), Some(ip("::1")));
        assert_eq!(parse_addr_ip("::1"), Some(ip("::1")));
        assert_eq!(parse_addr_ip("  1.2.3.4  "), Some(ip("1.2.3.4")));
        assert_eq!(parse_addr_ip(""), None);
        assert_eq!(parse_addr_ip("nope"), None);
    }

    #[test]
    fn client_ip_forms() {
        assert_eq!(client_ip("1.2.3.4:5555"), "1.2.3.4");
        assert_eq!(client_ip("[::1]:5555"), "::1");
        assert_eq!(client_ip(" 1.2.3.4 "), "1.2.3.4");
        assert_eq!(client_ip(""), "");
        // 解析不了就原样返回，便于排查
        assert_eq!(client_ip("weird"), "weird");
    }

    #[test]
    fn trust_requires_enabled() {
        let p = ProxyTrust::new(false, "").unwrap();
        assert!(!p.should_trust_remote("127.0.0.1"));
        let p = ProxyTrust::new(true, "").unwrap();
        assert!(p.should_trust_remote("127.0.0.1:1234"));
        assert!(!p.should_trust_remote("8.8.8.8:1234"));
        assert!(!p.should_trust_remote(""));
    }

    #[test]
    fn cloudflare_ranges_are_trusted_when_enabled() {
        let p = ProxyTrust::new(true, "").unwrap();
        // 全部 22 段都能解析且各自网络地址命中。
        for s in CLOUDFLARE_IPV4_CIDRS.iter().chain(CLOUDFLARE_IPV6_CIDRS.iter()) {
            let n = IpNet::parse(s).unwrap();
            assert!(p.trusted(n.addr), "CF 段 {s} 应可信");
            assert!(p.is_cloudflare(n.addr), "CF 段 {s} 应识别为 Cloudflare");
        }
        assert!(p.trusted(ip("173.245.48.1")));
        assert!(p.trusted(ip("104.16.0.1")));
        assert!(p.trusted(ip("2606:4700::1111")));
        assert!(p.should_trust_remote("162.158.1.2:443"));
        assert!(!p.is_cloudflare(ip("10.0.0.1")));
        assert!(!p.trusted(ip("8.8.8.8")));
        // 总开关关闭时 CF 段也不可信。
        let off = ProxyTrust::new(false, "").unwrap();
        assert!(!off.should_trust_remote("104.16.0.1"));
        assert_eq!(off.client_ip("104.16.0.1", Some("1.2.3.4"), Some("5.6.7.8")), None);
    }

    #[test]
    fn cloudflare_peer_prefers_cf_connecting_ip() {
        let p = ProxyTrust::new(true, "10.0.0.0/8").unwrap();
        // CF 对端：CF-Connecting-IP 优先于 XFF。
        assert_eq!(
            p.client_ip("172.64.1.2", Some("1.2.3.4, 172.64.1.2"), Some("9.9.9.9")).as_deref(),
            Some("9.9.9.9")
        );
        // CF-Connecting-IP 缺失或非法 → 退回 XFF 最右非可信跳。
        assert_eq!(
            p.client_ip("172.64.1.2", Some("1.2.3.4, 172.64.1.2"), None).as_deref(),
            Some("1.2.3.4")
        );
        assert_eq!(
            p.client_ip("172.64.1.2", Some("1.2.3.4"), Some("not-an-ip")).as_deref(),
            Some("1.2.3.4")
        );
        // 私网反代：XFF 优先；XFF 缺失时才看 CF-Connecting-IP。
        assert_eq!(
            p.client_ip("10.0.0.5", Some("1.2.3.4, 10.0.0.5"), Some("9.9.9.9")).as_deref(),
            Some("1.2.3.4")
        );
        assert_eq!(
            p.client_ip("10.0.0.5", None, Some("9.9.9.9")).as_deref(),
            Some("9.9.9.9")
        );
        // 不可信对端：伪造 CF-Connecting-IP / XFF 一律不采信。
        assert_eq!(
            p.client_ip("8.8.8.8", Some("1.2.3.4"), Some("9.9.9.9")),
            None
        );
    }
}
