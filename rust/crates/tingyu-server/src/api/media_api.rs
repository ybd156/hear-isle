//! 媒体面：音频流、封面、歌词、图片代理、上传、转码会话、漫游。

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
// 注意：本文件上面 `axum::extract::Path` 是**提取器**，磁盘路径统一用 `FsPath` 别名，
// 避免 `Path` 撞名（`stream(..., Path(id): Path<String>)` 用的是提取器）。
use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use sha1::{Digest, Sha1};
use tingyu_core::online::link::{host_matches, split_url, DirectPolicy};

use super::{admin, auth, json_body, St};
use crate::domain::playback::{StreamError, StreamOpts};
use crate::domain::sharing::{parse_multipart, UploadedFile};
use crate::envelope::{ok, ApiError};

fn stream_opts(q: &HashMap<String, String>, headers: &HeaderMap) -> StreamOpts {
    let get = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(|s| s.to_string());
    StreamOpts {
        format: crate::util::q_trim(q, "format"),
        bitrate: crate::util::q_trim(q, "bitrate"),
        download: crate::util::q_flag(q, "download"),
        range: get("range").unwrap_or_default(),
        if_range: get("if-range").unwrap_or_default(),
        head_only: false,
        raw: crate::util::q_flag(q, "raw"),
    }
}

pub async fn stream(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    // 音频流要能被 <audio> 直接引用，所以认证失败回纯文本 401 而不是 JSON。
    let ctx = match st.auth(&headers, &method, &q) {
        Ok(c) => c,
        Err(_) => {
            return Ok((StatusCode::UNAUTHORIZED, "未登录或登录已过期\n").into_response());
        }
    };
    let _ = ctx;
    let id = if id.trim().is_empty() {
        crate::util::q_trim(&q, "trackId").to_string()
    } else {
        id.trim().to_string()
    };
    let Some(track) = st.lib.track(&id) else {
        return Ok((StatusCode::NOT_FOUND, "曲目不存在\n").into_response());
    };
    let mut opts = stream_opts(&q, &headers);
    opts.head_only = method == Method::HEAD;
    match st.play.stream(&track, &opts).await {
        Ok(resp) => {
            // 播放计数（t127）。几点必须说清楚，否则这段看起来像"播一次 +1"：
            //
            // - **不在前端按钮上计**：`/api/stream` 是唯一"真的要播"的信号，
            //   Subsonic / `<audio>` / 第三方客户端都走这里，按钮计会漏掉所有外部播放器。
            // - **HEAD 不记**：探活/预检（`opts.head_only`）不是播放。
            // - **"首包"= 成功拿到流响应**（200/206 且文件/远端已打开），不是"浏览器解码出
            //   第一帧"。要精确到字节得给 body 套一层流，代价是一个可能被调用上千次的
            //   闭包去抢写锁；而 3 秒去重窗口已经吃掉了拖进度条产生的连发（浏览器每个
            //   range 请求都会再来一次 `/api/stream`）。
            // - **去重窗口 3 秒**（`record_play` 内部的 dedupe_secs）：同一首 3 秒内重复
            //   打只算 1 次，这是任务书要求的口径；没有它能被 `<audio>` 的 range 刷爆。
            if !opts.head_only {
                st.db.record_play(&track.id, crate::util::now_unix(), 3);
            }
            Ok(resp)
        }
        Err(e) => {
            // 本地文件被删/移走：`/api/stream/{id}` 不能把人送去 404。
            // 曲目还记着原始在线身份（origin_source/origin_id，老库或在线来源回填）
            // 时，307 到 `/api/online/preview` 让它按原平台重新取链；浏览器音频元素
            // 跟随重定向并保留 Range/HEAD。没有在线身份就保持原来的 404。
            if matches!(&e, StreamError::NotFound | StreamError::Unreadable) {
                if let Some(loc) = online_fallback_url(&track) {
                    let mut resp = Response::builder()
                        .status(StatusCode::TEMPORARY_REDIRECT)
                        .header(header::LOCATION, loc)
                        .body(Body::empty())
                        .unwrap_or_else(|_| StatusCode::NOT_FOUND.into_response());
                    resp.headers_mut().insert(
                        header::CACHE_CONTROL,
                        header::HeaderValue::from_static("no-store"),
                    );
                    return Ok(resp);
                }
            }
            Ok(crate::domain::playback::stream_error_response(e))
        }
    }
}

/// 本地文件丢失时回到在线源的地址；没有在线身份返回 None。
///
/// 只读 `origin_source/origin_id`（下载来源）或 `online_source/online_id`，
/// 不做标题/歌手猜测——猜错源就是放错歌。
fn online_fallback_url(track: &tingyu_core::model::Track) -> Option<String> {
    let (src, oid) =
        if !track.origin_source.trim().is_empty() && !track.origin_id.trim().is_empty() {
            (track.origin_source.trim(), track.origin_id.trim())
        } else if !track.online_source.trim().is_empty() && !track.online_id.trim().is_empty() {
            (track.online_source.trim(), track.online_id.trim())
        } else {
            return None;
        };
    Some(format!(
        "/api/online/preview?source={}&id={}",
        pct_encode(src),
        pct_encode(oid)
    ))
}

/// query 值的百分号编码（只保留 RFC 3986 unreserved）。
fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

pub async fn cover(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = match st.auth(&headers, &method, &q) {
        Ok(c) => c,
        Err(_) => return Ok((StatusCode::UNAUTHORIZED, "未登录或登录已过期\n").into_response()),
    };
    let _ = ctx;
    cover_inner(&st, &q, &key).await
}

/// 读封面（不做登录校验）：`cover` 认证后调用，`share_cover` 校验分享访问后调用。
async fn cover_inner(
    st: &St,
    q: &HashMap<String, String>,
    key: &str,
) -> Result<Response, ApiError> {
    let key = key.trim().to_string();
    if !cover_key_ok(&key) {
        return Ok((StatusCode::NOT_FOUND, "封面不存在\n").into_response());
    }
    // 走 `AppState` 里那份唯一的 `CoverStore`：查索引 + 一次读盘，
    // 不再每次请求 stat / 扫目录（与 FNOS `static/cover` 同一解析路径）。
    // t133：`size=160|320` → 磁盘缓存缩略图（命中即读，未命中按需生成后停下发）；
    // 其它值或未给 → 原图。**任何情况下都不 4xx**（t35 的四条断言依赖这一点）。
    let Some(src) = st.covers().resolve(&key) else {
        return Ok((StatusCode::NOT_FOUND, "封面不存在\n").into_response());
    };
    let want = thumb_width(q.get("size").map(|s| s.as_str()));
    if let Some(width) = want {
        if let Some((bytes, mime)) = thumbnail(&src, st.covers().dir(), &key, width).await {
            return Ok(cover_response(bytes, mime, Some(width)));
        }
        tracing::warn!(key = %key, width, "缩略图生成失败，回落原图");
    }
    // `src` 已是 resolve 出来的封面路径；读盘改走 tokio::fs，不在 async worker 上阻塞。
    let data = match tokio::fs::read(&src).await {
        Ok(d) => d,
        Err(_) => return Ok((StatusCode::NOT_FOUND, "封面不存在\n").into_response()),
    };
    let mime = cover_mime(&data);
    Ok(cover_response(data, mime, None))
}

