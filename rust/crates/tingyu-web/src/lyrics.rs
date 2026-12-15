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
    #[serde(default)]
    source: String,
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

pub fn load(s: Store, track_id: String) {
    let id = track_id;
    leptos::task::spawn_local(async move {
        let path = format!("/api/lyric/{}", crate::util::enc(&id));
        let mut raw = String::new();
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
