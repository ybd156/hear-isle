//! FNOS 认证：Cookie `music-token` + `POST /user/password-login`。
//!
//! **不能用 Authorization**（红线 1）。客户端把 `music-token` 写进 Cookie，静态
//! 资源（封面/音频流）也带这一份。会话就复用听屿本体的 token 表，两套接口共享
//! 登录态。

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::Response;
use serde_json::{json, Value};

use super::{credentials, envelope};
use crate::state::AppState;

/// 当前请求的会话身份。
#[derive(Debug, Clone)]
pub struct Who {
    pub user: String,
    pub admin: bool,
    pub token: String,
}

/// 从 Cookie 里取 token（FNOS 用 `music-token`，本体用 `ty_token`）。
pub fn token_from(headers: &HeaderMap) -> String {
    let t = crate::auth::cookie(headers, "music-token");
    if !t.trim().is_empty() {
        return t.trim().to_string();
    }
    // 少数第三方壳子会把本体 token 直接塞过来，兼容一下。
    let t = crate::auth::cookie(headers, "ty_token");
    t.trim().to_string()
}

/// 是否经飞牛中继转发（`Cookie: mode=relay`）。
pub fn is_relay(headers: &HeaderMap) -> bool {
    crate::auth::cookie(headers, "mode")
        .trim()
        .eq_ignore_ascii_case("relay")
}

/// 解析会话。失败返回 `None`，由调用方统一回 `code:401`。
pub fn session(st: &AppState, headers: &HeaderMap) -> Option<Who> {
    if !st.cfg.fnos_compat {
        return None;
    }
    if !access_code_ok(headers) {
        return None;
    }
    let token = token_from(headers);
    if token.is_empty() {
        return None;
    }
    let u = st.token_user(&token)?;
    Some(Who {
        admin: u.admin,
        user: u.name,
        token,
    })
}

/// 安全码（可选）：客户端可能追加 `x-access-code: base64(utf8(code))` + `x-access-source: app`。
///
/// FNOS 侧的安全码是账号级设置，本服务没有这个概念，所以：
/// - 配了 `SY_FNOS_ACCESS_CODE`：必须带、且解码后等于配置值；
/// - 没配：带了只做形态校验（base64 → UTF-8 解得出来才认），不带也放行。
pub fn access_code_ok(headers: &HeaderMap) -> bool {
    let want = std::env::var("SY_FNOS_ACCESS_CODE").unwrap_or_default();
    let raw = headers
        .get("x-access-code")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_string();
    let want = want.trim().to_string();
    if want.is_empty() {
        return raw.is_empty() || decode_access_code(&raw).is_some();
    }
    decode_access_code(&raw).is_some_and(|code| code == want)
}

fn decode_access_code(raw: &str) -> Option<String> {
    use base64::Engine as _;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(raw).ok()?;
    String::from_utf8(bytes).ok()
}

/// 用户 guid：稳定派生（改名会变，跟飞牛侧一致）。
pub fn user_guid(name: &str) -> String {
    let d = tingyu_core::infra::sha256::sha256(name.as_bytes());
    hex::encode(&d[..8])
}

/// `POST /music/api/v1/user/password-login`。
///
/// body: `{username, password: sha256hex | 明文, deviceId}`。
pub async fn password_login(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !st.cfg.fnos_compat {
        return envelope::fail(envelope::CODE_NOT_FOUND, "compat disabled");
    }
    let v: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return envelope::bad_param("invalid json body"),
    };
    let username = v
        .get("username")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let password = v
        .get("password")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let device_id = v
        .get("deviceId")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if username.is_empty() || password.is_empty() {
        tokio::time::sleep(Duration::from_millis(300)).await;
        return envelope::fail(envelope::CODE_BAD_CREDENTIAL, "invalid username or password");
    }

    let Some(user) = st.db.user(&username) else {
        tokio::time::sleep(Duration::from_millis(300)).await;
        return envelope::fail(envelope::CODE_BAD_CREDENTIAL, "invalid username or password");
    };

    if !credentials::verify(st.data_dir(), &user, &password) {
        st.logins.fail("", &username, crate::util::now_unix());
        tokio::time::sleep(Duration::from_millis(300)).await;
        return envelope::fail(envelope::CODE_BAD_CREDENTIAL, "invalid username or password");
    }

    let token = crate::util::random_hex(32);
    let exp = crate::util::now_unix().saturating_add(30 * 24 * 3600);
    st.put_token(&token, &user.name, exp);
    if let Some(ip) = headers.get("x-forwarded-for").and_then(|h| h.to_str().ok()) {
        tracing::debug!(user = %user.name, ip = %ip, device = %device_id, relay = is_relay(&headers), "FNOS 登录成功");
    } else {
        tracing::debug!(user = %user.name, device = %device_id, "FNOS 登录成功");
    }

    let mut resp = envelope::ok(json!({
        "userToken": token,
        "user": {
            "name": user.name,
            "guid": user_guid(&user.name),
            "role": if user.admin { "admin" } else { "user" },
        }
    }));
    // 顺手种一份 Cookie：网页端与 App 的后续请求都能直接用。
    let cookie = format!(
        "music-token={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}",
        30 * 24 * 3600
    );
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().append(header::SET_COOKIE, v);
    }
    resp
}