/// 分享页专用封面：公开 / 账号绑定 / 网址密钥三种访问方式都在这里校验，
/// 避免匿名访客读不到需要登录的 `/api/cover/<key>`。
pub async fn share_cover(
    State(st): State<St>,
    headers: HeaderMap,
    _method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path((token, key)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let Some(share) = st.shares.get(token.trim()) else {
        return Err(ApiError::not_found("分享链接不存在或已过期"));
    };
    if st.shares.expired(&share, crate::util::now_unix()) {
        return Err(ApiError::not_found("分享链接不存在或已过期"));
    }
    if !crate::api::share::access_allowed(&st, &share, &headers, &q) {
        return Err(match share.access_mode() {
            "account" => ApiError::unauthorized("该分享已绑定分享者账号，请先登录"),
            _ => ApiError::forbidden("需要访问密钥"),
        });
    }
    cover_inner(&st, &q, &key).await
}

/// 缩略图档位：**只认**这两个数。其它 `size=`（999、0、非数字）继续按「提示」处理。
const THUMB_WIDTHS: [u32; 2] = [160, 320];

/// 缩略图落在封面目录下的隐藏子目录。`CoverStore::scan_dir` 只扫一层文件、跳过目录，
/// 所以 `.thumbs/` 不会混进封面索引（索引的「stem 是合法 key」判据也不受影响）。
const THUMB_DIR: &str = ".thumbs";

/// JPEG 质量：160 档实测 5–9 KB，320 档 15–25 KB（原图 15–40 KB）。
const THUMB_JPEG_QUALITY: u8 = 82;

/// `?size=` → 档位。只接受 160/320，其余一律 `None`（= 原图）。
fn thumb_width(raw: Option<&str>) -> Option<u32> {
    let n: u32 = raw?.trim().parse().ok()?;
    THUMB_WIDTHS.contains(&n).then_some(n)
}

/// 单飞集合：同一 `(key,width)` 同时只允许一个人解码，其他人等缓存落地后直接读。
fn thumb_inflight() -> &'static Mutex<HashSet<String>> {
    static INFLIGHT: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    INFLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 缩略图缓存文件名（`<key>@<w>.<ext>`）。key 已过 `cover_key_ok`，不含分隔符。
fn thumb_path(dir: &FsPath, key: &str, width: u32, ext: &str) -> PathBuf {
    dir.join(THUMB_DIR).join(format!("{key}@{width}.{ext}"))
}

/// 读缓存。`None` = 没生成过 / 源图比缩略图新（mtime 失效）/ 读失败 → 调用方重新生成。
async fn cached_thumb(
    dir: &FsPath,
    key: &str,
    width: u32,
    src_mtime: Option<SystemTime>,
) -> Option<(Vec<u8>, &'static str)> {
    for (ext, mime) in [("jpg", "image/jpeg"), ("png", "image/png")] {
        let p = thumb_path(dir, key, width, ext);
        let Ok(meta) = tokio::fs::metadata(&p).await else { continue };
        if let (Some(sm), Ok(tm)) = (src_mtime, meta.modified()) {
            // 源图被替换（同 key 重传）→ 旧缩略图作废，按未命中处理。
            if tm < sm {
                continue;
            }
        }
        if let Ok(bytes) = tokio::fs::read(&p).await {
            return Some((bytes, mime));
        }
    }
    None
}

/// 解码 + 等比缩放到 `width`，再编码成 JPEG（不透明）/ PNG（带 alpha）。
///
/// svg 与损坏图都会在 `decode` 这一步失败 → `Err`，调用方回落原图。
fn make_thumb(src: &FsPath, width: u32) -> Result<(Vec<u8>, &'static str), String> {
    // `with_guessed_format` 按字节猜格式：封面文件常常没有扩展名（`v3<hex>`）。
    let reader = image::ImageReader::open(src)
        .map_err(|e| format!("打开失败：{e}"))?
        .with_guessed_format()
        .map_err(|e| format!("识别格式失败：{e}"))?;
    let img = reader.decode().map_err(|e| format!("解码失败：{e}"))?;
    let small = img.resize(width, width, image::imageops::FilterType::Lanczos3);
    let mut out = Vec::new();
    if small.color().has_alpha() {
        small
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .map_err(|e| format!("PNG 编码失败：{e}"))?;
        Ok((out, "png"))
    } else {
        let rgb = small.to_rgb8();
        let mut enc =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, THUMB_JPEG_QUALITY);
        enc.encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| format!("JPEG 编码失败：{e}"))?;
        Ok((out, "jpg"))
    }
}

/// 原子写缩略图（先写 `.tmp` 同目录再 rename），并清掉另一种扩展名的旧档。
async fn write_thumb(
    dir: &FsPath,
    key: &str,
    width: u32,
    bytes: &[u8],
    ext: &str,
) -> std::io::Result<()> {
    tokio::fs::create_dir_all(dir.join(THUMB_DIR)).await?;
    let final_path = thumb_path(dir, key, width, ext);
    let tmp = dir
        .join(THUMB_DIR)
        .join(format!(".{key}@{width}.{ext}.tmp{}", std::process::id()));
    tokio::fs::write(&tmp, bytes).await?;
    tokio::fs::rename(&tmp, &final_path).await?;
    let other = if ext == "jpg" { "png" } else { "jpg" };
    let _ = tokio::fs::remove_file(thumb_path(dir, key, width, other)).await;
    Ok(())
}

/// 取缩略图：缓存命中 → 直接读；否则单飞 + `spawn_blocking` 生成并落盘。
///
/// 返回 `None` 表示「这份图做不出缩略图」（svg/损坏/写盘失败），由调用方回落原图。
async fn thumbnail(
    src: &FsPath,
    covers_dir: &FsPath,
    key: &str,
    width: u32,
) -> Option<(Vec<u8>, &'static str)> {
    let src_mtime = tokio::fs::metadata(src)
        .await
        .ok()
        .and_then(|m| m.modified().ok());
    if let Some(hit) = cached_thumb(covers_dir, key, width, src_mtime).await {
        return Some(hit);
    }
    let flight = format!("{key}@{width}");
    // 锁只在这个同步块里拿：`MutexGuard` 不是 Send，绝不能跨 await 存活。
    let already_flying = {
        let mut set = thumb_inflight().lock().unwrap();
        !set.insert(flight.clone())
    };
    if already_flying {
        // 已有人在生成：最多等 1.5s（60 × 25ms）吃他的结果，超时自己上手，不无限等。
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(25)).await;
            if let Some(hit) = cached_thumb(covers_dir, key, width, src_mtime).await {
                return Some(hit);
            }
        }
    }
    let src = src.to_path_buf();
    let res = tokio::task::spawn_blocking(move || make_thumb(&src, width)).await;
    thumb_inflight().lock().unwrap().remove(&flight);
    match res {
        Ok(Ok((bytes, ext))) => {
            if let Err(err) = write_thumb(covers_dir, key, width, &bytes, ext).await {
                // 写盘失败不影响这次请求：字节已在内存里，直接下发。
                tracing::warn!(%err, key = %key, width, "缩略图写盘失败（本次直接下发）");
            }
            Some((bytes, if ext == "jpg" { "image/jpeg" } else { "image/png" }))
        }
        Ok(Err(msg)) => {
            tracing::warn!(key = %key, width, %msg, "缩略图生成失败");
            None
        }
        Err(err) => {
            tracing::warn!(%err, key = %key, width, "缩略图任务异常退出");
            None
        }
    }
}

