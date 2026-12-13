//! 下载落盘（对应 Python `do_download` / `_download_worker` / `sanitize_name` /
//! `unique_path`）。
//!
//! 流程与契约：
//! 1. token 优先，其次 source+id 回源；网易云「有歌没直链」时先走一次深度取链；
//! 2. 没有可用直链 → 502 `no valid download url resolved from source`；
//! 3. 写进 `DOWNLOAD_DIR/.incoming/<uuid>` 再原子 rename 到最终路径，
//!    中途失败不会在下载目录里留下半截文件；
//! 4. 重名加 `(n)`，绝不覆盖已有文件。

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;

use crate::{
    alias_of, clean_field, normalize_source, resolve::resolve_song, Ctx, Registry, ResolveRequest,
    Result, SourceError, Song,
};

/// Windows 保留名（不区分大小写，按 `.` 前的第一段判断）。
const RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// `/download` 请求体。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DownloadPayload {
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub singer: String,
    #[serde(default)]
    pub album: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DownloadResult {
    pub saved: bool,
    pub path: String,
    pub bytes: u64,
}

fn download_sem(max_concurrency: usize) -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    // 首次调用按配置建一次，之后全进程复用（与 Python 的 DOWNLOAD_SEM 语义一致）。
    SEM.get_or_init(|| Arc::new(Semaphore::new(max_concurrency.max(1))))
}

// ------------------------------------------------------------------ 文件名

/// 清洗文件名：非法字符、控制字符、前后空白点、Windows 保留名、超长。
///
/// 非法字符集与原版一致：`[\\/:*?"<>|\x00-\x1f\x7f]`。
pub fn sanitize_name(raw: &str, fallback: &str, max_len: usize) -> String {
    let mut text = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\r' | '\n' | '\t' => text.push(' '),
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => text.push('_'),
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => text.push('_'),
            c => text.push(c),
        }
    }
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = collapsed.trim().to_string();
    text = text.trim_matches(|c| c == '.' || c == ' ').to_string();
    if text.is_empty() {
        text = fallback.to_string();
    }
    let head = text
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if RESERVED_NAMES.contains(&head.as_str()) {
        text = format!("_{text}");
    }
    if text.chars().count() > max_len {
        text = text.chars().take(max_len).collect::<String>();
        text = text.trim_end_matches(|c| c == '.' || c == ' ').to_string();
    }
    if text.is_empty() {
        fallback.to_string()
    } else {
        text
    }
}

/// 在 `dir` 下取一个不冲突的路径（重名加 ` (n)`，绝不覆盖）。
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let ext = ext.trim().trim_start_matches('.');
    let suffix = if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    };
    let mut candidate = dir.join(format!("{stem}{suffix}"));
    let mut index = 1usize;
    while candidate.exists() {
        candidate = dir.join(format!("{stem} ({index}){suffix}"));
        index += 1;
    }
    candidate
}

/// 从 URL 路径里取扩展名（不含点），拿不到就返回空。
pub fn ext_from_url(url: &str) -> String {
    let path = url.split('?').next().unwrap_or("");
    let name = path.rsplit('/').next().unwrap_or("");
    match name.rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() && ext.len() <= 5 => ext.to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn rand_hex(len: usize) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seed = format!("{nanos:032x}{:?}", std::process::id());
    seed.chars().cycle().take(len).collect()
}

fn base_name_of(payload: &DownloadPayload, song: &Song, class: &str) -> String {
    let name = clean_field(&payload.name);
    let singer = clean_field(&payload.singer);
    let song_name = clean_field(&song.name);
    let song_singer = clean_field(&song.singer);
    let left = if !name.is_empty() {
        name
    } else if !song_name.is_empty() {
        song_name
    } else {
        // 原版这里不拿 id 顶替：全空时走下面的 `alias-id` 兜底。
        String::new()
    };
    let right = if !singer.is_empty() {
        singer
    } else {
        song_singer
    };
    let mut base = if right.is_empty() {
        left.trim_matches(|c| c == ' ' || c == '-').to_string()
    } else {
        format!("{left} - {right}")
            .trim_matches(|c| c == ' ' || c == '-')
            .to_string()
    };
    if base.is_empty() {
        let sid = if song.id.is_empty() {
            rand_hex(8)
        } else {
            song.id.clone()
        };
        base = format!("{}-{}", alias_of(class), sid);
    }
    let album = clean_field(&payload.album);
    if !album.is_empty() {
        base = format!("{base} [{album}]");
    }
    base
}

