//! 播放面：音频流（含 Range/206）、转码、歌词、漫游。
//!
//! 这一层是「能听歌」的全部逻辑，原生 `/api/stream/{id}`、飞牛的
//! `/audio/stream`、以及转码会话都走这里。Range 语义按 RFC 7233 手写，
//! 因为要同时支持 `bytes=a-b`、`bytes=a-`、`bytes=-n` 三种写法。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::{stream, StreamExt};
use sha1::{Digest, Sha1};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;
use tingyu_core::{Db, Track};

use super::library::{Library, TrackQuery};

/// 同一缓存键可能被多个并发请求同时生成；临时文件必须每请求唯一，
/// 否则两个 ffmpeg 会交错写同一个 `.tmp`。最终 rename 到同一个目标文件，
/// 后完成者原子覆盖先完成者（内容等价），不会留下半截文件。
static CACHE_TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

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
    /// 转码结果缓存目录；为空或上限为 0 时禁用（测试默认禁用）。
    pub transcode_cache_dir: PathBuf,
    /// 转码缓存总大小上限（字节）；超出按最近最少使用（mtime）淘汰。
    pub transcode_cache_max_bytes: u64,
}

impl Default for PlaybackConfig {
    fn default() -> Self {
        Self {
            ffmpeg: String::new(),
            transcode_max: transcode_max_from_env(),
            lyrics_dir: PathBuf::from("data/lyrics"),
            transcode_cache_dir: PathBuf::new(),
            transcode_cache_max_bytes: 0,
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
    /// 只取原始文件字节，不做服务端转码（浏览器端自行解码非原生格式时使用）。
    pub raw: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamError {
    NotFound,
    Unreadable,
    BadFormat,
    Busy,
}

/// 响应体被丢弃（客户端断开/切歌）时通知等待任务终止 ffmpeg。
struct CancelOnDrop(Option<tokio::sync::oneshot::Sender<()>>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

/// `/api/online/local` 等后台扫库把下载文件收进曲目表的步长与步数（合计约 4.5s，
/// 与下载收尾 `backfill_after_download` 的等待同一量级）。
const LOCAL_INDEX_WAIT_STEP: Duration = Duration::from_millis(150);
const LOCAL_INDEX_WAIT_STEPS: u32 = 30;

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
        self.local_for_online_pair(&t.online_source, &t.online_id)
    }

    /// 同 [`Self::local_for_online`]，但按在线身份（source + id）直接查，不要求
    /// 调用方手里已经有一条带 `online_source/online_id` 的 Track——
    /// `/api/online/local` 与 `/api/online/preview` 拿到的只有 source + id。
    pub fn local_for_online_pair(&self, source: &str, id: &str) -> Option<Track> {
        let source = source.trim();
        let id = id.trim();
        if source.is_empty() || id.is_empty() {
            return None;
        }
        if let Some(local) = self.db.local_track_for_online(source, id) {
            if !local.path.trim().is_empty() && Path::new(&local.path).is_file() {
                return Some(local);
            }
        }
        self.db
            .visible_tracks()
            .into_iter()
            .find(|o| {
                o.online_source.eq_ignore_ascii_case(source)
                    && o.online_id == id
                    && !o.path.is_empty()
                    && Path::new(&o.path).is_file()
            })
    }

    /// 在线曲目已下载的本地副本，供 `/api/online/preview` 本地优先出流。
    ///
    /// 与 [`Self::local_for_online_pair`] 的区别只有一处：扫库是后台异步的，
    /// 下载刚进终态时 `online_refs` 已经记下文件路径、曲目表里却还没收进这首，
    /// 这段空窗期用路径临时合成一条「只够出流」的记录（format 从扩展名推），
    /// 不让 `/api/online/preview` 退回 LX 取链。文件已不在时返回 None。
    pub fn local_copy_for_online(&self, source: &str, id: &str) -> Option<Track> {
        if let Some(local) = self.local_for_online_pair(source, id) {
            return self.local_path(&local).map(|_| local);
        }
        let path = self.db.online_ref(source, id)?;
        let pb = PathBuf::from(path.trim());
        if !pb.is_file() {
            return None;
        }
        let mut t = Track::default();
        t.id = format!("online-local:{}:{}", source.trim(), id.trim());
        t.title = pb
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        t.format = pb
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        t.path = path.trim().to_string();
        Some(t)
    }

    /// `/api/online/local` 用：等后台扫库把已下载文件收进曲目表后返回完整本地 Track。
    ///
    /// 下载终态先写 `online_refs` 再异步扫库；映射已存在但曲目还没入库时最多等
    /// [`LOCAL_INDEX_WAIT_STEPS`] × [`LOCAL_INDEX_WAIT_STEP`]（合计约 4.5s），
    /// 入库即返回。从没下载过（没有映射）立刻返回 None，不白等。
    pub async fn local_track_for_online_ready(&self, source: &str, id: &str) -> Option<Track> {
        if let Some(local) = self.local_for_online_pair(source, id) {
            return Some(local);
        }
        if self.db.online_ref(source, id).is_none() {
            return None;
        }
        for _ in 0..LOCAL_INDEX_WAIT_STEPS {
            tokio::time::sleep(LOCAL_INDEX_WAIT_STEP).await;
            if let Some(local) = self.local_for_online_pair(source, id) {
                return Some(local);
            }
        }
        None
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
            if !opts.raw {
                if !want_format.is_empty()
                    && want_format != track.format.to_ascii_lowercase()
                    && ffmpeg
                {
                    return self
                        .transcode_with_opts(&path, &want_format, &opts.bitrate, opts)
                        .await;
                }
                if !opts.download
                    && ffmpeg
                    && !web_playable(&track.format)
                    && want_format.is_empty()
                {
                    let target = self.playback_format();
                    return self
                        .transcode_with_opts(&path, &target, &opts.bitrate, opts)
                        .await;
                }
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
        let mime = crate::util::mime_for_ext(&track.format);
        self.serve_file_with_mime(path, track, opts, &mime).await
    }

    async fn serve_file_with_mime(
        &self,
        path: &Path,
        track: &Track,
        opts: &StreamOpts,
        mime: &str,
    ) -> Result<Response, StreamError> {
        let meta = tokio::fs::metadata(path)
            .await
            .map_err(|_| StreamError::Unreadable)?;
        let len = meta.len();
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
        // 64KB 一帧：4KB 小包在高延迟/反代链路下吞吐和抖动都差，手机端听无损
        // 会出现周期性供不上数据；加大帧只多占几十 KB 内存。
        let stream = ReaderStream::with_capacity(reader, 64 * 1024);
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
        self.transcode_with_opts(path, format, bitrate, &StreamOpts::default())
            .await
    }

    /// 带 Range/HEAD 选项的转码入口：命中磁盘缓存时直接按本地文件响应（支持 206），
    /// 未命中则启动 ffmpeg，边转边发同时写缓存，正常结束才原子换入。
    async fn transcode_with_opts(
        &self,
        path: &Path,
        format: &str,
        bitrate: &str,
        opts: &StreamOpts,
    ) -> Result<Response, StreamError> {
        let (codec, mime, container) = codec_for(format).ok_or(StreamError::BadFormat)?;
        let bitrate = if bitrate.trim().is_empty() {
            self.db.settings().transcode_bitrate
        } else {
            bitrate.trim().to_string()
        };
        let cache_paths = self
            .transcode_cache_paths(path, format, &bitrate, &codec, container)
            .await;
        if let Some((target, _)) = &cache_paths {
            if tokio::fs::metadata(target)
                .await
                .map(|m| m.is_file())
                .unwrap_or(false)
            {
                let mut cached = Track::default();
                cached.path = format!("transcode.{container}");
                cached.title = "转码".to_string();
                if let Ok(resp) = self
                    .serve_file_with_mime(target, &cached, opts, mime)
                    .await
                {
                    return Ok(resp);
                }
                // 缓存刚被清理或读取失败：继续走 ffmpeg 重新生成。
            }
        }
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
        let (cancel_tx, mut cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let (tx, rx) =
            tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(8);
        let cache_dir = self.cfg.transcode_cache_dir.clone();
        let cache_max = self.cfg.transcode_cache_max_bytes;
        // 单个任务同时负责：读 ffmpeg stdout → 转发响应 → 写缓存临时文件 →
        // 取消时 kill 并回收。客户端断开时 mpsc 发送失败，同样会 kill 并清掉半截缓存。
        tokio::spawn(async move {
            let _permit = permit;
            let (tmp_path, target_path) = match cache_paths {
                Some((target, tmp)) => (Some(tmp), Some(target)),
                None => (None, None),
            };
            let mut cache_file = match &tmp_path {
                Some(p) => tokio::fs::File::create(p).await.ok(),
                None => None,
            };
            let mut reader = ReaderStream::with_capacity(stdout, 64 * 1024);
            let mut canceled = false;
            loop {
                tokio::select! {
                    _ = &mut cancel_rx => {
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        canceled = true;
                        break;
                    }
                    chunk = reader.next() => {
                        match chunk {
                            Some(Ok(bytes)) => {
                                if let Some(file) = cache_file.as_mut() {
                                    if let Err(e) = file.write_all(&bytes).await {
                                        tracing::warn!("[transcode] 缓存写入失败，降级直通: {e}");
                                        cache_file = None;
                                        if let Some(p) = &tmp_path {
                                            let _ = tokio::fs::remove_file(p).await;
                                        }
                                    }
                                }
                                if tx.send(Ok(bytes)).await.is_err() {
                                    let _ = child.start_kill();
                                    let _ = child.wait().await;
                                    canceled = true;
                                    break;
                                }
                            }
                            Some(Err(e)) => {
                                let _ = tx.send(Err(e)).await;
                                let _ = child.start_kill();
                                let _ = child.wait().await;
                                canceled = true;
                                break;
                            }
                            None => break,
                        }
                    }
                }
            }
            if canceled {
                drop(cache_file);
                if let Some(p) = &tmp_path {
                    let _ = tokio::fs::remove_file(p).await;
                }
            } else if let Some(mut file) = cache_file {
                let _ = file.flush().await;
                let _ = file.sync_all().await;
                drop(file);
                let ok = matches!(child.wait().await, Ok(status) if status.success());
                if ok {
                    if let (Some(tmp), Some(target)) = (&tmp_path, &target_path) {
                        if tokio::fs::rename(tmp, target).await.is_ok() {
                            Playback::prune_transcode_cache(&cache_dir, cache_max);
                        } else {
                            let _ = tokio::fs::remove_file(tmp).await;
                        }
                    }
                } else if let Some(p) = &tmp_path {
                    let _ = tokio::fs::remove_file(p).await;
                }
            } else {
                let _ = child.wait().await;
            }
            running.fetch_sub(1, Ordering::Relaxed);
        });
        // 64 KiB 读块与本地文件流对齐，减少转码管道的系统调用与唤醒次数。
        let guard = CancelOnDrop(Some(cancel_tx));
        let body_stream = stream::unfold((rx, guard), |(mut rx, guard)| async move {
            rx.recv().await.map(|item| (item, (rx, guard)))
        });
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from_stream(body_stream))
            .map_err(|_| StreamError::Unreadable)
    }

    /// 计算缓存目标 `<cache>/<sha1>.<container>` 与临时文件 `.tmp`。
    /// 键包含源文件路径/大小/mtime、目标格式/码率、编码器/封装及 ffmpeg 路径，
    /// 源文件替换或转码参数变化都会自然换键，无需手工失效。
    async fn transcode_cache_paths(
        &self,
        path: &Path,
        format: &str,
        bitrate: &str,
        codec: &str,
        container: &str,
    ) -> Option<(PathBuf, PathBuf)> {
        let dir = &self.cfg.transcode_cache_dir;
        if dir.as_os_str().is_empty() || self.cfg.transcode_cache_max_bytes == 0 {
            return None;
        }
        let meta = tokio::fs::metadata(path).await.ok()?;
        let (secs, nanos) = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| (d.as_secs(), d.subsec_nanos()))
            .unwrap_or((0, 0));
        let mut h = Sha1::new();
        h.update(path.to_string_lossy().as_bytes());
        h.update([0]);
        h.update(meta.len().to_le_bytes());
        h.update(secs.to_le_bytes());
        h.update(nanos.to_le_bytes());
        h.update(format.as_bytes());
        h.update([0]);
        h.update(bitrate.as_bytes());
        h.update([0]);
        h.update(codec.as_bytes());
        h.update([0]);
        h.update(container.as_bytes());
        h.update([0]);
        h.update(self.cfg.ffmpeg.as_bytes());
        let key = hex::encode(h.finalize());
        tokio::fs::create_dir_all(dir).await.ok()?;
        let target = dir.join(format!("{key}.{container}"));
        let tmp = dir.join(format!(
            "{key}.{container}.{}.{}.tmp",
            std::process::id(),
            CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        Some((target, tmp))
    }

    /// 按 mtime 从旧到新淘汰，把缓存目录压回上限以内；失败只忽略（缓存是加速项）。
    fn prune_transcode_cache(dir: &Path, max_bytes: u64) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
        let mut total = 0u64;
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("tmp") {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            total = total.saturating_add(meta.len());
            entries.push((
                p,
                meta.len(),
                meta.modified().unwrap_or(UNIX_EPOCH),
            ));
        }
        if total <= max_bytes {
            return;
        }
        entries.sort_by_key(|(_, _, modified)| *modified);
        for (p, len, _) in entries {
            if total <= max_bytes {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                total = total.saturating_sub(len);
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use tingyu_core::Db;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-playback-{tag}-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    fn local_track(id: &str, path: &str) -> Track {
        Track {
            id: id.to_string(),
            path: path.to_string(),
            title: "晴天".to_string(),
            artist: "周杰伦".to_string(),
            album: "叶惠美".to_string(),
            duration: 269,
            bitrate: 320000,
            sample_rate: 44100,
            channels: 2,
            bits_per_sample: 16,
            format: "flac".to_string(),
            size: 8,
            ..Default::default()
        }
    }

    /// 队列里还留着的虚拟在线曲目（`online:<source>:<id>`，`path` 为空）。
    fn virtual_track(source: &str, id: &str) -> Track {
        Track {
            id: format!("online:{source}:{id}"),
            title: "晴天".to_string(),
            artist: "周杰伦".to_string(),
            duration: 269,
            online_source: source.to_string(),
            online_id: id.to_string(),
            ..Default::default()
        }
    }

    fn playback(db: Arc<Db>) -> Playback {
        Playback::new(db, PlaybackConfig::default())
    }

    /// 回归（用户反馈 2）：下载完成（曲目入库 + `online_refs` 记下来源映射）后，
    /// 同一在线曲目再点播必须解析成已下载的本地 track，音频流从本地文件出，
    /// `/api/online/local` 背后的解析函数返回完整本地 Track（含本地参数）。
    /// 这里不配任何在线源：任何一步退回取 LX 直链都会直接失败。
    #[tokio::test]
    async fn downloaded_online_track_plays_from_local_copy() {
        let dir = tmp_dir("local-first");
        let file = dir.join("晴天.flac");
        let bytes = b"LOCAL-FLAC-BYTES-0123456789".to_vec();
        std::fs::write(&file, &bytes).expect("写本地音频文件");
        let path = file.to_string_lossy().to_string();

        let db = Arc::new(Db::open(dir.join("data")).expect("打开曲库"));
        db.upsert_track(local_track("local-1", &path));
        // 下载任务终态做的那一步：online_refs[(source,id)] = 本地文件路径。
        assert!(db.set_online_ref("kugou", "hash-abc", &path));
        let play = playback(db);
        let v = virtual_track("kugou", "hash-abc");

        // 1) 播放器手里仍是虚拟在线曲目：stream 必须落到本地文件。
        let resolved = play.local_for_online(&v).expect("应命中本地副本");
        assert_eq!(resolved.id, "local-1", "命中的应是本地 track");
        assert_eq!(resolved.path, path);
        assert_eq!(
            play.local_for_online_pair("kugou", "hash-abc").map(|t| t.id),
            Some("local-1".to_string()),
            "按 source+id 查（/api/online/local）也要命中"
        );
        let resp = play
            .stream(&v, &StreamOpts::default())
            .await
            .expect("虚拟在线曲目应能从本地文件出流");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|x| x.to_str().ok()),
            Some("audio/flac")
        );
        let body = resp.into_body().collect().await.expect("读流").to_bytes();
        assert_eq!(body.as_ref(), bytes.as_slice(), "返回的应是本地文件字节");

        // 2) 没下载过的曲目照旧不命中（留给在线取链）。
        assert!(play.local_for_online_pair("kugou", "other").is_none());
        assert!(play.local_for_online(&virtual_track("kugou", "other")).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 下载刚进终态的空窗期：`online_refs` 已写、异步扫库还没把文件收进曲目表。
    /// 这段窗口里 `/api/online/preview` 的本地优先仍要能出流（合成临时曲目），
    /// `/api/online/local` 背后的解析函数会等扫库入库后返回完整本地 Track。
    #[tokio::test]
    async fn local_resolution_survives_scan_race_window() {
        let dir = tmp_dir("race");
        let file = dir.join("晴天.flac");
        let bytes = b"RACE-WINDOW-BYTES".to_vec();
        std::fs::write(&file, &bytes).expect("写本地音频文件");
        let path = file.to_string_lossy().to_string();

        let db = Arc::new(Db::open(dir.join("data")).expect("打开曲库"));
        assert!(db.set_online_ref("kugou", "race-1", &path));
        let play = playback(db.clone());

        // 曲目还没入库：完整本地 Track 查不到，但出流仍可走本地文件。
        assert!(play.local_for_online_pair("kugou", "race-1").is_none());
        let copy = play
            .local_copy_for_online("kugou", "race-1")
            .expect("空窗期也应命中本地文件");
        assert_eq!(copy.path, path);
        assert_eq!(copy.format, "flac");
        let resp = play
            .stream(&copy, &StreamOpts::default())
            .await
            .expect("空窗期应能从本地文件出流");
        let body = resp.into_body().collect().await.expect("读流").to_bytes();
        assert_eq!(body.as_ref(), bytes.as_slice());

        // 扫库稍后把文件收进曲目表（用 200ms 后 upsert 模拟）。
        let db2 = db.clone();
        let path2 = path.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            db2.upsert_track(local_track("local-race", &path2));
        });
        let got = play
            .local_track_for_online_ready("kugou", "race-1")
            .await
            .expect("扫库入库后应返回完整本地 Track");
        assert_eq!(got.id, "local-race");
        assert_eq!(got.format, "flac");
        assert_eq!(got.bitrate, 320000);

        // 从没下载过的：立刻 None，不白等扫库观察窗。
        let t0 = std::time::Instant::now();
        assert!(play
            .local_track_for_online_ready("kugou", "never")
            .await
            .is_none());
        assert!(t0.elapsed() < Duration::from_secs(1), "没有映射不应等待扫库");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 浏览器端解码（ape/wma 等）拉原始流时带 `raw=1`：即使服务端有 ffmpeg，
    /// 也必须跳过转码直接返回原文件字节。
    #[tokio::test]
    async fn raw_stream_skips_server_transcode() {
        let dir = tmp_dir("raw");
        let file = dir.join("raw.ape");
        let bytes = b"RAW-APE-BYTES-0123456789".to_vec();
        std::fs::write(&file, &bytes).expect("写本地音频文件");
        let path = file.to_string_lossy().to_string();
        let fake_ffmpeg = dir.join("ffmpeg");
        std::fs::write(&fake_ffmpeg, b"#!/bin/sh\nexit 1\n").expect("写假 ffmpeg");
        let db = Arc::new(Db::open(dir.join("data")).expect("打开曲库"));
        let mut t = local_track("local-raw", &path);
        t.format = "ape".to_string();
        db.upsert_track(t.clone());
        let play = Playback::new(
            db,
            PlaybackConfig {
                ffmpeg: fake_ffmpeg.to_string_lossy().to_string(),
                ..Default::default()
            },
        );
        assert!(play.ffmpeg_available(), "假 ffmpeg 文件存在即视为可用");
        let resp = play
            .stream(
                &t,
                &StreamOpts {
                    raw: true,
                    ..Default::default()
                },
            )
            .await
            .expect("raw=1 应直接出原始文件");
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.expect("读流").to_bytes();
        assert_eq!(body.as_ref(), bytes.as_slice());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 客户端断开转码流后：必须主动 kill ffmpeg，并立即释放并发 permit。
    #[tokio::test]
    async fn dropping_transcode_body_kills_ffmpeg_and_releases_slot() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tmp_dir("cancel");
        let input = dir.join("input.flac");
        std::fs::write(&input, b"fake-audio").expect("写输入");
        let fake_ffmpeg = dir.join("ffmpeg");
        std::fs::write(&fake_ffmpeg, b"#!/bin/sh\nexec sleep 30\n").expect("写假 ffmpeg");
        std::fs::set_permissions(&fake_ffmpeg, std::fs::Permissions::from_mode(0o755))
            .expect("设可执行");
        let db = Arc::new(Db::open(dir.join("data")).expect("打开曲库"));
        let play = Playback::new(
            db,
            PlaybackConfig {
                ffmpeg: fake_ffmpeg.to_string_lossy().to_string(),
                transcode_max: 1,
                ..Default::default()
            },
        );

        let resp = play
            .transcode(&input, "mp3", "128k")
            .await
            .expect("应启动转码进程");
        assert_eq!(play.running.load(Ordering::Relaxed), 1);
        drop(resp);

        let mut released = false;
        for _ in 0..100 {
            if play.running.load(Ordering::Relaxed) == 0 {
                released = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(released, "断开后 2 秒内应回收转码进程");
        assert!(
            play.slots.clone().try_acquire_owned().is_ok(),
            "断开后并发 permit 必须释放"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 转码结果落盘复用：第二次请求（带 Range）不再启动 ffmpeg，直接按本地文件 206 返回。
    #[tokio::test]
    async fn transcode_cache_is_reused_with_range_without_spawning_ffmpeg() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tmp_dir("cache-reuse");
        let input = dir.join("song.flac");
        std::fs::write(&input, b"fake-audio").expect("写输入");
        let runs = dir.join("runs.log");
        let fake_ffmpeg = dir.join("ffmpeg");
        let script = format!(
            "#!/bin/sh\necho run >> '{}'\nprintf 'CACHED-AUDIO-BYTES-0123456789'\n",
            runs.to_string_lossy()
        );
        std::fs::write(&fake_ffmpeg, script).expect("写假 ffmpeg");
        std::fs::set_permissions(&fake_ffmpeg, std::fs::Permissions::from_mode(0o755))
            .expect("设可执行");
        let db = Arc::new(Db::open(dir.join("data")).expect("打开曲库"));
        let input_path = input.to_string_lossy().to_string();
        let mut t = local_track("cache-track", &input_path);
        t.format = "flac".to_string();
        db.upsert_track(t.clone());
        let play = Playback::new(
            db,
            PlaybackConfig {
                ffmpeg: fake_ffmpeg.to_string_lossy().to_string(),
                transcode_max: 1,
                transcode_cache_dir: dir.join("cache"),
                transcode_cache_max_bytes: 1024 * 1024,
                ..Default::default()
            },
        );
        let opts = StreamOpts {
            format: "mp3".into(),
            bitrate: "128k".into(),
            ..Default::default()
        };
        let resp = play.stream(&t, &opts).await.expect("首次应转码");
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.expect("读流").to_bytes();
        assert_eq!(body.as_ref(), b"CACHED-AUDIO-BYTES-0123456789");
        assert_eq!(
            std::fs::read_to_string(&runs).unwrap().lines().count(),
            1,
            "首次应只启动一次 ffmpeg"
        );

        let opts_range = StreamOpts {
            format: "mp3".into(),
            bitrate: "128k".into(),
            range: "bytes=2-7".into(),
            ..Default::default()
        };
        let resp2 = play.stream(&t, &opts_range).await.expect("缓存命中");
        assert_eq!(resp2.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp2
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 2-7/29")
        );
        let body2 = resp2.into_body().collect().await.expect("读流").to_bytes();
        assert_eq!(body2.as_ref(), b"CHED-A");
        assert_eq!(
            std::fs::read_to_string(&runs).unwrap().lines().count(),
            1,
            "缓存命中不应再启动 ffmpeg"
        );

        let opts_head = StreamOpts {
            format: "mp3".into(),
            bitrate: "128k".into(),
            head_only: true,
            ..Default::default()
        };
        let resp3 = play.stream(&t, &opts_head).await.expect("缓存 HEAD");
        assert_eq!(resp3.status(), StatusCode::OK);
        assert_eq!(
            resp3
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("29")
        );
        assert_eq!(
            std::fs::read_to_string(&runs).unwrap().lines().count(),
            1,
            "HEAD 也不应启动 ffmpeg"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 映射还在但本地文件已被删/移走：不能把人送去 404，两处解析都要回落（None），
    /// 让调用方退回在线取链。
    #[tokio::test]
    async fn missing_local_file_falls_back_to_online() {
        let dir = tmp_dir("missing");
        let file = dir.join("gone.mp3");
        std::fs::write(&file, b"x").expect("写文件");
        let path = file.to_string_lossy().to_string();
        let db = Arc::new(Db::open(dir.join("data")).expect("打开曲库"));
        db.upsert_track(local_track("local-gone", &path));
        assert!(db.set_online_ref("kugou", "gone-1", &path));
        std::fs::remove_file(&file).expect("删文件");
        let play = playback(db);
        assert!(play.local_for_online_pair("kugou", "gone-1").is_none());
        assert!(play.local_copy_for_online("kugou", "gone-1").is_none());
        assert!(play
            .local_for_online(&virtual_track("kugou", "gone-1"))
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
