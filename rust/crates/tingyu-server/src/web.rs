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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::config::Config;
use crate::state::AppState;

/// 构建期内嵌的 dist 清单元素：
/// `(相对路径, 原始字节, 预压缩 br(q11), 预压缩 gzip(9))`。
/// 后两项在 `build.rs` 里按文本类 + 体积窗口生成，不可压时为 `None`。
type EmbeddedEntry = (
    &'static str,
    &'static [u8],
    Option<&'static [u8]>,
    Option<&'static [u8]>,
);

/// 构建期内嵌的 dist 清单（`build.rs` 生成）。
#[cfg(has_web_dist)]
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/dist_manifest.rs"));

    /// 全部内嵌资产（`web.rs` 首次访问时一次性建好 Prepared 缓存）。
    pub fn all() -> &'static [super::EmbeddedEntry] {
        DIST_FILES
    }

    /// 按相对路径取内嵌资产的原始字节。
    #[allow(dead_code)]
    pub fn get(rel: &str) -> Option<&'static [u8]> {
        DIST_FILES
            .iter()
            .find(|(p, ..)| *p == rel)
            .map(|(_, bytes, ..)| *bytes)
    }

    /// 内嵌层是否可用（单测与排障用；非测试构建下不参与逻辑）。
    #[allow(dead_code)]
    pub const AVAILABLE: bool = true;
}

/// 没有 dist 的构建：内嵌层为空。保留同名接口，调用点不必分叉。
#[cfg(not(has_web_dist))]
mod embedded {
    pub fn all() -> &'static [super::EmbeddedEntry] {
        &[]
    }

    #[allow(dead_code)]
    pub fn get(_rel: &str) -> Option<&'static [u8]> {
        None
    }

    pub const AVAILABLE: bool = false;
}

/// 内嵌资产相对路径列表（测试与排障用）。
#[allow(dead_code)]
pub(crate) fn embedded_names() -> Vec<&'static str> {
    embedded::all().iter().map(|e| e.0).collect()
}