/// `/api/cover` 的统一响应装配：MIME + 公共长缓存 + nosniff（+ svg 沙箱 CSP）
/// + `X-Cover-Size-Applied`（档位数字或 `none`）。
fn cover_response(data: Vec<u8>, mime: &'static str, applied: Option<u32>) -> Response {
    let mut resp = Response::new(axum::body::Body::from(data));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, header::HeaderValue::from_static(mime));
    // 封面 key 已版本化（v3<hex>，内容变了 key 就变），字节本身不含用户私有信息：
    // 用 `public` 让 Cloudflare 免费版能缓存封面（`private` 会被 CF 直接跳过，
    // 每次回源读盘）。配合 CF Cache Rules 忽略 Cookie 命中边缘缓存。
    // 鉴权仍在源站入口：缓存未命中时 `/api/cover` 照常校验登录态。
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=604800, immutable"),
    );
    h.insert(
        header::HeaderName::from_static("x-content-type-options"),
        header::HeaderValue::from_static("nosniff"),
    );
    // 本地封面里可能有用户上传的 svg（`CoverStore::put` 采信魔数+扩展名）。
    // nosniff 不阻止「声明为 svg」的文档执行脚本，所以对 svg 额外上一道沙箱
    // CSP：禁止一切外部资源与脚本，只允许内联样式画图（SEC-2 同类风险）。
    if mime == "image/svg+xml" {
        h.insert(
            header::HeaderName::from_static("content-security-policy"),
            header::HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
        );
    }
    let applied = match applied {
        Some(w) => header::HeaderValue::from_str(&w.to_string())
            .unwrap_or_else(|_| header::HeaderValue::from_static("none")),
        None => header::HeaderValue::from_static("none"),
    };
    h.insert(header::HeaderName::from_static("x-cover-size-applied"), applied);
    resp
}

/// 路径参数里的 key 能不能拼磁盘路径。
///
/// 这里只管「不能逃出封面目录」，不管 key 长什么样：带扩展名的旧链接
/// （`/api/cover/v3ab….jpg`）历史上就有，必须继续放行。
fn cover_key_ok(key: &str) -> bool {
    !key.is_empty() && !key.contains("..") && !key.contains('/') && !key.contains('\\')
}

/// `/api/cover` 的 `Content-Type`。
///
/// 之前这里是 `mime_for_ext(sniff_ext(bytes))` + 一张只认 png/webp/gif/bmp 的
/// 白名单，`avif`/`svg` 与嗅探失败一律退成 `image/jpeg` —— 浏览器按 jpeg 解码
/// 会直接白屏。`util::mime_for_cover` 已经做了「魔数 → 扩展名限 image/* → 兜底」，
/// 这里只补它不认的文本型 SVG（`<svg` / `<?xml … <svg`）再交给它。
fn cover_mime(data: &[u8]) -> &'static str {
    if data.starts_with(b"<svg") || (data.starts_with(b"<?xml") && find_svg_tag(data)) {
        return "image/svg+xml";
    }
    crate::util::mime_for_cover(data)
}

/// SVG 是文本，魔数只在开头几百字节里有效（XML 声明 + DOCTYPE + 注释都可能先行）。
fn find_svg_tag(data: &[u8]) -> bool {
    data.windows(4).take(1024).any(|w| w == b"<svg")
}

/// 代理响应允许的位图格式 —— **白名单，不是 `image/` 前缀匹配**。
///
/// SEC-2：以前这里是 `upstream_type.starts_with("image/")` 就原样透传，于是上游
/// 回 `image/svg+xml` 时（图床常见，比如 placeholder 服务）响应头就是 svg，用户
/// 在浏览器直链打开 → 里面的 `<script>` 在**本服务源**里执行（同源 XSS，能读
/// localStorage 里的 token）。`image/*` 前缀里还有 svg、ico、`image/vnd.*` 这些
/// 不能当位图发的东西，所以只认下面六种。
const BITMAP_MIMES: [&str; 6] = [
    "image/jpeg",
    "image/png",
    "image/webp",
    "image/gif",
    "image/bmp",
    "image/avif",
];

/// 上游声明的类型是否落在位图白名单里（去参数、小写、`image/jpg` 归一成 jpeg）。
fn bitmap_whitelisted(raw: &str) -> Option<&'static str> {
    let base = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let base = if base == "image/jpg" {
        "image/jpeg".to_string()
    } else {
        base
    };
    BITMAP_MIMES.iter().copied().find(|m| *m == base)
}

/// 字节看起来是 SVG 吗（文本格式，魔数不存在，只能在前 1KB 里找 `<svg`）。
///
/// 与 [`find_svg_tag`] 的区别：这里接受任意前导空白/BOM/XML 声明，因为上游
/// 送来的 svg 常常带缩进。
fn looks_like_svg(bytes: &[u8]) -> bool {
    find_svg_tag(bytes)
}

/// `/api/proxy-image` 的 `Content-Type`：位图白名单优先，否则按字节嗅探，
/// 两者都不成立就 `502 上游不是可用图片`。
///
/// 三条规则（顺序不能换）：
/// 1. 字节其实是 svg → **一律拒绝**，哪怕上游声明的是 `image/png`。声明是可以
///    说谎的，而 `nosniff` 只保证浏览器不信「嗅探结果」，不保证不信声明。
/// 2. 上游声明落在位图白名单 → 采信（`image/heic`、`image/svg+xml`、`text/*`、
///    `application/*` 都不在白名单里，会被送去第 3 步按字节重判）。
/// 3. 按字节嗅探位图魔数；认不出就 502，**不退化成 `image/jpeg`** —— 兜底成
///    jpeg 等于把「不知道」伪装成「确定」，浏览器会解出一片白屏。
fn pick_mime(upstream_type: &str, bytes: &[u8]) -> Result<String, ApiError> {
    if looks_like_svg(bytes) {
        return Err(ApiError::new(StatusCode::BAD_GATEWAY, "上游不是可用图片"));
    }
    if let Some(m) = bitmap_whitelisted(upstream_type) {
        return Ok(m.to_string());
    }
    match crate::util::sniff_image_mime(bytes) {
        Some(m) => Ok(m.to_string()),
        None => Err(ApiError::new(StatusCode::BAD_GATEWAY, "上游不是可用图片")),
    }
}

pub async fn lyric(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    let Some(track) = st.lib.track(&id) else {
        return Err(ApiError::not_found("曲目不存在"));
    };
    let doc = st.play.lyric(&track).await;
    Ok(ok(json!({ "lyric": doc.lyric })))
}

