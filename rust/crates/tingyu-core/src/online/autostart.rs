//! 在线宿主「自启」闸门：进程起来后要不要顺手把在线引擎拉起来。
//!
//! 逐条对齐 Go `tingyu/sidecar.go` 的 `autoStartSidecar`（调用点在
//! `main.go:258`），但只搬**判定**这一半：Rust 没有独立的 Python sidecar 进程，
//! 在线引擎跑在同一进程里（`LX` 宿主由 `online/lx` 的 `host_status` /
//! `lx.host.start` 管理），所以「怎么拉」已经有入口了，缺的只是
//! 「要不要拉、什么时候不该拉」这套判断。判定和动作分开写还有额外好处：
//! 判定可以纯函数单测，不需要真的起进程。
//!
//! Go 的四条硬条件（少一条就会出事，注释里逐条点名）：
//!
//! 1. **在线地址为空 → 不起**。没配在线源时起来只会白占端口。
//! 2. **`SY_ONLINE_AUTOSTART=0/false/off/no` → 不起**。排查问题的第一动作
//!    （默认开，所以是「关掉」而不是「打开」）。
//! 3. **只接管回环地址**。Go 里明说：远端宿主不归本进程管，瞎连会把
//!    「连不上远端」伪装成「本地起不来」。
//! 4. **端口默认 53000**（`defaultSidecarPort`）。地址里显式给了端口就用给的。

/// Go `sidecar.go` 的默认端口。
pub const DEFAULT_PORT: u16 = 53000;

/// 自启开关：默认**开**，`SY_ONLINE_AUTOSTART` 取 `0/false/off/no/disable` 才关。
///
/// 注意与 [`crate::online::tee::enabled`] 的默认值相反：tee 默认关（副作用型功能），
/// 自启默认开（不配在线源时它自然什么也不做）。两处默认值都在各自的 doc 里写死。
pub fn enabled() -> bool {
    enabled_with(|k| std::env::var(k).ok())
}

fn enabled_with(get: impl Fn(&str) -> Option<String>) -> bool {
    let raw = get("SY_ONLINE_AUTOSTART").unwrap_or_default();
    let v = raw.trim().to_ascii_lowercase();
    !matches!(v.as_str(), "0" | "false" | "off" | "no" | "disable" | "disabled")
}

/// 是不是「本机」地址：`127.0.0.1`、`localhost`、`[::1]`（含带端口写法）。
///
/// 对齐 Go `isLoopbackURL`：只认这三个 host，别的一律不接管 —— 远端宿主该由
/// 部署方自己拉，本进程去猜只会把失败原因搅混。
pub fn is_loopback(url: &str) -> bool {
    let Some(host) = host_of(url) else {
        return false;
    };
    let h = host.trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
    matches!(h.as_str(), "127.0.0.1" | "localhost" | "::1")
}

/// 从 `http://127.0.0.1:53000` 里取端口；没写端口时给 [`DEFAULT_PORT`]。
pub fn port_of(url: &str) -> u16 {
    let Some(rest) = url.split("://").nth(1) else {
        return DEFAULT_PORT;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // IPv6 字面量 `[::1]:53000`
    let tail = match authority.rsplit_once(']') {
        Some((_, after)) => after.trim_start_matches(':'),
        None => authority.rsplit_once(':').map(|(_, p)| p).unwrap_or(""),
    };
    let digit = tail.trim();
    if digit.is_empty() {
        return DEFAULT_PORT;
    }
    digit.parse::<u16>().unwrap_or(DEFAULT_PORT)
}

fn host_of(url: &str) -> Option<&str> {
    let rest = url.split("://").nth(1)?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() {
        return None;
    }
    // 带 IPv6 字面量时 host 是 `[...]`
    if authority.starts_with('[') {
        let end = authority.find(']')?;
        return Some(&authority[..=end]);
    }
    Some(authority.split(':').next().unwrap_or(authority))
}

/// 综合判定：这条在线地址现在该不该由本进程自动拉起宿主。
///
/// 调用方拿到 `true` 再去走 `lx.host.start`（或等价的 `ensure`），失败只记日志 ——
/// Go 里自启失败同样不影响服务启动。
pub fn should_start(online_url: &str) -> bool {
    let url = online_url.trim();
    !url.is_empty() && enabled() && is_loopback(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_defaults_on_and_explicit_falsy_turns_off() {
        assert!(enabled_with(|_| None), "默认是开：不配在线源时它自然什么也不做");
        for off in ["0", "false", "off", "no", "disable", " OFF "] {
            assert!(!enabled_with(|_| Some(off.to_string())), "{off:?} 必须关闭");
        }
        for on in ["1", "true", "yes", ""] {
            assert!(enabled_with(|_| Some(on.to_string())), "{on:?} 必须开启");
        }
    }

    #[test]
    fn loopback_detection_matches_go() {
        assert!(is_loopback("http://127.0.0.1:53000"));
        assert!(is_loopback("https://localhost"));
        assert!(is_loopback("http://[::1]:53000"));
        assert!(is_loopback("http://LOCALHOST:1/x"));
        assert!(!is_loopback("http://192.168.1.9:53000"), "局域网地址不归本进程管");
        assert!(!is_loopback("http://example.com"), "远端宿主不接管");
        assert!(!is_loopback(""), "空地址不是回环");
        assert!(!is_loopback("not-a-url"));
    }

    #[test]
    fn port_defaults_to_53000() {
        assert_eq!(port_of("http://127.0.0.1"), DEFAULT_PORT);
        assert_eq!(port_of("http://127.0.0.1:8080"), 8080);
        assert_eq!(port_of("http://127.0.0.1:8080/api"), 8080);
        assert_eq!(port_of("http://[::1]:9000"), 9000);
        assert_eq!(port_of("http://[::1]"), DEFAULT_PORT);
        assert_eq!(port_of("garbage"), DEFAULT_PORT);
        assert_eq!(port_of("http://127.0.0.1:abc"), DEFAULT_PORT, "端口非法回落默认");
    }

    #[test]
    fn should_start_requires_url_and_loopback() {
        assert!(!should_start("  "), "没配在线地址就不该起");
        assert!(!should_start("http://192.168.1.9:53000"));
        // 环境变量在测试里不可控，这里只断言「回环 + 非空」这条路径能过闸门判定，
        // 开关本身由 enabled_with 的单测覆盖。
        assert_eq!(
            should_start("http://127.0.0.1:53000"),
            enabled(),
            "非空 + 回环时，结果应当完全由 SY_ONLINE_AUTOSTART 决定"
        );
    }
}
