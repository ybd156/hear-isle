//! 出站 HTTP 客户端：统一代理策略。
//!
//! # 为什么要有这个模块
//!
//! Go 原版所有在线源都用 `Proxy: http.ProxyFromEnvironment`
//! （`online.go:87`、`online.go:103`、`online.go:1237`、`sources/gdstudio.go:47`、
//! `sources/scraper.go:65`），行为一致：设了 `HTTP_PROXY`/`HTTPS_PROXY` 就全部走代理。
//!
//! 移植到 Rust 时走样了：`kuwo.rs`、`kugou.rs`、`migu.rs` 硬编码 `.no_proxy()`
//! 强制直连，而 `netease.rs` 与 `Ctx::new` 没设，反而隐式跟随环境变量。结果是
//! 设了代理只有网易云走，另外三家直连——比原版更不一致，而且用户无法感知、
//! 无法配置。本模块把这个收口成一个显式策略。
//!
//! # 三种模式
//!
//! - [`ProxyMode::Env`]：跟 Go 原版完全一致，交给 reqwest 读环境变量。**默认**。
//! - [`ProxyMode::Off`]：强制直连，忽略环境变量。给「国内源不该走代理」的场景。
//! - [`ProxyMode::Custom`]：显式 `proxy_url`。支持 `http://`、`https://`、
//!   `socks5://`、`socks5h://`（后者让代理解析域名，适合 DNS 被污染的出口）。
//!
//! `socks5` 由 reqwest 的 `socks` feature 提供，是 crate 内置实现，不额外引包。
//!
//! # 海外出口与区域限制
//!
//! 网易云、咪咕等对非大陆出口 IP 有区域限制：部分曲目、榜单接口会**静默返回空**
//! 而不是报错。特征是 HTTP 200 + 结果数组为空，与「真的没有这首歌」无法从单次
//! 响应区分。所以代理配置错了不会报错，只会让搜索结果悄悄变少。排查时先比对
//! 直连与代理两条路径的结果条数，再决定出口。

use crate::Result;

/// 出站代理策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxyMode {
    /// 强制直连：`.no_proxy()`，忽略 `HTTP_PROXY` 等环境变量。
    Off,
    /// 跟随环境变量（`HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY`）。
    ///
    /// 与 Go 原版的 `http.ProxyFromEnvironment` 对齐，是默认行为。
    #[default]
    Env,
    /// 显式代理地址，见 [`build`] 的 `url` 参数。
    Custom,
}

impl ProxyMode {
    /// 解析配置字符串。未知值一律回落 [`ProxyMode::Env`]（与原版行为一致，
    /// 拼错配置不会意外变成直连）。
    pub fn parse(raw: &str) -> ProxyMode {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "env" | "environment" | "system" => ProxyMode::Env,
            "off" | "none" | "direct" | "false" | "0" => ProxyMode::Off,
            "custom" | "manual" | "explicit" | "on" | "true" | "1" => ProxyMode::Custom,
            _ => ProxyMode::Env,
        }
    }

    /// 便于日志与 `/api/settings` 回显。
    pub fn as_str(self) -> &'static str {
        match self {
            ProxyMode::Off => "off",
            ProxyMode::Env => "env",
            ProxyMode::Custom => "custom",
        }
    }
}

/// 该源是否允许走代理。
///
/// `allow` 为空表示不限制；非空时按 [`normalize_source`](crate::normalize_source)
/// 归一后比对，所以配置里写 `netease`、`wy`、`NeteaseMusicClient` 都能命中。
pub fn source_allowed(allow: &[String], key: &str) -> bool {
    if allow.is_empty() {
        return true;
    }
    allow.iter().any(|item| {
        let item = item.trim();
        if item.is_empty() {
            return false;
        }
        crate::normalize_source(item) == Some(key) || item.eq_ignore_ascii_case(key)
    })
}