// ── 代理目标策略（t92 / SEC-1）────────────────────────────────────────────
//
// `/api/proxy/image?url=` 是「服务端替客户端发一个请求」的出口，登录即可用。
// 没有主机策略时它就是打内网/云元数据的跳板（`docs/security-review.md` SEC-1）。
// 这里复用 `/api/online/preview` 已验证的那套判定，不另写一份：
//   * 白名单 `DirectPolicy` + `host_matches`（等于或 `.后缀` 匹配，不认通配符/正则/CIDR）；
//   * 再叠一层「**解析后** IP」黑名单 —— 白名单管名字、黑名单管地址：
//     `127.0.0.1.nip.io` 每个请求都解析到回环，只有按 IP 判才挡得住；
//     十进制 `2130706433` / 八进制 `0177.0.0.1` 这类写法解析后同样归一。
// 判定失败一律 **400**（参数/目标不合法），不是 502：502 留给「上游坏了」。
const PROXY_ALLOW_HINT: &str =
    "把该域名加进 config.json 的 onlineDirectHosts 或环境变量 SY_ONLINE_DIRECT_HOSTS（等号或子域匹配，不支持通配符）";

/// 解析代理目标 →（主机名, 端口）。
///
/// 主机名走 online 的极简解析（剥 userinfo、去 IPv6 方括号、小写）；
/// 端口它不返回，所以这里回原始串再取一次（缺省按 scheme 给 80/443）。
fn proxy_host_port(url: &str) -> Result<(String, u16), ApiError> {
    let parts = split_url(url).ok_or_else(|| ApiError::bad_request("url 参数不合法"))?;
    if parts.scheme != "http" && parts.scheme != "https" {
        return Err(ApiError::bad_request(
            "只支持 http:// 或 https:// 图片地址（file:// / gopher:// 等一律拒绝）",
        ));
    }
    if parts.host.is_empty() {
        return Err(ApiError::bad_request("url 参数缺少主机名"));
    }
    let default_port = if parts.scheme == "https" { 443 } else { 80 };
    let port = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .and_then(|rest| {
            let end = rest
                .find(|c: char| c == '/' || c == '?' || c == '#')
                .unwrap_or(rest.len());
            let authority = &rest[..end];
            let hp = authority
                .rsplit_once('@')
                .map(|(_, hp)| hp)
                .unwrap_or(authority);
            if let Some(stripped) = hp.strip_prefix('[') {
                let close = stripped.find(']')?;
                stripped[close + 1..].strip_prefix(':')
            } else {
                hp.rsplit_once(':').map(|(_, p)| p)
            }
        })
        .and_then(|p| p.trim().parse::<u16>().ok())
        .unwrap_or(default_port);
    Ok((parts.host, port))
}

/// 主机是否命中放行表（`SY_ONLINE_DIRECT_ANY` 放开时一律放行，但 IP 黑名单照旧）。
fn proxy_host_allowed(policy: &DirectPolicy, host: &str) -> bool {
    policy.any || policy.hosts().iter().any(|d| host_matches(host, d))
}

/// 这个 IP 是否属于「任何配置都不许代理」的地址段。
///
/// 覆盖：回环、私网（10/8、172.16/12、192.168/16）、链路本地（169.254/16，含云元数据）、
/// 未指定/广播/文档/CGNAT/基准测试段，以及 IPv6 的 `::1`、`fc00::/7`、`fe80::/10`；
/// IPv4-mapped（`::ffff:127.0.0.1`）先拆回 v4 再判。这是**兜底**：即使白名单里
/// 写了 `127.0.0.1` 或开了 `SY_ONLINE_DIRECT_ANY`，这类地址也不放行。
fn ip_is_blocked(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()          // 127.0.0.0/8
                || v4.is_private()    // 10/8、172.16/12、192.168/16
                || v4.is_link_local() // 169.254/16（含 169.254.169.254 元数据）
                || v4.is_unspecified() // 0.0.0.0
                || v4.is_broadcast()
                || v4.is_documentation()
                || o[0] == 0                                   // 0.0.0.0/8
                || (o[0] == 100 && (64..128).contains(&o[1]))   // 100.64/10 运营商 NAT
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)      // 192.0.0.0/24
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))  // 198.18/15 基准测试
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return ip_is_blocked(IpAddr::V4(v4));
            }
            let s = v6.segments();
            v6.is_loopback()               // ::1
                || v6.is_unspecified()     // ::
                || (s[0] & 0xfe00) == 0xfc00 // fc00::/7 唯一本地
                || (s[0] & 0xffc0) == 0xfe80 // fe80::/10 链路本地
                || (s[0] == 0x2001 && s[1] == 0x0db8) // 文档段
        }
    }
}

/// 解析结果全部是公网地址才放行；**空列表也拒**（解析出 0 条 = 判不了，不能赌）。
fn all_ips_public(ips: &[IpAddr]) -> bool {
    !ips.is_empty() && ips.iter().all(|ip| !ip_is_blocked(*ip))
}

// ── 远程封面服务端缓存 ────────────────────────────────────────────────────
//
// fnOS `static/cover` 与 `/api/proxy/image` 都会代取外链封面。以前每次请求都
// 回源（SSRF 校验 + DNS + 12s 超时），同一张歌单/在线曲目封面会被反复拉取。
// 这里把**已通过校验的成功位图**落盘到 `<data>/remote-cache/`：按 URL 的
// SHA-1 做键，文件头记录过期时间与 MIME；TTL 7 天，总容量 128 MiB，超出按
// mtime 淘汰最旧条目。失败/非位图/SVG/超大响应都不写缓存。

pub(crate) const REMOTE_CACHE_DIR: &str = "remote-cache";
const REMOTE_CACHE_TTL_SECS: i64 = 7 * 24 * 3600;
const REMOTE_CACHE_MAX_BYTES: u64 = 128 * 1024 * 1024;
const REMOTE_CACHE_MAX_IMAGE_BYTES: usize = 12 * 1024 * 1024;
const REMOTE_CACHE_MAGIC: &[u8] = b"TYRC1\n";

fn remote_cache_dir(data_dir: &FsPath) -> PathBuf {
    data_dir.join(REMOTE_CACHE_DIR)
}

fn remote_cache_key(url: &str) -> String {
    hex::encode(Sha1::digest(url.as_bytes()))
}

fn remote_cache_path(dir: &FsPath, url: &str) -> PathBuf {
    dir.join(format!("{}.rc", remote_cache_key(url)))
}