/// 当前二进制是否内嵌了前端产物（无 dist 构建的测试环境可据此跳过静态资源断言）。
pub(crate) fn embedded_available() -> bool {
    embedded::AVAILABLE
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

/// 文件名是否带内容哈希（Trunk `filehash = true` 产物）：
/// `tingyu-web-<hex>.js`、`tingyu-web-<hex>_bg.wasm`，也接受同形状的 css/mjs。
///
/// 判据是「`-` 后面那一段是 ≥8 位十六进制（可带 `_bg` 后缀）」——名字本身
/// 由内容决定，内容变了 URL 就变，可以安全地 immutable 长缓存。
fn is_hashed_asset(rel: &str) -> bool {
    let file = rel.rsplit('/').next().unwrap_or(rel);
    let Some((base, ext)) = file.rsplit_once('.') else {
        return false;
    };
    if !matches!(ext, "js" | "mjs" | "wasm" | "css") {
        return false;
    }
    let Some((_, tail)) = base.rsplit_once('-') else {
        return false;
    };
    let hash = tail.strip_suffix("_bg").unwrap_or(tail);
    hash.len() >= 8 && hash.chars().all(|c| c.is_ascii_hexdigit())
}

/// 缓存策略。
///
/// - **入口与外壳文件**（`index.html` / `sw.js` / `offline.html` / `manifest.json`）
///   必须 `no-cache`：它们决定去加载哪个哈希产物，缓存旧了会指向旧版本。
/// - **带内容哈希的 Trunk 产物**（js / wasm / css）：`public, max-age=31536000,
///   immutable`，配合 Cloudflare 边缘长缓存；内容变了 URL 必变，不存在
///   「旧 wasm + 新 index.html」错配。
/// - **无哈希的 js/css/wasm/html/json**（固定名旧产物、`assets/css/*.css` 等
///   copy-dir 资源）：保持 `no-cache` + `ETag` 协商缓存，绝不能 immutable。
/// - 图片/字体/图标这些不被入口引用、内容变了也不影响页面可用性的，仍长缓存。
fn cache_of(rel: &str) -> &'static str {
    let file = rel.rsplit('/').next().unwrap_or(rel);
    if matches!(file, "index.html" | "sw.js" | "offline.html" | "manifest.json") {
        return "no-cache";
    }
    if is_hashed_asset(rel) {
        return "public, max-age=31536000, immutable";
    }
    match ext_of(rel).to_ascii_lowercase().as_str() {
        "js" | "mjs" | "css" | "wasm" | "html" | "htm" | "json" | "webmanifest" => "no-cache",
        _ => "public, max-age=3600",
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
// 2. **上限 32 MiB**：开发机上的 `dist/tingyu-web_bg.wasm` 是 debug 产物（≈99 MB，
//    这是 trunk 不带 `--release` 的结果），release 产物约 4.8 MB。对 99 MB 的
//    body 逐块 gzip 会让单请求 CPU 飙到秒级、并且几乎吃掉一个核；超过上限就
//    原样发（浏览器自己会缓存），release dist 仍在阈值内、照常受益。
//    32 MiB 的上限同时覆盖 24 MB 的 `ffmpeg/ffmpeg-core.wasm`：压缩后约 8-9 MB。
// 3. **已经编码过的响应不再套一层**（`Content-Encoding` 已存在），否则客户端解两次。
//
// `Cache-Control` / `ETag` / `304` 都不受影响：304 没有 body，压缩层直接跳过；
// `ETag` 仍按**原始字节**算，所以「同一份资产、不同编码」共用同一个校验值，
// 配合 `Vary: accept-encoding`（压缩层自动加）是对的。

/// 小于这个体积不值得压（头部开销 + 徒增变体）。
pub const COMPRESS_MIN_BYTES: usize = 1024;

/// 超过这个体积不压（见上面第 2 条：debug wasm / 病态大 JSON）。
pub const COMPRESS_MAX_BYTES: usize = 32 * 1024 * 1024;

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

// ───────────────────── 静态资源响应缓存 + 预压缩 ─────────────────────
//
// 之前每个请求都：整份拷贝字节（`b.to_vec()` / `fs::read`）、重算 FNV、经
// `CompressionLayer` 现压一遍。这里改为「每个资源只准备一次」：
//
// - `Prepared` 持有 `Bytes`（内嵌资产用 `Bytes::from_static` 零拷贝）、ETag、
//   MIME、Cache-Control，以及可选的预压缩 br(q11) / gzip(9) 字节；
// - 内嵌层：`OnceLock<HashMap<&'static str, Prepared>>` 首次访问建好，之后
//   每次请求只是 refcount 克隆 + 查表；
// - 磁盘层（`-web` / exe 旁 `web/`）：按 `(path, mtime, len)` 缓存 `Arc<Prepared>`，
//   文件没变就直接复用；变了才重读，并在 `spawn_blocking` 里重压（不阻塞
//   async worker）；
// - 预压缩变体由 `build.rs` 在构建期生成并 `include_bytes!` 编进二进制，
//   运行期按 `Accept-Encoding` 直接吐字节，不再走 `CompressionLayer` 现压。

/// 一份已准备好的静态资源（原始字节 + 校验值 + 元数据 + 可选预压缩变体）。
struct Prepared {
    raw: Bytes,
    etag: String,
    mime: &'static str,
    cache_control: &'static str,
    br: Option<Bytes>,
    gz: Option<Bytes>,
}

fn make_prepared(rel: &str, raw: Bytes, br: Option<Bytes>, gz: Option<Bytes>) -> Prepared {
    let etag = etag_of(&raw);
    Prepared {
        raw,
        etag,
        mime: mime_of(rel),
        cache_control: cache_of(rel),
        br,
        gz,
    }
}

/// 内嵌层：首次访问时把整张清单准备成 `Prepared`（`Bytes::from_static` 零拷贝）。
fn embedded_prepared(rel: &str) -> Option<&'static Prepared> {
    static CACHE: OnceLock<HashMap<&'static str, Prepared>> = OnceLock::new();
    let map = CACHE.get_or_init(|| {
        embedded::all()
            .iter()
            .map(|(name, raw, br, gz)| {
                (
                    *name,
                    make_prepared(
                        name,
                        Bytes::from_static(raw),
                        br.map(Bytes::from_static),
                        gz.map(Bytes::from_static),
                    ),
                )
            })
            .collect()
    });
    map.get(rel)
}

/// 磁盘层缓存条目：`(mtime, len)` 一致才复用，否则重读重压。
struct DiskEntry {
    mtime: Option<SystemTime>,
    len: u64,
    prepared: Arc<Prepared>,
}

static DISK_CACHE: OnceLock<Mutex<HashMap<PathBuf, DiskEntry>>> = OnceLock::new();

fn disk_cache() -> &'static Mutex<HashMap<PathBuf, DiskEntry>> {
    DISK_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 运行期压缩（只用于磁盘目录服务；内嵌资产已在构建期压好）。
fn brotli_q11(raw: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::io::Write;
    let mut w = brotli::CompressorWriter::new(Vec::new(), 4096, 11, 22);
    w.write_all(raw)?;
    w.finish()
}

fn gzip_9(raw: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(9));
    enc.write_all(raw)?;
    enc.finish()
}

