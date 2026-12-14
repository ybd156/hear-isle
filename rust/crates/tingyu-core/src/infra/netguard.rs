//! 出站取内容的统一防线（对应 Go 的 netguard.go）。
//!
//! 服务端会替用户去取「别人给的 URL」：封面图、在线直链、歌词源。只校验一次
//! URL 不够，Go 版三道一起上，这里保留同样的语义（HTTP 客户端部分由上层装配）：
//!
//! 1. 入口校验 scheme 与 host（`check_public_url`）；
//! 2. **连接期**按实际解析到的 IP 判定（`ip_blocked` 供 Dial 层调用）——
//!    解析与连接必须用同一次结果，才挡得住 DNS rebinding；
//! 3. 每一跳重定向都复检（`redirect_guard`）。
//!
//! 本地测试可以用 `SY_NET_ALLOW_LOCAL=1` 放行（httptest 起的服务在 127.0.0.1）。

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};

use crate::infra::InfraError;

/// 环境变量：放行本地/内网目标（仅限本地测试）。
pub const ALLOW_LOCAL_ENV: &str = "SY_NET_ALLOW_LOCAL";
/// 重定向链上限，对应 Go 的 `len(via) >= 5`。
pub const MAX_REDIRECTS: usize = 5;

/// 解析后的 URL 片段。这里只保留防线关心的字段，不做完整的 URL 规范化。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlParts {
    pub scheme: String,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
}

impl UrlParts {
    /// 主机名（不含端口、不含 IPv6 方括号）。
    pub fn hostname(&self) -> &str {
        &self.host
    }
}

fn parse_allow_local(v: Option<&str>) -> bool {
    match v.map(|s| s.trim().to_lowercase()) {
        Some(s) => matches!(s.as_str(), "1" | "true" | "yes" | "on"),
        None => false,
    }
}

/// 是否放行本地/内网目标（读环境变量）。
pub fn allow_local_nets() -> bool {
    parse_allow_local(std::env::var(ALLOW_LOCAL_ENV).ok().as_deref())
}

/// 极简 URL 解析：`scheme://[userinfo@]host[:port][/path][?query][#frag]`。
pub fn parse_url(raw: &str) -> Result<UrlParts, InfraError> {
    let s = raw.trim();
    let (scheme, rest) = s
        .split_once("://")
        .ok_or_else(|| InfraError::msg("URL 解析失败"))?;
    let scheme = scheme.to_lowercase();
    if scheme.is_empty() {
        return Err(InfraError::msg("URL 解析失败"));
    }
    let auth_end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    let tail = &rest[auth_end..];
    let path = if tail.starts_with('/') {
        tail.split(|c| c == '?' || c == '#').next().unwrap_or("/")
    } else {
        "/"
    };
    let authority = match authority.rfind('@') {
        Some(i) => &authority[i + 1..],
        None => authority,
    };
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let close = stripped
            .find(']')
            .ok_or_else(|| InfraError::msg("URL 解析失败"))?;
        let host = &stripped[..close];
        let after = &stripped[close + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) if !p.is_empty() => Some(p.parse::<u16>().map_err(|_| InfraError::msg("端口无效"))?),
            _ => None,
        };
        (host.to_string(), port)
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
                (h.to_string(), Some(p.parse::<u16>().map_err(|_| InfraError::msg("端口无效"))?))
            }
            _ => (authority.to_string(), None),
        }
    };
    Ok(UrlParts {
        scheme,
        host,
        port,
        path: path.to_string(),
    })
}

fn in_reserved_v4(ip: Ipv4Addr) -> bool {
    let n = u32::from(ip);
    (n >> 24) == 0                       // 0.0.0.0/8 本网络
        || (n & 0xffc0_0000) == 0x6440_0000 // 100.64.0.0/10 CGNAT
        || (n & 0xffff_0000) == 0xa9fe_0000 // 169.254.0.0/16 链路本地
        || (n & 0xffff_ff00) == 0xc000_0000 // 192.0.0.0/24 IETF
        || (n & 0xfffe_0000) == 0xc612_0000 // 198.18.0.0/15 基准测试
        || (n & 0xf000_0000) == 0xf000_0000 // 240.0.0.0/4 保留
}

fn in_reserved_v6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();
    // 64:ff9b::/96 NAT64
    if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0 {
        return true;
    }
    // 2001:db8::/32 文档段
    if seg[0] == 0x2001 && seg[1] == 0x0db8 {
        return true;
    }
    false
}

/// 这个地址是否禁止出站访问。
pub fn ip_blocked(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        other => other,
    };
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_unspecified()
                || v4.is_link_local()
                || v4.is_multicast()
                || in_reserved_v4(v4)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || in_reserved_v6(v6)
        }
    }
}

/// 域名解析（端口用 0，只为拿地址）。
pub fn resolve_host(host: &str) -> io::Result<Vec<IpAddr>> {
    let addrs: Vec<SocketAddr> = (host, 0u16).to_socket_addrs()?.collect();
    Ok(addrs.into_iter().map(|a| a.ip()).collect())
}

