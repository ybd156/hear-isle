//! 本机网卡地址枚举（对应 Go 的 netinfo.go）。
//!
//! 设置页要回答两个问题：这台机器在局域网里叫什么地址、手机该填哪个 URL。
//! 程序只提供明文 HTTP，TLS 由外部反向代理终结（证书与端口都在反代那侧），
//! 所以这里没有自签证书、SAN 检查和 HTTPS 端口。
//!
//! 虚拟网卡/隧道不参与展示：VMware、Hyper-V、Docker、VPN 的网段手机根本连不到，
//! 混进来只会让人填错地址。这里保留 Go 版的关键字判定，但**枚举方式不同**：
//! 离线构建里没有 `if-addrs` 这类 crate，所以只取「默认出口地址」（UDP connect
//! 不发包即可拿到本机被选中的源地址）。需要完整多网卡列表时，把
//! `lan_ipv4s_with` 的入参接到平台的接口枚举上即可，判定逻辑不用改。

use std::net::{IpAddr, Ipv4Addr, UdpSocket};

/// 端口兜底值，与 Go 版一致。
pub const DEFAULT_HTTP_PORT: &str = "52100";

/// 虚拟网卡/隧道关键字（小写，Contains 匹配）。
const VIRTUAL_IFACE_KEYS: [&str; 17] = [
    "vmware",
    "virtualbox",
    "vbox",
    "hyper-v",
    "vethernet",
    "docker",
    "br-",
    "tap",
    "tun",
    "utun",
    "zerotier",
    "tailscale",
    "wireguard",
    "npcap",
    "wsl",
    "bluetooth",
    "loopback",
];

/// 真实物理网卡关键字：命中的排前面。
const PRIMARY_IFACE_KEYS: [&str; 8] = [
    "wi-fi",
    "wifi",
    "wlan",
    "以太网",
    "ethernet",
    "本地连接",
    "en0",
    "eth",
];

pub fn is_virtual_iface(name: &str) -> bool {
    let n = name.to_lowercase();
    if n.contains("pseudo") {
        return true;
    }
    VIRTUAL_IFACE_KEYS.iter().any(|k| n.contains(k))
}

pub fn is_primary_iface(name: &str) -> bool {
    let n = name.to_lowercase();
    PRIMARY_IFACE_KEYS.iter().any(|k| n.contains(k))
}

/// 默认出口 IPv4：向公网地址 `connect` 一个 UDP socket（不发包），读本机被选中的源地址。
pub fn primary_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    // 不实际发包；没有默认路由时会失败，此时返回 None
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) => Some(v4),
        _ => None,
    }
}

/// 这个 IPv4 值不值得展示给用户。
pub fn is_displayable_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() && !ip.is_multicast()
}

/// 局域网 IPv4 列表（当前实现只给默认出口地址）。
pub fn lan_ipv4s() -> Vec<String> {
    match primary_ipv4() {
        Some(ip) if is_displayable_ipv4(ip) => vec![ip.to_string()],
        _ => Vec::new(),
    }
}

/// 用给定候选地址构造列表（接平台接口枚举 / 测试用）。
pub fn lan_ipv4s_with(candidates: &[String]) -> Vec<String> {
    let mut primary: Vec<String> = Vec::new();
    let mut other: Vec<String> = Vec::new();
    for cand in candidates {
        let s = cand.trim();
        let ip: Ipv4Addr = match s.parse() {
            Ok(v) => v,
            Err(_) => continue,
        };
        if !is_displayable_ipv4(ip) {
            continue;
        }
        let bucket = &mut other;
        if !bucket.iter().any(|x| x == s) {
            bucket.push(s.to_string());
        }
    }
    // 物理网卡优先的排序在完整枚举版里生效；这里保持稳定顺序即可
    primary.append(&mut other);
    primary
}

/// 从 `:52100` / `0.0.0.0:52100` 里取端口，取不到用兜底值。
pub fn port_of(addr: &str, def: &str) -> String {
    if addr.is_empty() {
        return def.to_string();
    }
    match addr.rfind(':') {
        Some(i) if i + 1 < addr.len() => addr[i + 1..].to_string(),
        _ => def.to_string(),
    }
}

/// 设置页「局域网访问」卡片的一条 URL。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct NetEndpoint {
    pub label: String,
    pub url: String,
    pub ip: String,
}

/// 卡片数据。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct NetInfo {
    pub http_addr: String,
    pub http_port: String,
    pub ips: Vec<String>,
    pub urls: Vec<NetEndpoint>,
}

