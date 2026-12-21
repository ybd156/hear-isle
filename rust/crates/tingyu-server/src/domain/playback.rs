//! 播放面：音频流（含 Range/206）、转码、歌词、漫游。
//!
//! 这一层是「能听歌」的全部逻辑，原生 `/api/stream/{id}`、飞牛的
//! `/audio/stream`、以及转码会话都走这里。Range 语义按 RFC 7233 手写，
//! 因为要同时支持 `bytes=a-b`、`bytes=a-`、`bytes=-n` 三种写法。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;
use tingyu_core::{Db, Track};

use super::library::{Library, TrackQuery};

/// 转码会话（飞牛 App 的 create/heartbeat/quit 三件套）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodeSession {
    pub id: String,
    pub track_id: String,
    pub codec: String,
    pub channel: i32,
    pub bitrate: i32,
    pub created_at: i64,
    pub heartbeat_at: i64,
}

#[derive(Debug, Clone)]
pub struct PlaybackConfig {
    pub ffmpeg: String,
    pub transcode_max: usize,
    pub lyrics_dir: PathBuf,
}

impl Default for PlaybackConfig {
    fn default() -> Self {
        Self {
            ffmpeg: String::new(),
            transcode_max: transcode_max_from_env(),
            lyrics_dir: PathBuf::from("data/lyrics"),
        }
    }
}

fn transcode_max_from_env() -> usize {
    match std::env::var("SY_TRANSCODE_MAX") {
        Ok(v) => v.trim().parse::<usize>().ok().filter(|n| *n > 0).unwrap_or(3),
        Err(_) => 3,
    }
}

