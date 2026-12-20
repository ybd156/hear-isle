//! 歌词与封面（含 multipart 上传、静态素材）。
//!
//! 封面是内容寻址存储：`cover_key(bytes)` 得到 `v3<hex>` 文件名，`coverId` 只是
//! 在 key 外面套一层 `track_<guid>` / `playlist_<guid>` 的前缀，客户端
//! `deriveCoverGuid()` 会自己剥掉。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{json, Value};
use tingyu_core::media::cover;

use super::view::strip_cover_prefix;
use super::{envelope, require};
use crate::domain::playback::LyricDoc;
use crate::domain::sharing::parse_multipart;
use crate::state::AppState;

/// 在线取词的总预算：按 id 精确取词失败后 `Resolver::lyric_by_id` 会自动用
/// 「歌名 + 歌手」兜底，两步共用这一份额度，避免飞牛客户端长时间转圈。
const ONLINE_LYRIC_BUDGET: Duration = Duration::from_secs(20);

/// 在线曲目取词：只对带在线源标记的曲目生效；任何失败都退化成「没有歌词」，
/// 不影响 `lyric/list` 的正常信封响应。
async fn online_lyric(
    st: &AppState,
    track: &tingyu_core::model::Track,
) -> Option<tingyu_core::online::LyricText> {
    let source = track.online_source.trim();
    if source.is_empty() {
        return None;
    }
    let core = st.core_online.as_ref()?;
    let mut source = source.to_string();
    let mut id = track.online_id.trim().to_string();
    let mut name = track.title.trim().to_string();
    let mut singer = track.artist.trim().to_string();
    // 取链走了跨源兜底时，实际响的是换源后的那一版：歌词跟着实际音频的
    // 源/id/歌名/歌手走（原条目在源里缺这首歌或版本不同，按原条目取词会对不上）。
    if let Some(p) = core.resolver.recent_play(&source, &id) {
        if !p.source.trim().is_empty() && !p.id.trim().is_empty() {
            source = p.source.trim().to_string();
            id = p.id.trim().to_string();
            if !p.name.trim().is_empty() {
                name = p.name.trim().to_string();
            }
            if !p.singer.trim().is_empty() {
                singer = p.singer.trim().to_string();
            }
        }
    }
    if id.is_empty() && name.is_empty() {
        return None;
    }
    let budget = tingyu_core::online::Budget::new(ONLINE_LYRIC_BUDGET);
    let result = if id.is_empty() {
        // 没有源内 id：直接按歌名 + 歌手搜。
        core.resolver.lyric_full(&source, &name, &singer, &budget).await
    } else {
        // `Resolver::lyric_full_by_id` 内部已含兜底：按 id 取不到（报错或空串）会
        // 自己回退到 `lyric_full(source, name, singer, budget)`。
        core.resolver
            .lyric_full_by_id(&source, &id, &name, &singer, &budget)
            .await
    };
    match result {
        Ok(got) if !got.lyric.trim().is_empty() => Some(got),
        Ok(_) => None,
        Err(e) => {
            tracing::debug!(%source, %id, error = %e, "飞牛歌词：在线取词失败，返回空歌词");
            None
        }
    }
}

/// 歌词列表：本地文件优先；本地没有时，在线曲目回退到真实在线源取词。
async fn lyric_docs(st: &AppState, track: &tingyu_core::model::Track) -> Vec<LyricDoc> {
    let mut docs = st.play.lyric_list(track).await;
    if docs.is_empty() {
        if let Some(got) = online_lyric(st, track).await {
            docs.push(LyricDoc {
                lyric: got.lyric,
                trans: got.trans,
                preferred: true,
                source: "online".to_string(),
            });
        }
    }
    docs
}

/// `GET /lyric/list?trackGUID=` —— `{list:[Lyric], preferred}`。
pub async fn lyric_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let guid = crate::util::q_first(&q, &["trackGUID", "trackGuid", "guid", "id"]);
    let Some(track) = st.lib.track(guid.trim()) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "track not found");
    };
    let docs = lyric_docs(&st, &track).await;
    let v = super::view::View::new(&st, &who.user);
    let mut list: Vec<Value> = Vec::new();
    let mut preferred = String::new();
    for (i, d) in docs.iter().enumerate() {
        let guid = if i == 0 {
            track.id.clone()
        } else {
            format!("{}-{}", track.id, i + 1)
        };
        if preferred.is_empty() && d.preferred {
            preferred = guid.clone();
        }
        list.push(v.lyric(&guid, &d.lyric, &d.trans));
    }
    if preferred.is_empty() && !list.is_empty() {
        preferred = list[0]
            .get("guid")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
    }
    envelope::ok(json!({"list": list, "preferred": preferred}))
}

