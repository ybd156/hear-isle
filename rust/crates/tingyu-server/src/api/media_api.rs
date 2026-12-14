//! 媒体面：音频流、封面、歌词、图片代理、上传、转码会话、漫游。

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use tingyu_core::online::link::{host_matches, split_url, DirectPolicy};

use super::{admin, auth, json_body, St};
use crate::domain::playback::{StreamOpts, TranscodeSession};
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
        Ok(resp) => Ok(resp),
        Err(e) => Ok(crate::domain::playback::stream_error_response(e)),
    }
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
    let key = key.trim().to_string();
    if !cover_key_ok(&key) {
        return Ok((StatusCode::NOT_FOUND, "封面不存在\n").into_response());
    }
    // 走 `AppState` 里那份唯一的 `CoverStore`：查索引 + 一次读盘，
    // 不再每次请求 stat / 扫目录（与 FNOS `static/cover` 同一解析路径）。
    let data = match st.covers().read(&key) {
        Some(d) => d,
        None => return Ok((StatusCode::NOT_FOUND, "封面不存在\n").into_response()),
    };
    let mime = cover_mime(&data);
    let mut resp = Response::new(axum::body::Body::from(data));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, header::HeaderValue::from_static(mime));
    // 封面是**登录后**才下发的私有资源：`public` 会让中间缓存把 A 用户的封面
    // 发给 B（或给未登录者命中），改成 private；长缓存本身保留（文件按 key 不变）。
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, max-age=604800, immutable"),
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
    Ok(resp)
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

    // ③ 钉住刚解析出的 IP：reqwest 会自己再解析一次，DNS 可以在两步之间换答案（rebinding）。
    proxy_fetch_pinned(&url, Some((host, SocketAddr::new(ips[0], port)))).await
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
async fn proxy_fetch(url: &str) -> Result<Response, ApiError> {
    proxy_fetch_pinned(url, None).await
}