/// 流式播放参数。
#[derive(Debug, Clone, Default)]
pub struct StreamOpts {
    pub format: String,
    pub bitrate: String,
    pub download: bool,
    pub range: String,
    // `If-Range` 目前不参与协商（t95 记录：与 Go 一样只认 `Range`），字段保留避免
    // 每次请求都改构造点；将来做条件重传时直接用。
    #[allow(dead_code)]
    pub if_range: String,
    pub head_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamError {
    NotFound,
    Unreadable,
    BadFormat,
    Busy,
}

#[derive(Clone)]
pub struct Playback {
    db: Arc<Db>,
    lib: Library,
    cfg: PlaybackConfig,
    /// 同时在跑的转码进程数上限。
    slots: Arc<tokio::sync::Semaphore>,
    running: Arc<AtomicUsize>,
    sessions: Arc<Mutex<std::collections::HashMap<String, TranscodeSession>>>,
    roam: Arc<Mutex<std::collections::HashMap<String, (Vec<String>, usize)>>>,
}

impl Playback {
    pub fn new(db: Arc<Db>, cfg: PlaybackConfig) -> Self {
        let slots = Arc::new(tokio::sync::Semaphore::new(cfg.transcode_max.max(1)));
        Self {
            lib: Library::new(db.clone()),
            db,
            cfg,
            slots,
            running: Arc::new(AtomicUsize::new(0)),
            sessions: Arc::new(Mutex::new(std::collections::HashMap::new())),
            roam: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
    }

    /// ffmpeg 可执行路径（Go 的 /api/settings 直接把它吐给前端做状态展示）。
    pub fn ffmpeg_path(&self) -> &str {
        &self.cfg.ffmpeg
    }

    pub fn ffmpeg_available(&self) -> bool {
        !self.cfg.ffmpeg.trim().is_empty() && Path::new(&self.cfg.ffmpeg).exists()
    }

    /// 在线曲目的本地副本：同源同 id 且文件仍在时优先本地，避免再走网络。
    ///
    /// 两条来源，按可信度排序（与 Go `api.go:1314 localForOnline` 等价）：
    /// 1. `online_refs` 里下载时记下的正式映射（`Db::local_track_for_online`）；
    /// 2. 兜底扫描「库里同源同 id 且带本地文件」的曲目（老数据 / 扫库把
    ///    online 字段写在了本地曲目上时走这条）。
    /// 命中但文件已被删除/移动时返回 None，让调用方回落到在线取流——
    /// 否则用户点到的是 404。
    pub fn local_for_online(&self, t: &Track) -> Option<Track> {
        if t.online_source.is_empty() || t.online_id.is_empty() {
            return None;
        }
        if let Some(local) = self.db.local_track_for_online(&t.online_source, &t.online_id) {
            if !local.path.trim().is_empty() && Path::new(&local.path).is_file() {
                return Some(local);
            }
        }
        self.db
            .visible_tracks()
            .into_iter()
            .find(|o| {
                o.online_source.eq_ignore_ascii_case(&t.online_source)
                    && o.online_id == t.online_id
                    && !o.path.is_empty()
                    && Path::new(&o.path).is_file()
            })
    }

    pub fn local_path(&self, t: &Track) -> Option<PathBuf> {
        let p = t.path.trim();
        if p.is_empty() {
            return None;
        }
        let pb = PathBuf::from(p);
        if pb.is_file() {
            Some(pb)
        } else {
            None
        }
    }

    // ── 音频流 ─────────────────────────────────────────────────────────────

    /// 生成音频流响应。本地文件走 Range/206，转码走管道流。
    pub async fn stream(
        &self,
        track: &Track,
        opts: &StreamOpts,
    ) -> Result<Response, StreamError> {
        // 在线曲目若已经下载过，直接当本地曲目处理（对应 Go `serveFile` 里的
        // localForOnline 优先）：走本地才能享受 Range/转码/离线可用，也省掉
        // 一次回环取链。
        let resolved;
        let track = match self.local_for_online(track) {
            Some(local) => {
                resolved = local;
                &resolved
            }
            None => track,
        };
        let local = self.local_path(track);
        let want_format = opts.format.trim().trim_start_matches('.').to_ascii_lowercase();
        let ffmpeg = self.ffmpeg_available();

        if let Some(path) = local {
            if !want_format.is_empty() && want_format != track.format.to_ascii_lowercase() && ffmpeg {
                return self.transcode(&path, &want_format, &opts.bitrate).await;
            }
            if !opts.download
                && ffmpeg
                && !web_playable(&track.format)
                && want_format.is_empty()
            {
                let target = self.playback_format();
                return self.transcode(&path, &target, &opts.bitrate).await;
            }
            return self.serve_file(&path, track, opts).await;
        }

        // 没有本地文件：在线曲目交给在线层（取链由 /api/online/url 那条路负责），
        // 这里回 404 让上层兜底。
        Err(StreamError::NotFound)
    }

    /// 本地文件 + Range 支持。
    pub async fn serve_file(
        &self,
        path: &Path,
        track: &Track,
        opts: &StreamOpts,
    ) -> Result<Response, StreamError> {
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|_| StreamError::Unreadable)?;
        let len = meta.len();
        let mime = crate::util::mime_for_ext(&track.format);
        // 内容版本：mtime（秒+纳秒）+ 文件大小。文件被替换后 ETag 必然变化，
        // 客户端带旧 If-Range 来续传时会拿到完整 200，而不是新旧文件拼接。
        let etag = {
            let (secs, nanos) = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (d.as_secs(), d.subsec_nanos()))
                .unwrap_or((0, 0));
            format!("\"{secs:x}-{nanos:x}-{len:x}\"")
        };
        let if_range = opts.if_range.trim();
        let range_hdr = if if_range.is_empty() || if_range == etag {
            opts.range.as_str()
        } else {
            ""
        };
        let mut builder = Response::builder().header(header::CONTENT_TYPE, mime);
        builder = builder.header(header::ACCEPT_RANGES, "bytes");
        builder = builder.header(header::CACHE_CONTROL, "no-store");
        builder = builder.header(header::ETAG, etag);
        if opts.download {
            let name = format!(
                "{} - {}{}",
                if track.artist.trim().is_empty() {
                    "未知艺术家"
                } else {
                    track.artist.trim()
                },
                if track.title.trim().is_empty() {
                    "未命名"
                } else {
                    track.title.trim()
                },
                crate::util::ext_of(&track.path)
            );
            let disp = format!(
                "attachment; filename=\"{}\"",
                crate::util::sanitize_filename(&name)
            );
            builder = builder.header(header::CONTENT_DISPOSITION, disp);
        }

        let range = parse_range(range_hdr, len);
        let (start, end) = match range {
            Ok(Some((s, e))) => (s, e),
            Ok(None) => (0, len.saturating_sub(1)),
            Err(_) => {
                let resp = Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                    .body(Body::empty())
                    .unwrap_or_else(|_| StatusCode::RANGE_NOT_SATISFIABLE.into_response());
                return Ok(resp);
            }
        };
        let partial = !range_hdr.trim().is_empty() && len > 0;
        if partial {
            builder = builder
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"));
        }
        let count = if len == 0 { 0 } else { end - start + 1 };
        builder = builder.header(header::CONTENT_LENGTH, count.to_string());

        if opts.head_only || len == 0 {
            return builder
                .body(Body::empty())
                .map_err(|_| StreamError::Unreadable);
        }

