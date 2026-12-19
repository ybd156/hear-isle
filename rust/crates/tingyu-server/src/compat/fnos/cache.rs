//! 飞牛客户端「听过的歌曲」缓存。
//!
//! 开关 `settings.fnosCachePlayed` 打开后，飞牛 App 播放一首在线虚拟曲目时，
//! 服务端在 302 回源之前顺手把音频文件下载到 `<data>/fnos-cache/`（真实源站最高
//! 音质），下载完成：
//! - 回写曲目在库里的真实技术信息（format / bitrate(kbps) / size / sampleRate /
//!   bitsPerSample / channels），飞牛 App 歌曲信息页与 Web 曲库看到的是真实值；
//! - 之后的 `/track/stream` 直接由本地缓存文件走 Range/206 返回，不再回源。
//!
//! 索引在 `<data>/fnos-cache/index.json`（`id -> CacheEntry`），音频文件按
//! `<track_id>.<ext>` 平铺存放。删除/清空由 Web「飞牛」设置页调用。

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tingyu_core::Track;

use crate::state::AppState;

pub const CACHE_DIR: &str = "fnos-cache";
const INDEX_FILE: &str = "index.json";
/// 单个缓存文件上限（防止异常响应把盘写满）。
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// 低于这个码率（kbps）的缓存/直链视为「试听片段」：不读它、也不落它。
/// 与 LX 取链的码率门槛（默认 64kbps）同口径，避免把 20kbps 的试听 m4a 当整首缓存。
pub(crate) const MIN_CACHE_KBPS: i64 = 64;

/// 码率过低（像试听片段）？0 / 未知不算。
pub(crate) fn looks_like_preview(kbps: i64) -> bool {
    kbps > 0 && kbps < MIN_CACHE_KBPS
}
/// 下载总超时。
const DOWNLOAD_TIMEOUT_SECS: u64 = 600;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub bitrate_kbps: i64,
    #[serde(default)]
    pub sample_rate: i64,
    #[serde(default)]
    pub bits_per_sample: i64,
    #[serde(default)]
    pub channels: i64,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub duration: i64,
    #[serde(default)]
    pub cover: String,
    #[serde(default)]
    pub cached_at: i64,
}

type Index = BTreeMap<String, CacheEntry>;

static DOWNLOADING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

pub fn cache_dir(st: &AppState) -> PathBuf {
    st.data_dir().join(CACHE_DIR)
}

fn index_path(st: &AppState) -> PathBuf {
    cache_dir(st).join(INDEX_FILE)
}

fn load_index(st: &AppState) -> Index {
    let Ok(txt) = std::fs::read_to_string(index_path(st)) else {
        return Index::new();
    };
    serde_json::from_str::<Index>(&txt).unwrap_or_default()
}

