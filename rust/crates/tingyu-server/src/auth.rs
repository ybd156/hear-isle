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

/// 客户端 IP：可信代理链上的 XFF 优先，否则回落到 peer。
pub fn client_ip(headers: &HeaderMap, peer: Option<IpAddr>) -> String {
    let peer_ip = peer;
    let trust = match peer_ip {
        None => true,
        Some(ip) => ip.is_loopback() || is_private(ip),
    };
    if trust {
        if let Some(v) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) {
            let v = v.trim();
            if !v.is_empty() {
                return v.to_string();
            }
        }
        if let Some(v) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            let first = v.split(',').next().unwrap_or(v).trim();
            if !first.is_empty() {
                return first.to_string();
            }
        }
    }
    match peer_ip {
        Some(ip) => ip.to_string(),
        None => "127.0.0.1".to_string(),
    }
}

fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unique_local()
                || v6
                    .to_ipv4_mapped()
                    .map(|v4| v4.is_private() || v4.is_loopback())
                    .unwrap_or(false)
        }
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
