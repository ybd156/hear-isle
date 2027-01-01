//! FNOS 认证：Cookie `music-token` / `Authorization: Bearer` / `?token=` + `POST /user/password-login`。
//!
//! 三种凭据按 Go `compatTokenUser`（`compat.go:229-247`）的顺序认：
//! **Cookie `music-token` → `Authorization: Bearer <tok>` → `?token=<tok>`**，任一
//! 命中即算登录（前者无效会继续试后者，不是「有 cookie 就不再认 header」）。
//! `ty_token`（听屿本体）只在最后兜底。
//!
//! 为什么必须认 header 与 query：App 的 `<audio src="…?token=">`、ffmpeg 拉
//! hls/stream 分段、第三方壳子都只会用这两种通道；只认 Cookie 会让它们全部 401。
//! 会话仍复用听屿本体的 token 表，两套接口共享登录态。

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::{json, Value};

use super::{credentials, envelope};
use crate::state::AppState;

/// 当前请求的会话身份。
#[derive(Debug, Clone)]
pub struct Who {
    pub user: String,
    pub admin: bool,
    // 记录本次请求用的是哪条 token：日志/诊断要用，但正文里目前只用 user/admin。
    #[allow(dead_code)]
    pub token: String,
}

/// 中间件注入的查询串 token（`?token=`），避免每个 handler 都去取 `Query`。
const QUERY_TOKEN_HEADER: &str = "x-fnos-query-token";

/// 依次给出候选 token，顺序与 Go `compatTokenUser` 一致。
///
/// 注意是**候选列表**而不是「第一个」：Go 对每个来源都会 `TokenUser` 试一次，
/// cookie 里的旧 token 失效时仍会用 header/query 里的新 token 登录成功。
pub fn token_candidates(headers: &HeaderMap) -> Vec<String> {
    let mut out = Vec::with_capacity(4);
    let mut push = |t: String| {
        let t = t.trim().to_string();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    };
    // 1) Cookie `music-token`（Go `compat.go:231`）。
    push(crate::auth::cookie(headers, "music-token"));
    // 2) `Authorization: Bearer <tok>`（Go `compat.go:236-240`，Go 只认大写 Bearer）。
    if let Some(h) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(rest) = h.strip_prefix("Bearer ") {
            push(rest.to_string());
        }
    }
    // 3) `?token=<tok>`（Go `compat.go:241-245`），由 `token_query_bridge` 搬进 header。
    if let Some(q) = headers.get(QUERY_TOKEN_HEADER).and_then(|v| v.to_str().ok()) {
        push(q.to_string());
    }
    // 4) 听屿本体 token 兜底（少数第三方壳子直接塞过来）。
    push(crate::auth::cookie(headers, "ty_token"));
    out
}

/// 把 `?token=` 搬进 header，供 `token_candidates` 统一读取。
///
/// 放在中间件而不是每个 handler 里：需要 `?token=` 的恰恰是**最不取 `Query`** 的
/// 那几条（`track/stream`、`hls` 分段、封面），逐个改 handler 既漏又吵。Go 对
/// 所有 compatAuth 路由都认 query token，这里同样全局生效。
pub async fn token_query_bridge(mut req: Request, next: Next) -> Response {
    if let Some(q) = req.uri().query() {
        if let Some(tok) = query_param(q, "token") {
            if let Ok(v) = HeaderValue::from_str(&tok) {
                req.headers_mut().insert(QUERY_TOKEN_HEADER, v);
            }
        }
    }
    next.run(req).await
}

/// 从 `application/x-www-form-urlencoded` 风格的查询串里取一个参数（含 %XX 解码）。
fn query_param(query: &str, want: &str) -> Option<String> {
    for kv in query.split('&') {
        if let Some((k, v)) = kv.split_once('=') {
            if k == want {
                return Some(pct_decode(v));
            }
        }
    }
    None
}