fn encode_remote_cache_entry(expires_at: i64, mime: &str, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(REMOTE_CACHE_MAGIC.len() + 80 + bytes.len());
    out.extend_from_slice(REMOTE_CACHE_MAGIC);
    out.extend_from_slice(expires_at.to_string().as_bytes());
    out.push(b'\n');
    out.extend_from_slice(mime.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(bytes);
    out
}

fn decode_remote_cache_entry(data: &[u8]) -> Option<(i64, String, &[u8])> {
    let rest = data.strip_prefix(REMOTE_CACHE_MAGIC)?;
    let nl = rest.iter().position(|&b| b == b'\n')?;
    let expires_at = std::str::from_utf8(&rest[..nl])
        .ok()?
        .trim()
        .parse::<i64>()
        .ok()?;
    let rest = &rest[nl + 1..];
    let nl = rest.iter().position(|&b| b == b'\n')?;
    let mime = std::str::from_utf8(&rest[..nl])
        .ok()?
        .trim()
        .to_ascii_lowercase();
    Some((expires_at, mime, &rest[nl + 1..]))
}

fn remote_cache_get_in(
    dir: &FsPath,
    url: &str,
    now: i64,
) -> Option<(Vec<u8>, &'static str)> {
    let path = remote_cache_path(dir, url);
    let data = std::fs::read(&path).ok()?;
    let Some((expires_at, mime, body)) = decode_remote_cache_entry(&data) else {
        let _ = std::fs::remove_file(&path);
        return None;
    };
    let mime = bitmap_whitelisted(&mime);
    let valid = expires_at > now
        && mime.is_some()
        && !body.is_empty()
        && body.len() <= REMOTE_CACHE_MAX_IMAGE_BYTES
        && !looks_like_svg(body);
    if !valid {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    Some((body.to_vec(), mime?))
}

/// async 入口：把同步读盘/清理挪到 `spawn_blocking`，行为与 `remote_cache_get_in` 一致。
async fn remote_cache_get(
    dir: &FsPath,
    url: &str,
    now: i64,
) -> Option<(Vec<u8>, &'static str)> {
    let dir = dir.to_path_buf();
    let url = url.to_string();
    tokio::task::spawn_blocking(move || remote_cache_get_in(&dir, &url, now))
        .await
        .ok()
        .flatten()
}

fn remote_cache_put_in(
    dir: &FsPath,
    url: &str,
    mime: &str,
    bytes: &[u8],
    now: i64,
    ttl_secs: i64,
    max_bytes: u64,
) {
    if bytes.is_empty() || bytes.len() > REMOTE_CACHE_MAX_IMAGE_BYTES || looks_like_svg(bytes) {
        return;
    }
    let Some(mime) = bitmap_whitelisted(mime) else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let key = remote_cache_key(url);
    let final_path = dir.join(format!("{key}.rc"));
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp_path = dir.join(format!(
        ".{key}.{}.{}.tmp",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let encoded = encode_remote_cache_entry(now.saturating_add(ttl_secs), mime, bytes);
    if std::fs::write(&tmp_path, &encoded).is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return;
    }
    if std::fs::rename(&tmp_path, &final_path).is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return;
    }
    prune_remote_cache(dir, max_bytes, &final_path);
}

/// async 入口：写缓存 + 容量淘汰（目录扫描/删文件）整体放到 `spawn_blocking`。
async fn remote_cache_put(dir: &FsPath, url: &str, mime: &str, bytes: &[u8], now: i64) {
    let dir = dir.to_path_buf();
    let url = url.to_string();
    let mime = mime.to_string();
    let bytes = bytes.to_vec();
    let _ = tokio::task::spawn_blocking(move || {
        remote_cache_put_in(
            &dir,
            &url,
            &mime,
            &bytes,
            now,
            REMOTE_CACHE_TTL_SECS,
            REMOTE_CACHE_MAX_BYTES,
        );
    })
    .await;
}

/// 容量淘汰：只在写入新条目后调用，按 mtime 从旧到新删到总量不超上限
/// （刚写入的条目始终保留，避免同一 URL 的并发重写互相删掉）。
fn prune_remote_cache(dir: &FsPath, max_bytes: u64, keep: &FsPath) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let mut total: u64 = 0;
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if !name.ends_with(".rc") {
            continue;
        }
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        total = total.saturating_add(meta.len());
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        files.push((mtime, meta.len(), ent.path()));
    }
    if total <= max_bytes {
        return;
    }
    files.sort_by_key(|(mtime, _, _)| *mtime);
    for (_, size, path) in files {
        if total <= max_bytes {
            break;
        }
        if path == keep {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}

pub async fn proxy_image(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let url = crate::util::q_trim(&q, "url").to_string();
    let (host, port) = proxy_host_port(&url)?;

    // ① 名字：白名单（与 online/preview 同一张表）
    let policy: DirectPolicy = st.cfg.direct_policy();
    if !proxy_host_allowed(&policy, &host) {
        return Err(ApiError::bad_request(format!(
            "域名 {host} 不在直链白名单：{PROXY_ALLOW_HINT}"
        )));
    }

    // ② 地址：解析后逐个判（挡 nip.io / 十进制 / 八进制 / 混合写法的内网指向）
    let addrs = match tokio::net::lookup_host((host.as_str(), port)).await {
        Ok(a) => a,
        Err(e) => {
            tracing::debug!(host = %host, %e, "代理目标解析失败");
            return Err(ApiError::bad_request(format!("目标主机无法解析：{host}")));
        }
    };
    let ips: Vec<IpAddr> = addrs.map(|a| a.ip()).collect();
    if !all_ips_public(&ips) {
        tracing::warn!(host = %host, ips = ?ips, "代理目标解析到内网/回环地址，按 SSRF 防护拒绝");
        return Err(ApiError::bad_request(
            "目标地址指向内网/回环/链路本地地址，已按 SSRF 防护拒绝",
        ));
    }

    // ③ 缓存优先；未命中再钉住刚解析出的 IP 回源。
    // reqwest 会自己再解析一次，DNS 可以在两步之间换答案（rebinding），所以必须 pin。
    let cache_dir = remote_cache_dir(&st.cfg.data_dir);
    let pins = pin_candidates(&ips, port);
    let (status, mime, bytes) = proxy_fetch_cached_multi(&url, &host, &pins, &cache_dir).await?;
    Ok(proxy_response(status, &mime, bytes))
}

/// 从 DNS 解析结果里挑出要尝试的钉住地址：IPv4 优先、去重、最多 3 个。
/// 同一域名常解析出多个 CDN 边缘 IP，其中个别 IP 在香港/跨境网络下连不上或超时；
/// 只试第一个会让封面偶发 502 或卡满超时。
fn pin_candidates(ips: &[IpAddr], port: u16) -> Vec<SocketAddr> {
    let mut v4: Vec<IpAddr> = Vec::new();
    let mut v6: Vec<IpAddr> = Vec::new();
    for ip in ips {
        let bucket = if ip.is_ipv4() { &mut v4 } else { &mut v6 };
        if !bucket.contains(ip) {
            bucket.push(*ip);
        }
    }
    v4.into_iter()
        .chain(v6)
        .take(3)
        .map(|ip| SocketAddr::new(ip, port))
        .collect()
}

/// 给兼容层（飞牛封面接口）复用：按与 `/api/proxy/image` 相同的白名单 +
/// 内网拦截 + 钉 IP 规则拉一张外链封面，直接返回字节与 MIME。
///
/// 飞牛端只拿得到 `coverId`，无法自己拼 `/api/proxy/image`，所以在线歌单封面、
/// 在线曲目封面这类外链图必须由服务端代取后再回给客户端。
pub(crate) async fn fetch_remote_image(
    st: &crate::state::AppState,
    url: &str,
) -> Result<(Vec<u8>, String), ApiError> {
    let (host, port) = proxy_host_port(url)?;
    let policy: DirectPolicy = st.cfg.direct_policy();
    if !proxy_host_allowed(&policy, &host) {
        return Err(ApiError::bad_request(format!(
            "域名 {host} 不在直链白名单：{PROXY_ALLOW_HINT}"
        )));
    }
    let addrs = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|_| ApiError::bad_request(format!("目标主机无法解析：{host}")))?;
    let ips: Vec<IpAddr> = addrs.map(|a| a.ip()).collect();
    if !all_ips_public(&ips) {
        return Err(ApiError::bad_request(
            "目标地址指向内网/回环/链路本地地址，已按 SSRF 防护拒绝",
        ));
    }
    let cache_dir = remote_cache_dir(&st.cfg.data_dir);
    let pins = pin_candidates(&ips, port);
    fetch_remote_image_cached(&cache_dir, url, &host, &pins).await
}

/// 带服务端缓存的远程封面拉取：命中直接读盘，未命中回源，成功才落盘。
async fn fetch_remote_image_cached(
    cache_dir: &FsPath,
    url: &str,
    host: &str,
    addrs: &[SocketAddr],
) -> Result<(Vec<u8>, String), ApiError> {
    if let Some((bytes, mime)) = remote_cache_get(cache_dir, url, crate::util::now_unix()).await {
        return Ok((bytes, mime.to_string()));
    }
    let mut last_err = ApiError::new(StatusCode::BAD_GATEWAY, "上游不可用");
    let mut got: Option<(Vec<u8>, String)> = None;
    for addr in addrs {
        match fetch_remote_image_pinned(url, host, *addr).await {
            Ok(r) => {
                got = Some(r);
                break;
            }
            Err(e) => last_err = e,
        }
    }
    let (bytes, mime) = match got {
        Some(r) => r,
        None => return Err(last_err),
    };
    if !bytes.is_empty() {
        remote_cache_put(cache_dir, url, &mime, &bytes, crate::util::now_unix()).await;
    }
    Ok((bytes, mime))
}

/// 真正回源拉取远程封面（已钉住解析后的公网 IP）。失败路径不写缓存。
async fn fetch_remote_image_pinned(
    url: &str,
    host: &str,
    addr: SocketAddr,
) -> Result<(Vec<u8>, String), ApiError> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .resolve(host, addr)
        .build()
        .map_err(|_| ApiError::internal("网络组件初始化失败"))?;
    // 网易云图床对 Referer 敏感，不带会回一张占位图
    let resp = client
        .get(url)
        .header(reqwest::header::REFERER, "https://music.163.com/")
        .send()
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_GATEWAY, "上游不可用"))?;
    let status = resp.status();
    let upstream_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let bytes = resp
        .bytes()
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_GATEWAY, "上游不可用"))?;
    if bytes.len() > 12 * 1024 * 1024 {
        return Err(ApiError::bad_request("图片过大"));
    }
    if !status.is_success() {
        return Err(ApiError::new(StatusCode::BAD_GATEWAY, "上游不可用"));
    }
    // 兼容层封面不走沙箱 CSP，SVG 一律不接
    if looks_like_svg(&bytes) {
        return Err(ApiError::bad_request("不支持的图片格式"));
    }
    let mime = pick_mime(&upstream_type, &bytes)?;
    Ok((bytes.to_vec(), mime))
}

