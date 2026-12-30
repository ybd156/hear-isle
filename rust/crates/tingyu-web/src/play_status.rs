//! 在线播放可观测状态：取链耗时、预热请求进度、播放阶段失败原因。
//!
//! 后端现状（截至本次改动）：`/api/online/resolve` 与 `/api/online/warm` 只返回
//! `{item: Playable}`，**没有**耗时或缓存命中字段（`Resolver::warm_stats()` 也未暴露）。
//! 所以这里只记录前端可观测的事实：
//! - `resolve_ms`：一次 `online_resolve` 请求往返的耗时（由 `online_info::load` 计时）；
//! - `warm_*`：前端是否发起过预热、预热请求是否已返回及其往返耗时。
//! 预热「已返回」不代表服务端 `play_memo` 一定命中，文案上不能写成「缓存命中」。

use std::cell::RefCell;
use std::collections::HashMap;

use leptos::prelude::*;

use crate::api::Track;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WarmRecord {
    pub requested_ms: f64,
    pub done_ms: Option<f64>,
    pub ok: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OnlinePlayState {
    pub track_id: String,
    pub title: String,
    pub artist: String,
    /// 本次 `online_resolve` 开始时刻（`Date::now()` 毫秒）；0 = 尚未开始。
    pub resolve_started_ms: f64,
    /// 本次 `online_resolve` 往返耗时（毫秒）；None = 还在请求中。
    pub resolve_ms: Option<f64>,
    /// 解析已返回但失败（无直链或请求报错）。
    pub resolve_failed: bool,
    pub warm_requested: bool,
    pub warm_done: bool,
    pub warm_ms: Option<f64>,
    /// 预热请求在本次载入之前就已返回（仅代表请求完成，不代表缓存命中）。
    pub warm_before_load: bool,
    /// 播放阶段失败原因（`<audio>` error 或服务端返回的具体 message）。
    pub play_error: Option<String>,
    /// 本次载入后是否已成功出声（`playing` 事件）。
    pub started: bool,
}

thread_local! {
    static STATE: RefCell<Option<RwSignal<OnlinePlayState>>> = const { RefCell::new(None) };
    static WARM: RefCell<HashMap<String, WarmRecord>> = RefCell::new(HashMap::new());
}

fn signal() -> RwSignal<OnlinePlayState> {
    STATE.with(|slot| {
        if let Some(sig) = *slot.borrow() {
            return sig;
        }
        let owner = Owner::new();
        let sig = owner.with(|| RwSignal::new(OnlinePlayState::default()));
        std::mem::forget(owner);
        *slot.borrow_mut() = Some(sig);
        sig
    })
}

/// 全局唯一的在线播放状态信号（在线视图的播放状态条订阅它）。
pub fn status() -> RwSignal<OnlinePlayState> {
    signal()
}

fn warm_key(source: &str, id: &str) -> String {
    format!("{}\u{1f}{}", source.trim(), id.trim())
}

fn virtual_id(source: &str, id: &str) -> String {
    format!("online:{}:{}", source.trim(), id.trim())
}

fn now_ms() -> f64 {
    js_sys::Date::now()
}

/// 毫秒耗时的人读形式：`123 ms` / `1.23 s`。
pub fn fmt_ms(ms: f64) -> String {
    let ms = if ms.is_finite() && ms > 0.0 { ms } else { 0.0 };
    if ms < 1000.0 {
        format!("{} ms", ms.round() as i64)
    } else {
        format!("{:.2} s", ms / 1000.0)
    }
}

/// 播放器载入一张曲目时调用：在线曲目重置状态并带入该曲目的预热记录；
/// 本地曲目清空状态（在线视图的状态条随之隐藏）。
pub fn begin_track(t: &Track) {
    let sig = signal();
    if !crate::util::is_online_track(t) {
        sig.set(OnlinePlayState::default());
        return;
    }
    let oid = if t.online_id.trim().is_empty() {
        t.id.trim()
    } else {
        t.online_id.trim()
    };
    let rec = WARM
        .with(|m| m.borrow().get(&warm_key(&t.online_source, oid)).cloned())
        .unwrap_or_default();
    sig.set(OnlinePlayState {
        track_id: t.id.clone(),
        title: t.title.clone(),
        artist: t.artist.clone(),
        resolve_started_ms: 0.0,
        resolve_ms: None,
        resolve_failed: false,
        warm_requested: rec.requested_ms > 0.0,
        warm_done: rec.done_ms.is_some(),
        warm_ms: rec.done_ms.map(|d| (d - rec.requested_ms).max(0.0)),
        warm_before_load: rec.done_ms.is_some(),
        play_error: None,
        started: false,
    });
}

/// `online_info::load` 发起解析前调用：记录开始时刻并清掉上一次的耗时。
pub fn begin_resolve(t: &Track) {
    let same = signal().with_untracked(|s| s.track_id == t.id);
    if !same {
        begin_track(t);
    }
    let started = now_ms();
    signal().update(|s| {
        s.resolve_started_ms = started;
        s.resolve_ms = None;
        s.resolve_failed = false;
    });
}

/// 解析响应返回后调用（耗时只算 `online_resolve` 往返，不含随后补脚本版本的请求）。
/// 若当前已切歌则丢弃。
pub fn finish_resolve(track_id: &str, elapsed_ms: f64, error: Option<String>) {
    signal().update(|s| {
        if s.track_id != track_id {
            return;
        }
        s.resolve_ms = Some(elapsed_ms.max(0.0));
        s.resolve_failed = error.is_some();
    });
}

/// `<audio>` 首次成功出声：清除失败原因。
pub fn note_playing(track_id: &str) {
    signal().update(|s| {
        if s.track_id == track_id {
            s.started = true;
            s.play_error = None;
        }
    });
}

/// 记录播放阶段失败原因（当前曲目才生效）。
pub fn note_play_error(track_id: &str, msg: impl Into<String>) {
    let msg = msg.into();
    signal().update(|s| {
        if s.track_id == track_id {
            s.play_error = Some(msg.clone());
        }
    });
}

/// 重试前清掉播放阶段失败原因。
pub fn clear_play_error() {
    signal().update(|s| s.play_error = None);
}

/// 预热请求发出（搜索结果行悬停/聚焦触发）。
pub fn warm_start(source: &str, id: &str) {
    let key = warm_key(source, id);
    let t = now_ms();
    WARM.with(|m| {
        m.borrow_mut().insert(
            key,
            WarmRecord {
                requested_ms: t,
                done_ms: None,
                ok: false,
            },
        );
    });
    let vid = virtual_id(source, id);
    signal().update(|s| {
        if s.track_id == vid {
            s.warm_requested = true;
            s.warm_done = false;
            s.warm_ms = None;
            s.warm_before_load = false;
        }
    });
}

/// 预热请求返回（无论成功失败）。
pub fn warm_finish(source: &str, id: &str, elapsed_ms: f64, ok: bool) {
    let key = warm_key(source, id);
    let done = now_ms();
    WARM.with(|m| {
        if let Some(rec) = m.borrow_mut().get_mut(&key) {
            rec.done_ms = Some(done);
            rec.ok = ok;
        }
    });
    let vid = virtual_id(source, id);
    signal().update(|s| {
        if s.track_id == vid {
            s.warm_done = true;
            s.warm_ms = Some(elapsed_ms.max(0.0));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_ms_switches_unit_at_one_second() {
        assert_eq!(fmt_ms(0.0), "0 ms");
        assert_eq!(fmt_ms(123.4), "123 ms");
        assert_eq!(fmt_ms(999.0), "999 ms");
        assert_eq!(fmt_ms(1000.0), "1.00 s");
        assert_eq!(fmt_ms(2345.0), "2.35 s");
        assert_eq!(fmt_ms(-5.0), "0 ms");
    }

    #[test]
    fn virtual_id_and_warm_key_normalize_whitespace() {
        assert_eq!(virtual_id(" kuwo ", " 42 "), "online:kuwo:42");
        assert_eq!(warm_key("kuwo", "42"), "kuwo\u{1f}42");
    }
}