fn pct_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                match (hi, lo) {
                    (Some(h), Some(l)) => {
                        out.push((h * 16 + l) as u8);
                        i += 3;
                    }
                    _ => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 是否经飞牛中继转发（`Cookie: mode=relay`）。
pub fn is_relay(headers: &HeaderMap) -> bool {
    crate::auth::cookie(headers, "mode")
        .trim()
        .eq_ignore_ascii_case("relay")
}

/// 解析会话。失败返回 `None`，由调用方统一回真 HTTP 401（Go `compat.go:203`）。
pub fn session(st: &AppState, headers: &HeaderMap) -> Option<Who> {
    if !st.fnos_compat() {
        return None;
    }
    if !access_code_ok(st, headers) {
        return None;
    }
    // 经飞牛统一网关访问时，网关已经完成 NAS 登录并注入可信身份头；
    // 兼容层直接沿用这份身份，不再要求 App 先拿 music-token。
    if let Some((uid, _display, admin)) = st.gateway_identity(headers) {
        let ctx = st.gateway_ctx(&uid, admin);
        return Some(Who {
            admin: ctx.admin,
            user: ctx.user,
            token: String::new(),
        });
    }
    // 逐个来源试，命中即算登录 —— 与 Go `compatTokenUser` 的短路顺序一致：
    // cookie 里是过期 token、header 里是新 token 时，Go 会登录成功。
    for token in token_candidates(headers) {
        if let Some(u) = st.token_user(&token) {
            return Some(Who {
                admin: u.admin,
                user: u.name,
                token,
            });
        }
    }
    None
}

/// 安全码（可选）：客户端可能追加 `x-access-code: base64(utf8(code))` + `x-access-source: app`。
///
/// FNOS 侧的安全码是账号级设置，本服务没有这个概念，所以：
/// - 配了访问码（网页设置 `fnosAccessCode` 优先，空则回退 `SY_FNOS_ACCESS_CODE`）：
///   必须带、且解码后等于配置值；
/// - 没配：带了只做形态校验（base64 → UTF-8 解得出来才认），不带也放行。
pub fn access_code_ok(st: &AppState, headers: &HeaderMap) -> bool {
    let want = effective_access_code(&st.settings().fnos_access_code);
    access_code_matches(&want, headers)
}

/// 生效的访问码：运行时设置非空时优先，空则回退环境变量。
pub fn effective_access_code(configured: &str) -> String {
    pick_access_code(
        configured,
        &std::env::var("SY_FNOS_ACCESS_CODE").unwrap_or_default(),
    )
}

/// 纯选择逻辑（便于单测）：设置里填了就用设置，没填才看环境变量。
pub fn pick_access_code(configured: &str, env_value: &str) -> String {
    let c = configured.trim();
    if !c.is_empty() {
        return c.to_string();
    }
    env_value.trim().to_string()
}

/// 按给定期望访问码校验请求头（纯逻辑，便于单测）。
pub fn access_code_matches(want: &str, headers: &HeaderMap) -> bool {
    let want = want.trim();
    let raw = headers
        .get("x-access-code")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();
    if want.is_empty() {
        return raw.is_empty() || decode_access_code(&raw).is_some();
    }
    decode_access_code(raw).is_some_and(|code| code == want)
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
/// 口令错（或用户不存在）回 **HTTP 200 + `code:120001`**（`账号或密码错误`）——
/// 这是飞牛音乐 App 能翻译成「用户名或密码错误，请重试！」的专用业务码
/// （`docs/fnos.md` §1.4；客户端 `api_client.dart` 里 `parsed.code == 120001`
/// 才给中文提示）。早先这里照 Go 版回真 HTTP 401 + `code:401`，App 的登录页
/// 把它当成了网络异常，错误口令只显示「网络问题」。
fn bad_credentials() -> Response {
    envelope::fail(envelope::CODE_BAD_CREDENTIAL, "invalid username or password")
}

fn login_ok(
    st: &AppState,
    headers: &HeaderMap,
    device_id: &str,
    token_user: &str,
    display_name: &str,
    guid_name: &str,
    admin: bool,
) -> Response {
    let token = crate::util::random_hex(32);
    let exp = crate::util::now_unix().saturating_add(30 * 24 * 3600);
    st.put_token(&token, token_user, exp);
    if let Some(ip) = headers.get("x-forwarded-for").and_then(|h| h.to_str().ok()) {
        tracing::debug!(user = %token_user, ip = %ip, device = %device_id, relay = is_relay(headers), "FNOS 登录成功");
    } else {
        tracing::debug!(user = %token_user, device = %device_id, "FNOS 登录成功");
    }

    let mut resp = envelope::ok(json!({
        "userToken": token,
        "user": {
            "name": display_name,
            "guid": user_guid(guid_name),
            "role": if admin { "admin" } else { "user" },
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

pub async fn password_login(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !st.fnos_compat() {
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
    // 经飞牛统一网关登录时，网关已完成 NAS 身份校验；兼容层按网关身份
    // 自动建立 fnos:<uid> 映射账号并签发 music-token，不再校验本地口令。
    if let Some((uid, nas_name, admin)) = st.gateway_identity(&headers) {
        let ctx = st.gateway_ctx(&uid, admin);
        tracing::debug!(user = %ctx.user, nas_user = %nas_name, "FNOS 网关免密登录");
        return login_ok(
            &st,
            &headers,
            &device_id,
            &ctx.user,
            &nas_name,
            &ctx.user,
            ctx.admin,
        );
    }
    if username.is_empty() || password.is_empty() {
        tokio::time::sleep(Duration::from_millis(300)).await;
        return bad_credentials();
    }

    let Some(user) = st.db.user(&username) else {
        tokio::time::sleep(Duration::from_millis(300)).await;
        return bad_credentials();
    };

    if !credentials::verify_async(st.data_dir().to_path_buf(), user.clone(), password.clone()).await {
        st.logins.fail("", &username, crate::util::now_unix());
        tokio::time::sleep(Duration::from_millis(300)).await;
        return bad_credentials();
    }

    login_ok(
        &st,
        &headers,
        &device_id,
        &user.name,
        &user.name,
        &user.name,
        user.admin,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr(code: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(c) = code {
            h.insert("x-access-code", HeaderValue::from_str(c).unwrap());
        }
        h
    }

    fn b64(s: &str) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(s.as_bytes())
    }

    #[test]
    fn access_code_prefers_runtime_setting_over_env() {
        assert_eq!(pick_access_code(" 123456 ", "env-code"), "123456");
        assert_eq!(pick_access_code("", " env-code "), "env-code");
        assert_eq!(pick_access_code("   ", "env-code"), "env-code");
        assert_eq!(pick_access_code("", ""), "");
        assert_eq!(pick_access_code("  ", "  "), "");
    }

    #[test]
    fn access_code_matches_configured_value() {
        let want = "123456";
        assert!(access_code_matches(want, &hdr(Some(&b64("123456")))));
        assert!(!access_code_matches(want, &hdr(Some(&b64("654321")))));
        assert!(!access_code_matches(want, &hdr(None)), "配了访问码就必须带");
        assert!(!access_code_matches(want, &hdr(Some("not-base64!!"))));
        assert!(
            !access_code_matches(want, &hdr(Some("123456"))),
            "必须是 base64(utf8(code))，明文不算"
        );
    }

    #[test]
    fn access_code_unset_keeps_legacy_behavior() {
        // 没配访问码：不带放行；带了解得出来也放行；带垃圾拒绝
        assert!(access_code_matches("", &hdr(None)));
        assert!(access_code_matches("", &hdr(Some(&b64("anything")))));
        assert!(!access_code_matches("", &hdr(Some("!!!"))));
        assert!(access_code_matches("  ", &hdr(None)));
    }
}