/// 校验入口 URL：只允许 http/https，且解析结果里不能有内网地址。
///
/// 解析失败按**拒绝**处理（历史 bug 是 fail-open：解析不了的域名整类放过）。
pub fn check_public_url(raw: &str) -> Result<UrlParts, InfraError> {
    let u = parse_url(raw)?;
    if u.scheme != "http" && u.scheme != "https" {
        return Err(InfraError::msg(format!("不支持的协议 {}", u.scheme)));
    }
    if u.host.is_empty() {
        return Err(InfraError::msg("缺少域名"));
    }
    if allow_local_nets() {
        return Ok(u);
    }
    let host_lower = u.host.to_lowercase();
    if host_lower == "localhost" || host_lower.ends_with(".localhost") {
        return Err(InfraError::msg("拒绝访问本机地址"));
    }
    if let Ok(ip) = u.host.parse::<IpAddr>() {
        if ip_blocked(ip) {
            return Err(InfraError::msg(format!("拒绝访问内网地址 {ip}")));
        }
        return Ok(u);
    }
    let ips = resolve_host(&u.host).map_err(|e| InfraError::msg(format!("域名解析失败：{e}")))?;
    if ips.is_empty() {
        return Err(InfraError::msg("域名无解析结果"));
    }
    for ip in ips {
        if ip_blocked(ip) {
            return Err(InfraError::msg(format!(
                "域名 {} 指向内网地址 {ip}",
                u.host
            )));
        }
    }
    Ok(u)
}

/// 逐跳复检：`via_len` 是已发生的跳数（含本次）。
pub fn redirect_guard(via_len: usize, target: &str) -> Result<(), InfraError> {
    if via_len >= MAX_REDIRECTS {
        return Err(InfraError::msg("重定向次数过多"));
    }
    check_public_url(target)
        .map(|_| ())
        .map_err(|e| InfraError::msg(format!("重定向目标被拒绝：{e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_private_and_reserved_v4() {
        for s in [
            "127.0.0.1",
            "127.1.2.3",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.1.1",
            "169.254.169.254", // 云元数据
            "100.64.0.1",
            "192.0.0.8",
            "198.18.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "0.0.0.0",
            "224.0.0.1",
        ] {
            let ip: IpAddr = s.parse().unwrap();
            assert!(ip_blocked(ip), "{s} 必须被拦");
        }
    }

    #[test]
    fn allows_public_v4() {
        for s in ["8.8.8.8", "1.1.1.1", "203.0.113.10", "172.32.0.1"] {
            let ip: IpAddr = s.parse().unwrap();
            assert!(!ip_blocked(ip), "{s} 不该被拦");
        }
    }

    #[test]
    fn blocks_private_and_reserved_v6() {
        for s in [
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12:3456::1",
            "ff02::1",
            "2001:db8::1",
            "64:ff9b::1.2.3.4",
            "::ffff:127.0.0.1",
        ] {
            let ip: IpAddr = s.parse().unwrap();
            assert!(ip_blocked(ip), "{s} 必须被拦");
        }
        let public: IpAddr = "2001:4860:4860::8888".parse().unwrap();
        assert!(!ip_blocked(public));
    }

    #[test]
    fn parses_url_shapes() {
        let u = parse_url("https://example.com/a/b?x=1").unwrap();
        assert_eq!(u.scheme, "https");
        assert_eq!(u.host, "example.com");
        assert_eq!(u.port, None);
        assert_eq!(u.path, "/a/b");

        let u = parse_url("http://user:pass@127.0.0.1:52100/x").unwrap();
        assert_eq!(u.host, "127.0.0.1");
        assert_eq!(u.port, Some(52100));

        let u = parse_url("http://[::1]:8080/").unwrap();
        assert_eq!(u.host, "::1");
        assert_eq!(u.port, Some(8080));

        let u = parse_url("HTTP://Example.COM").unwrap();
        assert_eq!(u.scheme, "http");
        assert_eq!(u.host, "Example.COM");
        assert_eq!(u.path, "/");

        assert!(parse_url("example.com/a").is_err());
        // 空 host 不在这里拒，交给 check_public_url（Go 同样分两层）
        assert_eq!(parse_url("http://").unwrap().host, "");
    }

    #[test]
    fn refuses_non_http_and_local_hosts() {
        assert!(check_public_url("ftp://example.com/x").is_err());
        assert!(check_public_url("file:///etc/passwd").is_err());
        assert!(check_public_url("http:///nohost").is_err());
        if !allow_local_nets() {
            assert!(check_public_url("http://localhost/x").is_err());
            assert!(check_public_url("http://a.localhost/x").is_err());
            assert!(check_public_url("http://127.0.0.1/x").is_err());
            assert!(check_public_url("http://[::1]/x").is_err());
            assert!(check_public_url("http://169.254.169.254/latest/meta-data/").is_err());
            // 公网 IP 字面量不需要解析，可以直接放行
            assert!(check_public_url("http://8.8.8.8/x").is_ok());
        }
    }

    #[test]
    fn redirect_guard_limits_hops() {
        assert!(redirect_guard(0, "http://8.8.8.8/x").is_ok());
        assert!(redirect_guard(MAX_REDIRECTS, "http://8.8.8.8/x").is_err());
        if !allow_local_nets() {
            assert!(redirect_guard(1, "http://127.0.0.1/x").is_err());
        }
    }

    #[test]
    fn env_parsing() {
        for v in ["1", "true", "TRUE", " yes ", "on"] {
            assert!(parse_allow_local(Some(v)), "{v} 应放行");
        }
        for v in ["0", "false", "no", "off", ""] {
            assert!(!parse_allow_local(Some(v)), "{v} 不应放行");
        }
        assert!(!parse_allow_local(None));
    }
}
