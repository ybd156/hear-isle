//! 客户端启动必查的「静态资源清单」：`assets-manifest.json`。
//!
//! 对齐 Go `tingyu/compat.go:538-550`（`compatAssetsManifest`）：
//!
//! ```text
//! func compatAssetsManifest(w http.ResponseWriter, r *http.Request) {
//!     w.Header().Set("Content-Type", "application/json; charset=utf-8")
//!     w.Header().Set("Cache-Control", "no-store")
//!     _ = json.NewEncoder(w).Encode(map[string]any{
//!         "version": compatAPIVersion,
//!         "build":   "20261206",
//!         "assets":  []any{},
//!         "files":   map[string]any{},
//!     })
//! }
//! ```
//!
//! # 为什么给一份空清单就够
//!
//! Go 侧注释（`compat.go:538-540`）：这是客户端启动必查的静态资源清单，拿不到
//! 404 时它可能认为服务端资源缺失，顺手把功能判成「版本过低」。**内容不需要
//! 真实现**，形状合法（`assets` 是数组、`files` 是对象）就行。
//!
//! # 字段口径（逐字核对过，别改）
//!
//! | 键 | 值 | 出处 |
//! |---|---|---|
//! | `version` | `compatAPIVersion`，默认 `1.9.9`，可被 `SY_COMPAT_VERSION` 覆盖 | `compat.go:48` |
//! | `build` | 字面量 `"20261206"`（Go 里硬编码，**不是**版本号） | `compat.go:546` |
//! | `assets` | 空数组 `[]`（不是 `null`） | `compat.go:547` |
//! | `files` | 空对象 `{}`（不是 `null`、不是 `[]`） | `compat.go:548` |
//!
//! # 键序
//!
//! Go 喂给 `encoding/json` 的是 `map[string]any`，编码时**按 key 字典序**输出，
//! 所以真实字节序是 `assets, build, files, version`。`serde_json` 的默认 `Map`
//! 是 BTreeMap，同样字典序，不必额外处理；单测把整串字节钉死，防止有人换成
//! `preserve_order` 后悄悄改序。
//!
//! # 尾部换行
//!
//! `json.Encoder.Encode` 会在 JSON 后补一个 `\n`，这里照样补一个——客户端按
//! 整串比较或做 sha 校验时差一个字节就是两种结果。

use axum::http::{header, HeaderValue};
use axum::response::{IntoResponse, Response};

/// Go `compatAPIVersion` 的默认值（`compat.go:48`）。
pub const VERSION_DEFAULT: &str = "1.9.9";

/// Go 里硬编码在 manifest 里的构建号（`compat.go:546`）。
///
/// 它**不是**版本号，也不跟 `SY_COMPAT_VERSION` 联动——Go 侧就是这七天里的
/// 一个字面量，客户端拿它做展示/比较。要改就得同时改 Go 原文，否则两版行为不一致。
pub const BUILD_ID: &str = "20261206";

/// 默认值 + 环境变量覆盖，规则与 `compat/fnos/sys.rs:60`（`api_version()`）**完全一致**：
/// `SY_COMPAT_VERSION` 优先，缺省 `1.9.9`。
///
/// 为什么不直接调 `compat::fnos::sys::api_version()`：`fnos/mod.rs:35` 是私有
/// `mod sys;`，`crate::api` 取不到它（要暴露得改 fnos 的文件，不在本任务的
/// 写入范围）。两份实现会漂移，所以这里用一条**运行时断言**兜住：
/// `assets::tests::manifest_version_matches_the_fnos_version_header` 会把
/// `/api/v1/check-update` 响应里的 `x-server-version` 与 manifest 的 `version`
/// 对比，任何一侧改了默认值或环境变量名都会立刻红。
pub fn api_version() -> String {
    env_version("SY_COMPAT_VERSION")
}

// 这里**故意没有** `media_version()`：t40 为了本地复刻飞牛信封曾有一份，t51 把
// `/api/v1/visit/*` 换成 `compat/fnos/envelope::ok()` 之后，`x-media-server-version`
// 只剩唯一来源（`compat/fnos/sys::media_version`，`SY_COMPAT_MEDIA_VERSION`）。
// 两处各读一个环境变量迟早会漂，所以复刻件连同它的版本函数一起删了；
// 版本头是否仍一致由 `api::router_tests::visit_info_uses_the_fnos_envelope`
// 在运行时对照 check-update 的响应头来兜。

/// `$NAME` 优先，缺省 `VERSION_DEFAULT`，空串当未设。
///
/// 与 `compat/fnos/sys.rs:60-70` 的 `env_or` 同规则；同样用运行时测试兜住漂移
/// （`tests::manifest_version_matches_the_fnos_version_header` 对照 check-update 的响应头）。
fn env_version(name: &str) -> String {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| VERSION_DEFAULT.to_string())
}

/// 清单 JSON（带尾部换行，字节稳定）。
///
/// 用 `serde_json::json!` + 默认 BTreeMap 得到与 Go 一致的字典序键；
/// `assets`/`files` 显式给空数组与空对象，避免有人手改成 `Value::Null`。
pub fn manifest_body_for(version: &str) -> String {
    let body = serde_json::json!({
        "version": version,
        "build": BUILD_ID,
        "assets": Vec::<serde_json::Value>::new(),
        "files": serde_json::Map::<String, serde_json::Value>::new(),
    });
    let mut text = serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_string());
    text.push('\n');
    text
}

