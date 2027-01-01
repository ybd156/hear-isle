//! 认证与账号管理。
//!
//! 登录这条链路上的每一步都有对外可见的副作用（限速、弱口令拦截、口令哈希
//! 透明升级、Cookie），所以顺序不能调：先限速 → 再验口令 → 再弱口令判断
//! → 最后才发 token。

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method};
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use tingyu_core::infra::password;
use tingyu_core::User;

use super::{admin, auth, json_body, St};
use crate::auth::{is_local_ip, origin_ok};
use crate::envelope::{ok, ApiError};
use crate::guard::DEFAULT_PW_HINT;

const TOKEN_TTL: i64 = 30 * 86_400;
const MAX_LOGIN_BODY: usize = 1 << 20;

/// TCP 对端 IP。取自 axum 的 `ConnectInfo` 扩展；缺失时是 `None`
/// （单测直接调 router 没有真实连接），此时「不采信任何转发头」。
pub struct PeerIp(pub Option<std::net::IpAddr>);

#[axum::async_trait]
impl<S> axum::extract::FromRequestParts<S> for PeerIp
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        let ip = parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|c| c.0.ip());
        Ok(PeerIp(ip))
    }
}

#[derive(Debug, Deserialize)]
struct LoginBody {
    #[serde(default)]
    username: String,
    #[serde(default)]
    pw: String,
}

#[derive(Debug, Deserialize)]
struct PwBody {
    #[serde(default)]
    old: String,
    #[serde(default)]
    new: String,
}