fn save_index(st: &AppState, idx: &Index) {
    let dir = cache_dir(st);
    let _ = std::fs::create_dir_all(&dir);
    let path = index_path(st);
    let Ok(txt) = serde_json::to_string(idx) else {
        return;
    };
    let tmp = dir.join("index.json.part");
    if std::fs::write(&tmp, txt).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// 某首曲目的缓存条目（且文件确实还在）。
pub(super) fn entry_for(st: &AppState, id: &str) -> Option<CacheEntry> {
    let idx = load_index(st);
    let e = idx.get(id)?;
    if cache_dir(st).join(&e.file).is_file() {
        Some(e.clone())
    } else {
        None
    }
}

/// 某首曲目的缓存文件绝对路径。
pub(super) fn cached_path(st: &AppState, id: &str) -> Option<PathBuf> {
    let e = entry_for(st, id)?;
    let p = cache_dir(st).join(&e.file);
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

/// 删掉某首曲目的缓存（旧版本把试听片段当成整首缓存时用来清掉它）。
pub(super) fn evict(st: &AppState, id: &str) {
    let _ = remove_ids(st, &[id.to_string()]);
}

/// 缓存列表（新缓存排前面）。
pub fn list_entries(st: &AppState) -> Vec<CacheEntry> {
    let idx = load_index(st);
    let dir = cache_dir(st);
    let mut out: Vec<CacheEntry> = idx
        .into_values()
        .filter(|e| dir.join(&e.file).is_file())
        .collect();
    out.sort_by(|a, b| b.cached_at.cmp(&a.cached_at));
    out
}

/// 删除指定曲目的缓存，返回 `(删除文件数, 释放字节数)`。
pub fn remove_ids(st: &AppState, ids: &[String]) -> (usize, u64) {
    let mut idx = load_index(st);
    let dir = cache_dir(st);
    let mut files = 0usize;
    let mut freed = 0u64;
    let mut changed = false;
    for id in ids {
        if let Some(e) = idx.remove(id) {
            let p = dir.join(&e.file);
            if let Ok(meta) = std::fs::metadata(&p) {
                if std::fs::remove_file(&p).is_ok() {
                    files += 1;
                    freed += meta.len();
                }
            }
            changed = true;
        }
    }
    if changed {
        save_index(st, &idx);
    }
    (files, freed)
}

/// 清空全部缓存，返回 `(删除文件数, 释放字节数)`。
pub fn clear_all(st: &AppState) -> (usize, u64) {
    let idx = load_index(st);
    let dir = cache_dir(st);
    let mut files = 0usize;
    let mut freed = 0u64;
    for e in idx.values() {
        let p = dir.join(&e.file);
        if let Ok(meta) = std::fs::metadata(&p) {
            if std::fs::remove_file(&p).is_ok() {
                files += 1;
                freed += meta.len();
            }
        }
    }
    // 索引遗漏的孤儿文件 / 残留 .part 一并清掉（不碰 index.json）。
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name == INDEX_FILE {
                continue;
            }
            if let Ok(meta) = ent.metadata() {
                if meta.is_file() && std::fs::remove_file(ent.path()).is_ok() {
                    files += 1;
                    freed += meta.len();
                }
            }
        }
    }
    if index_path(st).is_file() {
        let _ = std::fs::remove_file(index_path(st));
    }
    (files, freed)
}

// ── 下载与探测 ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub(crate) struct Probe {
    pub format: String,
    pub bitrate_kbps: i64,
    pub sample_rate: i64,
    pub bits_per_sample: i64,
    pub channels: i64,
}

fn sniff_format(b: &[u8]) -> &'static str {
    if b.starts_with(b"fLaC") {
        "flac"
    } else if b.len() >= 12 && &b[4..8] == b"ftyp" {
        "m4a"
    } else if b.starts_with(b"OggS") {
        "ogg"
    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WAVE" {
        "wav"
    } else if b.starts_with(b"ID3")
        || (b.len() >= 2 && b[0] == 0xFF && (b[1] & 0xE0) == 0xE0)
    {
        "mp3"
    } else {
        ""
    }
}

fn parse_flac_streaminfo(b: &[u8], p: &mut Probe) {
    if !b.starts_with(b"fLaC") {
        return;
    }
    let mut pos = 4usize;
    while pos + 4 <= b.len() {
        let header = b[pos];
        let is_last = header & 0x80 != 0;
        let btype = header & 0x7F;
        let blen = ((b[pos + 1] as usize) << 16)
            | ((b[pos + 2] as usize) << 8)
            | (b[pos + 3] as usize);
        let start = pos + 4;
        if btype == 0 && blen >= 18 && start + 18 <= b.len() {
            let d = &b[start..start + 18];
            // STREAMINFO: 0..2 min block, 2..4 max block, 4..7 min frame, 7..10 max frame,
            // 10..18: sampleRate(20) channels-1(3) bits-1(5) totalSamples(36)
            let sr = ((d[10] as u32) << 12) | ((d[11] as u32) << 4) | ((d[12] as u32) >> 4);
            let ch = (((d[12] >> 1) & 0x07) as i64) + 1;
            let bps = ((((d[12] & 0x01) as i64) << 4) | ((d[13] >> 4) as i64)) + 1;
            if sr > 0 {
                p.sample_rate = sr as i64;
            }
            p.channels = ch;
            p.bits_per_sample = bps;
            return;
        }
        pos = start.saturating_add(blen);
        if is_last {
            break;
        }
    }
}

