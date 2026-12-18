//! 初次运行引导（设置向导）。
//!
//! 全新安装（库里没有任何用户、也没写过 `setup.json`）首次打开时，前端会先展示
//! 引导页：告诉用户入口地址 + 设置管理员账号。这两个接口**不需要登录**，
//! 但 `init` 只在 `setup_pending()` 为真时可用，完成后立刻关死。

use axum::body::Bytes;
use axum::http::{HeaderMap, Method};
use axum::extract::State;
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use tingyu_core::infra::password;

use super::system_api::{local_ipv4, port_of};
use super::{json_body, St};
use crate::auth::origin_ok;
use crate::envelope::{ok, ApiError};

const MAX_INIT_BODY: usize = 1 << 16;

#[derive(Debug, Deserialize)]
struct InitBody {
    #[serde(default)]
    username: String,
    #[serde(default)]
    pw: String,
    /// 跳过引导：沿用现有管理员账号与口令，只把标记写成「已完成」。
    #[serde(default)]
    skip: bool,
}

fn admin_name(st: &St) -> String {
    if let Some(u) = st.db.users().into_iter().find(|u| u.admin) {
        return u.name;
    }
    let cfg = st.cfg.admin_name.trim();
    if cfg.is_empty() {
        "admin".to_string()
    } else {
        cfg.to_string()
    }
}

/// 公开接口：当前是否需要走引导；待引导时附带入口地址、管理员账号名等信息。
/// 已完成初始化的实例只回 `{pending:false}`，不暴露内部信息。
pub async fn state(State(st): State<St>) -> Result<Response, ApiError> {
    if !st.setup_pending() {
        return Ok(ok(json!({ "pending": false })));
    }
    let addr = st.cfg.listen_addr();
    let port = port_of(&addr, "52100");
    let ips = local_ipv4();
    let mut urls = Vec::new();
    for ip in ips.iter() {
        urls.push(json!({
            "label": if ip == "127.0.0.1" { "本机（HTTP）" } else { "浏览器（HTTP）" },
            "url": format!("http://{ip}:{port}"),
            "ip": ip,
        }));
    }
    Ok(ok(json!({
        "pending": true,
        "adminName": admin_name(&st),
        "urls": urls,
        "port": port,
        "version": env!("CARGO_PKG_VERSION"),
        "dataDir": st.cfg.data_dir.to_string_lossy(),
    })))
}