/// 上游状态码 → 我们的状态码。
///
/// 4xx（404 居多：封面在源站被删）**原样透传** —— 前端据此走「没图」分支；
/// 5xx / 其它非成功一律 `502`：那是「上游坏了」，不是「这张图不存在」，
/// 混成 404 会让前端把临时故障当成永久缺失缓存下来。
fn proxy_status(upstream: reqwest::StatusCode) -> StatusCode {
    if upstream.is_client_error() {
        StatusCode::from_u16(upstream.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY)
    } else if upstream.is_success() {
        StatusCode::OK
    } else {
        StatusCode::BAD_GATEWAY
    }
}

/// 拉取 + 转成响应（不含鉴权与主机策略，便于单测直接打；线上入口是 [`proxy_image`]，
/// 它一定会先过白名单 + IP 黑名单再调这里）。
/// 同上，可把「主机名 → 已判定为公网的 SocketAddr」钉死（防 DNS rebinding）。
async fn proxy_fetch_raw(
    url: &str,
    pin: Option<(String, SocketAddr)>,
) -> Result<(StatusCode, String, Bytes), ApiError> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        // 不跟随重定向（SEC-1）：跟随的话第二跳完全绕过上面所有判定，
        // `302 → http://127.0.0.1:<内网>/…` 就能把这里当跳板。
        // 3xx 原样交给 `proxy_status` 归 502（「上游不给图」）。
        .redirect(reqwest::redirect::Policy::none());
    if let Some((host, addr)) = pin {
        builder = builder.resolve(&host, addr);
    }
    let client = builder
        .build()
        .map_err(|_| ApiError::internal("网络组件初始化失败"))?;
    let resp = match client.get(url).send().await {
        Ok(r) => r,
        // 连接失败/超时：网关类错误，别报 500（那是「我们代码崩了」）。
        // 对外只说「上游不可用」：reqwest 的原始串里带着目标地址，配合
        // 「连不上 vs 502」的差异就是一个内网端口扫描 oracle（SEC P3）。
        Err(e) => {
            tracing::debug!(%e, "代理上游请求失败");
            return Err(ApiError::new(StatusCode::BAD_GATEWAY, "上游不可用"));
        }
    };
    let status = resp.status();
    // 上游声明 image/* 就照用（可能是嗅探认不出的格式，如 svg+xml / heic）；
    // 否则按字节判定 —— 很多图床/CDN 对 png/jpeg 也回 application/octet-stream
    // 或干脆不给头，之前直接兜底 image/jpeg 会把 PNG 当 jpeg 交出去。
    let upstream_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let bytes = resp.bytes().await.map_err(|e| {
        // 连上了但读一半断掉（远端 reset/挂了）：同样是网关侧故障，不是本机 500。
        tracing::debug!(%e, "代理上游读取失败");
        ApiError::new(StatusCode::BAD_GATEWAY, "上游不可用")
    })?;
    if bytes.len() > 12 * 1024 * 1024 {
        return Err(ApiError::bad_request("图片过大"));
    }
    // 成功响应才去「猜图」；非 2xx 交给上游自己的 Content-Type —— 那多半是
    // 一段 HTML 错误页/纯文本，按图片魔数兜底成 `image/jpeg` 反而误导前端。
    // 2xx 但既非位图白名单又嗅探不出：`pick_mime` 直接 502（SEC-2）。
    let mime = if status.is_success() {
        pick_mime(&upstream_type, &bytes)?
    } else if upstream_type.is_empty() {
        "text/plain".to_string()
    } else {
        upstream_type
    };
    Ok((proxy_status(status), mime, bytes))
}

/// 把一次代理结果装配成响应（状态码 + 类型 + 私有缓存头 + nosniff）。
fn proxy_response(status: StatusCode, mime: &str, bytes: Bytes) -> Response {
    let mut out = Response::new(axum::body::Body::from(bytes));
    let h = out.headers_mut();
    if let Ok(v) = header::HeaderValue::from_str(&mime) {
        h.insert(header::CONTENT_TYPE, v);
    }
    // 代理的是**第三方**内容，不该进共享缓存（`public` 会让中间缓存
    // 把内网取回的东西发给别人）；1 小时足够压住同一页面反复取图。
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, max-age=3600"),
    );
    // 明确禁止浏览器再嗅探：即使上游头与实际字节不一致，也不会被当成
    // html/svg 解析（SEC-2 的兜底一层）。
    h.insert(
        header::HeaderName::from_static("x-content-type-options"),
        header::HeaderValue::from_static("nosniff"),
    );
    *out.status_mut() = status;
    out
}

