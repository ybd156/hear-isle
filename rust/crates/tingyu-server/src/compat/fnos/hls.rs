//! `GET /track/hls/{guid}/{file}` —— 标准音质（转码 + HLS）分片服务。
//!
//! 飞牛 App 选「标准」时会 `POST track/transcode` 拿 ready，然后反复请求
//! `preset.m3u8` 与分片，播放期间每 10 秒心跳、切歌发 quit。Go 侧
//! （`compat_hls.go`）用 ffmpeg 现场切 fMP4 分片，会话 90 秒无心跳回收。
//!
//! 这里的会话是**按需自建**的：第一次请求 `preset.m3u8` 时把整曲切成
//! `<data>/hls/<key>/` 下的 fMP4 分片（`-hls_playlist_type event`，播完为止），
//! 后面所有请求直接读文件。比 Go「先 transcode 再 hls」少一次往返，但语义相同：
//! 没会话、ffmpeg 不可用、曲目没本地文件，都回 Go 的同一句
//! `转码会话不存在，请重新请求 transcode`。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use std::sync::{Arc, OnceLock};

use super::{envelope, require};
use crate::state::AppState;

/// 无心跳多久回收（Go `hlsIdleTTL`）。
const IDLE_TTL: Duration = Duration::from_secs(90);

/// 一次转码会话的参数（Go `compatTranscode` 归一化后的三元组）。
///
/// Go 把会话 key 写成 `guid|codec|bitrate|channel`（`tingyu/compat.go:2261`），
/// 同一曲目理论上可以有多个变体；但 `track/hls` 只按 `guid|` 前缀找
/// （`compat.go:2340-2346`，客户端不回传这些参数），所以**对客户端可见的语义
/// 是「一个 guid 一份会话」**。这里就按 guid 建一份，参数变了就重建，
/// 行为等价又不会为同一首歌起一堆并行 ffmpeg。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// `aac` 或 `opus`。
    pub codec: String,
    /// kbps（Go 归一化后的值：64..320，且有损源不超过源码率）。
    pub bitrate: i32,
    /// 1 或 2。
    pub channel: i32,
}

impl Options {
    /// Go `parseKbps`（`tingyu/compat.go`，紧邻 `isLossyFormat`）：去掉尾部 `k`，
    /// 非正数回落 192。
    pub fn parse_kbps(raw: &str) -> i32 {
        let lower = raw.trim().to_ascii_lowercase();
        let trimmed = lower.strip_suffix('k').unwrap_or(&lower).trim();
        match trimmed.parse::<i32>() {
            Ok(n) if n > 0 => n,
            _ => 192,
        }
    }

    /// Go `compatTranscode` 的默认口径（`compat.go:2350` 的 HLS 兜底也用它）：
    /// aac + 设置里的码率 + 双声道。
    pub fn go_default(st: &AppState) -> Options {
        let kbps = Options::parse_kbps(&st.db.settings().transcode_bitrate).clamp(64, 320);
        Options {
            codec: "aac".to_string(),
            bitrate: kbps,
            channel: 2,
        }
    }

    /// ffmpeg 的编码器与采样率（Go `compat.go:2256-2259`）。
    fn encoder(&self) -> (&'static str, &'static str) {
        if self.codec == "opus" {
            ("libopus", "48000")
        } else {
            ("aac", "44100")
        }
    }
}

struct Hls {
    dir: PathBuf,
    /// 建会话时用的参数；参数变了要重建（见 [`Options`] 注释）。
    opts: Options,
    /// ffmpeg 子进程。`None` 表示进程已退出（分片已切完或失败）。
    child: Option<tokio::process::Child>,
    last_beat: Instant,
}

static SESSIONS: OnceLock<Mutex<HashMap<String, Hls>>> = OnceLock::new();

fn sessions() -> &'static Mutex<HashMap<String, Hls>> {
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn session_key(st: &AppState, guid: &str) -> String {
    // 带上数据目录：同一个进程里挂两套数据目录（测试）时不能串会话。
    format!("{}\u{0}{}", st.data_dir().to_string_lossy(), guid)
}

