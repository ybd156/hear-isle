//! 媒体类端点：stream / download / getCoverArt / getLyrics。
//!
//! `stream` 是这一层最容易出兼容问题的地方，所以显式处理：
//! - `Range` / `If-Range` 头原样交给 `Playback::serve_file`（206 断点续传、边下边播）；
//! - `format` 是「希望转码成的格式」，`maxBitRate`/`bitrate` 是转码码率；
//! - `download=1` 走附件下载（客户端点「下载」时用）；
//! - 曲目不存在 → 纯文本 404（对齐 Go `http.NotFound`）。

use axum::http::StatusCode;
use axum::response::Response;
use tingyu_core::media::cover::sniff_ext;

use super::super::model::SubLyrics;
use super::super::respond;
use super::Ctx;
use crate::domain::playback::{stream_error_response, StreamOpts};

pub async fn stream(cx: &Ctx<'_>) -> Response {
    play(cx, false).await
}

pub async fn download(cx: &Ctx<'_>) -> Response {
    play(cx, true).await
}

async fn play(cx: &Ctx<'_>, download: bool) -> Response {
    let id = match cx.required("id") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(track) = cx.st.lib.track(&id) else {
        return not_found();
    };
    let opts = StreamOpts {
        format: if download {
            String::new()
        } else {
            cx.p.trimmed("format")
        },
        bitrate: {
            let b = cx.p.trimmed("maxBitRate");
            if b.is_empty() {
                if download {
                    String::new()
                } else {
                    cx.p.trimmed("bitrate")
                }
            } else {
                b
            }
        },
        download: download || cx.p.flag("download"),
        range: header_of(cx, "range"),
        if_range: header_of(cx, "if-range"),
        head_only: cx.head,
        raw: false,
    };
    match cx.st.play.stream(&track, &opts).await {
        Ok(resp) => respond::no_sniff(resp),
        Err(e) => stream_error_response(e),
    }
}