// ── 封面读取 ──────────────────────────────────────────────────────────────

/// coverId → 内容寻址 key。带前缀的按实体查库，裸的当 key 直接用。
fn resolve_key(st: &AppState, cover_id: &str) -> Option<String> {
    let raw = cover_id.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if let Some(rest) = lower
        .starts_with("track_")
        .then(|| strip_cover_prefix(raw))
    {
        let t = st.db.track(rest)?;
        if !t.cover_key.trim().is_empty() {
            return Some(t.cover_key.clone());
        }
        // 在线虚拟曲目没有本地 cover_key：退到源站封面地址（服务端代取）。
        let online = normalize_stored_cover(&t.online_cover);
        if !online.is_empty() {
            return Some(online);
        }
        // 再退到所属专辑封面。
        if !t.album_id.trim().is_empty() {
            if let Some(a) = st.lib.album(&t.album_id) {
                if !a.cover_key.trim().is_empty() {
                    return Some(normalize_stored_cover(&a.cover_key));
                }
                if !a.cover.trim().is_empty() {
                    return Some(normalize_stored_cover(&a.cover));
                }
            }
            return st.lib.album_online_cover(&t.album_id).map(|u| normalize_stored_cover(&u));
        }
        return None;
    }
    if lower.starts_with("playlist_") {
        let id = strip_cover_prefix(raw);
        // 兼容带 `_v2` 版本后缀的歌单封面 id（collection::playlist_cover_id 生成）。
        let id = id.strip_suffix("_v2").unwrap_or(id);
        // 在线榜单伪装成的只读歌单（`fnchart-...`）：封面来自榜单目录缓存。
        if super::charts::parse_chart_guid(id).is_some() {
            let c = normalize_stored_cover(&super::charts::cover_of(st, id));
            return (!c.is_empty()).then_some(c);
        }
        let p = st.db.playlist(id)?;
        // 与 Web 歌单列表同一口径：显式封面 → 首曲 cover_key → 首曲在线封面。
        let c = normalize_stored_cover(&st.coll.cover_url(&p));
        return (!c.is_empty()).then_some(c);
    }
    if lower.starts_with("artist_") {
        let id = strip_cover_prefix(raw);
        // 歌手头像：显式封面 → 库里存的派生封面（某张专辑的封面）→ 现找第一张有封面的专辑。
        if let Some(a) = st.lib.artist(id) {
            if !a.cover_key.trim().is_empty() {
                return Some(normalize_stored_cover(&a.cover_key));
            }
            let c = normalize_stored_cover(&a.cover);
            if !c.is_empty() {
                return Some(c);
            }
            return st.lib.artist_cover_fallback(&a.name).map(|u| normalize_stored_cover(&u));
        }
        return st.lib.artist_cover_fallback(id).map(|u| normalize_stored_cover(&u));
    }
    if lower.starts_with("album_") {
        let id = strip_cover_prefix(raw);
        // 专辑封面取同专辑任意带封面的曲目，再退到在线封面。
        let a = st.lib.album(id)?;
        if !a.cover_key.trim().is_empty() {
            return Some(normalize_stored_cover(&a.cover_key));
        }
        for t in st.lib.album_tracks(id) {
            if !t.cover_key.trim().is_empty() {
                return Some(t.cover_key);
            }
        }
        return st.lib.album_online_cover(id).map(|u| normalize_stored_cover(&u));
    }
    // 裸 key（`v3…`）、`cover_` 前缀，或 `/api/cover/<key>` 形式。
    let bare = strip_cover_prefix(raw.strip_prefix("/api/cover/").unwrap_or(raw));
    cover::valid_key(bare).then(|| bare.to_string())
}

/// 歌单 / 专辑 / 歌手表里存的封面值取值不一：
/// 老的完整 URL、Web 用的 `/api/proxy/image?url=…`、新的 `/api/cover/<key>`、裸 key。
/// 这里统一成「本地 key」或「可远程拉取的 http(s) URL」。
fn normalize_stored_cover(raw: &str) -> String {
    let c = raw.trim();
    if c.is_empty() {
        return String::new();
    }
    if c.starts_with("http://") || c.starts_with("https://") {
        return c.to_string();
    }
    if let Some(rest) = c.strip_prefix("//") {
        return format!("https://{rest}");
    }
    if let Some(q) = c.find("/api/proxy/image?") {
        for pair in c[q + "/api/proxy/image?".len()..].split('&') {
            if let Some(v) = pair.strip_prefix("url=") {
                let u = percent_decode(v);
                if let Some(rest) = u.strip_prefix("//") {
                    return format!("https://{rest}");
                }
                if u.starts_with("http://") || u.starts_with("https://") {
                    return u;
                }
            }
        }
    }
    if let Some(k) = c.strip_prefix("/api/cover/") {
        return k.to_string();
    }
    c.to_string()
}

