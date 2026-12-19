//! LRC 解析 + 滚动高亮。支持 `[mm:ss.xx]` / `[mm:ss:xx]` / 一行多时间标签。

use leptos::prelude::*;
use serde::Deserialize;
use wasm_bindgen::JsCast;

use crate::api;
use crate::state::Store;

/// 偏移量存这里；**正值 = 歌词提前**（现场常见「歌词慢半拍」用它救）。
pub const OFFSET_KEY: &str = "ty_lyric_offset";
pub const OFFSET_STEP: f64 = 0.5;
/// 最多 ±10s：再大就不是「校准」而是对错歌词了。
pub const OFFSET_LIMIT: f64 = 10.0;

pub fn load_offset() -> f64 {
    crate::util::ls_get(OFFSET_KEY)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(-OFFSET_LIMIT, OFFSET_LIMIT)
}

fn round_step(v: f64) -> f64 {
    (v / OFFSET_STEP).round() * OFFSET_STEP
}

/// 调整偏移并立刻重算高亮（`-2` 是「与任何行都不相等」的哨兵，强制下一帧重算）。
pub fn set_offset(s: Store, delta: f64) {
    let v = round_step((s.lyric_offset.get_untracked() + delta).clamp(-OFFSET_LIMIT, OFFSET_LIMIT));
    s.lyric_offset.set(v);
    crate::util::ls_set(OFFSET_KEY, &format!("{v:.2}"));
    s.lyric_idx.set(-2);
    tick(s);
}

pub fn reset_offset(s: Store) {
    s.lyric_offset.set(0.0);
    crate::util::ls_set(OFFSET_KEY, "0.00");
    s.lyric_idx.set(-2);
    tick(s);
}

/// 点某一行 = 把播放头挪到这一行**真正响起**的时刻（要抵消偏移）。
pub fn seek_line(s: Store, t: f64) {
    let at = (t - s.lyric_offset.get_untracked()).max(0.0);
    crate::player::seek(s, at);
}

#[derive(Deserialize, Default)]
struct LyricResp {
    #[serde(default)]
    lyric: String,
    #[serde(default)]
    lrc: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    translated: String,
    #[serde(default)]
    tlyric: String,
}

fn parse_ts(tag: &str) -> Option<f64> {
    let mut it = tag.split(':');
    let m: f64 = it.next()?.trim().parse().ok()?;
    let rest = it.next()?.trim();
    let s: f64 = if let Some((ss, frac)) = rest.split_once(['.', ':']) {
        let base: f64 = ss.parse().ok()?;
        let f: f64 = frac.parse().ok()?;
        base + f / 10f64.powi(frac.len() as i32)
    } else {
        rest.parse().ok()?
    };
    Some(m * 60.0 + s)
}

/// 返回按时间升序的 `(秒, 文本)`；纯元数据行（`[ti:]` 等）被丢弃。
pub fn parse_lrc(raw: &str) -> Vec<(f64, String)> {
    let mut out: Vec<(f64, String)> = Vec::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        let mut times: Vec<f64> = Vec::new();
        let mut rest = line;
        loop {
            let t = rest.trim_start();
            if !t.starts_with('[') {
                rest = t;
                break;
            }
            let Some(end) = t.find(']') else { break };
            let inner = &t[1..end];
            match parse_ts(inner) {
                Some(v) => times.push(v),
                None => break, // [ti:xxx] / [ar:xxx] 之类
            }
            rest = &t[end + 1..];
        }
        let text = rest.trim().to_string();
        if times.is_empty() || text.is_empty() {
            continue;
        }
        for t in times {
            out.push((t, text.clone()));
        }
    }
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// 从 `/api/online/lyric` 的响应（`{lyric, trans, source, has_lyric}`）里挑出歌词文本。
pub(crate) fn pick_online_lyric(v: &serde_json::Value) -> String {
    let pick = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let lyric = pick("lyric");
    if !lyric.is_empty() {
        return lyric;
    }
    let trans = pick("trans");
    if !trans.is_empty() {
        return trans;
    }
    // 个别服务端版本用 `lrc` 键
    pick("lrc")
}

/// 在线曲目歌词地址（纯函数便于单测）：有 token 就带上，Cookie 丢了也能取。
/// `id` 是曲目在源内的歌曲 id：带上它服务端就能按 id 精确取这一版的歌词
/// （例如「燕无歇 (DJ版)」不会拿到原版歌词导致时间轴对不上）。
pub(crate) fn online_lyric_path(
    source: &str,
    id: &str,
    name: &str,
    singer: &str,
    token: Option<&str>,
) -> String {
    let mut base = format!(
        "/api/online/lyric?source={}&name={}&singer={}",
        crate::util::enc(source.trim()),
        crate::util::enc(name.trim()),
        crate::util::enc(singer.trim())
    );
    let id = id.trim();
    if !id.is_empty() {
        base.push_str(&format!("&id={}", crate::util::enc(id)));
    }
    match token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("{base}&token={}", crate::util::enc(t)),
        None => base,
    }
}