// ------------------------------------------------------------------ 主流程

/// 拿一首「可下载」的歌：token → 缓存；否则回源搜索。
async fn pick_song(
    ctx: &Ctx,
    registry: &Registry,
    payload: &DownloadPayload,
) -> Result<(Song, String)> {
    let token = payload.token.trim();
    if !token.is_empty() {
        let Some(song) = ctx.caches.get_token(token) else {
            return Err(SourceError::api(
                404,
                "token expired or unknown, retry with source+id",
            ));
        };
        let raw_src = song.source.clone();
        let class = normalize_source(&raw_src)
            .map(|c| c.to_string())
            .unwrap_or_else(|| raw_src.clone());
        if registry.get_key(&class).is_none() {
            return Err(SourceError::api(
                400,
                format!("source not available: {}", alias_of(&class)),
            ));
        }
        tracing::info!(
            "download by token {}... -> {}/{}",
            &token[..token.len().min(8)],
            alias_of(&class),
            if payload.id.trim().is_empty() {
                "?"
            } else {
                payload.id.trim()
            }
        );
        // token 里那条是 /search 时存下的：网易云常常「有歌没直链」。
        // 别直接判 502，先按 id 走一次深度取链，能拿到就继续下。
        // 注意：`class` 是 `normalize_source` 出来的内部短 key（`wy`），不是 Python 类名。
        if !song.has_url() && class == crate::KEY_WY {
            if let Some(source) = registry.get_key(&class) {
                let sid = if payload.id.trim().is_empty() {
                    song.id.clone()
                } else {
                    payload.id.trim().to_string()
                };
                let name = if payload.name.trim().is_empty() {
                    song.name.clone()
                } else {
                    payload.name.trim().to_string()
                };
                let singer = if payload.singer.trim().is_empty() {
                    song.singer.clone()
                } else {
                    payload.singer.trim().to_string()
                };
                let album = if payload.album.trim().is_empty() {
                    song.album.clone()
                } else {
                    payload.album.trim().to_string()
                };
                let req = ResolveRequest {
                    id: &sid,
                    name: &name,
                    singer: &singer,
                    album: &album,
                    quality: crate::quality::Quality::Auto,
                };
                if let Ok(deep) = source.resolve(ctx, req).await {
                    if deep.has_url() {
                        return Ok((deep, class));
                    }
                }
            }
        }
        return Ok((song, class));
    }

    let Some(class) = normalize_source(&payload.source) else {
        return Err(SourceError::api(
            400,
            format!("unknown source: {:?}", payload.source),
        ));
    };
    if registry.get_key(class).is_none() {
        return Err(SourceError::api(
            400,
            format!("source not available: {}", alias_of(class)),
        ));
    }
    let song = resolve_song(
        ctx,
        registry,
        class,
        payload.id.trim(),
        &clean_field(&payload.name),
        &clean_field(&payload.singer),
    )
    .await?;
    Ok((song, class.to_string()))
}

async fn fetch_to_file(ctx: &Ctx, song: &Song, target: &Path) -> Result<u64> {
    let mut req = ctx
        .http
        .get(song.download_url.trim())
        .timeout(Duration::from_secs_f64(ctx.cfg.download_timeout.max(5.0)));
    for (name, value) in &song.headers {
        if let (Ok(h), Ok(v)) = (
            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
            reqwest::header::HeaderValue::from_str(value),
        ) {
            req = req.header(h, v);
        }
    }
    let mut resp = req
        .send()
        .await
        .map_err(|err| SourceError::api(502, format!("download failed: {err}")))?;
    if !resp.status().is_success() {
        return Err(SourceError::api(
            502,
            format!("download failed: upstream {}", resp.status().as_u16()),
        ));
    }

    let mut file = tokio::fs::File::create(target)
        .await
        .map_err(|err| SourceError::api(502, format!("download failed: {err}")))?;
    let mut written: u64 = 0;
    loop {
        let chunk = resp
            .chunk()
            .await
            .map_err(|err| SourceError::api(502, format!("download failed: {err}")))?;
        let Some(chunk) = chunk else { break };
        if chunk.is_empty() {
            continue;
        }
        file.write_all(&chunk)
            .await
            .map_err(|err| SourceError::api(502, format!("download failed: {err}")))?;
        written += chunk.len() as u64;
    }
    file.flush()
        .await
        .map_err(|err| SourceError::api(502, format!("download failed: {err}")))?;
    Ok(written)
}