/// 只有解析结果是外链 http(s) 时才需要服务端代取。
fn remote_of(k: &str) -> Option<String> {
    (k.starts_with("http://") || k.starts_with("https://")).then(|| k.to_string())
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(x), Some(y)) = (hex_val(b[i + 1]), hex_val(b[i + 2])) {
                out.push(x * 16 + y);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn read_cover(st: &AppState, key: &str) -> Option<(Vec<u8>, &'static str)> {
    // 与原生 `/api/cover` 走同一个实例、同一个解析函数：这里以前每次请求都
    // `CoverStore::open()`（建索引 = 扫一遍封面目录），万张封面时是纯浪费。
    let data = st.covers().read(key)?;
    let ext = cover::sniff_ext(&data).trim_start_matches('.');
    // `sniff_ext` 不认 svg（末尾回退 `.jpg`），磁盘上也是 `<key>.jpg` 装着
    // SVG 文本；HTTP 类型不能跟着它走，否则客户端收到 `image/jpeg` 却打不开。
    let mime = if looks_like_svg(&data) {
        "image/svg+xml"
    } else {
        image_mime(ext)
    };
    Some((data, mime))
}

/// 内容像 SVG 吗？
///
/// 为什么不直接改 `cover::sniff_ext`：那个函数决定**磁盘扩展名**，动它会改
/// 封面落盘命名与索引命中，直接影响 t35/t39 的封面索引断言。这里只解决
/// 「HTTP 该回什么类型」，两者语义不同（t98 只记录，不重构）。
fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    let text = String::from_utf8_lossy(head);
    let mut s = text.trim_start_matches('\u{feff}').trim_start();
    if s.starts_with("<?xml") {
        match s.find("?>") {
            Some(i) => s = s[i + 2..].trim_start(),
            None => return false,
        }
    }
    s.get(..4)
        .map(|p| p.eq_ignore_ascii_case("<svg"))
        .unwrap_or(false)
}

/// 封面是图片，`util::mime_for_ext` 只认音频后缀，这里单独映射。
fn image_mime(ext: &str) -> &'static str {
    match ext.trim().trim_start_matches('.').to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        // t98：`sniff_ext` 对 svg 回退 `.jpg`，以前这里跟着报 `image/jpeg`，
        // 客户端打开却是 SVG 文本（类型与字节不符）。svg 必须自己一档。
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header::HeaderName;

    /// t98：`sniff_ext` 对 svg 回退 `.jpg`，但 HTTP 类型必须按真实字节报 svg。
    #[test]
    fn image_mime_maps_svg_instead_of_falling_back_to_jpeg() {
        assert_eq!(image_mime("svg"), "image/svg+xml");
        assert_eq!(image_mime(".SVG"), "image/svg+xml");
        assert_eq!(image_mime("jpg"), "image/jpeg");
        assert_eq!(image_mime("zzz"), "application/octet-stream");
    }

    /// 封面响应：位图只加 nosniff；svg 再加一道沙箱 CSP。
    #[test]
    fn cover_bytes_get_nosniff_and_svg_gets_sandbox_csp() {
        let png = envelope::no_sniff(envelope::bytes_response(
            StatusCode::OK,
            image_mime("png"),
            b"png".to_vec(),
            true,
        ));
        assert_eq!(
            png.headers()
                .get(HeaderName::from_static("x-content-type-options"))
                .map(|v| v.to_str().unwrap()),
            Some("nosniff")
        );
        assert!(png
            .headers()
            .get(HeaderName::from_static("content-security-policy"))
            .is_none());

        let svg = envelope::svg_sandbox(envelope::no_sniff(envelope::bytes_response(
            StatusCode::OK,
            image_mime("svg"),
            b"<svg/>".to_vec(),
            true,
        )));
        assert_eq!(
            svg.headers()
                .get(HeaderName::from_static("x-content-type-options"))
                .map(|v| v.to_str().unwrap()),
            Some("nosniff")
        );
        assert_eq!(
            svg.headers()
                .get(HeaderName::from_static("content-security-policy"))
                .map(|v| v.to_str().unwrap()),
            Some("default-src 'none'; style-src 'unsafe-inline'; sandbox")
        );
    }

    /// svg 判定：`sniff_ext` 不认它，HTTP 类型靠这一次内容判定。
    #[test]
    fn looks_like_svg_handles_bom_xml_decl_and_plain_bitmaps() {
        assert!(looks_like_svg(
            b"<?xml version=\"1.0\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>"
        ));
        assert!(looks_like_svg(b"  \n<SVG viewBox=\"0 0 1 1\"></SVG>"));
        assert!(looks_like_svg("\u{feff}<svg/>".as_bytes()));
        assert!(!looks_like_svg(b"\x89PNG\r\n\x1a\n...."));
        assert!(!looks_like_svg(b"not an image at all"));
    }

    /// 歌单/专辑/歌手表里存的封面取值形态各异：统一成「本地 key」或「外链 URL」。
    #[test]
    fn stored_cover_normalizes_urls_proxy_links_and_keys() {
        assert_eq!(
            normalize_stored_cover("https://p1.music.126.net/a.jpg"),
            "https://p1.music.126.net/a.jpg"
        );
        assert_eq!(
            normalize_stored_cover("//p1.music.126.net/a.jpg"),
            "https://p1.music.126.net/a.jpg"
        );
        assert_eq!(
            normalize_stored_cover(
                "/api/proxy/image?url=https%3A%2F%2Fp1.music.126.net%2Fa.jpg%3Fparam%3D100"
            ),
            "https://p1.music.126.net/a.jpg?param=100"
        );
        assert_eq!(normalize_stored_cover("/api/cover/v3abcd"), "v3abcd");
        assert_eq!(normalize_stored_cover("v3abcd"), "v3abcd");
        assert_eq!(normalize_stored_cover("  "), "");
        assert!(remote_of("https://p1.music.126.net/a.jpg").is_some());
        assert!(remote_of("v3abcd").is_none());
    }
}