/// 加载当前曲目的歌词。
/// - 在线曲目走 `GET /api/online/lyric?source=&name=&singer=`（服务端按平台抓 LRC）；
/// - 本地曲目走 `GET /api/lyric/{id}`。
/// 两条路都走现有 LRC 解析/渲染；切歌后旧请求的结果按 `lyric_for`（曲目 id）丢弃。
pub fn load(s: Store, track: &crate::api::Track) {
    let id = track.id.clone();
    let online = crate::util::is_online_track(track);
    let src = track.online_source.trim().to_string();
    let oid = track.online_id.trim().to_string();
    let name = track.title.trim().to_string();
    let singer = track.artist.trim().to_string();
    leptos::task::spawn_local(async move {
        let mut raw = String::new();
        if online {
            let token = api::token();
            let path = online_lyric_path(&src, &oid, &name, &singer, token.as_deref());
            if let Ok(v) = api::get::<serde_json::Value>(&path).await {
                raw = pick_online_lyric(&v);
            }
        } else {
            let path = format!("/api/lyric/{}", crate::util::enc(&id));
            if let Ok(r) = api::get_json::<LyricResp>(&path).await {
                raw = [r.lyric, r.lrc, r.text]
                    .into_iter()
                    .find(|x| !x.trim().is_empty())
                    .unwrap_or_default();
                if raw.trim().is_empty() {
                    raw = [r.translated, r.tlyric]
                        .into_iter()
                        .find(|x| !x.trim().is_empty())
                        .unwrap_or_default();
                }
            }
        }
        if s.lyric_for.get_untracked() != id {
            return; // 已经切歌
        }
        let lines = parse_lrc(&raw);
        // 有 `[mm:ss]` 时间轴就按行渲染；没有（纯文本 / 解析失败 / 空）就走纯文本兜底。
        let plain = if lines.is_empty() {
            raw.trim().to_string()
        } else {
            String::new()
        };
        s.lyric_plain.set(plain);
        s.lyric_lines.set(lines);
        s.lyric_idx.set(-1);
    });
}

/// 换源后按「实际解析到的源 + 源内 id + 歌名 + 歌手」重新取词。
/// 只在该曲目仍是当前曲目时落地（`lyric_for` 校验）；取不到词则保留原歌词。
pub fn reload_online(
    s: Store,
    track_id: &str,
    source: &str,
    id: &str,
    name: &str,
    singer: &str,
) {
    if s.lyric_for.get_untracked() != track_id {
        return;
    }
    let tid = track_id.to_string();
    let src = source.trim().to_string();
    let oid = id.trim().to_string();
    let nm = name.trim().to_string();
    let sg = singer.trim().to_string();
    leptos::task::spawn_local(async move {
        let token = api::token();
        let path = online_lyric_path(&src, &oid, &nm, &sg, token.as_deref());
        let mut raw = String::new();
        if let Ok(v) = api::get::<serde_json::Value>(&path).await {
            raw = pick_online_lyric(&v);
        }
        if raw.trim().is_empty() || s.lyric_for.get_untracked() != tid {
            return;
        }
        let lines = parse_lrc(&raw);
        let plain = if lines.is_empty() {
            raw.trim().to_string()
        } else {
            String::new()
        };
        s.lyric_plain.set(plain);
        s.lyric_lines.set(lines);
        s.lyric_idx.set(-1);
    });
}

/// 每帧（timeupdate）调用：更新当前行并滚动居中。
pub fn tick(s: Store) {
    let lines = s.lyric_lines.get_untracked();
    if lines.is_empty() {
        return;
    }
    let pos = s.pos.get_untracked() + 0.18;
    let pos = pos + s.lyric_offset.get_untracked();
    let mut idx: i32 = -1;
    for (i, (t, _)) in lines.iter().enumerate() {
        if *t <= pos {
            idx = i as i32;
        } else {
            break;
        }
    }
    if idx == s.lyric_idx.get_untracked() {
        return;
    }
    s.lyric_idx.set(idx);
    scroll_to_active(idx);
}

fn scroll_to_active(idx: i32) {
    let Some(box_el) = crate::util::el("ty-lyrics") else { return };
    let Ok(Some(active)) = box_el.query_selector(".lyric-line.active") else {
        return;
    };
    let active: web_sys::HtmlElement = match active.dyn_into() {
        Ok(e) => e,
        Err(_) => return,
    };
    let box_h = box_el.client_height() as f64;
    let top = active.offset_top() as f64;
    let h = active.offset_height() as f64;
    let target = (top - box_h / 2.0 + h / 2.0).max(0.0);
    box_el.set_scroll_top(target as i32);
    let _ = idx;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_lyric_or_trans() {
        let v = json!({"lyric": "[00:01.00]晴天", "trans": "", "has_lyric": true});
        assert_eq!(pick_online_lyric(&v), "[00:01.00]晴天");
        let v2 = json!({"lyric": "", "trans": "[00:01.00]sunny"});
        assert_eq!(pick_online_lyric(&v2), "[00:01.00]sunny");
        let v3 = json!({"lyric": "", "trans": "", "has_lyric": false});
        assert_eq!(pick_online_lyric(&v3), "");
    }

    #[test]
    fn online_lyric_path_encodes_and_adds_token() {
        let p = online_lyric_path("kuwo", "", "晴天 A&B", "周杰伦", None);
        assert_eq!(
            p,
            "/api/online/lyric?source=kuwo&name=%E6%99%B4%E5%A4%A9%20A%26B&singer=%E5%91%A8%E6%9D%B0%E4%BC%A6"
        );
        let p = online_lyric_path("wy", "2068153216", "燕无歇 (DJ版)", "蒋雪儿Snow.J", None);
        assert!(p.contains("&id=2068153216"));
        assert!(p.find("&id=").unwrap() < p.find("&token=").unwrap_or(usize::MAX));
        let t = online_lyric_path("kuwo", "", "晴天", "周杰伦", Some("tok"));
        assert!(t.ends_with("&token=tok"));
        assert!(!online_lyric_path("kuwo", "", "x", "y", Some("  ")).contains("token="));
    }
}