fn mime_of(file: &str) -> (&'static str, &'static str) {
    let lower = file.to_ascii_lowercase();
    if lower.ends_with(".m3u8") {
        ("application/vnd.apple.mpegurl", "no-store")
    } else if lower.ends_with(".m4s") {
        ("video/iso.segment", "public, max-age=3600")
    } else if lower.ends_with(".mp4") {
        ("video/mp4", "public, max-age=3600")
    } else {
        ("application/octet-stream", "no-store")
    }
}

/// 回收无心跳会话：杀进程、删目录。
async fn sweep() {
    let expired: Vec<Hls> = {
        let Ok(mut map) = sessions().lock() else {
            return;
        };
        let keys: Vec<String> = map
            .iter()
            .filter(|(_, s)| s.last_beat.elapsed() > IDLE_TTL)
            .map(|(k, _)| k.clone())
            .collect();
        keys.into_iter().filter_map(|k| map.remove(&k)).collect()
    };
    for mut s in expired {
        if let Some(child) = s.child.as_mut() {
            let _ = child.kill().await;
        }
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}

/// 找**已在跑**的会话目录，并顺手续期（Go `compatHLS` 里 `s.lastBeat = time.Now()`）。
///
/// Go 只认已经在跑的会话：没会话就回「转码会话不存在，请重新请求 transcode」，
/// 不会因为一次 HLS 请求就凭空起 ffmpeg（那会把 404 变成隐藏的建会话入口）。
fn active_dir(st: &AppState, guid: &str) -> Option<PathBuf> {
    let key = session_key(st, guid);
    let Ok(mut map) = sessions().lock() else {
        return None;
    };
    let s = map.get_mut(&key)?;
    s.last_beat = std::time::Instant::now();
    Some(s.dir.clone())
}

/// 拿（或建）分片目录；建的时候等 `preset.m3u8` 出现，最多 8 秒（Go `hlsReadyWait`）。
///
/// 返回 `Some(dir)` = 播放列表已就绪（Go 的 `status:"ready"`），`None` = 会话建不出来
/// 或超时未就绪（Go 的 `status:"processing"` / 转码失败）。
pub async fn ensure(st: &AppState, guid: &str, src: &Path, opts: Options) -> Option<PathBuf> {
    let key = session_key(st, guid);
    let playlist = |dir: &Path| dir.join("preset.m3u8");

    // 注意：`MutexGuard` 不能跨 `.await`（future 就不是 Send，axum 直接拒收 handler），
    // 所以这里先把目录/待回收会话拿出来、放开锁，再去等播放列表。
    let (hit, stale): (Option<PathBuf>, Option<Hls>) = {
        let Ok(mut map) = sessions().lock() else {
            return None;
        };
        match map.get(&key).map(|s| s.opts == opts) {
            Some(true) => {
                let s = map.get_mut(&key).expect("刚查过存在");
                s.last_beat = Instant::now();
                (Some(s.dir.clone()), None)
            }
            // 参数变了：摘掉旧会话，下面按新参数重建（Go 此时会另建一个变体）。
            Some(false) => (None, map.remove(&key)),
            None => (None, None),
        }
    };
    if let Some(mut old) = stale {
        if let Some(child) = old.child.as_mut() {
            let _ = child.kill().await;
        }
        let _ = std::fs::remove_dir_all(&old.dir);
    }
    if let Some(dir) = hit {
        // 目录在但播放列表还没出来（ffmpeg 还在切第一段）：接着等它。
        return wait_for_playlist(&dir).await.then_some(dir);
    }

    if !st.play.ffmpeg_available() {
        return None;
    }
    let dir = st.data_dir().join("hls").join(sanitize(guid));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).ok()?;
    let seg = dir.join("seg_%03d.m4s");
    let out = playlist(&dir);
    let (encoder, rate) = opts.encoder();
    let child = tokio::process::Command::new(st.play.ffmpeg_path())
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-nostdin")
        .arg("-i")
        .arg(src)
        .arg("-vn")
        .arg("-c:a")
        .arg(encoder)
        .arg("-b:a")
        .arg(format!("{}k", opts.bitrate))
        .arg("-ac")
        .arg(opts.channel.to_string())
        .arg("-ar")
        .arg(rate)
        .arg("-f")
        .arg("hls")
        .arg("-hls_time")
        // Go 用 10 秒一段（`compat.go:2292`）；段长只影响首屏延迟，对齐免得播放器
        // 拿到的清单和 Go 版行为不一致。
        .arg("10")
        .arg("-hls_playlist_type")
        .arg("event")
        .arg("-hls_segment_type")
        .arg("fmp4")
        .arg("-hls_fmp4_init_filename")
        // 相对名：ffmpeg 会**原样**写进 `#EXT-X-MAP:URI`，给绝对路径会把
        // `D:\...\init.mp4` 漏给播放器。落盘位置靠下面的 `current_dir(dir)` 控制。
        .arg("init.mp4")
        .arg("-hls_segment_filename")
        .arg(&seg)
        .arg(&out)
        // ffmpeg 的 init 段名相对**工作目录**解析（不是相对清单），不切工作目录就会
        // 写到进程 CWD：所有会话共用一份，且 `/track/hls/<guid>/init.mp4` 读不到。
        .current_dir(&dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    if let Ok(mut map) = sessions().lock() {
        map.insert(
            key,
            Hls {
                dir: dir.clone(),
                opts,
                child: Some(child),
                last_beat: Instant::now(),
            },
        );
    }
    wait_for_playlist(&dir).await.then_some(dir)
}

async fn wait_for_playlist(dir: &Path) -> bool {
    let out = dir.join("preset.m3u8");
    for _ in 0..40 {
        if out.exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    out.exists()
}

fn sanitize(guid: &str) -> String {
    let s: String = guid
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if s.is_empty() {
        "track".to_string()
    } else {
        s
    }
}

/// `GET /track/hls/{guid}/{file}`。
pub async fn hls(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath((guid, file)): AxumPath<(String, String)>,
) -> Response {
    let Ok(_who) = require(&st, &headers) else {
        return envelope::unauthorized();
    };
    if file.contains("..") || file.contains('/') || file.contains('\\') {
        return envelope::bad_param("文件名非法");
    }
    sweep().await;
    let Some(dir) = active_dir(&st, &guid) else {
        return envelope::fail(
            envelope::CODE_NOT_FOUND,
            "转码会话不存在，请重新请求 transcode",
        );
    };
    let path = dir.join(&file);
    let Ok(data) = std::fs::read(&path) else {
        return envelope::fail(envelope::CODE_NOT_FOUND, "分片不存在");
    };
    hls_reply(&file, data)
}

/// 分片 / 播放列表的响应（拆出来是为了能单测头部，不必起会话）。
fn hls_reply(file: &str, data: Vec<u8>) -> Response {
    let (ctype, cache) = mime_of(file);
    let len = data.len();
    let mut resp = (StatusCode::OK, data).into_response();
    if let Ok(v) = HeaderValue::from_str(ctype) {
        resp.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    if let Ok(v) = HeaderValue::from_str(cache) {
        resp.headers_mut().insert(header::CACHE_CONTROL, v);
    }
    resp.headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from(len as u64));
    // m3u8 / init.mp4 / seg_*.m4s 都是原字节：声明 nosniff，别让浏览器嗅探
    // （Rust 扩展，Go `compatHLS` 不发此头；t98 入档）。
    envelope::no_sniff(resp)
}

/// 会话回收：供 `transcode/quit` 关掉对应分片目录。
pub async fn stop(guid: &str) {
    let removed: Option<Hls> = {
        let Ok(mut map) = sessions().lock() else {
            return;
        };
        let keys: Vec<String> = map
            .keys()
            .filter(|k| k.rsplit('\u{0}').next() == Some(guid))
            .cloned()
            .collect();
        keys.into_iter().next().and_then(|k| map.remove(&k))
    };
    if let Some(mut s) = removed {
        if let Some(child) = s.child.as_mut() {
            let _ = child.kill().await;
        }
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}

/// 心跳续期：把该 guid 的 HLS 会话 `last_beat` 推到当下。
///
/// Go `compatTranscodeHeartbeat`（`tingyu/compat.go:2383-2397`）就是遍历会话按
/// `guid|` 前缀续期，**不管有没有会话都回 `{ok:true}`**；返回值只用于日志。
pub fn beat(st: &AppState, guid: &str) -> bool {
    let Ok(mut map) = sessions().lock() else {
        return false;
    };
    let prefix = format!("{}\u{0}", st.data_dir().to_string_lossy());
    let target = guid.trim();
    let mut hit = false;
    for (key, s) in map.iter_mut() {
        if key.strip_prefix(&prefix).map(|g| g == target).unwrap_or(false) {
            s.last_beat = Instant::now();
            hit = true;
        }
    }
    hit
}

/// 会话摘要（调试用，不对外暴露）。
#[allow(dead_code)]
pub fn session_count() -> usize {
    sessions().lock().map(|m| m.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragment_mimes_match_go() {
        // 这三个 MIME 是 App 播放器判断「能不能放」的依据，错一个就黑屏。
        assert_eq!(mime_of("preset.m3u8").0, "application/vnd.apple.mpegurl");
        assert_eq!(mime_of("preset.m3u8").1, "no-store");
        assert_eq!(mime_of("seg_001.m4s").0, "video/iso.segment");
        assert_eq!(mime_of("init.mp4").0, "video/mp4");
        assert_eq!(mime_of("..%2fescape").0, "application/octet-stream");
    }

    /// t98：m3u8 / init.mp4 / 分片都是原字节，必须带 nosniff。
    #[test]
    fn hls_reply_carries_nosniff_for_playlist_and_segments() {
        for f in ["preset.m3u8", "init.mp4", "seg_00001.m4s"] {
            let resp = hls_reply(f, b"data".to_vec());
            assert_eq!(
                resp.headers()
                    .get(header::HeaderName::from_static("x-content-type-options"))
                    .map(|v| v.to_str().unwrap()),
                Some("nosniff"),
                "{f} 缺 nosniff"
            );
        }
    }

    #[test]
    fn sanitize_never_escapes_the_hls_root() {
        assert_eq!(sanitize("abc-123_XYZ"), "abc-123_XYZ");
        // `../..` 每个非法字符各换一个 `_`：`..` + `/` + `..` + `/` = 6 个下划线。
        assert_eq!(sanitize("../../etc/passwd"), "______etc_passwd");
        assert!(!sanitize("../..").contains('/'));
        assert_eq!(sanitize(""), "track");
    }

    #[test]
    fn parse_kbps_matches_go() {
        // Go `parseKbps`：小写去空白 → 去尾部 `k` → Atoi，非正数回落 192。
        assert_eq!(Options::parse_kbps("192k"), 192);
        assert_eq!(Options::parse_kbps(" 320K "), 320);
        assert_eq!(Options::parse_kbps("128"), 128);
        assert_eq!(Options::parse_kbps("64k"), 64);
        assert_eq!(Options::parse_kbps(""), 192);
        assert_eq!(Options::parse_kbps("abc"), 192);
        assert_eq!(Options::parse_kbps("0"), 192);
        assert_eq!(Options::parse_kbps("-64k"), 192);
    }

    #[test]
    fn encoder_mapping_matches_go() {
        // Go `compat.go:2256-2259`：只有 opus 走 libopus/48000，其余统一 aac/44100。
        let opus = Options { codec: "opus".into(), bitrate: 128, channel: 2 };
        assert_eq!(opus.encoder(), ("libopus", "48000"));
        let aac = Options { codec: "aac".into(), bitrate: 128, channel: 2 };
        assert_eq!(aac.encoder(), ("aac", "44100"));
        let mp3 = Options { codec: "mp3".into(), ..aac.clone() };
        assert_eq!(mp3.encoder(), ("aac", "44100"));
    }
}
