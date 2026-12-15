//! 睡眠定时器（t129）。
//!
//! 三种状态：关闭 / 到点暂停（`At(deadline)`）/ 本曲结束暂停。
//!
//! **为什么不持久化**：跨会话的定时器会让人第二天打开页面莫名其妙暂停——用户按下
//! 「15 分钟」时的语境是「我现在要睡了，十五分钟后别唱了」，不是「以后每次播放都
//! 只许放十五分钟」。所以状态只活在内存里，刷新即失效（也就没有「我什么时候设过
//! 定时」这种需要解释的历史）。
//!
//! 到点不是硬停：先把音量在 300ms 内线性拉到 0，再 `pause()`，最后把用户音量还原
//! （否则下次播放会「没声音」，用户只会以为播放器坏了）。

use std::cell::Cell;

use leptos::prelude::*;

use crate::state::Store;

/// 淡出总时长（毫秒）。分 15 步，每步 20ms —— 20ms 是浏览器音量改变的可靠粒度下限。
const FADE_MS: u32 = 300;
const FADE_STEPS: u32 = 15;

/// 轮询间隔：1 秒够用（用户感知不到 1 秒误差），也远低于「每帧检查」的开销。
const POLL_MS: u32 = 1000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Off,
    /// 到某个时刻（`js_sys::Date::now()` 的毫秒时间戳）暂停
    At(f64),
    /// 当前曲目播完就暂停，且不自动下一首
    EndOfTrack,
}

impl Kind {
    pub fn is_on(self) -> bool {
        !matches!(self, Kind::Off)
    }
}

thread_local! {
    /// 轮询任务是否已经起来了：只起一个，避免每次点菜单又叠一个定时器
    static POLLING: Cell<bool> = const { Cell::new(false) };
}

/// 设「N 分钟后暂停」。`mins` 只来自固定的 15/30/60/90 四个按钮。
pub fn set_minutes(s: Store, mins: i64) {
    let deadline = js_sys::Date::now() + (mins as f64) * minute_ms();
    s.sleep.set(Kind::At(deadline));
    s.sleep_open.set(false);
    crate::player::discard_prefetch();
    s.toast(format!("睡眠定时：{mins} 分钟后暂停"));
    arm(s);
}

/// 一「分钟」对应多少毫秒。默认 60000。
///
/// 留了一个**自测钩子**：页面里先 `window.__ty_sleep_min_ms = 1`，再点「15 分钟」，
/// 就是 15 毫秒后到点——否则验证「到点暂停」得真等 15 分钟。钩子只读全局变量，
/// 不改变产品行为（用户永远不会去设它），也让 t129 的验收可以在秒级完成。
fn minute_ms() -> f64 {
    js_sys::Reflect::get(&js_sys::global(), &"__ty_sleep_min_ms".into())
        .ok()
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(60_000.0)
}

/// 设「本曲结束暂停」。与无缝预取互斥：备用元素此刻就要丢掉，
/// 否则当前曲 ended 时它正好顶上，定时等于没设。
pub fn set_end_of_track(s: Store) {
    s.sleep.set(Kind::EndOfTrack);
    s.sleep_open.set(false);
    crate::player::discard_prefetch();
    s.toast("睡眠定时：本曲结束后暂停".to_string());
}

pub fn cancel(s: Store) {
    s.sleep.set(Kind::Off);
    s.sleep_open.set(false);
    s.toast("已取消睡眠定时".to_string());
}

/// 有没有设着（任何形式）。`player.rs` 用它挡预取。
pub fn armed(s: Store) -> bool {
    s.sleep.get_untracked().is_on()
}

pub fn end_of_track(s: Store) -> bool {
    matches!(s.sleep.get_untracked(), Kind::EndOfTrack)
}

/// 菜单按钮上的当前态文案。`None` 之外的情况都带剩余量，供 `aria-label` 直接用。
pub fn label(s: Store) -> String {
    match s.sleep.get() {
        Kind::Off => "睡眠定时".to_string(),
        Kind::EndOfTrack => "本曲结束后暂停".to_string(),
        Kind::At(deadline) => {
            let left = ((deadline - js_sys::Date::now()) / 60_000.0).ceil().max(0.0);
            format!("还剩 {} 分钟", left as i64)
        }
    }
}

/// 到点执行：淡出 → 暂停 → 还原音量 → toast。
///
/// 幂等：先清状态再动手，重复调用不会淡出两次。
pub fn fire(s: Store) {
    if !armed(s) {
        return;
    }
    s.sleep.set(Kind::Off);
    let Some(a) = crate::player::audio() else {
        // 没有 <audio>（比如从未播放过）：状态清掉就够，不必报错
        s.toast("已按睡眠定时暂停".to_string());
        return;
    };
    let from = a.volume();
    leptos::task::spawn_local(async move {
        for i in 1..=FADE_STEPS {
            let v = from * (1.0 - i as f64 / FADE_STEPS as f64);
            let _ = a.set_volume(v.max(0.0));
            gloo_timers::future::TimeoutFuture::new(FADE_MS / FADE_STEPS).await;
        }
        let _ = a.pause();
        // 还原用户音量：不还原的话下次播放整个是哑的，用户只会以为坏了
        crate::player::apply_volume(s);
        s.toast("已按睡眠定时暂停".to_string());
    });
}

/// 起 1 秒一次的检查循环（只起一个）。到点或状态被清就退出。
fn arm(s: Store) {
    if POLLING.with(|c| c.replace(true)) {
        return;
    }
    leptos::task::spawn_local(async move {
        loop {
            gloo_timers::future::TimeoutFuture::new(POLL_MS).await;
            match s.sleep.get_untracked() {
                Kind::Off => break,
                Kind::EndOfTrack => continue, // 由 player.rs 的 ended 处理
                Kind::At(deadline) => {
                    if js_sys::Date::now() >= deadline {
                        fire(s);
                        break;
                    }
                }
            }
        }
        POLLING.with(|c| c.set(false));
    });
}