/// 构造一个带代理策略的 client。
///
/// - `mode`：策略，见 [`ProxyMode`]。
/// - `url`：仅 `Custom` 模式使用。空串等价于 `Off`（显式选了 custom 却没填地址，
///   按直连处理并在日志里能看出来）。
/// - `ua`：User-Agent。
/// - `allow`：该源是否允许走代理。为 false 时无条件 `.no_proxy()`，
///   用于「整体走代理，但国内源必须直连」的组合。
///
/// 代理地址解析失败时回落直连，不把整个 client 构造打断——源站可用性优先于
/// 代理配置的正确性，配错代理不该让搜索整体 500。
pub fn build(mode: ProxyMode, url: &str, ua: &str, allow: bool) -> Result<reqwest::Client> {
    build_with(mode, url, ua, allow, false)
}

/// 同 [`build`]，额外指定是否**禁用重定向跟随**。
///
/// 咪咕需要两个 client：普通的跟随 302 拿最终音频地址，`no_redirect` 的用来
/// 观察单跳跳转（判断链路是否被运营商劫持）。
pub fn build_with(
    mode: ProxyMode,
    url: &str,
    ua: &str,
    allow: bool,
    no_redirect: bool,
) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder().user_agent(ua);
    if no_redirect {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }
    builder = match mode {
        // 显式关闭，或该源被排除在代理之外。
        ProxyMode::Off => builder.no_proxy(),
        // 交给 reqwest 读环境变量；不调用任何 proxy 方法即为默认行为。
        ProxyMode::Env => builder,
        ProxyMode::Custom => {
            let raw = url.trim();
            if raw.is_empty() {
                builder.no_proxy()
            } else {
                match reqwest::Proxy::all(raw) {
                    Ok(proxy) => builder.proxy(proxy),
                    Err(_) => builder.no_proxy(),
                }
            }
        }
    };
    if !allow {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|e| crate::SourceError::http(format!("build http client: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_defaults_to_env() {
        // 未知值与空串都按 Go 原版行为走环境变量，不能意外变直连。
        assert_eq!(ProxyMode::parse(""), ProxyMode::Env);
        assert_eq!(ProxyMode::parse("  "), ProxyMode::Env);
        assert_eq!(ProxyMode::parse("ENV"), ProxyMode::Env);
        assert_eq!(ProxyMode::parse("environment"), ProxyMode::Env);
        assert_eq!(ProxyMode::parse("whatever"), ProxyMode::Env);
    }

    #[test]
    fn parse_off_and_custom() {
        for s in ["off", "none", "direct", "false", "0", " OFF "] {
            assert_eq!(ProxyMode::parse(s), ProxyMode::Off, "input={s}");
        }
        for s in ["custom", "manual", "explicit", "on", "true", "1"] {
            assert_eq!(ProxyMode::parse(s), ProxyMode::Custom, "input={s}");
        }
    }

    #[test]
    fn as_str_roundtrip() {
        for m in [ProxyMode::Off, ProxyMode::Env, ProxyMode::Custom] {
            assert_eq!(ProxyMode::parse(m.as_str()), m);
        }
    }

    #[test]
    fn source_allowed_matches_aliases() {
        let allow = vec!["netease".to_string(), "kg".to_string()];
        // 三种写法都归一到同一个 key。
        assert!(source_allowed(&allow, crate::KEY_WY));
        assert!(source_allowed(&allow, crate::KEY_KG));
        // 不在名单里的源被排除。
        assert!(!source_allowed(&allow, crate::KEY_KW));
        assert!(!source_allowed(&allow, crate::KEY_MG));
        // 空名单 = 不限制。
        assert!(source_allowed(&[], crate::KEY_WY));
        // 空白项被忽略。
        let allow = vec!["  ".to_string()];
        assert!(!source_allowed(&allow, crate::KEY_WY));
    }

    #[test]
    fn build_all_modes_succeed() {
        // 只管构造不报错：Off / Env / Custom(空) / Custom(坏地址) / 不允许代理。
        for mode in [ProxyMode::Off, ProxyMode::Env, ProxyMode::Custom] {
            for url in ["", "http://127.0.0.1:9", "socks5://127.0.0.1:9", "not a url"] {
                for allow in [true, false] {
                    let c = build(mode, url, "test-ua", allow);
                    assert!(c.is_ok(), "mode={mode:?} url={url} allow={allow}");
                }
            }
        }
    }
}