/// `GET /static/cover?coverId&size&t` —— 需要 Cookie 认证（红线 10）。
pub async fn static_cover(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let cid = crate::util::q_first(&q, &["coverId", "coverGUID", "coverGuid", "id", "key"]);
    // size 目前不缩放（返回原图），客户端只是传惯常量 800。
    let _size = crate::util::q_int(&q, "size", 0);
    let Some(key) = resolve_key(&st, &cid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "cover not found");
    };
    if let Some(url) = remote_of(&key) {
        // 在线歌单封面 / 在线曲目封面是外链：服务端代取（与 /api/proxy/image 同规则）。
        return match crate::api::media_api::fetch_remote_image(&st, &url).await {
            Ok((data, mime)) => envelope::no_sniff(envelope::bytes_response(
                StatusCode::OK,
                &mime,
                data,
                true,
            )),
            Err(_) => envelope::fail(envelope::CODE_NOT_FOUND, "cover not found"),
        };
    }
    match read_cover(&st, &key) {
        Some((data, mime)) => {
            let resp = envelope::no_sniff(envelope::bytes_response(
                StatusCode::OK,
                mime,
                data,
                true,
            ));
            if mime == "image/svg+xml" {
                envelope::svg_sandbox(resp)
            } else {
                resp
            }
        }
        None => envelope::fail(envelope::CODE_NOT_FOUND, "cover not found"),
    }
}

// ── 封面上传 ──────────────────────────────────────────────────────────────

/// 上传表单：文件 + 归属 guid（客户端先传文本字段再传文件，顺序不保证）。
struct UploadForm {
    file: Option<Vec<u8>>,
    guid: String,
}

fn form_of(headers: &HeaderMap, body: &Bytes) -> UploadForm {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let mut out = UploadForm {
        file: None,
        guid: String::new(),
    };
    if !ct.to_ascii_lowercase().starts_with("multipart/") {
        return out;
    }
    let mut fallback: Option<Vec<u8>> = None;
    for p in parse_multipart(ct, body) {
        let name = p.name.trim().to_ascii_lowercase();
        if !p.filename.is_empty() || name == "file" || name == "cover" || name == "image" {
            if p.data.len() >= cover::MIN_COVER_BYTES && out.file.is_none() {
                out.file = Some(p.data);
            }
            continue;
        }
        match name.as_str() {
            "guid" | "trackguid" | "playlistguid" | "coverguid" | "id" => {
                out.guid = String::from_utf8_lossy(&p.data).trim().to_string();
            }
            _ => {}
        }
        if fallback.is_none() && p.data.len() >= cover::MIN_COVER_BYTES {
            fallback = Some(p.data);
        }
    }
    if out.file.is_none() {
        out.file = fallback;
    }
    out
}