/// 同上，可把「主机名 → 已判定为公网的 SocketAddr」钉死（防 DNS rebinding）。
async fn proxy_fetch_pinned(
    url: &str,
    pin: Option<(String, SocketAddr)>,
) -> Result<Response, ApiError> {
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
    *out.status_mut() = proxy_status(status);
    Ok(out)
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
pub fn sessions(st: &crate::state::AppState) -> Vec<TranscodeSession> {
    st.play.sessions()
}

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
mod tests {
    use super::*;

    // 四组真实封面字节（只取魔数够用的前缀）。
    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10, b'J', b'F', b'I', b'F', 0, 1];
    const AVIF: &[u8] = &[0, 0, 0, 0x20, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f'];
    const SVG: &[u8] = b"<?xml version=\"1.0\"?>\n<!-- logo -->\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>";

    /// `/api/cover` 的关键回归：png/avif/svg 不能再被当成 image/jpeg 发出去。
    #[test]
    fn cover_mime_does_not_fall_back_to_jpeg() {
        assert_eq!(cover_mime(PNG), "image/png");
        assert_eq!(cover_mime(AVIF), "image/avif");
        assert_eq!(cover_mime(SVG), "image/svg+xml");
        assert_ne!(cover_mime(PNG), "image/jpeg");
        assert_ne!(cover_mime(AVIF), "image/jpeg");
        assert_ne!(cover_mime(SVG), "image/jpeg");
        // jpeg 本身当然是 jpeg（区分「正确识别」与「兜底」）。
        assert_eq!(cover_mime(JPEG), "image/jpeg");
        // 纯文本 <svg 不在开头 1KB 内时不当 SVG；认不出的字节仍走 util 的兜底。
        let mut late = vec![b' '; 1024];
        late.extend_from_slice(b"<svg/>");
        assert_eq!(cover_mime(&late), "image/jpeg");
    }

    /// `/api/proxy-image`：上游头**只有落在位图白名单里**才采信，其余按字节重判。
    ///
    /// 这条测试的前身叫 `pick_mime_prefers_upstream_image_type`，断言
    /// `pick_mime("image/svg+xml", PNG) == "image/svg+xml"` —— 等于把 SEC-2 的
    /// 漏洞写成了契约。名字里带 `bitmap_only` 是故意的：看到「上游说 svg 就发
    /// svg」这种期望时，先读这个名字。
    #[test]
    fn pick_mime_passes_through_upstream_type_only_for_bitmaps() {
        // 正例：声明 png、字节也是 png → 必须原样透传（前端靠它决定解码器）。
        assert_eq!(
            pick_mime("image/png", PNG).expect("png 是位图白名单"),
            "image/png"
        );
        // 参数与大小写不影响白名单判定。
        assert_eq!(
            pick_mime("IMAGE/PNG; charset=binary", PNG).expect("大写 + 参数仍应过"),
            "image/png"
        );
        assert_eq!(
            pick_mime("image/jpg", JPEG).expect("image/jpg 归一成 jpeg"),
            "image/jpeg"
        );
        // svg 声明 + svg 字节 → 拒绝（不能把脚本当图片发给浏览器）。
        let err = pick_mime("image/svg+xml", SVG).expect_err("svg 一律拒绝");
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
        assert_eq!(err.message, "上游不是可用图片");
        // svg 声明 + png 字节 → 不采信声明，按字节改判。
        assert_eq!(
            pick_mime("image/svg+xml", PNG).expect("字节是 png 就发 png"),
            "image/png"
        );
        // png 声明 + svg 真字节 → 拒绝（声明会说谎，字节不会）。
        pick_mime("image/png", SVG).expect_err("声明挡不住真 svg 字节");
        // 非位图声明（heic/octet-stream/text）→ 按字节判定。
        assert_eq!(
            pick_mime("image/heic", PNG).expect("heic 不在白名单，按字节判"),
            "image/png"
        );
        assert_eq!(
            pick_mime("application/octet-stream", PNG).expect("octet-stream 按字节判"),
            "image/png"
        );
        assert_eq!(
            pick_mime("text/plain; charset=utf-8", AVIF).expect("text/plain 按字节判"),
            "image/avif"
        );
        assert_eq!(pick_mime("", JPEG).expect("空声明按字节判"), "image/jpeg");
        // 声明与字节都认不出 → 502，而不是退化成 image/jpeg。
        let err = pick_mime("", b"<html>404</html>").expect_err("认不出必须拒绝");
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
        let err = pick_mime("image/svg+xml", b"<html>nope</html>").expect_err("非图片字节");
        assert_eq!(err.message, "上游不是可用图片");
    }

    /// 端到端锁住 SEC-2：上游回 svg（带 `<script>`）时本地代理必须 502，且
    /// 成功路径要带 `nosniff` + `private` 缓存头。
    #[tokio::test]
    async fn proxy_image_never_returns_svg_and_marks_bitmaps_nosniff() {
        use tingyu_core::online::mock;
        let evil = mock::MockServer::start(vec![raw_response(
            "200 OK",
            &[("Content-Type", "image/svg+xml")],
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(document.domain)</script></svg>",
        )])
        .await;
        let err = proxy_fetch(&format!("{}/evil.svg", evil.base()))
            .await
            .expect_err("上游 svg 必须被拒绝");
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
        assert_eq!(err.message, "上游不是可用图片");

        let ok = mock::MockServer::start(vec![raw_response(
            "200 OK",
            &[("Content-Type", "image/png")],
            b"\x89PNG\r\n\x1a\nbody",
        )])
        .await;
        let resp = proxy_fetch(&format!("{}/ok.png", ok.base()))
            .await
            .expect("png 必须放行");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(
            resp.headers()[header::HeaderName::from_static("x-content-type-options")],
            "nosniff"
        );
        assert_eq!(
            resp.headers()[header::CACHE_CONTROL],
            "private, max-age=3600",
            "第三方内容不能进共享缓存"
        );
    }

    /// `find_svg_tag` 只在前 1024 字节里找 `<svg`。
    #[test]
    fn find_svg_tag_is_bounded() {
        assert!(find_svg_tag(b"<svg/>"));
        assert!(find_svg_tag(b"<?xml version=\"1.0\"?><svg/>"));
        assert!(!find_svg_tag(b"<?xml version=\"1.0\"?><html/>"));
        assert!(!find_svg_tag(b""));
    }

    /// 每个用例一个干净目录（没有 tempfile dev-dep，就用进程号 + 标签）。
    fn scratch(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("tingyu-cover-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// 形状必须过 `tingyu_core::media::cover::valid_key`：`v3` + 29 位小写 hex（共 32）。
    /// 旧用例用的是 25 位短 key（`read_cover_bytes` 不校验所以能过），换成
    /// `CoverStore` 后校验在索引侧，key 形状不对会直接查不到 —— 用例跟着规范化。
    const KEY: &str = "v30123456789abcdef0123456789abcd";

    fn store(dir: &std::path::Path) -> tingyu_core::media::cover::CoverStore {
        tingyu_core::media::cover::CoverStore::open(dir).expect("封面目录应能打开")
    }

    /// 主回归：库里存的是无扩展名 key，磁盘上是 `key.png` —— 必须能取到。
    #[test]
    fn read_cover_bytes_completes_missing_extension() {
        let dir = scratch("noext");
        std::fs::write(dir.join(format!("{KEY}.png")), PNG).unwrap();
        let s = store(&dir);
        assert_eq!(s.read(KEY), Some(PNG.to_vec()));
        // 补全出来的字节应当是图片本身，而不是目录列表之类的东西。
        assert_eq!(cover_mime(&s.read(KEY).unwrap()), "image/png");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 兼容性：带扩展名的旧链接（`/api/cover/<key>.jpg`）仍要 200。
    #[test]
    fn read_cover_bytes_accepts_legacy_extended_key() {
        let dir = scratch("withext");
        std::fs::write(dir.join(format!("{KEY}.jpg")), JPEG).unwrap();
        let s = store(&dir);
        assert_eq!(s.read(&format!("{KEY}.jpg")), Some(JPEG.to_vec()));
        // 无扩展名同时也要能命中同一个文件（两种链接共存）。
        assert_eq!(s.read(KEY), Some(JPEG.to_vec()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 真不存在的 key 仍然是 404，不能因为补全逻辑变成「读出别的东西」。
    #[test]
    fn read_cover_bytes_missing_key_is_none() {
        let dir = scratch("missing");
        // 目录里放一张「别人的图」（形状合法但 key 不同），再查 KEY 必须查不到。
        const OTHER: &str = "v3000000000000000000000000000000";
        std::fs::write(dir.join(format!("{OTHER}.png")), PNG).unwrap();
        let s = store(&dir);
        assert_eq!(s.read(KEY), None);
        // 同目录里存在的那个 key 反而要能读到（证明返回 None 不是「目录读不到」）。
        assert_eq!(s.read(OTHER), Some(PNG.to_vec()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 安全拦截在拼路径之前：`..`、`/`、`\` 一个都不许过。
    #[test]
    fn cover_key_guard_rejects_traversal() {
        assert!(cover_key_ok(KEY));
        assert!(cover_key_ok(&format!("{KEY}.jpg")));
        assert!(!cover_key_ok(""));
        assert!(!cover_key_ok(".."));
        assert!(!cover_key_ok("../secret"));
        assert!(!cover_key_ok("a/b"));
        assert!(!cover_key_ok("a\\b"));
        assert!(!cover_key_ok(&format!("{KEY}/../secret")));
    }

    // ── /api/proxy/image（t54 的容错契约）────────────────────────────────

    /// 拼一条「上游」原始 HTTP 响应，给 [`tingyu_core::online::mock::MockServer`] 用。
    fn raw_response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut head = format!("HTTP/1.1 {status}\r\n");
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        head.push_str("Connection: close\r\n\r\n");
        let mut out = head.into_bytes();
        out.extend_from_slice(body);
        out
    }

    async fn body_bytes(resp: axum::response::Response) -> Vec<u8> {
        axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("读响应体")
            .to_vec()
    }

    /// t54 契约①：上游 404 要**原样透传** —— 状态 404、Content-Type 用上游的、
    /// body 非空。以前统一改成 502，前端会把「这张图不存在」当「上游故障」反复重试。
    #[tokio::test]
    async fn proxy_image_passes_upstream_404_through() {
        use tingyu_core::online::mock;
        let body = b"<html>404 not found</html>";
        let srv = mock::MockServer::start(vec![raw_response(
            "404 Not Found",
            &[("Content-Type", "text/html")],
            body,
        )])
        .await;

        let resp = proxy_fetch(&format!("{}/missing.png", srv.base()))
            .await
            .expect("上游 404 不是我们的内部错误");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "上游 404 必须原样透传");
        let ct = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        assert!(
            ct.starts_with("text/html"),
            "Content-Type 应沿用上游声明，实际: {ct}"
        );
        let got = body_bytes(resp).await;
        assert!(!got.is_empty(), "404 也要把上游 body 交出去，不能空");
        assert_eq!(got, body, "body 必须与上游一致");
    }

    /// t54 契约②：连不上上游 → 502（网关类），不是 500，也不是 404。
    #[tokio::test]
    async fn proxy_image_connection_failure_is_bad_gateway() {
        // 绑一个端口再立刻释放：该端口基本不可能被别的进程抢到，于是稳定报连接失败。
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("绑临时端口");
            l.local_addr().expect("取端口").port()
        };
        let err = proxy_fetch(&format!("http://127.0.0.1:{port}/x.png"))
            .await
            .expect_err("连不上必须报错");
        assert_eq!(
            err.status,
            StatusCode::BAD_GATEWAY,
            "连接失败应是 502，实际 {} ({})",
            err.status,
            err.message
        );
    }

    /// 上游 5xx 归到 502（「上游坏了」），与 4xx 的透传区分开。
    #[test]
    fn proxy_status_maps_server_errors_to_502() {
        use reqwest::StatusCode as R;
        assert_eq!(proxy_status(R::OK), StatusCode::OK);
        assert_eq!(proxy_status(R::NOT_FOUND), StatusCode::NOT_FOUND);
        assert_eq!(proxy_status(R::FORBIDDEN), StatusCode::FORBIDDEN);
        assert_eq!(proxy_status(R::INTERNAL_SERVER_ERROR), StatusCode::BAD_GATEWAY);
        assert_eq!(proxy_status(R::BAD_GATEWAY), StatusCode::BAD_GATEWAY);
    }

    // ── t92 / SEC-1：`/api/proxy/image` 的主机策略 ────────────────────────
    //
    // 每条断言对一条 `tools/verify/sec_probe.py` 里实测打通过的绕过路径。
    // 这里刻意用 `with_extra`（不读环境变量）构造策略，测试结果不受 CI 环境干扰。
    fn policy_of(extra: &[&str]) -> DirectPolicy {
        DirectPolicy::with_extra(extra.to_vec())
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().expect("测试用的 IP 字面量必须合法")
    }

    /// 只认 http/https；主机名剥 userinfo、去端口、小写。
    #[test]
    fn proxy_target_scheme_and_host_are_validated() {
        // file:// / gopher:// 在 SEC-1 里各是一条 open 用例
        assert!(proxy_host_port("file:///C:/Windows/win.ini").is_err());
        assert!(proxy_host_port("gopher://127.0.0.1:6379/_INFO").is_err());
        assert!(proxy_host_port("http:///nohost").is_err());

        assert_eq!(
            proxy_host_port("https://p2.music.126.net/cover.jpg").unwrap(),
            ("p2.music.126.net".to_string(), 443),
            "缺省端口按 scheme 补，https 是 443"
        );
        assert_eq!(
            proxy_host_port("http://KUGOU.COM:8080/x").unwrap(),
            ("kugou.com".to_string(), 8080),
            "主机名必须归一成小写并保留显式端口"
        );
        assert_eq!(
            proxy_host_port("http://[::1]:18080/healthz").unwrap(),
            ("::1".to_string(), 18080),
            "IPv6 方括号要剥掉，端口要取到"
        );
    }

    /// userinfo 不能冒充主机名（`kugou.com@evil.com` 的真实主机是 `evil.com`）。
    #[test]
    fn proxy_host_strips_userinfo_before_matching() {
        assert_eq!(
            proxy_host_port("http://kugou.com@evil.com/x").unwrap().0,
            "evil.com"
        );
        assert_eq!(
            proxy_host_port("http://kugou.com:80@evil.com/x").unwrap().0,
            "evil.com"
        );
        let p = policy_of(&[]);
        assert!(
            !proxy_host_allowed(&p, "evil.com"),
            "userinfo 之后的主机不在白名单，必须拒"
        );
    }

    /// 白名单只做「等于」或「`.后缀`」匹配 —— SEC-1 的 6 种欺骗全拒。
    #[test]
    fn allowlist_matches_on_dot_boundary_only() {
        let p = policy_of(&[]);
        assert!(proxy_host_allowed(&p, "kugou.com"));
        assert!(proxy_host_allowed(&p, "a.b.kugou.com"));
        assert!(proxy_host_allowed(&p, "P2.MUSIC.126.NET"), "大小写不影响判定");

        for bad in [
            "evil-kugou.com",   // 前缀拼贴
            "kugou.com.evil.com", // 后缀拼贴
            "ku-gou.com",
            "xkugou.com",
            "a.com",
        ] {
            assert!(!proxy_host_allowed(&p, bad), "{bad} 不该命中白名单");
        }
    }

    /// 解析后的 IP 黑名单：回环/私网/链路本地/元数据/mapped v4 全拦，公网放行。
    #[test]
    fn blocked_ips_cover_internal_segments() {
        for blocked in [
            "127.0.0.1",
            "127.1.2.3",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.9",
            "169.254.169.254", // 云元数据
            "0.0.0.0",
            "255.255.255.255",
            "100.64.0.1",
            "::1",
            "::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:127.0.0.1", // IPv4-mapped 回环
            "::ffff:192.168.1.9",
        ] {
            assert!(ip_is_blocked(ip(blocked)), "{blocked} 必须判为内网/保留地址");
        }
        for public in [
            "1.1.1.1",
            "8.8.8.8",
            "223.5.5.5",
            "93.184.216.34",
            "172.32.0.1", // 172.16/12 之外
            "2606:4700:4700::1111",
        ] {
            assert!(!ip_is_blocked(ip(public)), "{public} 是公网地址，不该拦");
        }
    }

    /// 十进制/八进制/十六进制/DNS 重绑定的写法，解析前一律过不了白名单；
    /// 就算被写进白名单，解析后的 IP 判定仍兜住（黑名单不看允许表）。
    #[test]
    fn obfuscated_internal_targets_are_blocked_by_name_and_by_address() {
        let p = policy_of(&[]);
        for host in [
            "2130706433",       // 十进制 127.0.0.1
            "0177.0.0.1",       // 八进制
            "0x7f.0.0.1",       // 十六进制
            "127.0.0.1.nip.io", // 每次解析都回 127.0.0.1
            "169.254.169.254",
        ] {
            assert!(
                !proxy_host_allowed(&p, host),
                "{host} 不该命中白名单（名字这一层就该挡）"
            );
        }

        // 兜底：管理员把 127.0.0.1 / nip.io 写进白名单（自建 NAS 的常见诉求）时，
        // 名字这一层会放行，但地址这一层仍然拦 —— 这是「黑名单不看允许表」的含义。
        let p2 = policy_of(&["127.0.0.1", "127.0.0.1.nip.io"]);
        assert!(proxy_host_allowed(&p2, "127.0.0.1"));
        assert!(
            !all_ips_public(&[ip("127.0.0.1")]),
            "解析到回环时必须拒，不能被白名单覆盖"
        );
        assert!(
            !all_ips_public(&[]),
            "解析出 0 条 = 判不了，按拒绝处理（不能赌）"
        );
    }

    /// 正例：公网图床仍能过策略（证明没有把功能关死）。
    #[test]
    fn public_image_hosts_still_pass_the_policy() {
        let p = policy_of(&["images.example.com"]);
        assert!(proxy_host_allowed(&p, "images.example.com"));
        assert!(proxy_host_allowed(&p, "cdn.images.example.com"));
        assert!(all_ips_public(&[ip("93.184.216.34")]));
        assert_eq!(
            proxy_host_port("https://images.example.com/a.png").unwrap(),
            ("images.example.com".to_string(), 443)
        );
        // 内置源站域名（封面常见来源）也照旧放行
        assert!(proxy_host_allowed(&policy_of(&[]), "p2.music.126.net"));
    }

    /// 不跟随重定向：`302 → 别处` 归 502，而不是把第二跳的响应交出去。
    #[tokio::test]
    async fn proxy_fetch_does_not_follow_redirects() {
        use tingyu_core::online::mock;
        let target = mock::MockServer::start(vec![raw_response(
            "200 OK",
            &[("Content-Type", "image/png")],
            b"\x89PNG\r\n\x1a\nsecond-hop",
        )])
        .await;
        let location = format!("{}/final.png", target.base());
        let hop = mock::MockServer::start(vec![raw_response(
            "302 Found",
            &[("Location", location.as_str())],
            b"",
        )])
        .await;

        let resp = proxy_fetch(&format!("{}/redir", hop.base()))
            .await
            .expect("3xx 不是内部错误");
        assert_eq!(
            resp.status(),
            StatusCode::BAD_GATEWAY,
            "重定向必须不被跟随：跟随的话就会拿到第二跳的 200"
        );
    }

    /// 上游拒绝/超时的对外文案不许带 reqwest 原始串（内网端口 oracle，SEC P3）。
    #[tokio::test]
    async fn proxy_fetch_hides_upstream_error_details() {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("绑临时端口");
            l.local_addr().expect("取端口").port()
        };
        let err = proxy_fetch(&format!("http://127.0.0.1:{port}/x.png"))
            .await
            .expect_err("连不上必须报错");
        assert_eq!(err.message, "上游不可用", "对外只能是固定文案");
        assert!(
            !err.message.contains("error sending request") && !err.message.contains(&port.to_string()),
            "不许把 reqwest 原始错误串/端口回显出去，实际: {}",
            err.message
        );
    }

    /// t94 / SEC-4：上传必须 admin。
    ///
    /// 为什么不打真 handler：`upload` 要走完整 multipart + 登录态，单测里搭这套
    /// 成本远高于收益；这里锁的是「调用的是哪个鉴权函数」，一旦有人把它改回
    /// `auth(...)`（普通用户即可写曲库根）就会红。
    #[test]
    fn upload_handlers_require_admin() {
        let src = include_str!("media_api.rs");
        for fname in ["pub async fn upload(", "pub async fn upload_cover("] {
            let idx = src.find(fname).expect("handler 一定还在");
            let window = &src[idx..(idx + 900).min(src.len())];
            assert!(
                window.contains("admin(&st, &headers"),
                "{fname} 必须用 admin 鉴权"
            );
            assert!(
                !window.contains("auth(&st, &headers"),
                "{fname} 不能让普通用户写"
            );
        }
    }
}