/// 拉取 + 转成响应（不含鉴权与主机策略，便于单测直接打；线上入口是 [`proxy_image`]，
/// 它一定会先过白名单 + IP 黑名单再调这里）。
async fn proxy_fetch_pinned(
    url: &str,
    pin: Option<(String, SocketAddr)>,
) -> Result<Response, ApiError> {
    let (status, mime, bytes) = proxy_fetch_raw(url, pin).await?;
    Ok(proxy_response(status, &mime, bytes))
}

/// `/api/proxy/image` 的带缓存拉取：命中直接返回缓存位图；未命中才回源，
/// 且只缓存 200 + 位图结果（404/5xx/超时/非图片都不落盘）。
async fn proxy_fetch_cached(
    url: &str,
    pin: Option<(String, SocketAddr)>,
    cache_dir: &FsPath,
) -> Result<(StatusCode, String, Bytes), ApiError> {
    if let Some((bytes, mime)) = remote_cache_get(cache_dir, url, crate::util::now_unix()).await {
        return Ok((StatusCode::OK, mime.to_string(), Bytes::from(bytes)));
    }
    let (status, mime, bytes) = proxy_fetch_raw(url, pin).await?;
    if status == StatusCode::OK && !bytes.is_empty() {
        remote_cache_put(cache_dir, url, &mime, &bytes, crate::util::now_unix()).await;
    }
    Ok((status, mime, bytes))
}

/// 多地址版本的 `/api/proxy/image` 带缓存拉取：按序尝试钉住的公网地址，
/// 连接失败/超时/5xx 时换下一个；4xx 是源站的明确答复，直接返回不再重试。
/// 全部失败时返回最后一次错误；成功 200 才写缓存。
async fn proxy_fetch_cached_multi(
    url: &str,
    host: &str,
    addrs: &[SocketAddr],
    cache_dir: &FsPath,
) -> Result<(StatusCode, String, Bytes), ApiError> {
    let mut last_err: Option<ApiError> = None;
    for addr in addrs {
        match proxy_fetch_cached(url, Some((host.to_string(), *addr)), cache_dir).await {
            Ok((status, mime, bytes)) => {
                if status.is_server_error() && Some(addr) != addrs.last() {
                    last_err = Some(ApiError::new(status, "上游不可用"));
                    continue;
                }
                return Ok((status, mime, bytes));
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| ApiError::new(StatusCode::BAD_GATEWAY, "上游不可用")))
}

// ── 上传 ─────────────────────────────────────────────────────────────────

pub async fn upload(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    // t94 / SEC-4：上传落点优先是「曲库根/<sub>」（见 `domain::sharing::Uploader::target_dir`），
    // 普通用户能写进曲库就等于能往被扫描的目录里投毒 —— 这条必须 admin。
    admin(&st, &headers, &method, &q)?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !ct.to_ascii_lowercase().starts_with("multipart/form-data") {
        return Err(ApiError::bad_request("需要 multipart/form-data"));
    }
    let sub = crate::util::q_trim(&q, "sub").to_string();
    let parts = parse_multipart(&ct, &body);
    let mut files: Vec<UploadedFile> = Vec::new();
    for p in parts {
        if p.filename.is_empty() {
            continue;
        }
        match st.uploads.save(&p.filename, &p.data, &sub) {
            Ok(f) => files.push(f),
            Err(e) => return Err(ApiError::bad_request(e)),
        }
    }
    Ok(ok(json!({"total": files.len(), "items": files})))
}

pub async fn upload_cover(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    // 封面写的是全局封面库（`CoverStore`），与上传同理：只让管理员动。
    admin(&st, &headers, &method, &q)?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let parts = parse_multipart(&ct, &body);
    let mut file: Option<(String, Vec<u8>)> = None;
    let mut track_id = crate::util::q_trim(&q, "trackId").to_string();
    let mut playlist_id = crate::util::q_trim(&q, "playlistId").to_string();
    for p in parts {
        if !p.filename.is_empty() {
            if file.is_none() {
                file = Some((p.filename.clone(), p.data));
            }
        } else if p.name == "trackId" {
            track_id = String::from_utf8_lossy(&p.data).trim().to_string();
        } else if p.name == "playlistId" {
            playlist_id = String::from_utf8_lossy(&p.data).trim().to_string();
        }
    }
    let Some((_name, data)) = file else {
        return Err(ApiError::bad_request("缺少图片文件"));
    };
    if data.len() < tingyu_core::media::cover::MIN_COVER_BYTES {
        return Err(ApiError::bad_request("图片过小或格式不支持"));
    }
    if tingyu_core::media::cover::sniff_ext(&data).is_empty() {
        return Err(ApiError::bad_request("图片过小或格式不支持"));
    }
    let key = tingyu_core::media::cover::cover_key(&data);
    if key.is_empty() {
        return Err(ApiError::bad_request("图片过小或格式不支持"));
    }
    // 落盘统一交给 `CoverStore::put()`：文件名带后缀（`key + sniff_ext`）、索引
    // 增量更新。于是「刚上传的图」读侧立刻可见，不用等重扫目录；`/api/cover/<key>`
    // 的「无后缀补全」也不再依赖读侧的兜底分支。
    if st.covers().put(&data).is_none() {
        return Err(ApiError::internal("封面写盘失败"));
    }

    let mut cover_id = format!("cover_{key}");
    if !track_id.is_empty() {
        if let Some(mut t) = st.db.track(&track_id) {
            t.cover_key = key.clone();
            t.has_cover = true;
            st.db.upsert_track(t);
            st.db.save();
            cover_id = format!("track_{track_id}");
        }
    } else if !playlist_id.is_empty() {
        if st.coll.set_cover(&playlist_id, &key) {
            cover_id = format!("playlist_{playlist_id}");
        }
    }
    Ok(ok(json!({"coverId": cover_id, "coverGUID": key, "coverKey": key})))
}

// ── 曲目元数据写入 ───────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct MetaBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    album: Option<String>,
    #[serde(default)]
    artist: Option<String>,
    #[serde(default, alias = "artistIds", alias = "artists")]
    artist_guids: Option<Vec<String>>,
    #[serde(default, alias = "genres")]
    genre_guids: Option<Vec<String>>,
    #[serde(default, alias = "coverGUID")]
    cover_guid: Option<String>,
    #[serde(default, alias = "coverId")]
    cover_id: Option<String>,
    #[serde(default, alias = "discNo")]
    disc_no: Option<i64>,
    #[serde(default, alias = "trackNo")]
    track_no: Option<i64>,
    #[serde(default)]
    year: Option<i64>,
}