fn parse_mp3_frame(b: &[u8], p: &mut Probe) {
    let mut pos = 0usize;
    if b.starts_with(b"ID3") && b.len() >= 10 {
        let sz = ((b[6] as usize & 0x7F) << 21)
            | ((b[7] as usize & 0x7F) << 14)
            | ((b[8] as usize & 0x7F) << 7)
            | (b[9] as usize & 0x7F);
        pos = 10 + sz;
    }
    let end = b.len().saturating_sub(4);
    while pos < end {
        if b[pos] == 0xFF && (b[pos + 1] & 0xE0) == 0xE0 {
            let ver = (b[pos + 1] >> 3) & 0x03; // 3=MPEG1, 2=MPEG2, 0=MPEG2.5
            let layer = (b[pos + 1] >> 1) & 0x03; // 1=Layer III
            let br_idx = ((b[pos + 2] >> 4) & 0x0F) as usize;
            let sr_idx = ((b[pos + 2] >> 2) & 0x03) as usize;
            let ch_mode = (b[pos + 3] >> 6) & 0x03;
            if br_idx == 0 || br_idx == 15 || sr_idx == 3 {
                pos += 1;
                continue;
            }
            let sr_table: [i64; 3] = if ver == 3 {
                [44100, 48000, 32000]
            } else if ver == 2 {
                [22050, 24000, 16000]
            } else {
                [11025, 12000, 8000]
            };
            let br_l3_1: [i64; 16] = [
                0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
            ];
            let br_l3_2: [i64; 16] = [
                0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
            ];
            let kbps = if ver == 3 {
                br_l3_1[br_idx]
            } else {
                br_l3_2[br_idx]
            };
            if layer == 1 && kbps > 0 {
                p.bitrate_kbps = kbps;
            }
            p.sample_rate = sr_table[sr_idx];
            p.channels = if ch_mode == 3 { 1 } else { 2 };
            return;
        }
        pos += 1;
    }
}

/// 用文件头 + 文件大小 + 曲目时长探测真实音频参数（同步，供单测与下载完成后调用）。
pub(crate) fn probe_audio(head: &[u8], total_size: u64, duration_s: i64) -> Probe {
    let sniffed = sniff_format(head);
    let mut p = Probe {
        format: sniffed.to_string(),
        ..Default::default()
    };
    if duration_s > 0 && total_size > 0 {
        p.bitrate_kbps =
            ((total_size as f64 * 8.0) / (duration_s as f64 * 1000.0)).round() as i64;
    }
    match sniffed {
        "flac" => parse_flac_streaminfo(head, &mut p),
        "mp3" => parse_mp3_frame(head, &mut p),
        _ => {}
    }
    p
}

fn ext_for(probe: &Probe, fallback: &str) -> String {
    let f = probe.format.trim().to_ascii_lowercase();
    if !f.is_empty() {
        return f;
    }
    let f = fallback.trim().trim_start_matches('.').to_ascii_lowercase();
    if f.is_empty() {
        "bin".to_string()
    } else {
        f
    }
}

/// 在线曲目准备回源时调用：开关打开且尚未缓存 → 后台下载缓存并回写真实信息。
/// 永远不阻塞调用方（`stream` 的 302 立即返回）。
pub(super) fn spawn_cache(st: &Arc<AppState>, track: &Track, url: String) {
    if !st.settings().fnos_cache_played {
        return;
    }
    let id = track.id.trim();
    if id.is_empty() || track.online_id.trim().is_empty() || url.trim().is_empty() {
        return;
    }
    if cached_path(st, id).is_some() {
        return;
    }
    {
        let mut g = DOWNLOADING.lock().unwrap();
        if !g.insert(id.to_string()) {
            return;
        }
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        DOWNLOADING.lock().unwrap().remove(id);
        return;
    };
    let st2 = st.clone();
    let track = track.clone();
    handle.spawn(async move {
        let res = download_and_store(&st2, &track, &url).await;
        match res {
            Ok(()) => tracing::info!("[fnos:cache] 已缓存 {}（{}）", track.id, track.title),
            Err(e) => tracing::warn!("[fnos:cache] 缓存 {} 失败：{e}", track.id),
        }
        DOWNLOADING.lock().unwrap().remove(&track.id);
    });
}