/// 按「可压文本 + 体积窗口」生成 br / gz 变体；不满足条件返回 `(None, None)`。
fn compress_variants(rel: &str, raw: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    if !is_textual(mime_of(rel)) || !(COMPRESS_MIN_BYTES..=COMPRESS_MAX_BYTES).contains(&raw.len())
    {
        return (None, None);
    }
    (brotli_q11(raw).ok(), gzip_9(raw).ok())
}

/// 从 `Accept-Encoding` 里取某个编码的 q 值（显式项优先，其次 `*`）。
fn encoding_q(accept: &str, target: &str) -> Option<f32> {
    let mut star = None;
    let mut exact = None;
    for part in accept.split(',') {
        let mut segs = part.split(';');
        let name = segs.next().unwrap_or("").trim().to_ascii_lowercase();
        let mut q = 1.0f32;
        for p in segs {
            let p = p.trim();
            if let Some(v) = p.strip_prefix("q=").or_else(|| p.strip_prefix("Q=")) {
                q = v.trim().parse().unwrap_or(0.0);
            }
        }
        if name == target {
            exact = Some(q);
        } else if name == "*" {
            star = Some(q);
        }
    }
    exact.or(star)
}

/// 协商编码：优先 br，其次 gzip；`q=0` 视为拒绝，`identity` 或未协商返回 `None`。
fn pick_encoding(accept: Option<&str>, has_br: bool, has_gz: bool) -> Option<&'static str> {
    let accept = accept?;
    let br = encoding_q(accept, "br").unwrap_or(0.0);
    let gz = encoding_q(accept, "gzip").unwrap_or(0.0);
    if has_br && br > 0.0 && br >= gz {
        return Some("br");
    }
    if has_gz && gz > 0.0 {
        return Some("gzip");
    }
    if has_br && br > 0.0 {
        return Some("br");
    }
    None
}

/// 统一装配响应：MIME + Cache-Control + ETag + `Vary: accept-encoding`，
/// 按协商结果直接吐预压缩字节；`If-None-Match` 命中回 304（无 body）。
fn prepared_response(asset: &Prepared, accept: Option<&str>, inm: Option<&str>) -> Response {
    let enc = pick_encoding(accept, asset.br.is_some(), asset.gz.is_some());
    let body_bytes: &Bytes = match enc {
        Some("br") => asset.br.as_ref().unwrap_or(&asset.raw),
        Some("gzip") => asset.gz.as_ref().unwrap_or(&asset.raw),
        _ => &asset.raw,
    };
    let not_modified = if_none_match(inm, &asset.etag);
    let mut resp = if not_modified {
        Response::new(Body::empty())
    } else {
        Response::new(Body::from(body_bytes.clone()))
    };
    *resp.status_mut() = if not_modified {
        StatusCode::NOT_MODIFIED
    } else {
        StatusCode::OK
    };
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(asset.mime) {
        h.insert(header::CONTENT_TYPE, v);
    }
    if let Ok(v) = HeaderValue::from_str(asset.cache_control) {
        h.insert(header::CACHE_CONTROL, v);
    }
    if let Ok(v) = HeaderValue::from_str(&asset.etag) {
        h.insert(header::ETAG, v);
    }
    // 同一个 URL 有 identity/br/gzip 多个表示，中间缓存必须按它分桶。
    h.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    // 304 按规范不带 Content-Length / Content-Encoding（没有 body）。
    if !not_modified {
        if let Some(e) = enc {
            h.insert(header::CONTENT_ENCODING, HeaderValue::from_static(e));
        }
        h.insert(
            header::CONTENT_LENGTH,
            HeaderValue::from(body_bytes.len() as u64),
        );
    }
    resp
}