/// `/download`：换链 → 落盘 staging → 校验 → 唯一路径。
pub async fn do_download(
    ctx: &Ctx,
    registry: &Registry,
    payload: &DownloadPayload,
) -> Result<DownloadResult> {
    let (song, class) = pick_song(ctx, registry, payload).await?;
    if !song.has_url() {
        return Err(SourceError::api(
            502,
            "no valid download url resolved from source",
        ));
    }

    let root = ctx.cfg.download_dir.clone();
    tokio::fs::create_dir_all(&root)
        .await
        .map_err(|err| SourceError::api(502, format!("download failed: {err}")))?;
    let staging = root.join(".incoming").join(rand_hex(32));
    tokio::fs::create_dir_all(&staging)
        .await
        .map_err(|err| SourceError::api(502, format!("download failed: {err}")))?;

    let timeout = Duration::from_secs_f64(ctx.cfg.download_timeout.max(5.0));
    let permit = match tokio::time::timeout(timeout, download_sem(ctx.cfg.max_concurrency).acquire()).await {
        Ok(Ok(permit)) => permit,
        Ok(Err(_)) => {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(SourceError::api(503, "download queue timeout"));
        }
        Err(_) => {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(SourceError::api(503, "download queue timeout"));
        }
    };

    let result = download_inner(ctx, payload, &song, &class, &root, &staging).await;
    drop(permit);
    let _ = tokio::fs::remove_dir_all(&staging).await;
    // .incoming 空了就顺手删掉，别在下载目录里留一个空壳
    let incoming = root.join(".incoming");
    if let Ok(mut entries) = tokio::fs::read_dir(&incoming).await {
        if entries.next_entry().await.ok().flatten().is_none() {
            let _ = tokio::fs::remove_dir(&incoming).await;
        }
    }
    result
}

async fn download_inner(
    ctx: &Ctx,
    payload: &DownloadPayload,
    song: &Song,
    class: &str,
    root: &Path,
    staging: &Path,
) -> Result<DownloadResult> {
    let ext_guess = {
        let from_url = ext_from_url(&song.download_url);
        if !from_url.is_empty() {
            from_url
        } else {
            let from_song = song.ext.trim().trim_start_matches('.').to_ascii_lowercase();
            if from_song.is_empty() {
                "mp3".to_string()
            } else {
                from_song
            }
        }
    };
    let partial = staging.join(format!("audio.{ext_guess}"));

    let bytes = tokio::time::timeout(
        Duration::from_secs_f64(ctx.cfg.download_timeout.max(5.0)),
        fetch_to_file(ctx, song, &partial),
    )
    .await
    .map_err(|_| SourceError::api(502, "download failed: timeout"))??;

    if bytes == 0 {
        return Err(SourceError::api(502, "downloaded file is empty"));
    }
    let on_disk = tokio::fs::metadata(&partial)
        .await
        .map(|m| m.len())
        .map_err(|err| SourceError::api(502, format!("download failed: {err}")))?;
    if on_disk == 0 {
        return Err(SourceError::api(502, "downloaded file is empty"));
    }

    let base = base_name_of(payload, song, class);
    let stem = sanitize_name(&base, &format!("{}-track", alias_of(class)), 120);
    let target = unique_path(root, &stem, &ext_guess);
    tokio::fs::rename(&partial, &target)
        .await
        .map_err(|err| SourceError::api(502, format!("download failed: {err}")))?;

    Ok(DownloadResult {
        saved: true,
        path: target.to_string_lossy().to_string(),
        bytes: on_disk,
    })
}

