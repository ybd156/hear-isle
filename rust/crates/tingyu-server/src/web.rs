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

// ───────────────────────── 传输层压缩（t126） ─────────────────────────
//
// 请求带 `Accept-Encoding: gzip` 时，**文本类**响应在传输层压一遍：wasm / js / css /
// index.html / 原生 API 的 JSON。这里只决定「压不压」，编码本身由
// `tower_http::compression::CompressionLayer` 做（`main.rs::build_router` 挂载）。
//
// 三条边界，缺一条都会出事：
//
// 1. **流式/二进制端点必须排除**：`/api/stream/<id>`（audio/*）、`/api/proxy/image`、
//    在线 `preview` 都是边下边发的大体量响应，压它们等于把「边下边播」改成
//    「攒够一块再编码」，内存与首字节双输。做法是**白名单**（只压 text/* 与几种
//    明确文本的 application/*），而不是黑名单——将来新增音频/视频 MIME 不会被误伤。
// 2. **上限 8 MiB**：开发机上的 `dist/tingyu-web_bg.wasm` 是 debug 产物（≈99 MB，
//    这是 trunk 不带 `--release` 的结果），release 产物约 2.17 MB。对 99 MB 的
//    body 逐块 gzip 会让单请求 CPU 飙到秒级、并且几乎吃掉一个核；超过上限就
//    原样发（浏览器自己会缓存），release dist 仍在阈值内、照常受益。
// 3. **已经编码过的响应不再套一层**（`Content-Encoding` 已存在），否则客户端解两次。
//
// `Cache-Control` / `ETag` / `304` 都不受影响：304 没有 body，压缩层直接跳过；
// `ETag` 仍按**原始字节**算，所以「同一份资产、不同编码」共用同一个校验值，
// 配合 `Vary: accept-encoding`（压缩层自动加）是对的。

/// 小于这个体积不值得压（头部开销 + 徒增变体）。
pub const COMPRESS_MIN_BYTES: usize = 1024;

/// 超过这个体积不压（见上面第 2 条：debug wasm / 病态大 JSON）。
pub const COMPRESS_MAX_BYTES: usize = 8 * 1024 * 1024;

/// 这个 MIME 是不是「可压的文本」。
///
/// 参数（`; charset=utf-8` 之类）先剥掉再比；比较不区分大小写。
pub fn is_textual(mime: &str) -> bool {
    let base = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    // SSE 是 `text/*` 里的例外：它本身就是"边生成边发"，压了等于给每条事件加缓冲。
    if base == "text/event-stream" {
        return false;
    }
    base.starts_with("text/")
        || matches!(
            base.as_str(),
            "application/json"
                | "application/json-seq"
                | "application/ld+json"
                | "application/manifest+json"
                | "application/javascript"
                | "application/wasm"
                | "image/svg+xml"
        )
}

/// `CompressionLayer` 的谓词：**只压白名单里的文本响应**。
///
/// 挂在 `build_router` 上，配置见 `main.rs` 里那条 `.layer(...)` 的注释。
#[derive(Clone, Copy, Debug, Default)]
pub struct CompressTextual;

impl tower_http::compression::Predicate for CompressTextual {
    fn should_compress<B>(&self, response: &axum::http::Response<B>) -> bool {
        let headers = response.headers();
        // 3) 已经压过的不要重复压。
        if headers.contains_key(header::CONTENT_ENCODING) {
            return false;
        }
        // 304 / 204 没有 body，压了也没意义（304 连 Content-Type 通常都没有）。
        if response.status() == StatusCode::NOT_MODIFIED
            || response.status() == StatusCode::NO_CONTENT
        {
            return false;
        }
        // t165：Range / 206 原样放行。带 `Content-Range` 的响应字节区间是客户端
        // 按偏移算好的（音频拖动、断点续传），重编码会改掉字节布局——哪怕 MIME
        // 恰好落在白名单里（如 `application/wasm` 的 Range 请求）也不许压。
        if response.status() == StatusCode::PARTIAL_CONTENT
            || headers.contains_key(header::CONTENT_RANGE)
        {
            return false;
        }
        let ctype = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !is_textual(ctype) {
            return false;
        }
        // 2) 体积窗口。`Content-Length` 缺失（流式）时按「可压」处理，
        //    但流式端点的 MIME 已经在第 1 条被排除了，所以这里不会误伤。
        match body_len(headers) {
            Some(n) => (COMPRESS_MIN_BYTES..=COMPRESS_MAX_BYTES).contains(&n),
            None => true,
        }
    }
}

