//! 前端静态资源：**只认 Rust 侧（Leptos / trunk）产物**。
//!
//! 这个模块此前直连仓库里 Go 版前端的 web 子目录，连 `index.html` 都是
//! 编译期 `include_str!` 进去的 —— 结果是 Rust 服务端跑起来给浏览器发的是 Go
//! 的旧前端（`style.css?v=__ASSET_V__` 那套 hash 路由）。现在改成只认一条链路：
//!
//! 1. `-web <dir>` / `cfg.web_dist` 显式指定（部署时最常用，优先最高）；
//! 2. exe 旁的 `web/`（把 `tingyu-web/dist` 拷成 `web/` 即可随二进制发布）；
//! 3. 当前工作目录下的 `web/`（`cargo run` 的开发便利，不猜仓库布局）；
//! 4. 构建期内嵌的 `tingyu-web/dist`（`build.rs` 命中 dist 时才有，
//!    见 `#[cfg(has_web_dist)]`）；
//! 5. 都没有 → 503 + 一条能照做的提示，**绝不回落到任何 Go 目录**。
//!
//! 第 4 层是「自带前端」的兜底，但 `dist/` 被 `.gitignore` 忽略且 wasm 约 80 MB，
//! 所以它只在**构建机上有 dist**时才存在；`build.rs` 不 panic、不 compile_error。

use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::config::Config;
use crate::state::AppState;

/// 构建期内嵌的 dist 清单（`build.rs` 生成，元素为 `(相对路径, 字节)`）。
#[cfg(has_web_dist)]
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/dist_manifest.rs"));

    /// 按相对路径取内嵌资产。
    pub fn get(rel: &str) -> Option<&'static [u8]> {
        DIST_FILES
            .iter()
            .find(|(p, _)| *p == rel)
            .map(|(_, bytes)| *bytes)
    }

    /// 内嵌层是否可用（单测与排障用；非测试构建下不参与逻辑）。
    #[allow(dead_code)]
    pub const AVAILABLE: bool = true;
}

/// 没有 dist 的构建：内嵌层为空。保留同名接口，调用点不必分叉。
#[cfg(not(has_web_dist))]
mod embedded {
    pub fn get(_rel: &str) -> Option<&'static [u8]> {
        None
    }

    pub const AVAILABLE: bool = false;
}

/// 磁盘候选目录（按优先级）。**不含任何 Go 前端路径。**
fn candidates(cfg: &Config) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(d) = &cfg.web_dist {
        out.push(d.clone());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join("web"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        out.push(cwd.join("web"));
    }
    // 去重但保持顺序：`-web` 指到 exe 旁 `web/` 时只算一个候选。
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(p.clone()));
    out
}

pub fn web_root(cfg: &Config) -> Option<PathBuf> {
    candidates(cfg)
        .into_iter()
        .find(|p| p.join("index.html").is_file())
}

fn safe_rel(raw: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn ext_of(p: &str) -> &str {
    match p.rsplit_once('.') {
        Some((_, e)) => e,
        None => "",
    }
}

/// 扩展名 → MIME。
///
/// `wasm` 必须是 `application/wasm`：浏览器对 `application/octet-stream` 的
/// `WebAssembly.instantiateStreaming` 直接拒绝（t20 实测到的 panic 源头）。
fn mime_of(path: &str) -> &'static str {
    match ext_of(path).to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "txt" => "text/plain; charset=utf-8",
        "webmanifest" => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

/// 缓存策略。
///
/// **入口页 + 一切「会被 SRI 引用的产物」（js / css / wasm）必须走协商缓存。**
/// 原因：trunk 配了 `filehash=false`，文件名固定，而 `index.html` 内带
/// `integrity="sha384-…"`。若 wasm 走 `max-age=3600`，部署后一小时内老客户端会
/// 拿到「缓存里的旧 wasm + 新 index.html」，SRI 校验不过直接白屏。
/// 这里选方案 a（只改响应头表，不动前端构建配置）：`no-cache` + `ETag`，
/// 命中就回 304，76 MB 的 wasm 不会每次重新下载。
///
/// 图片/字体/图标这些不被 SRI 覆盖、且内容变了也不影响页面可用性的，仍长缓存。
fn cache_of(rel: &str) -> &'static str {
    let revalidate = rel == "index.html"
        || rel.ends_with(".js")
        || rel.ends_with(".css")
        || rel.ends_with(".wasm")
        || rel.ends_with(".html");
    if revalidate {
        "no-cache"
    } else {
        "public, max-age=3600"
    }
}

/// FNV-1a：给静态资产算一个便宜的强校验值（只用于比较，不做安全用途）。
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

/// `ETag`：长度 + 内容摘要，改一个字节就会变。
fn etag_of(bytes: &[u8]) -> String {
    format!("\"{:x}-{:x}\"", bytes.len(), fnv1a(bytes))
}

