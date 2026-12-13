//! 前端静态资源：直接复用仓库里现有的 `tingyu/web`，不做重写。
//!
//! 查找顺序：`-web` 指定的目录 → 可执行文件旁的 `web/` → 当前目录下的
//! `tingyu/web`。找不到时退回编译期嵌入的 `index.html`，保证至少能起页面。

use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::config::Config;
use crate::state::AppState;

/// 编译期嵌入的入口页，作为最后兜底。
const EMBEDDED_INDEX: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../tingyu/web/index.html"
));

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
        out.push(cwd.join("tingyu").join("web"));
        out.push(cwd.join("web"));
        if let Some(parent) = cwd.parent() {
            out.push(parent.join("tingyu").join("web"));
        }
    }
    out
}

pub fn web_root(cfg: &Config) -> Option<PathBuf> {
    candidates(cfg).into_iter().find(|p| p.join("index.html").is_file())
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

fn mime_of(path: &str) -> &'static str {
    match ext_of(path).to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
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

fn file_response(path: &Path, rel: &str) -> Option<Response> {
    let data = std::fs::read(path).ok()?;
    let mime = mime_of(rel);
    let mut resp = Response::new(Body::from(data));
    if let Ok(v) = HeaderValue::from_str(mime) {
        resp.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    // 带 hash 的资源可以长缓存；入口页和 js 走协商缓存。
    let cache = if rel == "index.html" {
        "no-cache"
    } else if rel.starts_with("css/") || rel.starts_with("js/") || rel.ends_with(".js") {
        "no-cache"
    } else {
        "public, max-age=3600"
    };
    if let Ok(v) = HeaderValue::from_str(cache) {
        resp.headers_mut().insert(header::CACHE_CONTROL, v);
    }
    Some(resp)
}

fn index_response(cfg: &Config) -> Response {
    if let Some(root) = web_root(cfg) {
        if let Some(r) = file_response(&root.join("index.html"), "index.html") {
            return r;
        }
    }
    let mut resp = Response::new(Body::from(EMBEDDED_INDEX));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

/// `GET /` 与 SPA 兜底。
pub async fn index(State(st): State<std::sync::Arc<AppState>>) -> Response {
    index_response(&st.cfg)
}

/// `GET /<file>`：命中就发文件，未命中且看起来像路由就回 index.html。
pub async fn asset(State(st): State<std::sync::Arc<AppState>>, AxumPath(raw): AxumPath<String>) -> Response {
    let Some(rel) = safe_rel(&raw) else {
        return (StatusCode::NOT_FOUND, "not found\n").into_response();
    };
    if let Some(root) = web_root(&st.cfg) {
        let p = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if p.is_file() {
            if let Some(r) = file_response(&p, &rel) {
                return r;
            }
        }
    }
    // 无扩展名 → 交给前端路由。
    if ext_of(&rel).is_empty() {
        return index_response(&st.cfg);
    }
    (StatusCode::NOT_FOUND, "not found\n").into_response()
}

/// 404 兜底：`/api/*` 与 `/music/*` 必须是 JSON，其它交给前端。
pub async fn not_found(State(st): State<std::sync::Arc<AppState>>, uri: axum::http::Uri) -> Response {
    let path = uri.path();
    if path.starts_with("/api/") || path.starts_with("/music/") {
        return crate::envelope::err_response(StatusCode::NOT_FOUND, "接口不存在");
    }
    index_response(&st.cfg)
}
