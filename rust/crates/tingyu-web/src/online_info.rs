//! 在线曲目播放信息：播放开始后**并行**请求 `/api/online/resolve`，
//! 把「哪个平台 / 哪个 LX 脚本 / 音质 / 大小 / 链接来源 / 能不能下载」
//! 落到 `Store::now_info`。点击即播，不等这次解析。

use leptos::prelude::*;
use serde_json::Value;

use crate::api::{self, Track};
use crate::state::{NowInfo, Store};

fn pick_str(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn pick_u64(v: &Value, k: &str) -> u64 {
    let Some(x) = v.get(k) else { return 0 };
    if let Some(n) = x.as_u64() {
        return n;
    }
    if let Some(n) = x.as_f64() {
        return if n.is_finite() && n > 0.0 { n as u64 } else { 0 };
    }
    x.as_str()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// `/api/online/resolve` 的响应（`{item: Playable, ...}`，也兼容扁平结构）
/// → `NowInfo`。纯函数，便于单测。
pub(crate) fn info_from_payload(track: &Track, v: &Value) -> NowInfo {
    let item = v
        .get("item")
        .filter(|x| x.is_object())
        .unwrap_or(v);
    let pick = |k: &str| {
        let s = pick_str(item, k);
        if s.is_empty() {
            pick_str(v, k)
        } else {
            s
        }
    };
    let req_src = track.online_source.trim().to_string();
    let platform = {
        let s = pick("source");
        if s.is_empty() {
            req_src.clone()
        } else {
            s
        }
    };
    let url = pick("url");
    let has_url = !url.is_empty();
    // 实际解析到的版本（跨源兜底时与所点条目不同）：歌词按这组值取。
    let play_id = {
        let s = pick("id");
        if s.is_empty() { track.online_id.trim().to_string() } else { s }
    };
    let play_name = {
        let s = pick("name");
        if s.is_empty() { track.title.trim().to_string() } else { s }
    };
    let play_singer = {
        let s = pick("singer");
        if s.is_empty() { track.artist.trim().to_string() } else { s }
    };
    let mut note = pick("note");
    let lx_error = pick("lx_error");
    let mut error = None;
    if !has_url {
        error = Some(if !lx_error.is_empty() {
            lx_error.clone()
        } else if !note.is_empty() {
            note.clone()
        } else {
            "服务端没有返回可播直链".to_string()
        });
    }
    if note.is_empty() && !lx_error.is_empty() {
        note = lx_error;
    }
    NowInfo {
        track_id: track.id.clone(),
        platform,
        source: req_src,
        play_id,
        play_name,
        play_singer,
        script: pick("script"),
        script_version: String::new(),
        quality: pick("quality"),
        ext: pick("ext"),
        size: pick_u64(item, "size"),
        direct: item
            .get("direct")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        has_url,
        note,
        url,
        downloadable: has_url,
        pending: false,
        error,
    }
}

/// 从 LX 脚本列表里补齐版本号（按名字匹配；拿不到就留空）。
fn fill_script_version(info: &mut NowInfo, list: &api::LxScripts) {
    if info.script.is_empty() || !info.script_version.is_empty() {
        return;
    }
    let name = info.script.trim();
    if let Some(sc) = list.scripts.iter().find(|sc| {
        sc.name.trim() == name || sc.id.trim() == name
    }) {
        info.script_version = sc.version.trim().to_string();
    }
}

/// 为在线曲目解析播放信息；本地曲目清空 `now_info`。
/// 不阻塞播放：立即写入 pending，等响应回来再更新；切歌后旧响应丢弃。
pub fn load(s: Store, t: &Track) {
    if !crate::util::is_online_track(t) {
        s.now_info.set(None);
        return;
    }
    s.now_info.set(Some(NowInfo::pending_for(t)));
    crate::play_status::begin_resolve(t);
    let track = t.clone();
    leptos::task::spawn_local(async move {
        let quality = s.settings.get_untracked().preview_quality.clone();
        let token = api::token().unwrap_or_default();
        let src = track.online_source.trim().to_string();
        let oid = if track.online_id.trim().is_empty() {
            track.id.trim().to_string()
        } else {
            track.online_id.trim().to_string()
        };
        let started_ms = js_sys::Date::now();
        let res = api::online_resolve(
            &src,
            &oid,
            &track.title,
            &track.artist,
            &track.album,
            track.duration,
            &quality,
            &token,
        )
        .await;
        let elapsed_ms = (js_sys::Date::now() - started_ms).max(0.0);
        let mut info = match res {
            Ok(v) => info_from_payload(&track, &v),
            Err(e) => NowInfo {
                track_id: track.id.clone(),
                platform: String::new(),
                source: src.clone(),
                pending: false,
                error: Some(e),
                ..Default::default()
            },
        };
        // 取链往返耗时只算 online_resolve 本身；补脚本版本号可能再发一次请求，不计入。
        crate::play_status::finish_resolve(&track.id, elapsed_ms, info.error.clone());
        if !info.script.is_empty() {
            if let Ok(list) = api::lx_scripts().await {
                fill_script_version(&mut info, &list);
            }
        }
        // 切歌校验：当前曲目已经不是这次解析的曲目就丢弃结果。
        let still_current = s
            .now_info
            .get_untracked()
            .map(|cur| cur.track_id == track.id)
            .unwrap_or(false);
        let playing_same = s
            .current()
            .map(|cur| cur.id == track.id)
            .unwrap_or(false);
        if !still_current || !playing_same {
            return;
        }
        let fallback =
            crate::source::label(&info.platform) != crate::source::label(&info.source);
        let src2 = info.platform.clone();
        let id2 = info.play_id.clone();
        let name2 = info.play_name.clone();
        let singer2 = info.play_singer.clone();
        s.now_info.set(Some(info));
        // 换源后实际响的是另一版：歌词换成实际播放那一版的歌词。
        if fallback && !id2.trim().is_empty() {
            crate::lyrics::reload_online(s, &track.id, &src2, &id2, &name2, &singer2);
        }
    });
}

/// 链接来源文案。
///
/// `Playable.direct` 在 core 里的语义是「来自 LX 自定义源」（native = false，
/// LX 命中 = true），不是「能否直连播放」。实际播放无论原生源还是 LX 源都走
/// `/api/online/preview` 服务端代理（带 Range/HEAD），所以这里展示链接的来源，
/// 别让用户把「经服务端代理」误读成「没有直链」。
pub fn link_kind_text(info: &NowInfo) -> &'static str {
    if info.direct {
        "LX 直链"
    } else {
        "原生源直链（经服务端代理播放）"
    }
}

/// 「128k / mp3」这类音质文案；缺失部分省略。
pub fn quality_text(info: &NowInfo) -> String {
    let q = info.quality.trim();
    let e = info.ext.trim();
    match (q.is_empty(), e.is_empty()) {
        (false, false) => format!("{q} / {e}"),
        (false, true) => q.to_string(),
        (true, false) => e.to_string(),
        (true, true) => String::new(),
    }
}

/// 播放器上紧凑显示的「当前实际音质」：自动档解析出 flac/mp3 后，
/// 让用户一眼看到真正拿到的是什么，而不只是「自动」。
/// 例：flac/flac → `FLAC`；320k/mp3 → `320k · mp3`；空信息 → 空串。
pub fn quality_badge_text(info: &NowInfo) -> String {
    let q = info.quality.trim();
    let e = info.ext.trim();
    if q.is_empty() {
        return e.to_ascii_uppercase();
    }
    if e.is_empty() || q.eq_ignore_ascii_case(e) {
        if q.chars().all(|c| c.is_ascii_alphabetic()) {
            return q.to_ascii_uppercase();
        }
        return q.to_string();
    }
    format!("{q} · {e}")
}

/// 「3.4 MB」文件大小；0/未知显示空串。
pub fn size_text(info: &NowInfo) -> String {
    if info.size == 0 {
        return String::new();
    }
    let raw = crate::util::fmt_size(info.size as f64);
    // `fmt_size` 产出 "3.4MB" / "512KB"；这里拆成带空格的人读形式 "3.4 MB"。
    for unit in ["GB", "MB", "KB", "B"] {
        if let Some(num) = raw.strip_suffix(unit) {
            return format!("{} {}", num.trim(), unit);
        }
    }
    raw
}

/// 「1066 kbps」：按解析到的文件大小与曲目时长折算的平均码率。
/// 任一缺失（或算出来不在合理范围）显示空串，界面据此隐藏该行。
pub fn bitrate_text(info: &NowInfo, duration_sec: i64) -> String {
    if info.size == 0 || duration_sec <= 0 {
        return String::new();
    }
    let kbps = (info.size as f64 * 8.0 / duration_sec as f64 / 1000.0).round() as i64;
    if !(1..=20_000).contains(&kbps) {
        return String::new();
    }
    format!("{kbps} kbps")
}

/// 「脚本名 v1.2」或「原生源」。
pub fn script_text(info: &NowInfo) -> String {
    let name = info.script.trim();
    if name.is_empty() {
        return "原生源".to_string();
    }
    let ver = info.script_version.trim();
    if ver.is_empty() {
        name.to_string()
    } else {
        format!("{name} v{ver}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tr() -> Track {
        Track {
            id: "online:kuwo:42".into(),
            title: "晴天".into(),
            artist: "周杰伦".into(),
            online_source: "kuwo".into(),
            online_id: "42".into(),
            ..Default::default()
        }
    }

    #[test]
    fn parses_wrapped_item() {
        let v = json!({
            "item": {
                "source": "kuwo",
                "url": "https://example.invalid/a.mp3",
                "quality": "320k",
                "ext": "mp3",
                "size": 3578265u64,
                "script": "LX测试源",
                "direct": true,
                "headers": []
            }
        });
        let info = info_from_payload(&tr(), &v);
        assert_eq!(info.track_id, "online:kuwo:42");
        assert_eq!(info.platform, "kuwo");
        assert_eq!(info.script, "LX测试源");
        assert_eq!(info.quality, "320k");
        assert_eq!(info.ext, "mp3");
        assert_eq!(info.size, 3578265);
        assert!(info.direct && info.has_url && info.downloadable);
        assert!(info.error.is_none());
        assert_eq!(quality_text(&info), "320k / mp3");
        assert_eq!(quality_badge_text(&info), "320k · mp3");
        assert_eq!(size_text(&info), "3.4 MB");
        // 3,578,265B / 240s ≈ 119 kbps
        assert_eq!(bitrate_text(&info, 240), "119 kbps");
        assert_eq!(bitrate_text(&info, 0), "");
        assert_eq!(link_kind_text(&info), "LX 直链");
        assert_eq!(script_text(&info), "LX测试源");
    }

    #[test]
    fn quality_badge_shows_actual_flac_and_hides_empty() {
        let flac = NowInfo {
            quality: "flac".into(),
            ext: "flac".into(),
            ..Default::default()
        };
        assert_eq!(quality_badge_text(&flac), "FLAC");
        let bitrate = NowInfo {
            quality: "320k".into(),
            ext: "".into(),
            ..Default::default()
        };
        assert_eq!(quality_badge_text(&bitrate), "320k");
        let empty = NowInfo::default();
        assert_eq!(quality_badge_text(&empty), "");
    }

    #[test]
    fn empty_url_becomes_error() {
        let v = json!({ "item": { "source": "netease", "url": "", "lx_error": "脚本超时" } });
        let info = info_from_payload(&tr(), &v);
        assert!(!info.has_url && !info.downloadable);
        assert_eq!(info.error.as_deref(), Some("脚本超时"));
        assert_eq!(script_text(&info), "原生源");
        assert_eq!(link_kind_text(&info), "原生源直链（经服务端代理播放）");
    }

    #[test]
    fn fills_version_by_script_name() {
        let mut info = NowInfo {
            script: "LX测试源".into(),
            ..Default::default()
        };
        let mut list = api::LxScripts::default();
        list.scripts.push(api::LxScript {
            id: "s1".into(),
            name: "LX测试源".into(),
            version: "1.2.0".into(),
            ..Default::default()
        });
        fill_script_version(&mut info, &list);
        assert_eq!(script_text(&info), "LX测试源 v1.2.0");
    }
}