/// 当前进程的清单 JSON。
pub fn manifest_body() -> String {
    manifest_body_for(&api_version())
}

/// `GET /music/static/assets/config/assets-manifest.json`
/// 与 `GET /music/static/config/assets-manifest.json`（Go `compat.go:85-86`，
/// 两条路径同一个 handler）。
pub async fn manifest() -> Response {
    let mut resp = manifest_body().into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 字段名 + 键序 + 尾部换行，逐字节钉死（默认版本）。
    #[test]
    fn manifest_bytes_are_exactly_the_go_shape() {
        let body = manifest_body_for(VERSION_DEFAULT);
        assert_eq!(
            body,
            "{\"assets\":[],\"build\":\"20261206\",\"files\":{},\"version\":\"1.9.9\"}\n",
            "字段名/键序/空容器/尾部换行都必须与 Go 的 encoding/json 输出一致"
        );
    }

    #[test]
    fn manifest_version_follows_the_argument() {
        let body = manifest_body_for("2.3.4");
        assert!(body.contains("\"version\":\"2.3.4\""), "版本号要能注入：{body}");
        assert!(body.contains("\"build\":\"20261206\""), "build 不与版本联动");
    }

    #[test]
    fn manifest_containers_are_never_null() {
        let body = manifest_body_for(VERSION_DEFAULT);
        assert!(body.contains("\"assets\":[]"), "assets 必须是空数组，不能是 null");
        assert!(body.contains("\"files\":{}"), "files 必须是空对象，不能是 null/[]");
    }

    #[test]
    fn version_default_matches_go() {
        assert_eq!(VERSION_DEFAULT, "1.9.9", "compat.go:48 compatVersionDefault");
        assert_eq!(BUILD_ID, "20261206", "compat.go:546 字面量");
    }

    // ── 路由层 + 与 fnos 版本号的一致性 ───────────────────────────────────

    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    struct H {
        app: axum::Router,
        dir: std::path::PathBuf,
    }

    async fn harness(tag: &str) -> H {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-assets-{tag}-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时数据目录");
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.clone();
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        let st = Arc::new(crate::state::AppState::boot(cfg).await.expect("boot 应成功"));
        H {
            app: crate::build_router(st),
            dir,
        }
    }

    impl H {
        async fn get(&self, uri: &str) -> (StatusCode, axum::http::HeaderMap, String) {
            let req = Request::builder()
                .method(Method::GET)
                .uri(uri)
                .body(Body::empty())
                .expect("造请求");
            let resp = self.app.clone().oneshot(req).await.expect("取响应");
            let status = resp.status();
            let headers = resp.headers().clone();
            let bytes = resp
                .into_body()
                .collect()
                .await
                .expect("读 body")
                .to_bytes()
                .to_vec();
            (status, headers, String::from_utf8_lossy(&bytes).to_string())
        }
    }

    impl Drop for H {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// 两条 Go 路径都在、响应体相同、头正确（不能被 SPA 兜底抢走）。
    #[tokio::test]
    async fn both_go_paths_serve_the_same_manifest() {
        let h = harness("paths").await;
        let (s1, h1, b1) = h
            .get("/music/static/assets/config/assets-manifest.json")
            .await;
        let (s2, h2, b2) = h.get("/music/static/config/assets-manifest.json").await;

        assert_eq!(s1, StatusCode::OK, "第一条 Go 路径必须 200");
        assert_eq!(s2, StatusCode::OK, "第二条 Go 路径必须 200");
        assert_eq!(b1, b2, "两条路径同一 handler，响应体必须一致");
        assert_eq!(b1, manifest_body(), "响应体 == manifest_body()");
        assert_eq!(
            h1.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("application/json; charset=utf-8")
        );
        assert_eq!(
            h1.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        // 形状校验：能当 JSON 解析，且四个键都在。
        let v: serde_json::Value = serde_json::from_str(&b1).expect("必须是合法 JSON");
        for k in ["version", "build", "assets", "files"] {
            assert!(v.get(k).is_some(), "缺字段 {k}");
        }
        assert!(v["assets"].is_array() && v["files"].is_object());
        assert_eq!(h2.get(header::CONTENT_TYPE), h1.get(header::CONTENT_TYPE));
    }

    /// 漂移护栏：manifest 的 `version` 必须等于 FNOS 层 `/api/v1/check-update`
    /// 响应头里的 `x-server-version`。两侧默认值/环境变量名任何一处改动都会红。
    #[tokio::test]
    async fn manifest_version_matches_the_fnos_version_header() {
        let h = harness("drift").await;
        let (status, headers, body) = h.get("/api/v1/check-update").await;
        assert_eq!(status, StatusCode::OK);
        let header_version = headers
            .get("x-server-version")
            .and_then(|v| v.to_str().ok())
            .expect("/api/v1/check-update 必须带 x-server-version（compat.go:176-190）")
            .to_string();
        let manifest: serde_json::Value = serde_json::from_str(&body).expect("JSON");
        let check_update_version = manifest["data"]["version"]
            .as_str()
            .expect("check-update 的 data.version")
            .to_string();

        let (_, _, man_body) = h
            .get("/music/static/assets/config/assets-manifest.json")
            .await;
        let man: serde_json::Value = serde_json::from_str(&man_body).expect("JSON");

        assert_eq!(
            man["version"].as_str().unwrap(),
            header_version,
            "api/assets.rs 的 api_version() 与 fnos::sys::api_version() 漂移了"
        );
        assert_eq!(man["version"].as_str().unwrap(), check_update_version);
    }
}