async fn download_and_store(
    st: &AppState,
    track: &Track,
    url: &str,
) -> Result<(), String> {
    let dir = cache_dir(st);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("建缓存目录失败：{e}"))?;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(DOWNLOAD_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::limited(10))
        .user_agent("tingyu-fnos-cache/1.0")
        .build()
        .map_err(|e| e.to_string())?;
    let mut resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("上游返回 {}", resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_FILE_BYTES {
            return Err(format!("文件过大（{len} 字节）"));
        }
    }

    let part = dir.join(format!("{}.part", track.id));
    let mut file = tokio::fs::File::create(&part)
        .await
        .map_err(|e| format!("建临时文件失败：{e}"))?;
    use tokio::io::AsyncWriteExt;
    let mut head: Vec<u8> = Vec::with_capacity(64 * 1024);
    let mut total: u64 = 0;
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        total += chunk.len() as u64;
        if total > MAX_FILE_BYTES {
            drop(file);
            let _ = tokio::fs::remove_file(&part).await;
            return Err(format!("超过单文件上限（{MAX_FILE_BYTES} 字节）"));
        }
        if head.len() < 64 * 1024 {
            let take = (64 * 1024 - head.len()).min(chunk.len());
            head.extend_from_slice(&chunk[..take]);
        }
        if let Err(e) = file.write_all(&chunk).await {
            drop(file);
            let _ = tokio::fs::remove_file(&part).await;
            return Err(format!("写缓存失败：{e}"));
        }
    }
    if let Err(e) = file.flush().await {
        drop(file);
        let _ = tokio::fs::remove_file(&part).await;
        return Err(format!("写缓存失败：{e}"));
    }
    drop(file);
    if total == 0 {
        let _ = tokio::fs::remove_file(&part).await;
        return Err("上游返回空文件".to_string());
    }

    let probe = probe_audio(&head, total, track.duration as i64);
    if looks_like_preview(probe.bitrate_kbps) {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(format!(
            "疑似试听片段（{}kbps < {}kbps），不写入缓存",
            probe.bitrate_kbps, MIN_CACHE_KBPS
        ));
    }
    let format = ext_for(&probe, &track.format);
    let file_name = format!("{}.{}", track.id, format);
    let final_path = dir.join(&file_name);
    tokio::fs::rename(&part, &final_path)
        .await
        .map_err(|e| format!("落盘失败：{e}"))?;

    // 回写曲目的真实技术信息（飞牛 App / Web 曲库都读这一份）。
    let mut changed = false;
    if let Some(mut t) = st.db.track(&track.id) {
        let want_bitrate = probe.bitrate_kbps.max(0) as i32;
        if !format.is_empty() && t.format != format {
            t.format = format.clone();
            changed = true;
        }
        if want_bitrate > 0 && t.bitrate != want_bitrate {
            t.bitrate = want_bitrate;
            changed = true;
        }
        if t.size != total as i64 {
            t.size = total as i64;
            changed = true;
        }
        if probe.sample_rate > 0 && t.sample_rate != probe.sample_rate as i32 {
            t.sample_rate = probe.sample_rate as i32;
            changed = true;
        }
        if probe.bits_per_sample > 0
            && t.bits_per_sample != probe.bits_per_sample as i32
        {
            t.bits_per_sample = probe.bits_per_sample as i32;
            changed = true;
        }
        if probe.channels > 0 && t.channels != probe.channels as i32 {
            t.channels = probe.channels as i32;
            changed = true;
        }
        if changed {
            st.db.upsert_track(t);
            st.db.reindex_and_save();
        }
    }

    let mut idx = load_index(st);
    idx.insert(
        track.id.clone(),
        CacheEntry {
            id: track.id.clone(),
            file: file_name,
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            format,
            bitrate_kbps: probe.bitrate_kbps,
            sample_rate: probe.sample_rate,
            bits_per_sample: probe.bits_per_sample,
            channels: probe.channels,
            size: total,
            duration: track.duration as i64,
            cover: track.online_cover.clone(),
            cached_at: crate::util::now_unix(),
        },
    );
    save_index(st, &idx);
    Ok(())
}