        let mut file = tokio::fs::File::open(path)
            .await
            .map_err(|_| StreamError::Unreadable)?;
        if start > 0 {
            file.seek(std::io::SeekFrom::Start(start))
                .await
                .map_err(|_| StreamError::Unreadable)?;
        }
        let reader = file.take(count);
        let stream = ReaderStream::new(reader);
        builder
            .body(Body::from_stream(stream))
            .map_err(|_| StreamError::Unreadable)
    }

    /// 转码为指定格式，边转边发。
    pub async fn transcode(
        &self,
        path: &Path,
        format: &str,
        bitrate: &str,
    ) -> Result<Response, StreamError> {
        let (codec, mime, container) = codec_for(format).ok_or(StreamError::BadFormat)?;
        let bitrate = if bitrate.trim().is_empty() {
            self.db.settings().transcode_bitrate
        } else {
            bitrate.trim().to_string()
        };
        // 最多等 3 秒，抢不到槽位就让客户端稍后重试。
        let permit = match tokio::time::timeout(
            Duration::from_secs(3),
            self.slots.clone().acquire_owned(),
        )
        .await
        {
            Ok(Ok(p)) => p,
            _ => return Err(StreamError::Busy),
        };
        let mut cmd = tokio::process::Command::new(&self.cfg.ffmpeg);
        cmd.arg("-hide_banner")
            .arg("-loglevel")
            .arg("error")
            .arg("-nostdin")
            .arg("-i")
            .arg(path)
            .arg("-vn")
            .arg("-c:a")
            .arg(codec)
            .arg("-b:a")
            .arg(&bitrate)
            .arg("-f")
            .arg(container)
            .arg("pipe:1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .stdin(std::process::Stdio::null());
        let mut child = cmd.spawn().map_err(|_| StreamError::BadFormat)?;
        let stdout = child.stdout.take().ok_or(StreamError::BadFormat)?;
        self.running.fetch_add(1, Ordering::Relaxed);
        let running = self.running.clone();
        // 子进程必须在 body 结束后回收，否则会留下僵尸。
        tokio::spawn(async move {
            let _permit = permit;
            let _ = child.wait().await;
            running.fetch_sub(1, Ordering::Relaxed);
        });
        let stream = ReaderStream::new(stdout);
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from_stream(stream))
            .map_err(|_| StreamError::Unreadable)
    }

    fn playback_format(&self) -> String {
        let f = self.db.settings().transcode_format;
        if f.trim().is_empty() {
            "mp3".to_string()
        } else {
            f.trim().to_ascii_lowercase()
        }
    }

    // ── 转码会话 ───────────────────────────────────────────────────────────

    pub fn session_create(
        &self,
        track_id: &str,
        codec: &str,
        channel: i32,
        bitrate: i32,
    ) -> TranscodeSession {
        let now = crate::util::now_unix();
        let s = TranscodeSession {
            id: format!("tc{}", crate::util::random_hex(8)),
            track_id: track_id.to_string(),
            codec: codec.to_string(),
            channel,
            bitrate,
            created_at: now,
            heartbeat_at: now,
        };
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(s.id.clone(), s.clone());
        s
    }

    pub fn session_heartbeat(&self, id: &str, at: i64) -> bool {
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        match map.get_mut(id) {
            Some(s) => {
                s.heartbeat_at = if at > 0 { at } else { crate::util::now_unix() };
                true
            }
            None => false,
        }
    }

    pub fn session_quit(&self, id: &str) -> bool {
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(id).is_some()
    }

    /// 超时清理：`ttl` 秒没有心跳的会话直接丢掉。
    pub fn session_sweep(&self, ttl: i64) -> usize {
        let now = crate::util::now_unix();
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let before = map.len();
        map.retain(|_, s| now - s.heartbeat_at <= ttl);
        before - map.len()
    }

    // ── 歌词 ───────────────────────────────────────────────────────────────

    /// 取歌词：曲目自带路径 → `<data>/lyrics/<id>.lrc`。
    pub async fn lyric(&self, track: &Track) -> LyricDoc {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if !track.lyric_path.trim().is_empty() {
            candidates.push(PathBuf::from(track.lyric_path.trim()));
        }
        candidates.push(self.cfg.lyrics_dir.join(format!("{}.lrc", track.id)));
        for p in candidates {
            if let Ok(text) = tokio::fs::read_to_string(&p).await {
                if !text.trim().is_empty() {
                    return LyricDoc {
                        lyric: text,
                        trans: String::new(),
                        preferred: true,
                        source: "local".to_string(),
                    };
                }
            }
        }
        LyricDoc::default()
    }