#[derive(Debug, Deserialize)]
struct NameBody {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct UserBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    pw: String,
    #[serde(default)]
    admin: bool,
    #[serde(default)]
    perms: Vec<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
struct PermBody {
    #[serde(default)]
    perms: Vec<String>,
}

fn clean_perms(raw: &[String]) -> Result<Vec<String>, ApiError> {
    let mut out: Vec<String> = Vec::new();
    for p in raw {
        let p = p.trim().to_lowercase();
        if p.is_empty() {
            continue;
        }
        if !crate::auth::PERM_GROUPS.contains(&p.as_str()) {
            return Err(ApiError::bad_request(format!("未知的权限分组：{p}")));
        }
        if !out.contains(&p) {
            out.push(p);
        }
    }
    Ok(out)
}

fn cookie_header(token: &str) -> String {
    format!("ty_token={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={TOKEN_TTL}")
}

fn clear_cookie() -> String {
    "ty_token=; Path=/; HttpOnly; SameSite=Lax; Max-Age=-1".to_string()
}

pub async fn login(
    State(st): State<St>,
    headers: HeaderMap,
    // 对端地址：只有拿到它，才能判断「这个 X-Forwarded-For 该不该信」。
    // 没有 connect info（单测直调 router）时按「不知道对端」处理，即不采信转发头。
    peer: PeerIp,
    // 请求体必须是最后一个提取器（axum 要求 body 提取器收尾）。
    body: Bytes,
) -> Result<Response, ApiError> {
    if !origin_ok(&headers, &Method::POST) {
        return Err(ApiError::forbidden("跨站请求被拒绝"));
    }
    let b: LoginBody = json_body(&body, MAX_LOGIN_BODY, "请求体不是合法 JSON")?;
    let name = b.username.trim().to_string();
    let pw = b.pw;
    let ip = st.proxy.client_ip(&headers, peer.0);
    let now = crate::util::now_unix();

    if let Some(blocked) = st.logins.check(&ip, &name, now) {
        let msg = format!("登录尝试过于频繁，请 {} 秒后再试", blocked.retry_after);
        let mut resp = crate::envelope::err_response(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            &msg,
        );
        if let Ok(v) = HeaderValue::from_str(&blocked.retry_after.to_string()) {
            resp.headers_mut().insert(header::RETRY_AFTER, v);
        }
        return Ok(resp);
    }

    let user = st.db.user(&name);
    let verified = match &user {
        // PBKDF2 是纯 CPU 活（210_000 轮），必须离开 async worker 跑。
        Some(u) => password::verify_async(&u.salt, &u.hash, &pw).await,
        None => false,
    };
    if !verified {
        st.logins.fail(&ip, &name, now);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        return Err(ApiError::unauthorized("用户名或密码错误"));
    }
    // 明文在手：登记飞牛兼容层登录要比对的 sha256 摘要（只存摘要，不存明文）。
    crate::compat::fnos::remember_credential(st.data_dir(), &name, &pw);
    let mut user = user.unwrap_or_else(|| User {
        name: name.clone(),
        salt: String::new(),
        hash: String::new(),
        enc: String::new(),
        weak_password: false,
        admin: false,
        perms: Vec::new(),
        created_at: now,
    });

    if user.admin && !is_local_ip(&ip) && st.weak_admin_password() {
        return Err(ApiError::forbidden(DEFAULT_PW_HINT));
    }

    // 旧 sha1 摘要透明升级到 PBKDF2，用户无感。
    if password::needs_upgrade(&user.hash) {
        let (hash, enc, weak) = password::set_password_fields_async(&pw).await;
        user.salt.clear();
        user.hash = hash;
        user.enc = enc;
        user.weak_password = weak;
        st.db.put_user(user.clone());
        st.db.save();
    }

    st.logins.ok(&ip, &name);
    let token = crate::util::random_hex(32);
    let exp = now + TOKEN_TTL;
    st.put_token(&token, &user.name, exp);
    if user.admin && !user.weak_password {
        st.set_weak_admin(false);
    }

    let mut resp = ok(json!({
        "token": token,
        "user": user.name,
        "name": user.name,
        "admin": user.admin,
        "perms": user.perms,
        "expiresAt": exp,
    }));
    if let Ok(v) = HeaderValue::from_str(&cookie_header(&token)) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

pub async fn logout(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    st.delete_token(&ctx.token);
    let mut resp = ok(json!({"ok": true}));
    if let Ok(v) = HeaderValue::from_str(&clear_cookie()) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    Ok(resp)
}

pub async fn me(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let (display, gateway) = match st.gateway_identity(&headers) {
        Some((_uid, display, _admin)) => (display, true),
        None => (ctx.user.clone(), false),
    };
    Ok(ok(json!({
        "user": display,
        "name": ctx.user,
        "admin": ctx.admin,
        "perms": ctx.perms,
        "gateway": gateway,
    })))
}

pub async fn change_password(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let b: PwBody = json_body(&body, MAX_LOGIN_BODY, "参数错误")?;
    let new = b.new.trim();
    if new.chars().count() < 4 {
        return Err(ApiError::bad_request("新密码至少 4 位"));
    }
    let Some(mut u) = st.db.user(&ctx.user) else {
        return Err(crate::auth::unauthorized());
    };
    if !password::verify_async(&u.salt, &u.hash, &b.old).await {
        return Err(ApiError::bad_request("原密码不正确"));
    }
    let (hash, enc, weak) = password::set_password_fields_async(new).await;
    u.salt.clear();
    u.hash = hash;
    u.enc = enc;
    u.weak_password = weak;
    st.db.put_user(u.clone());
    st.db.save();
    // 其它会话失效，本次保留。
    st.delete_tokens_of(&ctx.user, &ctx.token);
    if u.admin && !weak {
        st.set_weak_admin(false);
    }
    Ok(ok(json!({"ok": true})))
}

pub async fn change_username(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let b: NameBody = json_body(&body, MAX_LOGIN_BODY, "参数错误")?;
    let name = b.name.trim().to_string();
    let len = name.len();
    if !(2..=32).contains(&len) {
        return Err(ApiError::bad_request("用户名长度需在 2–32 个字符"));
    }
    if name == ctx.user {
        return Err(ApiError::bad_request("改名失败：同名用户已存在或名称未变化"));
    }
    if !st.coll.rename_user(&ctx.user, &name) {
        return Err(ApiError::bad_request("改名失败：同名用户已存在或名称未变化"));
    }
    Ok(ok(json!({"ok": true, "user": name})))
}

pub async fn logout_all(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    st.clear_tokens_for(&ctx.user);
    Ok(ok(json!({"ok": true})))
}

// ── 账号管理（管理员） ────────────────────────────────────────────────────

pub async fn list_users(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let items: Vec<serde_json::Value> = st
        .db
        .users()
        .into_iter()
        .map(|u| {
            json!({
                "name": u.name,
                "admin": u.admin,
                "perms": u.perms,
                "weakPassword": u.weak_password,
                "createdAt": u.created_at,
            })
        })
        .collect();
    // Go 的 handleUsersList 用 {count, items}，前端 paintUsers() 直接读 count。
    Ok(ok(json!({"count": items.len(), "items": items})))
}

pub async fn create_user(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let b: UserBody = json_body(&body, MAX_LOGIN_BODY, "参数错误")?;
    let name = b.name.trim().to_string();
    if !(2..=32).contains(&name.len()) {
        return Err(ApiError::bad_request("用户名长度需在 2–32 个字符"));
    }
    if b.pw.trim().chars().count() < 4 {
        return Err(ApiError::bad_request("密码至少 4 位"));
    }
    if st.db.user(&name).is_some() {
        return Err(ApiError::bad_request("同名用户已存在"));
    }
    let perms = clean_perms(&b.perms)?;
    let (hash, enc, weak) = password::set_password_fields_async(b.pw.trim()).await;
    st.db.put_user(User {
        name: name.clone(),
        salt: String::new(),
        hash,
        enc,
        weak_password: weak,
        admin: b.admin,
        perms,
        created_at: crate::util::now_unix(),
    });
    // 新建本地账号时顺手登记 sha256(明文)，让飞牛音乐客户端也能用同一账号登录。
    crate::compat::fnos::remember_credential(st.data_dir(), &name, b.pw.trim());
    st.db.save();
    Ok(ok(json!({"ok": true, "user": name})))
}

pub async fn delete_user(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = admin(&st, &headers, &method, &q)?;
    let name = name.trim().to_string();
    if name == ctx.user {
        return Err(ApiError::bad_request("不能删除当前登录的账号"));
    }
    let Some(u) = st.db.user(&name) else {
        return Err(ApiError::not_found("用户不存在"));
    };
    if u.admin {
        let admins = st.db.users().into_iter().filter(|x| x.admin).count();
        if admins <= 1 {
            return Err(ApiError::bad_request("至少要保留一个管理员"));
        }
    }
    st.db.remove_user(&name);
    st.clear_tokens_for(&name);
    st.db.save();
    Ok(ok(json!({"ok": true})))
}

/// `POST /api/users/:name/perms` —— 管理员调整某个用户的设置分组权限。
pub async fn set_user_perms(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(name): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let name = name.trim().to_string();
    let b: PermBody = json_body(&body, MAX_LOGIN_BODY, "参数错误")?;
    let perms = clean_perms(&b.perms)?;
    let Some(mut u) = st.db.user(&name) else {
        return Err(ApiError::not_found("用户不存在"));
    };
    u.perms = perms;
    st.db.put_user(u.clone());
    st.db.save();
    Ok(ok(json!({"ok": true, "perms": u.perms})))
}

pub async fn reset_user_password(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(name): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let name = name.trim().to_string();
    let b: PwBody = json_body(&body, MAX_LOGIN_BODY, "参数错误")?;
    let pw = b.new;
    if pw.trim().chars().count() < 4 {
        return Err(ApiError::bad_request("密码至少 4 位"));
    }
    let Some(mut u) = st.db.user(&name) else {
        return Err(ApiError::not_found("用户不存在"));
    };
    let (hash, enc, weak) = password::set_password_fields_async(pw.trim()).await;
    u.salt.clear();
    u.hash = hash;
    u.enc = enc;
    u.weak_password = weak;
    st.db.put_user(u);
    crate::compat::fnos::remember_credential(st.data_dir(), &name, pw.trim());
    st.clear_tokens_for(&name);
    st.db.save();
    Ok(ok(json!({"ok": true})))
}