/// 公开接口：完成（或跳过）初次运行引导。仅在待引导状态可用。
pub async fn init(
    State(st): State<St>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    if !origin_ok(&headers, &Method::POST) {
        return Err(ApiError::forbidden("跨站请求被拒绝"));
    }
    if !st.setup_pending() {
        return Err(ApiError::forbidden("已完成初始化，无需重复设置"));
    }
    let b: InitBody = json_body(&body, MAX_INIT_BODY, "请求体不是合法 JSON")?;
    let old_name = admin_name(&st);

    if b.skip {
        st.finish_setup(&old_name)
            .map_err(|e| ApiError::internal(format!("写入初始化标记失败：{e}")))?;
        tracing::info!(admin = %old_name, "[setup] 用户跳过引导，沿用现有管理员账号");
        return Ok(ok(json!({ "ok": true, "skipped": true, "admin": old_name })));
    }

    let name = b.username.trim().to_string();
    let n = name.chars().count();
    if !(2..=32).contains(&n) {
        return Err(ApiError::bad_request("用户名长度需在 2–32 个字符"));
    }
    if name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ApiError::bad_request("用户名不能包含空白或控制字符"));
    }
    let pw = b.pw.trim().to_string();
    if password::is_weak_password(&pw) {
        return Err(ApiError::bad_request(
            "密码太弱：至少 8 位，且不要用 admin、12345678 这类常见口令",
        ));
    }

    if name != old_name {
        if st.db.user(&name).is_some() {
            return Err(ApiError::bad_request("同名用户已存在，请换一个用户名"));
        }
        if !st.coll.rename_user(&old_name, &name) {
            return Err(ApiError::bad_request("用户名不可用，请换一个"));
        }
    }
    let Some(mut u) = st.db.user(&name) else {
        return Err(ApiError::internal("管理员账号缺失"));
    };
    let (hash, enc, weak) = password::set_password_fields_async(&pw).await;
    u.salt.clear();
    u.hash = hash;
    u.enc = enc;
    u.weak_password = weak;
    u.admin = true;
    st.db.put_user(u);
    st.db.save();
    st.clear_tokens_for(&name);
    if name != old_name {
        st.clear_tokens_for(&old_name);
    }
    st.set_weak_admin(false);
    st.finish_setup(&name)
        .map_err(|e| ApiError::internal(format!("写入初始化标记失败：{e}")))?;
    // 明文在手：顺手登记飞牛兼容层要的 sha256 摘要。
    crate::compat::fnos::remember_credential(st.data_dir(), &name, &pw);
    tracing::info!(admin = %name, "[setup] 初次运行引导完成：管理员账号已设置");
    Ok(ok(json!({ "ok": true, "admin": name })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(v: serde_json::Value) -> Bytes {
        Bytes::from(v.to_string())
    }

    async fn boot_fixture(tag: &str) -> (std::sync::Arc<crate::state::AppState>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("tingyu-setup-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时数据目录");
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.clone();
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin".to_string();
        let st = crate::state::AppState::boot(cfg).await.expect("boot 应成功");
        (std::sync::Arc::new(st), dir)
    }

    #[tokio::test]
    async fn state_reports_pending_urls_then_closes_after_skip() {
        let (st, dir) = boot_fixture("state").await;
        // 待引导：GET state 返回入口地址 + 管理员名，不需要登录。
        let resp = state(State(st.clone())).await.expect("state 应成功");
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["code"], 0);
        let d = &v["data"];
        assert_eq!(d["pending"], true);
        assert_eq!(d["adminName"], "admin");
        assert!(d["urls"].as_array().map(|a| !a.is_empty()).unwrap_or(false));
        assert!(d["urls"][0]["url"].as_str().unwrap().starts_with("http://"));

        // 跳过：pending 关闭，state 只回 {pending:false}。
        let mut headers = HeaderMap::new();
        headers.insert("origin", "http://127.0.0.1:52100".parse().unwrap());
        let resp = init(
            State(st.clone()),
            headers.clone(),
            body(json!({"skip": true})),
        )
        .await
        .expect("skip 应成功");
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["data"]["skipped"], true);
        assert!(!st.setup_pending());

        let resp = state(State(st.clone())).await.unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["data"], json!({"pending": false}));
        // 再次 init 被拒。
        let again = init(State(st.clone()), headers, body(json!({"skip": true}))).await;
        assert!(again.is_err(), "完成后再 init 应被拒");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn init_sets_admin_credentials_and_renames_user() {
        let (st, dir) = boot_fixture("init").await;
        let mut headers = HeaderMap::new();
        headers.insert("origin", "http://127.0.0.1:52100".parse().unwrap());

        // 弱口令被拒。
        let weak = init(
            State(st.clone()),
            headers.clone(),
            body(json!({"username": "boss", "pw": "12345678"})),
        )
        .await;
        assert!(weak.is_err(), "弱口令应被拒绝");
        assert!(st.setup_pending(), "失败不应关闭待引导状态");

        // 正常提交：改名 + 设口令，可取到新管理员并验证口令。
        let resp = init(
            State(st.clone()),
            headers,
            body(json!({"username": "boss", "pw": "TingYu-2026!"})),
        )
        .await
        .expect("init 应成功");
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["data"]["admin"], "boss");
        assert!(!st.setup_pending());
        assert!(dir.join("setup.json").is_file());
        assert!(st.db.user("admin").is_none(), "旧用户名应已迁移");
        let u = st.db.user("boss").expect("新管理员应存在");
        assert!(u.admin);
        assert!(!u.weak_password);
        assert!(password::verify(&u.salt, &u.hash, "TingYu-2026!"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
