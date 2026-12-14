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
        })
    }

    /// 默认（仅本机 + 私有网段）且启用。
    pub fn local_default() -> Self {
        Self::new(true, "").expect("默认网段必须可解析")
    }

    pub fn trusted(&self, ip: IpAddr) -> bool {
        self.networks.iter().any(|n| n.contains(ip))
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
}