/// 取请求里的 `If-None-Match`（多值时按逗号拆分比较，弱校验前缀 `W/` 容忍）。
fn if_none_match<'a>(inm: Option<&'a str>, etag: &str) -> bool {
    let Some(raw) = inm else { return false };
    raw.split(',').any(|t| {
        let t = t.trim();
        t == "*" || t == etag || t.trim_start_matches("W/") == etag
    })
}

/// 统一的资产响应：MIME + 缓存 + ETag，`If-None-Match` 命中回 304。
fn bytes_response(rel: &str, data: Vec<u8>, inm: Option<&str>) -> Response {
    let mime = mime_of(rel);
    let etag = etag_of(&data);
    let not_modified = if_none_match(inm, &etag);
    let len = data.len();
    let mut resp = if not_modified {
        Response::new(Body::empty())
    } else {
        Response::new(Body::from(data))
    };
    *resp.status_mut() = if not_modified {
        StatusCode::NOT_MODIFIED
    } else {
        StatusCode::OK
    };
    if let Ok(v) = HeaderValue::from_str(mime) {
        resp.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    if let Ok(v) = HeaderValue::from_str(cache_of(rel)) {
        resp.headers_mut().insert(header::CACHE_CONTROL, v);
    }
    if let Ok(v) = HeaderValue::from_str(&etag) {
        resp.headers_mut().insert(header::ETAG, v);
    }
    // 304 按规范不带 Content-Length（避免客户端误以为有 body）。
    if !not_modified {
        resp.headers_mut()
            .insert(header::CONTENT_LENGTH, HeaderValue::from(len as u64));
    }
    resp
}

fn file_response(path: &Path, rel: &str, inm: Option<&str>) -> Option<Response> {
    let data = std::fs::read(path).ok()?;
    Some(bytes_response(rel, data, inm))
}

/// 内嵌层取文件。
fn embedded_response(rel: &str, inm: Option<&str>) -> Option<Response> {
    embedded::get(rel).map(|b| bytes_response(rel, b.to_vec(), inm))
}

/// 资产完全缺失时的回应：**说清楚怎么修**，而不是假装页面还在。
fn missing_assets_response() -> Response {
    let body = "前端资产缺失：本二进制构建时没有内嵌 web dist，磁盘上也没有可用的 web 目录。\n\
                修复方式任选其一：\n\
                1) 先 `trunk build` 生成 rust/crates/tingyu-web/dist 再重新编译服务端；\n\
                2) 把 dist 拷成可执行文件旁的 `web/`；\n\
                3) 启动时用 `-web <dir>` 指定前端目录。\n";
    let mut resp = (StatusCode::SERVICE_UNAVAILABLE, body).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn index_response(cfg: &Config, inm: Option<&str>) -> Response {
    if let Some(root) = web_root(cfg) {
        if let Some(r) = file_response(&root.join("index.html"), "index.html", inm) {
            return r;
        }
    }
    if let Some(r) = embedded_response("index.html", inm) {
        return r;
    }
    missing_assets_response()
}

/// 从请求头里取 `If-None-Match`。
fn inm_of(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// `GET /` 与 SPA 兜底。
pub async fn index(
    State(st): State<std::sync::Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Response {
    let inm = inm_of(&headers);
    index_response(&st.cfg, inm.as_deref())
}

/// `GET /<file>`：磁盘 → 内嵌 → （无扩展名时）入口页。
pub async fn asset(
    State(st): State<std::sync::Arc<AppState>>,
    headers: axum::http::HeaderMap,
    AxumPath(raw): AxumPath<String>,
) -> Response {
    let inm = inm_of(&headers);
    let Some(rel) = safe_rel(&raw) else {
        return (StatusCode::NOT_FOUND, "not found\n").into_response();
    };
    if let Some(root) = web_root(&st.cfg) {
        let p = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if p.is_file() {
            if let Some(r) = file_response(&p, &rel, inm.as_deref()) {
                return r;
            }
        }
    }
    if let Some(r) = embedded_response(&rel, inm.as_deref()) {
        return r;
    }
    // 无扩展名 → 交给前端路由。
    if ext_of(&rel).is_empty() {
        return index_response(&st.cfg, inm.as_deref());
    }
    (StatusCode::NOT_FOUND, "not found\n").into_response()
}

/// 404 兜底：`/api/*` 与 `/music/*` 必须是 JSON，其它交给前端。
pub async fn not_found(
    State(st): State<std::sync::Arc<AppState>>,
    headers: axum::http::HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    let path = uri.path();
    if path.starts_with("/api/") || path.starts_with("/music/") {
        return crate::envelope::err_response(StatusCode::NOT_FOUND, "接口不存在");
    }
    let inm = inm_of(&headers);
    index_response(&st.cfg, inm.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 候选目录里**不许**出现 Go 侧的 web 目录（按路径分段判定，不靠字面量）。
    fn touches_go_web_dir(p: &Path) -> bool {
        let segs: Vec<String> = p
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        segs.windows(2).any(|w| w[0] == "tingyu" && w[1] == "web")
    }

    #[test]
    fn candidates_never_point_at_go_tree() {
        let mut cfg = Config::default();
        cfg.web_dist = Some(PathBuf::from("/tmp/explicit-web"));
        for p in candidates(&cfg) {
            assert!(
                !touches_go_web_dir(&p),
                "候选目录仍指向 Go 前端：{}",
                p.display()
            );
        }
    }

    /// 显式 `-web` 必须排在 exe 旁 `web/` 之前。
    #[test]
    fn explicit_web_comes_first() {
        let mut cfg = Config::default();
        cfg.web_dist = Some(PathBuf::from("/tmp/explicit-web"));
        let list = candidates(&cfg);
        assert_eq!(list.first().map(|p| p.to_path_buf()), Some(PathBuf::from("/tmp/explicit-web")));
    }

    /// wasm 必须是 `application/wasm`，否则 `instantiateStreaming` 直接失败。
    #[test]
    fn wasm_mime_is_application_wasm() {
        assert_eq!(mime_of("tingyu-web_bg.wasm"), "application/wasm");
        assert_eq!(mime_of("WASM-upper.WASM"), "application/wasm");
    }

    /// 常见静态资源的 MIME 不能退回 octet-stream。
    #[test]
    fn common_asset_mimes() {
        assert_eq!(mime_of("index.html"), "text/html; charset=utf-8");
        assert_eq!(mime_of("tingyu-web.js"), "text/javascript; charset=utf-8");
        assert_eq!(mime_of("favicon.ico"), "image/x-icon");
        assert_eq!(mime_of("x.woff2"), "font/woff2");
        assert_eq!(mime_of("robots.txt"), "text/plain; charset=utf-8");
        assert_eq!(mime_of("manifest.json"), "application/json; charset=utf-8");
        assert_eq!(mime_of("noext"), "application/octet-stream");
    }

    /// 内嵌清单一旦存在，必须含入口页；不存在时也必须是 `None` 而不是 panic。
    #[test]
    fn embedded_layer_matches_build() {
        if embedded::AVAILABLE {
            let index = embedded::get("index.html").expect("内嵌层标记为可用但没有 index.html");
            assert!(!index.is_empty());
            assert!(embedded::get("tingyu-web.js").is_some(), "内嵌层缺少 trunk 固定名 js");
            assert!(embedded::get("tingyu-web_bg.wasm").is_some(), "内嵌层缺少 wasm");
        } else {
            assert!(embedded::get("index.html").is_none());
        }
    }

    /// 越界路径必须被拦掉。
    #[test]
    fn path_traversal_rejected() {
        assert_eq!(safe_rel("../../etc/passwd"), None);
        assert_eq!(safe_rel("a/../../b"), None);
        assert_eq!(safe_rel("./a//b/"), Some("a/b".to_string()));
    }

    /// 被 SRI 引用的产物（js/css/wasm）与入口页必须协商缓存，不能强缓存。
    ///
    /// 回归点：wasm 曾按 `public, max-age=3600` 下发，而 trunk 的 `filehash=false`
    /// 让文件名固定 → 部署后老客户端「旧 wasm + 新 index.html」SRI 校验失败白屏。
    #[test]
    fn sri_assets_are_revalidated_not_strongly_cached() {
        assert_eq!(cache_of("index.html"), "no-cache");
        assert_eq!(cache_of("tingyu-web.js"), "no-cache");
        assert_eq!(cache_of("tingyu-web_bg.wasm"), "no-cache");
        assert_eq!(cache_of("app.css"), "no-cache");
        // 不被 SRI 覆盖的静态素材仍可长缓存。
        assert_eq!(cache_of("favicon.svg"), "public, max-age=3600");
        assert_eq!(cache_of("fonts/x.woff2"), "public, max-age=3600");
    }

    /// ETag 必须随内容变化，且 `If-None-Match` 能命中（含弱校验与列表形式）。
    #[test]
    fn etag_and_conditional_request() {
        let a = etag_of(b"hello");
        let b = etag_of(b"hellp");
        assert_ne!(a, b, "内容变了 ETag 必须变");
        assert!(if_none_match(Some(&a), &a));
        assert!(if_none_match(Some(&format!("W/{a}")), &a));
        assert!(if_none_match(Some(&format!("\"x\", {a}")), &a));
        assert!(!if_none_match(Some(&b), &a));
        assert!(!if_none_match(None, &a));
    }
}