/// `/download` 之后前端要显示的大小文本（同 Python `_size_text`）。
pub fn size_text(size: u64) -> String {
    crate::size_text(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_replaces_illegal_chars() {
        assert_eq!(
            sanitize_name("a/b\\c:d*e?f\"g<h>i|j", "track", 120),
            "a_b_c_d_e_f_g_h_i_j"
        );
        assert_eq!(sanitize_name("tab\there", "track", 120), "tab here");
        assert_eq!(sanitize_name("multi   space", "track", 120), "multi space");
        assert_eq!(sanitize_name("  padded  ", "track", 120), "padded");
        assert_eq!(sanitize_name("dots...  ", "track", 120), "dots");
        assert_eq!(sanitize_name("", "fallback", 120), "fallback");
        assert_eq!(sanitize_name("   ", "fallback", 120), "fallback");
    }

    #[test]
    fn sanitize_handles_reserved_names() {
        assert_eq!(sanitize_name("CON", "track", 120), "_CON");
        assert_eq!(sanitize_name("con", "track", 120), "_con");
        assert_eq!(sanitize_name("LPT9.mp3", "track", 120), "_LPT9.mp3");
        assert_eq!(sanitize_name("CONSOLE", "track", 120), "CONSOLE");
    }

    #[test]
    fn sanitize_truncates_to_max_len() {
        let long = "字".repeat(200);
        let out = sanitize_name(&long, "track", 120);
        assert_eq!(out.chars().count(), 120);
        // 截断后再剥掉结尾的点与空格
        let dotted = format!("{}...", "a".repeat(118));
        let out = sanitize_name(&dotted, "track", 120);
        assert!(!out.ends_with('.'));
    }

    #[test]
    fn sanitize_strips_control_chars() {
        let raw = format!("a{}b{}c", '\u{1}', '\u{7f}');
        assert_eq!(sanitize_name(&raw, "track", 120), "a_b_c");
    }

    #[test]
    fn unique_path_adds_counter() {
        let dir = std::env::temp_dir().join(format!("tingyu-uniq-{}", rand_hex(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let first = unique_path(&dir, "song", "mp3");
        assert_eq!(first.file_name().unwrap(), "song.mp3");
        std::fs::write(&first, b"x").unwrap();

        let second = unique_path(&dir, "song", "mp3");
        assert_eq!(second.file_name().unwrap(), "song (1).mp3");
        std::fs::write(&second, b"x").unwrap();

        let third = unique_path(&dir, "song", "mp3");
        assert_eq!(third.file_name().unwrap(), "song (2).mp3");

        // ext 带点也能正常处理
        let no_ext = unique_path(&dir, "plain", "");
        assert_eq!(no_ext.file_name().unwrap(), "plain");
        let dotted = unique_path(&dir, "x", ".flac");
        assert_eq!(dotted.file_name().unwrap(), "x.flac");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ext_from_url_works() {
        assert_eq!(ext_from_url("http://x/a/b.mp3?token=1"), "mp3");
        assert_eq!(ext_from_url("http://x/a/b.FLAC"), "flac");
        assert_eq!(ext_from_url("http://x/a/b"), "");
        assert_eq!(ext_from_url("http://x/a/b.verylongext"), "");
        assert_eq!(ext_from_url(""), "");
    }

    #[test]
    fn base_name_prefers_payload_then_song() {
        let song = Song {
            id: "9".into(),
            name: "晴天".into(),
            singer: "周杰伦".into(),
            ..Default::default()
        };
        let payload = DownloadPayload::default();
        assert_eq!(
            base_name_of(&payload, &song, "NeteaseMusicClient"),
            "晴天 - 周杰伦"
        );

        let payload = DownloadPayload {
            name: "夜曲".into(),
            singer: "周杰伦".into(),
            album: "十一月的萧邦".into(),
            ..Default::default()
        };
        assert_eq!(
            base_name_of(&payload, &song, "NeteaseMusicClient"),
            "夜曲 - 周杰伦 [十一月的萧邦]"
        );

        // 全空 → alias-id
        let empty = Song {
            id: "9".into(),
            ..Default::default()
        };
        assert_eq!(
            base_name_of(&DownloadPayload::default(), &empty, "NeteaseMusicClient"),
            "netease-9"
        );
    }

    #[test]
    fn base_name_handles_missing_singer() {
        let song = Song {
            id: "1".into(),
            name: "纯音乐".into(),
            ..Default::default()
        };
        let base = base_name_of(&DownloadPayload::default(), &song, "KuwoMusicClient");
        assert_eq!(base, "纯音乐");
    }
}