/// 磁盘资产：metadata 判新鲜 → 命中缓存直接回；未命中则 tokio 读盘 +
/// `spawn_blocking` 压缩后入缓存。
async fn file_response(
    path: &Path,
    rel: &str,
    inm: Option<&str>,
    accept: Option<&str>,
) -> Option<Response> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = meta.len();
    let mtime = meta.modified().ok();
    let hit = {
        let g = disk_cache().lock().unwrap_or_else(|e| e.into_inner());
        g.get(path)
            .and_then(|e| (e.len == len && e.mtime == mtime).then(|| e.prepared.clone()))
    };
    let prepared = match hit {
        Some(p) => p,
        None => {
            let raw = tokio::fs::read(path).await.ok()?;
            let rel_owned = rel.to_string();
            let prepared = tokio::task::spawn_blocking(move || {
                let (br, gz) = compress_variants(&rel_owned, &raw);
                make_prepared(
                    &rel_owned,
                    Bytes::from(raw),
                    br.map(Bytes::from),
                    gz.map(Bytes::from),
                )
            })
            .await
            .ok()?;
            let prepared = Arc::new(prepared);
            disk_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    path.to_path_buf(),
                    DiskEntry {
                        mtime,
                        len,
                        prepared: prepared.clone(),
                    },
                );
            prepared
        }
    };
    Some(prepared_response(&prepared, accept, inm))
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

async fn index_response(cfg: &Config, inm: Option<&str>, accept: Option<&str>) -> Response {
    if !cfg.base_path.is_empty() {
        if let Some(asset) = base_index_prepared(cfg, &cfg.base_path).await {
            return prepared_response(&asset, accept, inm);
        }
    }
    if let Some(root) = web_root(cfg) {
        if let Some(r) = file_response(&root.join("index.html"), "index.html", inm, accept).await {
            return r;
        }
    }
    if let Some(asset) = embedded_prepared("index.html") {
        return prepared_response(asset, accept, inm);
    }
    missing_assets_response()
}

/// 网关子路径下的 index.html 缓存（按 base + 文件 mtime/长度失效）。
static BASE_INDEX_CACHE: OnceLock<Mutex<HashMap<String, Arc<Prepared>>>> = OnceLock::new();

fn base_index_cache() -> &'static Mutex<HashMap<String, Arc<Prepared>>> {
    BASE_INDEX_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 把入口 HTML 的根绝对资源改成相对路径，并注入 `<base>` 与运行时 URL 前缀垫片。