pub async fn update_track_meta(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = id.trim().to_string();
    let Some(mut t) = st.db.track(&id) else {
        return Err(ApiError::not_found("曲目不存在"));
    };
    let b: MetaBody = json_body(&body, 1 << 20, "参数错误")?;
    if let Some(v) = b.title {
        let v = v.trim().to_string();
        if !v.is_empty() {
            t.title = v;
        }
    }
    if let Some(v) = b.album {
        t.album = v.trim().to_string();
    }
    let names = |ids: &[String]| -> Vec<String> {
        let all = st.db.artists();
        ids.iter()
            .map(|g| {
                all.iter()
                    .find(|a| &a.id == g)
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| g.clone())
            })
            .collect()
    };
    if let Some(ids) = b.artist_guids {
        let list = names(&ids);
        if !list.is_empty() {
            t.artist = list.join(" / ");
        }
    } else if let Some(v) = b.artist {
        t.artist = v.trim().to_string();
    }
    if let Some(ids) = b.genre_guids {
        if !ids.is_empty() {
            t.genre = ids.join(" / ");
        }
    }
    if let Some(k) = b.cover_guid.or(b.cover_id) {
        let k = k.trim().to_string();
        let k = if let Some(rest) = k.strip_prefix("cover_") {
            rest.to_string()
        } else if let Some(rest) = k.strip_prefix("track_") {
            // track_<guid> 表示"该曲目自己的封面"，沿用当前 key。
            let _ = rest;
            t.cover_key.clone()
        } else {
            k
        };
        if !k.is_empty() {
            t.cover_key = k;
            t.has_cover = true;
        }
    }
    if let Some(v) = b.disc_no {
        t.disc_no = v.max(0) as i32;
    }
    if let Some(v) = b.track_no {
        t.track_no = v.max(0) as i32;
    }
    if let Some(v) = b.year {
        t.year = v.max(0) as i32;
    }
    st.db.upsert_track(t.clone());
    st.db.reindex_and_save();
    Ok(ok(json!({"ok": true, "track": t})))
}

// ── 转码会话 ─────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct TranscodeBody {
    #[serde(default, alias = "trackGUID")]
    track_id: String,
    #[serde(default)]
    codec: String,
    #[serde(default)]
    channel: Option<i64>,
    #[serde(default)]
    bitrate: Option<i64>,
}

pub async fn transcode_create(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let ctx = auth(&st, &headers, &method, &q)?;
    let b: TranscodeBody = json_body(&body, 1 << 20, "参数错误")?;
    let id = b.track_id.trim().to_string();
    if id.is_empty() {
        return Err(ApiError::bad_request("缺少 trackGUID"));
    }
    if st.db.track(&id).is_none() {
        return Err(ApiError::not_found("曲目不存在"));
    }
    let s = st.play.session_create(
        &id,
        &b.codec,
        b.channel.unwrap_or(2) as i32,
        b.bitrate.unwrap_or(0) as i32,
    );
    let _ = ctx;
    Ok(ok(json!({
        "sessionId": s.id,
        "id": s.id,
        "trackGUID": s.track_id,
        "codec": s.codec,
        "channel": s.channel,
        "bitrate": s.bitrate,
        "url": format!("/api/stream/{id}?format={}&transcode={}", s.codec, s.id),
    })))
}

pub async fn transcode_heartbeat(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    if st.play.session_heartbeat(&id, 0) {
        Ok(ok(json!({"ok": true, "sessionId": id})))
    } else {
        Err(ApiError::not_found("转码会话不存在或已过期"))
    }
}

pub async fn transcode_quit(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let gone = st.play.session_quit(&id);
    Ok(ok(json!({"ok": true, "removed": gone})))
}

/// compat 层用：直接拿会话列表。
// ── 漫游 ─────────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct RoamBody {
    #[serde(default, alias = "deviceGUID")]
    device_id: String,
    #[serde(default)]
    relative_roam_id: Option<i64>,
}

pub async fn roam_start(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let b: RoamBody = json_body(&body, 1 << 20, "参数错误")?;
    let dev = if b.device_id.trim().is_empty() {
        crate::util::q_str(&q, "deviceId", "default").to_string()
    } else {
        b.device_id.trim().to_string()
    };
    let items: Vec<tingyu_core::Track> = st.play.roam_start(&dev).into_iter().collect();
    let total = items.len();
    Ok(ok(json!({
        "deviceId": dev,
        "relativeRoamId": 0,
        "total": total,
        "items": items,
    })))
}

pub async fn roam_next(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let b: RoamBody = json_body(&body, 1 << 20, "参数错误")?;
    let dev = if b.device_id.trim().is_empty() {
        crate::util::q_str(&q, "deviceId", "default").to_string()
    } else {
        b.device_id.trim().to_string()
    };
    let rel = b
        .relative_roam_id
        .or_else(|| crate::util::q_int_opt(&q, "relativeRoamId").map(|v| v as i64))
        .unwrap_or(0);
    let rel_key = rel.to_string();
    match st.play.roam_next(&dev, &rel_key) {
        Some(t) => Ok(ok(json!({"track": t, "relativeRoamId": rel + 1}))),
        None => Ok(ok(json!({"track": null, "relativeRoamId": rel}))),
    }
}

// ── 兼容风格别名：`/api/cover/get`、`/api/lyric/get` ──────────────────────
//
// 第三方客户端按查询参数写的这两条，行为与路径参数版一致；唯一差别是
// 曲目查不到时 lyric/get 回空歌词而不是 404（Go 版就是这么分的）。

pub async fn cover_get(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let key = crate::util::q_trim(&q, "key");
    cover(State(st), headers, method, Query(q), Path(key)).await
}

pub async fn lyric_get(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let id = crate::util::q_trim(&q, "trackId");
    let Some(track) = st.lib.track(&id) else {
        return Ok(ok(json!({"lyric": ""})));
    };
    let doc = st.play.lyric(&track).await;
    Ok(ok(json!({ "lyric": doc.lyric })))
}

/// 公开分享流的单曲播放：不需要登录，但曲目必须在分享范围内。
pub async fn share_stream(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    Path((token, track_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let now = crate::util::now_unix();
    let Some(share) = st.shares.get(token.trim()) else {
        return Err(ApiError::not_found("分享链接不存在或已过期"));
    };
    if st.shares.expired(&share, now) {
        return Err(ApiError::not_found("分享链接不存在或已过期"));
    }
    if !crate::api::share::access_allowed(&st, &share, &headers, &q) {
        return Err(match share.access_mode() {
            "account" => ApiError::unauthorized("该分享已绑定分享者账号，请先登录"),
            _ => ApiError::forbidden("需要访问密钥"),
        });
    }
    let mut ids: Vec<String> = share.track_ids.clone();
    if !share.playlist_id.trim().is_empty() {
        if let Some(detail) = st
            .coll
            .detail(&share.playlist_id, "", true)
            .ok()
        {
            for t in detail.tracks.iter() {
                ids.push(t.id.clone());
            }
        }
    }
    let wanted = track_id.trim();
    if !ids.iter().any(|i| i == wanted) {
        return Err(ApiError::forbidden("该曲目不在分享范围内"));
    }
    let Some(track) = st.lib.track(wanted) else {
        return Err(ApiError::forbidden("该曲目不在分享范围内"));
    };
    let mut opts = stream_opts(&q, &headers);
    opts.head_only = method == Method::HEAD;
    match st.play.stream(&track, &opts).await {
        Ok(resp) => Ok(resp),
        Err(e) => Ok(crate::domain::playback::stream_error_response(e)),
    }
}

#[cfg(test)]
#[path = "media_api_tests.rs"]
mod tests;

/// 测试用的薄包装：`proxy_fetch_pinned` 的「无 pin」形态。
#[cfg(test)]
async fn proxy_fetch(url: &str) -> Result<Response, ApiError> {
    proxy_fetch_pinned(url, None).await
}