/// 把缓存条目转成 Web 设置页的 JSON（字段与前端 `FnosCacheItem` 对齐）。
pub fn entry_json(e: &CacheEntry) -> Value {
    serde_json::json!({
        "id": e.id,
        "title": e.title,
        "artist": e.artist,
        "album": e.album,
        "format": e.format,
        "bitrateKbps": e.bitrate_kbps,
        "sampleRate": e.sample_rate,
        "bitsPerSample": e.bits_per_sample,
        "channels": e.channels,
        "size": e.size,
        "sizeTxt": crate::util::human_bytes(e.size as i64),
        "duration": e.duration,
        "cover": e.cover,
        "cachedAt": e.cached_at,
        "fileName": e.file,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flac_head(sr: u32, ch: u8, bps: u8) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"fLaC");
        v.push(0x80); // last metadata block, type 0 (STREAMINFO)
        v.extend_from_slice(&[0, 0, 34]); // length 34
        let mut info = [0u8; 34];
        // sampleRate 20 bits | channels-1 3 bits | bps-1 5 bits
        let packed_sr = sr;
        info[10] = ((packed_sr >> 12) & 0xFF) as u8;
        info[11] = ((packed_sr >> 4) & 0xFF) as u8;
        info[12] = (((packed_sr & 0x0F) << 4) | (((ch - 1) as u32 & 0x07) << 1) | (((bps - 1) as u32 >> 4) & 0x01)) as u8;
        info[13] = (((bps - 1) & 0x0F) << 4) as u8;
        v.extend_from_slice(&info);
        v
    }

    #[test]
    fn probe_flac_reads_streaminfo_and_bitrate() {
        let head = flac_head(96000, 2, 24);
        let p = probe_audio(&head, 30_000_000, 240);
        assert_eq!(p.format, "flac");
        assert_eq!(p.sample_rate, 96000);
        assert_eq!(p.channels, 2);
        assert_eq!(p.bits_per_sample, 24);
        // 30MB * 8 / 240s / 1000 = 1000 kbps
        assert_eq!(p.bitrate_kbps, 1000);
    }

    #[test]
    fn probe_mp3_reads_frame_header() {
        let mut head = vec![0xFF, 0xFB, 0x90, 0x44];
        head.extend_from_slice(&[0u8; 64]);
        let p = probe_audio(&head, 10_000_000, 250);
        assert_eq!(p.format, "mp3");
        // 0x90: bitrate index 9 → 128 kbps (MPEG1 L3), sr idx 0 → 44100, stereo
        assert_eq!(p.sample_rate, 44100);
        assert_eq!(p.channels, 2);
        assert_eq!(p.bitrate_kbps, 128);
    }

    #[test]
    fn sniff_handles_m4a_ogg_wav() {
        let mut m4a = vec![0, 0, 0, 0x20];
        m4a.extend_from_slice(b"ftypM4A ");
        assert_eq!(sniff_format(&m4a), "m4a");
        assert_eq!(sniff_format(b"OggS\0\x02"), "ogg");
        assert_eq!(sniff_format(b"RIFF\0\0\0\0WAVEfmt "), "wav");
        assert_eq!(sniff_format(b"\x00\x01"), "");
    }

    #[test]
    fn ext_falls_back_to_track_format() {
        let p = Probe::default();
        assert_eq!(ext_for(&p, "FLAC"), "flac");
        assert_eq!(ext_for(&p, ""), "bin");
    }

    #[test]
    fn preview_bitrates_are_recognised() {
        // 825KB / 332s ≈ 20kbps 的试听片段：要认出来
        assert!(looks_like_preview(20));
        assert!(looks_like_preview(63));
        // 未知码率（0）不拦；正常码率不拦
        assert!(!looks_like_preview(0));
        assert!(!looks_like_preview(64));
        assert!(!looks_like_preview(320));
        assert!(!looks_like_preview(1000));
    }

    #[test]
    fn index_round_trip_and_entry_json() {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-fnos-cache-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mut idx = Index::new();
        idx.insert(
            "onabc".into(),
            CacheEntry {
                id: "onabc".into(),
                file: "onabc.flac".into(),
                title: "歌名".into(),
                format: "flac".into(),
                bitrate_kbps: 900,
                size: 1_000_000,
                duration: 200,
                cached_at: 1700000000,
                ..Default::default()
            },
        );
        let txt = serde_json::to_string(&idx).unwrap();
        let back: Index = serde_json::from_str(&txt).unwrap();
        assert_eq!(back["onabc"].title, "歌名");
        let j = entry_json(&back["onabc"]);
        assert_eq!(j["bitrateKbps"], 900);
        assert_eq!(j["fileName"], "onabc.flac");
        assert!(j["sizeTxt"].as_str().unwrap().contains('M') || j["sizeTxt"].is_string());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