/// 这样同一个 dist 同时支持独立根部署和飞牛网关 `/app/tingyu/` 子路径。
fn rewrite_index_html(html: &str, base: &str) -> String {
    let prefix = format!("/{}/", base.trim_matches('/'));
    let mut out = html
        .replace("href=\"/", "href=\"")
        .replace("src=\"/", "src=\"")
        // 动态 import() 与内联 module 的 from '...' 必须是 ./ 或 / 开头；子路径下用 ./
        .replace("'/tingyu-web-", "'./tingyu-web-")
        .replace("\"/tingyu-web-", "\"./tingyu-web-");
    let shim = format!(
        r##"<base href="{prefix}">
<script>
(function(){{
  var b=document.querySelector('base[href]');
  if(!b) return;
  var baseUrl=new URL(b.href, location.href);
  var prefix=baseUrl.pathname.replace(/\/$/,'');
  window.__tyBase=prefix;
  function rw(u){{
    if(typeof u==='string'){{
      // 幂等：前端 api.rs 已按 __tyBase 拼好的地址不能被二次加前缀。
      if(u===prefix || u.indexOf(prefix+'/')===0) return u;
      if(u.charAt(0)==='/' && u.charAt(1)!=='/' && u.charAt(1)!=='\\') return prefix+u;
      try {{
        var x=new URL(u, document.baseURI);
        if(x.origin===location.origin && x.pathname.indexOf(prefix+'/')!==0 &&
           (x.pathname.indexOf('/api/')===0 || x.pathname.indexOf('/music/')===0 ||
            x.pathname.indexOf('/tingyu-web-')===0 || x.pathname.indexOf('/ffmpeg/')===0)){{
          x.pathname=prefix+x.pathname; return x.href;
        }}
      }} catch(e){{}}
      return u;
    }}
    if(u instanceof URL) return new URL(rw(u.href));
    return u;
  }}
  window.__tyUrl=rw;
  var of=window.fetch;
  function reqInit(u){{
    return {{method:u.method,headers:u.headers,credentials:u.credentials,mode:u.mode,
      cache:u.cache,redirect:u.redirect,referrer:u.referrer,referrerPolicy:u.referrerPolicy,
      integrity:u.integrity,keepalive:u.keepalive,signal:u.signal}};
  }}
  if(of) window.fetch=function(i,init){{
    if(typeof Request!=='undefined' && i instanceof Request){{
      var nu=rw(i.url);
      if(nu!==i.url){{
        if(i.method==='GET'||i.method==='HEAD'||!i.body) return of.call(this,new Request(nu,i),init);
        // Safari/WebKit 不支持用 ReadableStream 作为上传 body；把原请求体读成
        // ArrayBuffer 后用普通 init 发送，避免 new Request(url, req) 触发该限制。
        var self=this;
        return i.clone().arrayBuffer().then(function(b){{
          var o=reqInit(i); o.body=b; return of.call(self,nu,o);
        }});
      }}
    }}
    return of.call(this,rw(i),init);
  }};
  var xo=XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open=function(m,u){{ var a=Array.prototype.slice.call(arguments); a[1]=rw(u); return xo.apply(this,a); }};
  function patchSrc(p){{ try {{ var d=Object.getOwnPropertyDescriptor(p,'src'); if(d&&d.set) Object.defineProperty(p,'src',{{get:d.get,set:function(v){{ return d.set.call(this,rw(v)); }},configurable:true}}); }} catch(e){{}} }}
  if(typeof HTMLImageElement!=='undefined') patchSrc(HTMLImageElement.prototype);
  if(typeof HTMLMediaElement!=='undefined') patchSrc(HTMLMediaElement.prototype);
  if(typeof HTMLSourceElement!=='undefined') patchSrc(HTMLSourceElement.prototype);
  var sa=Element.prototype.setAttribute;
  Element.prototype.setAttribute=function(n,v){{ if((n==='src'||n==='poster') && typeof v==='string') v=rw(v); return sa.call(this,n,v); }};
}})();
</script>"##
    );
    if let Some(pos) = out.find("<head>") {
        out.insert_str(pos + "<head>".len(), &format!("\n{shim}"));
    } else {
        out.insert_str(0, &format!("{shim}\n"));
    }
    out
}

async fn base_index_prepared(cfg: &Config, base: &str) -> Option<Arc<Prepared>> {
    let mut raw: Option<Vec<u8>> = None;
    let mut stamp = String::new();
    if let Some(root) = web_root(cfg) {
        let path = root.join("index.html");
        if let Ok(meta) = tokio::fs::metadata(&path).await {
            if meta.is_file() {
                let mt = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                stamp = format!("{}:{}", meta.len(), mt);
                raw = tokio::fs::read(&path).await.ok();
            }
        }
    }
    if raw.is_none() {
        if let Some(b) = embedded::get("index.html") {
            raw = Some(b.to_vec());
            stamp = "embedded".into();
        }
    }
    let raw = raw?;
    let key = format!("{base}|{stamp}");
    if let Some(p) = base_index_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return Some(p);
    }
    let base_owned = base.to_string();
    let prepared = tokio::task::spawn_blocking(move || {
        let text = String::from_utf8_lossy(&raw);
        let html = rewrite_index_html(&text, &base_owned);
        let (br, gz) = compress_variants("index.html", html.as_bytes());
        Arc::new(make_prepared(
            "index.html",
            Bytes::from(html.into_bytes()),
            br.map(Bytes::from),
            gz.map(Bytes::from),
        ))
    })
    .await
    .ok()?;
    base_index_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, prepared.clone());
    Some(prepared)
}