    /// 歌词列表（飞牛的 `/lyric/list`：一条主歌词 + preferred 标记）。
    pub async fn lyric_list(&self, track: &Track) -> Vec<LyricDoc> {
        let doc = self.lyric(track).await;
        if doc.lyric.trim().is_empty() {
            return Vec::new();
        }
        vec![doc]
    }

    // ── 漫游 ───────────────────────────────────────────────────────────────

    /// 开始漫游：把可见曲目洗牌后交给这个设备。
    pub fn roam_start(&self, device_id: &str) -> Option<Track> {
        let mut items = self.lib.tracks(&TrackQuery::all()).items;
        if items.is_empty() {
            return None;
        }
        // 简单洗牌（Fisher-Yates，用 rand 的线程 RNG）。
        use rand::seq::SliceRandom;
        items.shuffle(&mut rand::thread_rng());
        let ids: Vec<String> = items.iter().map(|t| t.id.clone()).collect();
        let first = items[0].clone();
        let mut map = self.roam.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(device_id.to_string(), (ids, 1));
        Some(first)
    }

    /// 下一首。`relative_roam_id` 非空时按「相对当前曲目」定位。
    pub fn roam_next(&self, device_id: &str, relative_roam_id: &str) -> Option<Track> {
        let mut map = self.roam.lock().unwrap_or_else(|e| e.into_inner());
        let entry = match map.get_mut(device_id) {
            Some(e) => e,
            None => return None,
        };
        let (ids, idx) = entry;
        if ids.is_empty() {
            return None;
        }
        if !relative_roam_id.trim().is_empty() {
            if let Some(pos) = ids.iter().position(|x| x == relative_roam_id.trim()) {
                *idx = pos + 1;
            }
        }
        if *idx >= ids.len() {
            *idx = 0;
        }
        let id = ids[*idx].clone();
        *idx += 1;
        drop(map);
        self.db.track(&id)
    }

}

/// 歌词文档。
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct LyricDoc {
    pub lyric: String,
    /// 翻译 LRC（来源给出时才有，本地歌词恒为空）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub trans: String,
    #[serde(default)]
    pub preferred: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

/// 浏览器/App 能直接播的容器；其余要转码。
pub fn web_playable(format: &str) -> bool {
    matches!(
        format.trim().trim_start_matches('.').to_ascii_lowercase().as_str(),
        "mp3" | "flac" | "m4a" | "mp4" | "aac" | "ogg" | "opus" | "wav"
    )
}

/// 转码参数表：`(编码器, MIME, 容器)`。
pub fn codec_for(format: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match format.trim().trim_start_matches('.').to_ascii_lowercase().as_str() {
        "mp3" => Some(("libmp3lame", "audio/mpeg", "mp3")),
        "aac" | "m4a" => Some(("aac", "audio/aac", "adts")),
        "opus" | "ogg" => Some(("libopus", "audio/ogg", "ogg")),
        _ => None,
    }
}

/// 解析单区间 Range。`Ok(None)` = 无 Range 头（整文件）。
pub fn parse_range(raw: &str, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let raw = raw.trim();
    if raw.is_empty() || len == 0 {
        return Ok(None);
    }
    let Some(rest) = raw.strip_prefix("bytes=") else {
        return Ok(None);
    };
    let spec = rest.split(',').next().unwrap_or("").trim();
    let Some((a, b)) = spec.split_once('-') else {
        return Err(());
    };
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        // bytes=-n：最后 n 字节
        let n: u64 = b.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        let n = n.min(len);
        return Ok(Some((len - n, len - 1)));
    }
    let start: u64 = a.parse().map_err(|_| ())?;
    if start >= len {
        return Err(());
    }
    let end = if b.is_empty() {
        len - 1
    } else {
        b.parse::<u64>().map_err(|_| ())?.min(len - 1)
    };
    if end < start {
        return Err(());
    }
    Ok(Some((start, end)))
}

/// 把 `StreamError` 翻成 HTTP 响应（流接口不走 JSON 信封）。
pub fn stream_error_response(e: StreamError) -> Response {
    match e {
        StreamError::NotFound => crate::envelope::text_error(StatusCode::NOT_FOUND, "not found"),
        StreamError::Unreadable => crate::envelope::text_error(StatusCode::NOT_FOUND, "文件不可读"),
        StreamError::BadFormat => {
            crate::envelope::text_error(StatusCode::BAD_REQUEST, "不支持的转码格式")
        }
        StreamError::Busy => {
            let mut resp = crate::envelope::text_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "转码并发已满，请稍后重试",
            );
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
            resp
        }
    }
}