/// 取响应里的 `Content-Length`（有的构造路径不写，返回 `None`）。
fn body_len(headers: &axum::http::HeaderMap) -> Option<usize> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<usize>().ok())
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
    use tower_http::compression::Predicate;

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

    /// 白名单只放文本类；二进制/流式一律不放行（这是「不压音频流」的那道闸）。
    #[test]
    fn textual_mime_whitelist() {
        // 要压
        for m in [
            "text/html; charset=utf-8",
            "text/css",
            "text/javascript; charset=utf-8",
            "application/json; charset=utf-8",
            "application/wasm",
            "application/manifest+json",
            "image/svg+xml",
            "TEXT/PLAIN",
        ] {
            assert!(is_textual(m), "{m} 应当可压");
        }
        // 不许压（流式 / 二进制 / 已压缩格式）
        for m in [
            "audio/mpeg",
            "audio/flac",
            "image/jpeg",
            "image/png",
            "application/octet-stream",
            "text/event-stream",
            "font/woff2",
            "application/zip",
        ] {
            assert!(!is_textual(m), "{m} 不应被压");
        }
        // `text/event-stream` 是前缀 `text/` 的例外：SSE 不能压。
        assert!(!is_textual("text/event-stream; charset=utf-8"));
    }

    /// 谓词的体积窗口、已编码与 304 三条边界。
    #[test]
    fn compression_predicate_boundaries() {
        let resp = |ctype: &str, len: usize| {
            axum::http::Response::builder()
                .header(header::CONTENT_TYPE, ctype)
                .header(header::CONTENT_LENGTH, len.to_string())
                .body(Body::from(vec![0u8; 8]))
                .unwrap()
        };
        assert!(CompressTextual.should_compress(&resp("text/css", 64 * 1024)));
        assert!(!CompressTextual.should_compress(&resp("text/css", COMPRESS_MIN_BYTES - 1)));
        assert!(!CompressTextual.should_compress(&resp("text/css", COMPRESS_MAX_BYTES + 1)));
        assert!(!CompressTextual.should_compress(&resp("audio/mpeg", 64 * 1024)));
        // 已经编过码的不再套一层
        let mut already = resp("text/css", 64 * 1024);
        already
            .headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        assert!(!CompressTextual.should_compress(&already));
        // 304 没有 body
        let mut not_modified = resp("text/css", 0);
        *not_modified.status_mut() = StatusCode::NOT_MODIFIED;
        assert!(!CompressTextual.should_compress(&not_modified));
        // 没有 Content-Length 的文本响应（流式 JSON）仍按可压处理
        let no_len = axum::http::Response::builder()
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(vec![0u8; 8]))
            .unwrap();
        assert!(CompressTextual.should_compress(&no_len));
        // t165：Range / 206 一律原样（哪怕 MIME 是 application/wasm）。
        let mut partial = resp("application/wasm", 64 * 1024);
        *partial.status_mut() = StatusCode::PARTIAL_CONTENT;
        partial.headers_mut().insert(
            header::CONTENT_RANGE,
            HeaderValue::from_static("bytes 0-1023/2048"),
        );
        assert!(!CompressTextual.should_compress(&partial));
        let mut has_range = resp("application/wasm", 64 * 1024);
        has_range.headers_mut().insert(
            header::CONTENT_RANGE,
            HeaderValue::from_static("bytes 0-1023/2048"),
        );
        assert!(!CompressTextual.should_compress(&has_range));
    }

    /// 端到端：真的挂上 `CompressionLayer` 之后——
    /// 文本被 gzip（且能解回原字节）、音频不被压、客户端没要压缩就不压。
    #[test]
    fn gzip_layer_compresses_text_only() {
        use tower::ServiceExt;

        let css: Vec<u8> = b"body{color:red}/*padding*/".repeat(200);
        let css_len = css.len();
        let audio: Vec<u8> = vec![0x55u8; 8192];

        let app = axum::Router::new()
            .route(
                "/a.css",
                axum::routing::get(move || {
                    let css = css.clone();
                    async move { ([(header::CONTENT_TYPE, "text/css")], css) }
                }),
            )
            .route(
                "/a.mp3",
                axum::routing::get(move || {
                    let audio = audio.clone();
                    async move { ([(header::CONTENT_TYPE, "audio/mpeg")], audio) }
                }),
            )
            .route(
                "/a.wasm",
                axum::routing::get(move || async {
                    (
                        StatusCode::PARTIAL_CONTENT,
                        [
                            (header::CONTENT_TYPE, "application/wasm"),
                            (header::CONTENT_RANGE, "bytes 0-1023/2798144"),
                        ],
                        vec![0u8; 1024],
                    )
                }),
            )
            .layer(
                tower_http::compression::CompressionLayer::new()
                    .gzip(true)
                    .br(true)
                    .compress_when(CompressTextual),
            );

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let ask = |uri: &'static str, gzip: bool| {
                let mut b = axum::http::Request::builder().uri(uri);
                if gzip {
                    b = b.header("accept-encoding", "gzip");
                }
                b.body(Body::empty()).unwrap()
            };

            // 1) 文本 + 客户端要 gzip → 压
            let res = app.clone().oneshot(ask("/a.css", true)).await.unwrap();
            assert_eq!(
                res.headers()
                    .get(header::CONTENT_ENCODING)
                    .and_then(|v| v.to_str().ok()),
                Some("gzip"),
                "text/css 应当被 gzip"
            );
            let vary = res
                .headers()
                .get(header::VARY)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(
                vary.to_ascii_lowercase().contains("accept-encoding"),
                "必须带 Vary: accept-encoding（否则中间层会串味），实际 {vary:?}"
            );
            let body = axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap();
            let mut out = Vec::new();
            std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&body[..]), &mut out)
                .expect("gzip 解压失败");
            assert_eq!(out.len(), css_len, "解码后字节数必须与原始一致");

            // 2) 音频 + 客户端要 gzip → 不压（流式端点不受影响）
            let res = app.clone().oneshot(ask("/a.mp3", true)).await.unwrap();
            assert!(
                res.headers().get(header::CONTENT_ENCODING).is_none(),
                "audio/mpeg 不能被 gzip"
            );

            // 3) 文本 + 客户端没要 gzip → 不压
            let res = app.oneshot(ask("/a.css", false)).await.unwrap();
            assert!(
                res.headers().get(header::CONTENT_ENCODING).is_none(),
                "未协商时不得压缩"
            );
        });
    }

    /// t165：206 + `Content-Range` 即使 MIME 可压（application/wasm）、客户端要
    /// gzip/br，也必须原样放行——Range 字节区间不许被重编码。
    #[test]
    fn range_206_is_never_reencoded() {
        use tower::ServiceExt;
        let app = axum::Router::new()
            .route(
                "/r.wasm",
                axum::routing::get(|| async {
                    (
                        StatusCode::PARTIAL_CONTENT,
                        [
                            (header::CONTENT_TYPE, "application/wasm"),
                            (header::CONTENT_RANGE, "bytes 0-1023/2798144"),
                        ],
                        vec![0xABu8; 1024],
                    )
                }),
            )
            .layer(
                tower_http::compression::CompressionLayer::new()
                    .gzip(true)
                    .br(true)
                    .compress_when(CompressTextual),
            );
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let req = axum::http::Request::builder()
                .uri("/r.wasm")
                .header("accept-encoding", "gzip, br")
                .body(Body::empty())
                .unwrap();
            let res = app.oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
            assert!(
                res.headers().get(header::CONTENT_ENCODING).is_none(),
                "206 不得带 Content-Encoding"
            );
            assert_eq!(
                res.headers()
                    .get(header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok()),
                Some("bytes 0-1023/2798144"),
                "Content-Range 必须原样"
            );
            let body = axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(body.len(), 1024, "字节数必须原样");
        });
    }
}