/// 落盘并返回内容寻址 key。
fn store_cover(st: &AppState, data: &[u8]) -> Result<String, Response> {
    if data.len() < cover::MIN_COVER_BYTES || cover::sniff_ext(data).is_empty() {
        return Err(envelope::bad_param("image too small or unsupported"));
    }
    let key = cover::cover_key(data);
    if key.is_empty() {
        return Err(envelope::bad_param("image too small or unsupported"));
    }
    // 落盘同样交给 `CoverStore::put()`：以前这里写的是**无后缀**文件名，与
    // `put()` 的 `key + sniff_ext` 不一致，磁盘上会长出两种命名；而且不更新索引，
    // 读侧只能靠原样读兜底。现在写侧统一、索引增量更新，读侧立刻可见。
    match st.covers().put(data) {
        Some(k) => Ok(k),
        None => Err(envelope::fail(
            envelope::CODE_INTERNAL,
            "cover write failed",
        )),
    }
}

/// `POST /static/cover/track` —— multipart 字段 `file`，返回 `{coverId:"track_<guid>"}`。
pub async fn cover_upload_track(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let form = form_of(&headers, &body);
    let Some(data) = form.file else {
        let ct = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        return envelope::bad_param(&format!(
            "file required (ct={ct}, bytes={}, parts={})",
            body.len(),
            parse_multipart(ct, &body).len()
        ));
    };
    let key = match store_cover(&st, &data) {
        Ok(k) => k,
        Err(r) => return r,
    };
    // 表单里的 guid 取不到时，按 key 反查第一个用它的曲目。
    let mut track_id = form.guid;
    if track_id.is_empty() {
        if let Some(t) = st
            .db
            .tracks()
            .into_iter()
            .find(|t| t.cover_key == key)
        {
            track_id = t.id;
        }
    }
    if track_id.is_empty() {
        return envelope::ok(json!({"coverId": Value::Null, "coverGUID": key}));
    }
    if let Some(mut t) = st.db.track(&track_id) {
        t.cover_key = key.clone();
        t.has_cover = true;
        st.db.upsert_track(t);
        st.db.reindex_and_save();
    } else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "track not found");
    }
    envelope::ok(json!({
        "coverId": format!("track_{track_id}"),
        "coverGUID": key,
    }))
}

/// `POST /static/cover/playlist` —— 返回 `{coverId:"playlist_<guid>"}`。
pub async fn cover_upload_playlist(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    let form = form_of(&headers, &body);
    let Some(data) = form.file else {
        return envelope::bad_param("file required");
    };
    let key = match store_cover(&st, &data) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let pid = form.guid;
    if pid.is_empty() {
        return envelope::bad_param("guid required");
    }
    let Some(p) = st.db.playlist(&pid) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "歌单不存在");
    };
    // 这条端点是 Rust 扩展（Go 兼容层没有 playlist 封面上传），但既然它按
    // guid 改他人歌单的封面，就必须同 owner 档：否则 bob 能覆盖 alice 的封面。
    if !st.coll.can_view(&p, &who.user, who.admin) {
        return envelope::fail(envelope::CODE_FORBIDDEN, "无权修改该歌单");
    }
    st.coll.set_cover(&pid, &key);
    envelope::ok(json!({
        "coverId": format!("playlist_{pid}"),
        "coverGUID": key,
    }))
}

// ── 内置封面素材 ──────────────────────────────────────────────────────────

/// 1×1 PNG（深灰）。客户端只拿它当「随机内置封面」，会自己拉伸到 800。
const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk\
YPj/HwADAgH/5Er1JwAAAABJRU5ErkJggg==";

/// `GET /music/static/assets/img/playlist-covers/{1..4}.png`（**无 v1 前缀**）。
pub async fn builtin_playlist_cover(Path(n): Path<String>) -> Response {
    let idx = n.trim().trim_end_matches(".png").parse::<u32>().unwrap_or(1);
    if !(1..=4).contains(&idx) {
        return envelope::fail(envelope::CODE_NOT_FOUND, "asset not found");
    }
    use base64::Engine;
    let Ok(data) = base64::engine::general_purpose::STANDARD.decode(TINY_PNG) else {
        return envelope::fail(envelope::CODE_INTERNAL, "asset broken");
    };
    envelope::bytes_response(StatusCode::OK, "image/png", data, true)
}