/// 从请求头里取 `If-None-Match`。
fn inm_of(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// 从请求头里取 `Accept-Encoding`。
fn accept_of(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// `GET /` 与 SPA 兜底。
pub async fn index(
    State(st): State<std::sync::Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Response {
    let inm = inm_of(&headers);
    let accept = accept_of(&headers);
    index_response(&st.cfg, inm.as_deref(), accept.as_deref()).await
}

/// `GET /<file>`：磁盘 → 内嵌 → （无扩展名时）入口页。
pub async fn asset(
    State(st): State<std::sync::Arc<AppState>>,
    headers: axum::http::HeaderMap,
    AxumPath(raw): AxumPath<String>,
) -> Response {
    let inm = inm_of(&headers);
    let accept = accept_of(&headers);
    let Some(rel) = safe_rel(&raw) else {
        return (StatusCode::NOT_FOUND, "not found\n").into_response();
    };
    if let Some(root) = web_root(&st.cfg) {
        let p = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(r) = file_response(&p, &rel, inm.as_deref(), accept.as_deref()).await {
            return r;
        }
    }
    if let Some(asset) = embedded_prepared(&rel) {
        return prepared_response(asset, accept.as_deref(), inm.as_deref());
    }
    // 无扩展名 → 交给前端路由。
    if ext_of(&rel).is_empty() {
        return index_response(&st.cfg, inm.as_deref(), accept.as_deref()).await;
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
    let accept = accept_of(&headers);
    index_response(&st.cfg, inm.as_deref(), accept.as_deref()).await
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
            let names = embedded_names();
            let js = names
                .iter()
                .find(|n| n.starts_with("tingyu-web") && n.ends_with(".js"))
                .expect("内嵌层缺少 trunk js（固定名或哈希名）");
            assert!(
                *js == "tingyu-web.js" || is_hashed_asset(js),
                "js 名字形状不对：{js}"
            );
            let wasm = names
                .iter()
                .find(|n| n.starts_with("tingyu-web") && n.ends_with("_bg.wasm"))
                .expect("内嵌层缺少 wasm（固定名或哈希名）");
            assert!(
                *wasm == "tingyu-web_bg.wasm" || is_hashed_asset(wasm),
                "wasm 名字形状不对：{wasm}"
            );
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

    /// 缓存策略：哈希产物 immutable；入口/外壳/无哈希产物 no-cache。
    #[test]
    fn cache_policy_hashed_immutable_unhashed_revalidated() {
        // 入口与外壳：永远协商缓存。
        assert_eq!(cache_of("index.html"), "no-cache");
        assert_eq!(cache_of("sw.js"), "no-cache");
        assert_eq!(cache_of("offline.html"), "no-cache");
        assert_eq!(cache_of("manifest.json"), "no-cache");
        // 固定名 / copy-dir 的无哈希产物：协商缓存，绝不 immutable。
        assert_eq!(cache_of("tingyu-web.js"), "no-cache");
        assert_eq!(cache_of("tingyu-web_bg.wasm"), "no-cache");
        assert_eq!(cache_of("app.css"), "no-cache");
        assert_eq!(cache_of("assets/css/app.css"), "no-cache");
        assert_eq!(cache_of("tingyu-web-1d417e8078f1e933.js"), "public, max-age=31536000, immutable");
        assert_eq!(
            cache_of("tingyu-web-c2ad91ad8ef8f031_bg.wasm"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            cache_of("css/app-1d417e8078f1e933.css"),
            "public, max-age=31536000, immutable"
        );
        // 不被 SRI 覆盖的静态素材仍可长缓存。
        assert_eq!(cache_of("favicon.svg"), "public, max-age=3600");
        assert_eq!(cache_of("fonts/x.woff2"), "public, max-age=3600");
        // 形状不对的「伪哈希」不许 immutable。
        assert!(!is_hashed_asset("tingyu-web-abc.js"));
        assert!(!is_hashed_asset("tingyu-web-zzzzzzzz.js"));
        assert!(!is_hashed_asset("tingyu-web-1d417e8078f1e933.json"));
        assert!(!is_hashed_asset("css/app-abc.css"));
    }

    #[test]
    fn accept_encoding_negotiation() {
        assert_eq!(pick_encoding(Some("gzip, deflate, br"), true, true), Some("br"));
        assert_eq!(pick_encoding(Some("gzip, deflate"), true, true), Some("gzip"));
        assert_eq!(pick_encoding(Some("br;q=0, gzip;q=0.5"), true, true), Some("gzip"));
        assert_eq!(pick_encoding(Some("br;q=0"), true, true), None);
        assert_eq!(pick_encoding(Some("identity"), true, true), None);
        assert_eq!(pick_encoding(None, true, true), None);
        assert_eq!(pick_encoding(Some("*"), true, true), Some("br"));
        assert_eq!(pick_encoding(Some("gzip, br"), false, true), Some("gzip"));
        assert_eq!(pick_encoding(Some("gzip, br"), false, false), None);
    }

    /// 预压缩响应：br 请求直接吐 br 字节、gzip 请求吐 gz 字节、无协商吐原始字节；
    /// 带 `Vary: accept-encoding`；304 命中不带 body / Content-Encoding。
    #[test]
    fn prepared_response_serves_precompressed_bytes() {
        let raw = Bytes::from_static(b"console.log('hello world');");
        let br = Bytes::from(brotli_q11(&raw).expect("br 压缩"));
        let gz = Bytes::from(gzip_9(&raw).expect("gzip 压缩"));
        let asset = make_prepared(
            "tingyu-web-1d417e8078f1e933.js",
            raw.clone(),
            Some(br.clone()),
            Some(gz.clone()),
        );
        assert_eq!(asset.cache_control, "public, max-age=31536000, immutable");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let body_of = |resp: Response| async move {
                axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap()
            };

            let r = prepared_response(&asset, Some("br, gzip"), None);
            assert_eq!(r.headers().get(header::CONTENT_ENCODING).unwrap(), "br");
            assert_eq!(
                r.headers().get(header::VARY).and_then(|v| v.to_str().ok()),
                Some("accept-encoding")
            );
            assert_eq!(
                r.headers().get(header::CONTENT_LENGTH).unwrap().to_str().unwrap(),
                br.len().to_string()
            );
            let b = body_of(r).await;
            assert_eq!(b, br, "br 请求必须原样吐预压缩 br 字节");

            let r = prepared_response(&asset, Some("gzip"), None);
            assert_eq!(r.headers().get(header::CONTENT_ENCODING).unwrap(), "gzip");
            assert_eq!(body_of(r).await, gz, "gzip 请求必须原样吐预压缩 gz 字节");

            let r = prepared_response(&asset, None, None);
            assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
            assert_eq!(body_of(r).await, raw, "无协商必须吐原始字节");

            // 304：带 ETag/Cache-Control/Vary，无 body、无 Content-Encoding。
            let r = prepared_response(&asset, Some("br"), Some(&asset.etag));
            assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
            assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
            assert!(r.headers().get(header::CONTENT_LENGTH).is_none());
            assert_eq!(
                r.headers().get(header::ETAG).and_then(|v| v.to_str().ok()),
                Some(asset.etag.as_str())
            );
            assert!(body_of(r).await.is_empty());
        });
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

    #[test]
    fn rewrite_index_html_makes_assets_relative_for_gateway() {
        let src = r#"<head><link href="/css/a.css"><script src="/ffmpeg/x.js"></script><script>fetch('/tingyu-web-abc.js')</script></head>"#;
        let out = rewrite_index_html(src, "/app/tingyu");
        assert!(out.contains(r#"<base href="/app/tingyu/">"#), "必须注入 base");
        assert!(out.contains(r#"href="css/a.css""#), "CSS 应改相对路径");
        assert!(out.contains(r#"src="ffmpeg/x.js""#), "脚本应改相对路径");
        assert!(out.contains("fetch('./tingyu-web-abc.js')"), "WASM/JS 占位符应改相对 ./ 路径");
        assert!(!out.contains(r#"href="/css"#), "不应残留根绝对 CSS");
        assert!(out.contains("window.__tyBase"), "应注入运行时前缀垫片");
        assert!(
            out.contains("u.indexOf(prefix+'/')===0"),
            "垫片必须对已带前缀的地址幂等，避免 /app/tingyu 被拼两次"
        );
    }
}