fn header_of(cx: &Ctx<'_>, name: &str) -> String {
    cx.headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

fn not_found() -> Response {
    crate::envelope::text_error(StatusCode::NOT_FOUND, "not found")
}

/// 封面。`id` 可以是曲目 id、专辑 id，或带 `tr-` / `al-` 前缀的显式目标。
///
/// 路径校验只挡目录穿越，不校验 key 的**算法形状**：老库里还存着旧算法（无 `v3`
/// 前缀、20 位）的 key，硬校验会把历史封面全部打成 404。
pub async fn get_cover_art(cx: &Ctx<'_>) -> Response {
    let id = cx.p.trimmed("id");
    if id.is_empty() {
        return not_found();
    }
    let key = cover_key_for(cx, &id);
    if key.is_empty() || key.contains("..") || key.contains('/') || key.contains('\\') {
        return not_found();
    }
    // 与 `/api/cover`、FNOS `static/cover` 共用同一个索引实例：以前这里直接
    // `covers_dir().join(key)`，无后缀 key 会 404（t35 同一个坑）。
    let Some(path) = cx.st.covers().resolve(&key) else {
        return not_found();
    };
    let Ok(data) = tokio::fs::read(&path).await else {
        return not_found();
    };
    // `sniff_ext` 对 svg 回退 `.jpg`，HTTP 类型必须自己按内容判一次（t98）。
    let mime = if looks_like_svg(&data) {
        "image/svg+xml"
    } else {
        image_mime(sniff_ext(&data))
    };
    let resp = respond::no_sniff(respond::bytes_response(data, mime));
    if mime == "image/svg+xml" {
        respond::svg_sandbox(resp)
    } else {
        resp
    }
}

/// 内容像 SVG 吗？（`sniff_ext` 不认 svg，见 `compat/fnos/media.rs` 同名函数
/// 的说明：改它会动磁盘命名与索引，故此处只判定 HTTP 类型。）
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

fn cover_key_for(cx: &Ctx<'_>, id: &str) -> String {
    if let Some(rest) = id.strip_prefix("tr-") {
        return cx
            .st
            .lib
            .track(rest)
            .map(|t| t.cover_key)
            .unwrap_or_default();
    }
    if let Some(rest) = id.strip_prefix("al-") {
        return cx
            .st
            .lib
            .album(rest)
            .map(|a| a.cover_key)
            .unwrap_or_default();
    }
    if let Some(t) = cx.st.lib.track(id) {
        if !t.cover_key.is_empty() {
            return t.cover_key;
        }
    }
    cx.st
        .lib
        .album(id)
        .map(|a| a.cover_key)
        .unwrap_or_default()
}

fn image_mime(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        // `sniff_ext` 对 svg 回退 `.jpg`：以前跟着报 image/jpeg，字节却是
        // SVG 文本（t98 与 FNOS 一并修正）。
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// 歌词。优先按 `id`；退化到 `artist` + `title` 模糊匹配。
///
/// 返回的是**去掉时间轴**的纯文本：Subsonic 的 `<lyrics>` 是纯歌词，把 LRC 的
/// `[00:12.34]` 原样塞进去，客户端会把它当歌词正文显示出来。
pub async fn get_lyrics(cx: &Ctx<'_>) -> Response {
    let id = cx.p.trimmed("id");
    let mut artist = cx.p.trimmed("artist");
    let mut title = cx.p.trimmed("title");

    if !id.is_empty() {
        if let Some(t) = cx.st.lib.track(&id) {
            let doc = cx.st.play.lyric(&t).await;
            let text = strip_lrc(&doc.lyric);
            if !text.trim().is_empty() {
                return lyrics_ok(cx, &t.artist, &t.title, text);
            }
            artist = t.artist;
            title = t.title;
        }
    }

    if !title.is_empty() {
        let found = cx.st.lib.search(&title, 20);
        let hit = found
            .tracks
            .iter()
            .map(|s| &s.track)
            .find(|t| artist.is_empty() || t.artist.eq_ignore_ascii_case(&artist))
            .cloned();
        if let Some(t) = hit {
            let doc = cx.st.play.lyric(&t).await;
            let text = strip_lrc(&doc.lyric);
            if !text.trim().is_empty() {
                return lyrics_ok(cx, &t.artist, &t.title, text);
            }
        }
    }

    // 没歌词也是成功响应（空文本），客户端据此显示「暂无歌词」。
    cx.ok_with(|env| {
        env.lyrics = Some(SubLyrics {
            artist,
            title,
            value: String::new(),
        });
    })
}

fn lyrics_ok(cx: &Ctx<'_>, artist: &str, title: &str, value: String) -> Response {
    cx.ok_with(|env| {
        env.lyrics = Some(SubLyrics {
            artist: artist.to_string(),
            title: title.to_string(),
            value,
        });
    })
}

/// 去掉 LRC 时间轴标签与元信息行（`[ar:…]` / `[ti:…]` / `[by:…]`）。
pub fn strip_lrc(lrc: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in lrc.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut rest = trimmed;
        // 行首可能有多个时间标签（[00:01.00][00:03.00]歌词）
        while rest.starts_with('[') {
            match rest.find(']') {
                Some(end) => rest = rest[end + 1..].trim_start(),
                None => break,
            }
        }
        if rest.is_empty() {
            continue;
        }
        // 元信息行（[ar:xxx] 之类）剥完标签后通常也空了；仍有内容的保留。
        out.push(rest.to_string());
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_timeline_tags() {
        let lrc = "[ar:歌手]\n[00:12.34]第一行\n[00:15.00][00:18.00]重复行\n\n[00:20.5]第三行";
        assert_eq!(strip_lrc(lrc), "第一行\n重复行\n第三行");
    }

    #[test]
    fn plain_text_passes_through() {
        assert_eq!(strip_lrc("纯歌词\n第二行"), "纯歌词\n第二行");
    }

    #[test]
    fn image_mimes_are_mapped() {
        assert_eq!(image_mime("png"), "image/png");
        assert_eq!(image_mime("jpg"), "image/jpeg");
        assert_eq!(image_mime("svg"), "image/svg+xml");
        assert_eq!(image_mime("zzz"), "application/octet-stream");
    }
}