/// 构造卡片数据：每个局域网 IP 一条，最后补本机 127.0.0.1。
pub fn net_info(http_addr: &str) -> NetInfo {
    net_info_with(http_addr, &lan_ipv4s())
}

pub fn net_info_with(http_addr: &str, ips: &[String]) -> NetInfo {
    let http_port = port_of(http_addr, DEFAULT_HTTP_PORT);
    let mut urls: Vec<NetEndpoint> = Vec::with_capacity(ips.len() + 1);
    for ip in ips {
        urls.push(NetEndpoint {
            label: "浏览器（HTTP）".to_string(),
            url: format!("http://{ip}:{http_port}"),
            ip: ip.clone(),
        });
    }
    urls.push(NetEndpoint {
        label: "本机（HTTP）".to_string(),
        url: format!("http://127.0.0.1:{http_port}"),
        ip: "127.0.0.1".to_string(),
    });
    NetInfo {
        http_addr: http_addr.to_string(),
        http_port,
        ips: ips.to_vec(),
        urls,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_extraction() {
        assert_eq!(port_of(":52100", "x"), "52100");
        assert_eq!(port_of("0.0.0.0:8080", "x"), "8080");
        assert_eq!(port_of("127.0.0.1:9000", "x"), "9000");
        assert_eq!(port_of("", "x"), "x");
        assert_eq!(port_of("nohost", "x"), "x");
        assert_eq!(port_of("host:", "x"), "x");
    }

    #[test]
    fn iface_classification() {
        assert!(is_virtual_iface("VMware Network Adapter VMnet8"));
        assert!(is_virtual_iface("vEthernet (Default Switch)"));
        assert!(is_virtual_iface("docker0"));
        assert!(is_virtual_iface("Tailscale"));
        assert!(is_virtual_iface("Loopback Pseudo-Interface 1"));
        assert!(!is_virtual_iface("WLAN"));
        assert!(!is_virtual_iface("以太网"));

        assert!(is_primary_iface("WLAN"));
        assert!(is_primary_iface("Wi-Fi"));
        assert!(is_primary_iface("以太网"));
        assert!(is_primary_iface("eth0"));
        assert!(!is_primary_iface("VMware Network Adapter VMnet8"));
    }

    #[test]
    fn displayable_addresses() {
        assert!(is_displayable_ipv4(Ipv4Addr::new(192, 168, 1, 10)));
        assert!(!is_displayable_ipv4(Ipv4Addr::new(127, 0, 0, 1)));
        assert!(!is_displayable_ipv4(Ipv4Addr::new(169, 254, 1, 1)));
        assert!(!is_displayable_ipv4(Ipv4Addr::UNSPECIFIED));
        assert!(!is_displayable_ipv4(Ipv4Addr::new(224, 0, 0, 1)));
    }

    #[test]
    fn candidate_filtering_and_dedup() {
        let got = lan_ipv4s_with(&[
            "192.168.1.10".into(),
            "192.168.1.10".into(),
            "127.0.0.1".into(),
            "nope".into(),
            "10.0.0.7".into(),
        ]);
        assert_eq!(got, vec!["192.168.1.10", "10.0.0.7"]);
    }

    #[test]
    fn net_info_shape() {
        let info = net_info_with(":52100", &["192.168.1.10".to_string()]);
        assert_eq!(info.http_port, "52100");
        assert_eq!(info.ips, vec!["192.168.1.10"]);
        assert_eq!(info.urls.len(), 2);
        assert_eq!(info.urls[0].label, "浏览器（HTTP）");
        assert_eq!(info.urls[0].url, "http://192.168.1.10:52100");
        assert_eq!(info.urls[1].label, "本机（HTTP）");
        assert_eq!(info.urls[1].url, "http://127.0.0.1:52100");
        assert_eq!(info.urls[1].ip, "127.0.0.1");
    }

    #[test]
    fn net_info_defaults_port_when_addr_empty() {
        let info = net_info_with("", &[]);
        assert_eq!(info.http_port, DEFAULT_HTTP_PORT);
        assert_eq!(info.urls.len(), 1);
        assert!(info.urls[0].url.ends_with(":52100"));
    }

    #[test]
    fn lan_ipv4s_never_returns_loopback() {
        for ip in lan_ipv4s() {
            let parsed: Ipv4Addr = ip.parse().unwrap();
            assert!(is_displayable_ipv4(parsed));
        }
    }
}
