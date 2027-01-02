//! `<audio>` 封装：播放/暂停、进度、音量、Media Session、下一首、历史记录。

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::HtmlAudioElement;

use crate::api::{self, Track};
use crate::state::{PlayMode, Store};
use crate::util::{fmt_dur, play_src};

pub const AUDIO_ID: &str = "audio";

thread_local! {
    static AUDIO: RefCell<Option<HtmlAudioElement>> = const { RefCell::new(None) };
    static LAST_REPORTED: RefCell<String> = const { RefCell::new(String::new()) };
    /// 预取用的第二个 `<audio>`（全站最多一个）。它**不参与**常规播放，
    /// 只负责把「下一首」提前拉成 `readyState >= 3`，ended 时与主元素互换角色。
    static AUX: RefCell<Option<HtmlAudioElement>> = const { RefCell::new(None) };
    /// 预取元素里装的是哪首歌（切歌时用来确认「备的就是要播的」）。
    static AUX_TRACK: RefCell<String> = const { RefCell::new(String::new()) };
    /// 预取计划：ended 时直接照着它切，保证「预取的」与「要切的」是同一首
    /// （shuffle 下尤其重要：不能在预取之后重新抽一次）。
    static PLAN: RefCell<Option<(i32, String)>> = const { RefCell::new(None) };
    /// 已经为哪首歌做过预取（同一首只做一次）。
    static PREFETCHED: RefCell<String> = const { RefCell::new(String::new()) };
    /// 下一首的整份音频（`fetch` 下来的 Blob 的 objectURL）以及它对应的曲目 id。
    ///
    /// 为什么不再用「第二个 `<audio>` 去下载」：实测（t142，200KB/s 限速）用元素预取时，
    /// 预取元素缓冲完就被挂起（CDP `Media` 域：`kSuspended`），等 ended 交接、`play()`
    /// 把它 resume 时，Chrome 会**整份重新取一遍**（`kResuming`→`kPlaying` 之间没有新的
    /// `kLoad`，Network 侧却多出一条同 URL、同长度的请求，initiator=other）。
    /// 结果是 2 首 240KB 的曲子下成 480KB。改用 Blob：一次 `fetch` 拿到内存，交接时
    /// `src` 指向 `blob:` URL，媒体管线直接从内存读，不会再走网络。
    static PREFETCH_BLOB: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
    /// 正在进行的整首预取控制器：切歌/丢弃预取时 abort，避免旧请求继续占带宽。
    static PREFETCH_CTRL: RefCell<Option<web_sys::AbortController>> = const { RefCell::new(None) };
    /// 当前正在播放的 Blob objectURL：换歌/清空队列时释放，避免每首整份音频常驻内存。
    static ACTIVE_BLOB: RefCell<Option<String>> = const { RefCell::new(None) };
    /// 会话恢复时的「待定位」：(曲目 id, 秒)。
    ///
    /// 只在对应曲目的 `loadedmetadata` 上消费一次并清空。早先这里是
    /// `restore_current` 里直接 `add_event_listener("loadedmetadata")` 永久挂载、
    /// 不摘除：之后切到任何一首新歌，加载完元数据都会被这个残留监听器
    /// `set_current_time(上次保存的进度)` 拉走 —— 表现就是「换歌不是从零开始」。
    static RESTORE_SEEK: RefCell<Option<(String, f64)>> = const { RefCell::new(None) };
    /// 歌词高精度跟随的 rAF 循环是否已启动（避免重复起循环）。
    static LYRIC_RAF_RUNNING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// 最近一次 `requestAnimationFrame` 的句柄，暂停/结束时用来取消。
    static LYRIC_RAF_ID: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    /// 浏览器端解码任务的代号：切歌/取消时递增，旧任务完成时据此丢弃结果。
    static DECODE_GEN: Cell<u64> = const { Cell::new(0) };
}

/// 取得全站唯一的 `<audio>`：先复用 `index.html` 里已写好的 `<audio id="audio">`，
/// 只有页面上确实没有时才创建并挂到 body。
///
/// 之前这里是「无条件 `create_element` + `append_child`」，而 index.html 已经带了
/// 一个静态 `<audio id="audio">`，于是页面上出现两个同 id 元素：静态那个没有监听器
/// （不播、事件不触发），动态那个才真正播放 —— 一旦有代码用
/// `get_element_by_id("audio")` 取元素，拿到的会是死的那个。所以这里必须是
/// 「找现有 → 没有才建」，保证 DOM 里始终只有一份。
fn make_audio() -> HtmlAudioElement {
    let existing = crate::util::doc()
        .get_element_by_id(AUDIO_ID)
        .and_then(|el| el.dyn_into::<HtmlAudioElement>().ok());
    let a = match existing {
        Some(a) => a,
        None => {
            let a = crate::util::doc()
                .create_element("audio")
                .expect("createElement(audio)")
                .dyn_into::<HtmlAudioElement>()
                .expect("HtmlAudioElement");
            if let Some(body) = crate::util::doc().body() {
                let _ = body.append_child(&a);
            }
            a
        }
    };
    // 属性对两种情况都补齐（静态标签里没写 playsinline，iOS 需要它才能内联播放）。
    let _ = a.set_attribute("id", AUDIO_ID);
    let _ = a.set_attribute("preload", "metadata");
    let _ = a.set_attribute("playsinline", "");
    a
}

pub fn audio() -> Option<HtmlAudioElement> {
    AUDIO.with(|c| {
        if c.borrow().is_none() {
            *c.borrow_mut() = Some(make_audio());
        }
        c.borrow().clone()
    })
}

/// 交换「正在播」与「预取」两个槽位。`id="audio"` 跟着正在播的那个走，
/// 这样任何按 id 取元素的老代码始终拿到出声的那个。
fn swap_slots() {
    let playing = AUDIO.with(|c| c.borrow().clone());
    let spare = AUX.with(|c| c.borrow().clone());
    AUDIO.with(|c| *c.borrow_mut() = spare);
    AUX.with(|c| *c.borrow_mut() = playing.clone());
    if let Some(p) = playing {
        let _ = p.remove_attribute("id");
    }
    if let Some(cur) = AUDIO.with(|c| c.borrow().clone()) {
        let _ = cur.set_attribute("id", AUDIO_ID);
    }
}

/// 两个 `HtmlAudioElement` 是不是同一个 DOM 元素（`PartialEq` 在 web-sys 版本间不稳定，走 Object.is）
fn same(a: &HtmlAudioElement, b: &HtmlAudioElement) -> bool {
    let ja: JsValue = a.clone().into();
    let jb: JsValue = b.clone().into();
    js_sys::Object::is(&ja, &jb)
}

/// 重建主 `<audio>` 元素：音效链检测到无输出（疑似被浏览器判定为跨域静音）并回退直通时用。
/// 旧元素已被 `createMediaElementSource` 永久接入音频图、无法脱离图恢复出声；换一个全新元素
/// 并把播放状态（当前曲目、进度、播放中）接过去，才能恢复有声。
pub fn rebuild_audio_element() {
    let Some(s) = crate::state::try_store() else { return };
    let Some(old) = audio() else { return };
    let src = old.current_src();
    if src.trim().is_empty() {
        return;
    }
    let t = old.current_time();
    let was_playing = !old.paused();
    let vol = old.volume();
    let rate = old.playback_rate();
    let _ = old.pause();
    let Ok(el) = crate::util::doc().create_element("audio") else { return };
    let Ok(new_el) = el.dyn_into::<HtmlAudioElement>() else { return };
    let _ = new_el.set_attribute("id", AUDIO_ID);
    let _ = new_el.set_attribute("preload", "metadata");
    let _ = new_el.set_attribute("playsinline", "");
    new_el.set_volume(vol);
    let _ = new_el.set_playback_rate(rate);
    if let Some(track) = s.current() {
        if t.is_finite() && t > 0.5 {
            RESTORE_SEEK.with(|c| *c.borrow_mut() = Some((track.id.clone(), t)));
        }
    }
    AUDIO.with(|c| *c.borrow_mut() = Some(new_el.clone()));
    if let Some(parent) = old.parent_node() {
        let _ = parent.replace_child(&new_el, &old);
    } else if let Some(body) = crate::util::doc().body() {
        let _ = body.append_child(&new_el);
    }
    crate::audio_fx::forget_element(&old);
    bind_events(&new_el, s);
    new_el.set_src(&src);
    let _ = new_el.load();
    if was_playing {
        let _ = new_el.play();
    }
}

/// 事件处理器只认「当前出声」的那个元素：另一个在预取/静置时也会发事件，
/// 不加这道闸门就会出现「备用元素的 timeupdate 把进度改回 0」这类串台。
fn is_active(a: &HtmlAudioElement) -> bool {
    audio().map(|cur| same(&cur, a)).unwrap_or(false)
}

/// 当前主播放元素的实时播放位置（秒）。
///
/// 只在「主元素正在播放且 `currentTime` 有效」时返回 `Some`；暂停/无效返回 `None`，
/// 调用方回落到 `s.pos`。`<audio>` 的 `timeupdate` 只有约 4Hz，歌词高亮若只靠它
/// 最多滞后 ~250ms，这里给 rAF 逐帧驱动提供高精度时间源。
pub fn live_pos() -> Option<f64> {
    let a = AUDIO.with(|c| c.borrow().clone())?;
    if !is_active(&a) || a.paused() {
        return None;
    }
    let t = a.current_time();
    if t.is_finite() && t >= 0.0 {
        Some(t)
    } else {
        None
    }
}

/// 取全局 `requestAnimationFrame` / `cancelAnimationFrame`（用 Reflect 避免给
/// web-sys 增加 feature 依赖）。
fn raf_fn(name: &str) -> Option<js_sys::Function> {
    let win = web_sys::window()?;
    js_sys::Reflect::get(win.as_ref(), &JsValue::from_str(name))
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()
}

/// 启动歌词高精度跟随循环（幂等：已在运行时不重复起）。
fn start_lyric_raf(s: Store) {
    if LYRIC_RAF_RUNNING.with(|c| c.replace(true)) {
        return;
    }
    schedule_lyric_raf(s);
}

/// 停止歌词跟随循环并取消已排队的下一帧。
fn stop_lyric_raf() {
    let was_running = LYRIC_RAF_RUNNING.with(|c| c.replace(false));
    let id = LYRIC_RAF_ID.with(|c| c.take());
    if !was_running {
        return;
    }
    if let (Some(id), Some(win), Some(cancel)) =
        (id, web_sys::window(), raf_fn("cancelAnimationFrame"))
    {
        let _ = cancel.call1(win.as_ref(), &JsValue::from_f64(id as f64));
    }
}

/// 排下一帧：每帧只驱动 `lyrics::tick`（内部只在当前行变化时才写信号/滚动），
/// 不在这里写 `s.pos`，避免 60fps 触发整页重渲染；页面切后台 rAF 自动暂停无妨。
fn schedule_lyric_raf(s: Store) {
    let Some(win) = web_sys::window() else {
        stop_lyric_raf();
        return;
    };
    let Some(raf) = raf_fn("requestAnimationFrame") else {
        stop_lyric_raf();
        return;
    };
    // 一次性闭包：执行后由 wasm-bindgen 释放，避免 60fps 下逐帧泄漏 Closure。
    let cb = Closure::once_into_js(move || {
        if !LYRIC_RAF_RUNNING.with(|c| c.get()) {
            return;
        }
        let Some(a) = AUDIO.with(|c| c.borrow().clone()) else {
            stop_lyric_raf();
            return;
        };
        if a.paused() {
            stop_lyric_raf();
            return;
        }
        crate::lyrics::tick(s);
        schedule_lyric_raf(s);
    });
    let cb: &js_sys::Function = cb.unchecked_ref();
    match raf.call1(win.as_ref(), cb).ok().and_then(|v| v.as_f64()) {
        Some(id) => LYRIC_RAF_ID.with(|c| c.set(Some(id as i32))),
        None => stop_lyric_raf(),
    }
}

/// 拿到（必要时创建）预取元素。它没有 `id`：`document.querySelectorAll('audio')`
/// 会是 2，但 `#audio` 始终唯一，页面里没有任何 `get_element_by_id("audio")` 会拿到它。
fn aux_audio(s: Store) -> Option<HtmlAudioElement> {
    AUX.with(|c| {
        if c.borrow().is_none() {
            let a = crate::util::doc()
                .create_element("audio")
                .ok()?
                .dyn_into::<HtmlAudioElement>()
                .ok()?;
            let _ = a.set_attribute("data-role", "prefetch");
            let _ = a.set_attribute("preload", "auto");
            let _ = a.set_attribute("playsinline", "");
            if let Some(body) = crate::util::doc().body() {
                let _ = body.append_child(&a);
            }
            a.set_volume(if s.muted.get_untracked() { 0.0 } else { s.volume.get_untracked() });
            bind_events(&a, s);
            crate::audio_fx::attach_element(&a);
            *c.borrow_mut() = Some(a);
        }
        c.borrow().clone()
    })
}

fn on(a: &HtmlAudioElement, ev: &str, f: impl FnMut() + 'static) {
    let cb = Closure::<dyn FnMut()>::new(f);
    let _ = a.add_event_listener_with_callback(ev, cb.as_ref().unchecked_ref());
    cb.forget();
}

pub fn init(s: Store) {
    let Some(a) = audio() else { return };
    a.set_volume(s.volume.get_untracked());
    bind_events(&a, s);
    // 页面切到后台 / 被丢弃前也落一次：手机上最常见的退出方式
    {
        let d = crate::util::doc();
        let target: &web_sys::EventTarget = d.as_ref();
        let cb = Closure::<dyn FnMut()>::new(move || {
            if crate::util::doc().hidden() {
                crate::persist::save(s);
            }
        });
        let _ =
            target.add_event_listener_with_callback("visibilitychange", cb.as_ref().unchecked_ref());
        cb.forget();
    }
    // 空间有限：Media Session 动作绑定
    bind_media_actions(s);
    // 音效：上次开着的话懒建 Web Audio 引擎并接上当前 <audio>（默认关闭 = 完全不碰音频管线）
    crate::audio_fx::init_from_prefs();
}

/// 给一个 `<audio>` 挂全套播放事件。主元素与预取元素挂同一套，
/// 由 `is_active` 决定谁真正驱动 UI。
fn bind_events(a: &HtmlAudioElement, s: Store) {
    {
        let a2 = a.clone();
        on(a, "timeupdate", move || {
            if !is_active(&a2) {
                return;
            }
            s.pos.set(a2.current_time());
            crate::lyrics::tick(s);
            // 进度节流落盘（每 5 秒最多一次），刷新/重启后能接着听
            crate::persist::tick(s);
            update_position_state(s);
            maybe_prefetch(s, a2.current_time());
        });
    }
    {
        let a2 = a.clone();
        on(a, "durationchange", move || {
            if !is_active(&a2) {
                return;
            }
            let d = a2.duration();
            if d.is_finite() && d > 0.0 {
                s.dur.set(d);
                // 时长变化会改变自动缩放（歌词轴 end / duration），立刻重算当前行。
                crate::lyrics::tick(s);
            }
        });
    }
    {
        // 会话恢复：只对「恢复的那一首」跳回上次进度，新曲加载元数据不受影响。
        let a2 = a.clone();
        on(a, "loadedmetadata", move || {
            if !is_active(&a2) {
                return;
            }
            if let Some((id, pos)) = RESTORE_SEEK.with(|c| c.borrow_mut().take()) {
                let same = s.current().map(|t| t.id == id).unwrap_or(false);
                if same {
                    let _ = a2.set_current_time(pos);
                    s.pos.set(pos);
                }
            }
            // 元数据到达后 duration 才是真实的；恢复进度后也要按新位置重算歌词。
            crate::lyrics::tick(s);
        });
    }
    {
        let a2 = a.clone();
        on(a, "play", move || {
            if !is_active(&a2) {
                return;
            }
            s.playing.set(true);
            start_lyric_raf(s);
        });
    }
    {
        let a2 = a.clone();
        on(a, "pause", move || {
            if !is_active(&a2) {
                return;
            }
            s.playing.set(false);
            stop_lyric_raf();
            // 暂停瞬间补记一次真实播放位置：timeupdate 约 4Hz，最后一次可能滞后 250ms，
            // 不补的话暂停时歌词高亮会停在上一行、恢复播放时也会跳一下。
            let t = a2.current_time();
            if t.is_finite() && t >= 0.0 {
                s.pos.set(t);
            }
            crate::lyrics::tick(s);
            // 加载中用户暂停：停掉「加载中…」。另外 load() 换源时浏览器可能补发
            // 旧曲的 pause，此时新曲已经调用 play()（paused=false），不能误清新曲的 loading。
            if a2.paused() {
                s.end_loading();
            }
            // 暂停是最可靠的落盘点（用户随时可能关页面）
            crate::persist::save(s);
        });
    }
    {
        let a2 = a.clone();
        on(a, "playing", move || {
            if !is_active(&a2) {
                return;
            }
            s.end_loading();
            if let Some(t) = s.current() {
                crate::play_status::note_playing(&t.id);
            }
            // 兜底：个别浏览器 play 事件与 playing 事件顺序不同，这里再确保 rAF 已启动。
            start_lyric_raf(s);
        });
    }
    {
        let a2 = a.clone();
        on(a, "canplay", move || {
            if !is_active(&a2) {
                return;
            }
            s.end_loading();
        });
    }
    {
        // 拖动进度条 / 点歌词跳转后，浏览器异步完成 seek；以 seeked 的实际位置为准，
        // 避免拖动过程中旧的 timeupdate 把歌词高亮留在旧位置。
        let a2 = a.clone();
        on(a, "seeked", move || {
            if !is_active(&a2) {
                return;
            }
            let t = a2.current_time();
            if t.is_finite() && t >= 0.0 {
                s.pos.set(t);
            }
            crate::lyrics::tick(s);
        });
    }
    {
        let a2 = a.clone();
        on(a, "ended", move || {
            if !is_active(&a2) {
                return;
            }
            stop_lyric_raf();
            s.end_loading();
            on_ended(s);
        });
    }
    {
        let me = s;
        let a2 = a.clone();
        on(a, "error", move || {
            if !is_active(&a2) {
                // 预取失败不影响当前播放，静默丢弃即可
                clear_prefetch();
                return;
            }
            me.end_loading();
            // 失败不自动切歌（只有自然播完 ended 才自动下一首）：停在当前曲目并暂停，
            // 把选择权交给用户。在线曲目直接在当前曲目上打开「换源 / 其他版本」面板；
            // 面板侧按曲目身份去重，与 resolve 失败路径共用同一次提示。
            clear_prefetch();
            let cur = me.current();
            let src = cur
                .as_ref()
                .map(|t| {
                    if crate::util::is_local_track(t) {
                        crate::util::LOCAL_BADGE.to_string()
                    } else {
                        crate::source::label(&t.online_source)
                    }
                })
                .unwrap_or_else(|| crate::util::LOCAL_BADGE.to_string());
            // 在线曲目：`<audio>` 的 error 事件拿不到 HTTP 状态码，403/404 时
            // 服务端的 `message`（如「解析结果里没有可播直链」「缺少 id 或 url」）
            // 才是用户真正需要的原因。这里补一次同 URL 的探测，把原话带上。
            let online_url = cur
                .as_ref()
                .filter(|t| crate::util::is_online_track(t))
                .map(play_src);
            let _ = a2.pause();
            me.playing.set(false);
            if let Some(t) = cur.as_ref().filter(|t| crate::util::is_online_track(t)) {
                crate::play_status::note_play_error(&t.id, "音频直链不可播（浏览器 audio error）");
                crate::views::now::prompt_swap_failure(
                    t,
                    "当前音源的直链不可播，已暂停播放；请选择其他版本或来源",
                );
                fail_toast(
                    me,
                    format!("{src} 直链不可用，已暂停并保留当前歌曲，可在换源面板选择其他版本"),
                    online_url,
                    Some(t.id.clone()),
                );
            } else {
                fail_toast(
                    me,
                    format!("{src} 音频无法播放，已暂停并保留当前歌曲（歌曲仍在队列中）"),
                    None,
                    None,
                );
            }
        });
    }
}

/// 播放失败时的提示：本地曲目直接给通用文案；在线曲目再探测一次 URL，
/// 把服务端返回的 `message` 拼到文案后面（读不到就退回通用文案）。
fn fail_toast(
    s: Store,
    base: String,
    online_url: Option<String>,
    track_id: Option<String>,
) {
    let Some(url) = online_url else {
        s.toast(base);
        return;
    };
    leptos::task::spawn_local(async move {
        let detail = match api::get::<serde_json::Value>(&url).await {
            Ok(_) => String::new(),
            Err(e) => e,
        };
        let useless = detail.is_empty()
            || detail.contains("合法 JSON")
            || detail.contains("字段不匹配");
        if useless {
            s.toast(base);
        } else {
            if let Some(tid) = track_id.as_deref() {
                crate::play_status::note_play_error(tid, detail.clone());
            }
            s.toast(format!("{base}：{detail}"));
        }
    });
}

/// 播放自然结束：优先用预取好的元素直接交接，否则走原来的 `advance`。
fn on_ended(s: Store) {
    dbg_count("pf_ended");
    // 睡眠定时「本曲结束」：到这儿就停，**不**自动下一首。
    // 先丢备用元素再 fire——否则交接逻辑正好在这一刻顶上，定时等于没设。
    if crate::sleep::end_of_track(s) {
        clear_prefetch();
        crate::sleep::fire(s);
        return;
    }
    // 单曲循环不预取，也不交接
    if s.mode.get_untracked() == PlayMode::One {
        advance(s, true);
        return;
    }
    let plan = PLAN.with(|c| c.borrow_mut().take());
    if let Some((ni, want)) = plan {
        let aux = AUX.with(|c| c.borrow().clone());
        if let Some(aux) = aux {
            let prepared = AUX_TRACK.with(|c| c.borrow().clone());
            if prepared == want {
                // 备的就是要播的：一律交接。哪怕还没缓冲满，也比让老元素
                // 重新发一次同曲请求更快（且不会产生重复下载）。
                // Blob 在内存里也算「备好了」：它不需要元素先攒 buffered
                dbg_count(if blob_ready(&want) || ready_to_take(&aux) {
                    "pf_swap"
                } else {
                    "pf_swap_partial"
                });
                swap_to_prefetched(s, aux, ni);
                return;
            }
            dbg_count("pf_mismatch");
        }
    } else {
        dbg_count("pf_noplan");
    }
    clear_prefetch();
    advance(s, true);
}

/// 预取元素是不是真的「攒够了」能立刻出声。
/// 只判 `readyState >= 3` 不够：Chrome 会给非播放中的媒体降网络优先级，
/// 拿到一小段缓冲就报 HAVE_FUTURE_DATA，真到 `play()` 又卡 1 秒多。
fn ready_to_take(a: &HtmlAudioElement) -> bool {
    if a.ready_state() < 3 {
        return false;
    }
    let d = a.duration();
    if !(d.is_finite() && d > 0.0) {
        return a.ready_state() >= 4;
    }
    // web-sys 这一版没开 `TimeRanges` feature，直接反射读 `buffered`
    let Ok(b) = js_sys::Reflect::get(a.as_ref(), &JsValue::from_str("buffered")) else {
        return a.ready_state() >= 4;
    };
    let Some(len) = js_sys::Reflect::get(&b, &JsValue::from_str("length"))
        .ok()
        .and_then(|v| v.as_f64())
    else {
        return a.ready_state() >= 4;
    };
    if len < 1.0 {
        return false;
    }
    let Ok(end_fn) = js_sys::Reflect::get(&b, &JsValue::from_str("end")) else {
        return a.ready_state() >= 4;
    };
    let Some(end_fn) = end_fn.dyn_ref::<js_sys::Function>() else {
        return a.ready_state() >= 4;
    };
    let end = end_fn
        .call1(&b, &JsValue::from_f64(len - 1.0))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    // 判据放宽到「能马上出声」：rs>=4 直接认；否则至少 2 秒可播缓冲。
    // 更严的「整首缓冲完」在限速下经常等不到，错过交接反而退化成 2 秒以上的重取。
    a.ready_state() >= 4 || end >= 2.0 || end >= d - 1.0
}

/// 把预取元素接上来当主播放器：两个元素互换角色，不做 src 重载。
fn swap_to_prefetched(s: Store, aux: HtmlAudioElement, ni: i32) {
    let old = audio();
    // 老元素可能正播着一个 Blob：等 old 真正清空后再 revoke，别在它还引用时提前释放。
    let prev_active = ACTIVE_BLOB.with(|c| c.borrow_mut().take());
    RESTORE_SEEK.with(|c| *c.borrow_mut() = None);
    // 立刻放掉老元素：它已经 ended，不会有第二份声音；拖到之后再 pause
    // 反而实测更差（2.2s 级别的抖动）。
    if let Some(old) = old.clone() {
        let _ = old.pause();
    }
    s.qindex.set(ni);
    swap_slots();
    aux.set_volume(if s.muted.get_untracked() {
        0.0
    } else {
        s.volume.get_untracked()
    });
    // 有 Blob 就改成从内存喂（`src = blob:`）：媒体管线不再发网络请求，
    // 也就不会出现「挂起后被整份重取」（见 `PREFETCH_BLOB` 的注释）。
    // 交接后这个 Blob URL 就归正在播的元素用了：从预取槽里**取走**（不 revoke），
    // 否则为下一首预取时会把「正在播的 URL」当成旧预取释放掉（播放中途卡死）。
    let handoff_blob = PREFETCH_BLOB.with(|c| c.borrow_mut().take());
    if let Some((_, u)) = handoff_blob {
        ACTIVE_BLOB.with(|c| *c.borrow_mut() = Some(u.clone()));
        aux.set_src(&u);
        let _ = aux.load();
        dbg_count("pf_blob_use");
    } else if let Some(t) = s.current() {
        // Blob 还没到（整份 fetch 慢于本曲结束）：退回让元素自己取流，
        // 否则新元素 src 是空的，swap 完就是「静音但显示在播」。
        aux.set_src(&play_src(&t));
        let _ = aux.load();
        dbg_count("pf_fallback");
    }
    crate::audio_fx::on_track_loaded(&aux.current_src());
    let _ = aux.play();
    s.playing.set(true);
    s.end_loading();
    s.pos.set(0.0);
    if let Some(t) = s.current() {
        s.dur.set(t.duration as f64);
        s.lyric_for.set(t.id.clone());
        crate::lyrics::load(s, &t);
        crate::online_info::load(s, &t);
        install_media_session(s);
        report_history(s, &t);
    }
    crate::persist::save(s);
    if let Some(old) = old {
        // 老元素清干净，变成下一次预取的目标
        let _ = old.remove_attribute("src");
        let _ = old.load();
        // 万一新元素播放被拦（iOS 无手势），400ms 后自愈
        let aux2 = aux.clone();
        leptos::task::spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(400).await;
            if aux2.paused() {
                crate::audio_fx::resume_if_enabled();
                let _ = aux2.play();
            }
        });
    }
    if let Some(u) = prev_active {
        revoke_object_url(&u);
    }
    clear_prefetch_state_only();
    // 新曲目还没为它预取过：清掉「已为哪首预取」的标记，播到后段时才会去备下一首
    PREFETCHED.with(|c| c.borrow_mut().clear());
    maybe_prefetch(s, 0.0);
}

/// 清掉预取计划/记录（不动元素本身）
fn clear_prefetch_state_only() {
    PLAN.with(|c| *c.borrow_mut() = None);
    AUX_TRACK.with(|c| c.borrow_mut().clear());
}

/// 丢弃预取：`removeAttribute('src'); load()`，立刻停止后台下载
fn clear_prefetch() {
    clear_prefetch_state_only();
    PREFETCHED.with(|c| c.borrow_mut().clear());
    if let Some(ctrl) = PREFETCH_CTRL.with(|c| c.borrow_mut().take()) {
        ctrl.abort();
    }
    // 丢掉还没用上的 Blob（它的 objectURL 也要一起释放，否则内存泄漏）
    if let Some((_, u)) = PREFETCH_BLOB.with(|c| c.borrow_mut().take()) {
        revoke_object_url(&u);
    }
    if let Some(aux) = AUX.with(|c| c.borrow().clone()) {
        let _ = aux.pause();
        let _ = aux.remove_attribute("src");
        let _ = aux.load();
    }
}

/// 对外暴露的「丢备用元素」：睡眠定时一设上就调，
/// 保证当前曲播完后没有别的元素能顶上。
pub fn discard_prefetch() {
    clear_prefetch();
}

/// `navigator.connection.saveData` 为真时不许预取（省流量模式）
fn save_data() -> bool {
    let Some(win) = web_sys::window() else { return false };
    let nav = win.navigator();
    let Ok(conn) = js_sys::Reflect::get(&nav, &JsValue::from_str("connection")) else {
        return false;
    };
    if conn.is_undefined() || conn.is_null() {
        return false;
    }
    js_sys::Reflect::get(&conn, &JsValue::from_str("saveData"))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// 预取「下一首」的整份音频到一个 Blob（见 `PREFETCH_BLOB` 的说明）。
///
/// 全程走 JS（`fetch` → `response.blob()` → `URL.createObjectURL`），
/// 这样不用给 `web-sys` 加 `Blob` / `Url` feature。
fn start_blob_prefetch(track: &crate::api::Track) {
    let Some(win) = web_sys::window() else { return };
    let id = track.id.clone();
    let url = crate::api::abs_url(&play_src(track));
    // 先停掉上一份还在路上的预取，别让两个后台下载叠加。
    if let Some(old) = PREFETCH_CTRL.with(|c| c.borrow_mut().take()) {
        old.abort();
    }
    let fetched = (|| -> Option<js_sys::Promise> {
        let ctrl = web_sys::AbortController::new().ok()?;
        let init = web_sys::RequestInit::new();
        init.set_method("GET");
        init.set_mode(web_sys::RequestMode::SameOrigin);
        init.set_signal(Some(&ctrl.signal()));
        if let Some(t) = api::token() {
            if let Ok(h) = web_sys::Headers::new() {
                if h.set("Authorization", &format!("Bearer {t}")).is_ok() {
                    let hv: JsValue = h.into();
                    init.set_headers(&hv);
                }
            }
        }
        let req = web_sys::Request::new_with_str_and_init(&url, &init).ok()?;
        let p = win.fetch_with_request(&req);
        PREFETCH_CTRL.with(|c| *c.borrow_mut() = Some(ctrl));
        Some(p)
    })();
    let Some(fetched) = fetched else { return };
    let want = id.clone();
    leptos::task::spawn_local(async move {
        let Ok(resp) = wasm_bindgen_futures::JsFuture::from(fetched).await else {
            return;
        };
        let ok = js_sys::Reflect::get(&resp, &JsValue::from_str("ok"))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !ok {
            return;
        }
        let blob = (|| -> Option<js_sys::Promise> {
            let f = js_sys::Reflect::get(&resp, &JsValue::from_str("blob")).ok()?;
            let f = f.dyn_into::<js_sys::Function>().ok()?;
            f.call0(&resp).ok()?.dyn_into::<js_sys::Promise>().ok()
        })();
        let Some(blob) = blob else { return };
        let Ok(blob) = wasm_bindgen_futures::JsFuture::from(blob).await else {
            return;
        };
        // 太大的曲子不占内存（32 MiB 上限）：退回「不预取」，比多下一倍流量强
        let size = js_sys::Reflect::get(&blob, &JsValue::from_str("size"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        if size > 32.0 * 1024.0 * 1024.0 {
            dbg_count("pf_blob_too_big");
            return;
        }
        let Some(w) = web_sys::window() else { return };
        let made = (|| -> Option<String> {
            let ctor = js_sys::Reflect::get(w.as_ref(), &JsValue::from_str("URL")).ok()?;
            let f = js_sys::Reflect::get(&ctor, &JsValue::from_str("createObjectURL")).ok()?;
            let f = f.dyn_into::<js_sys::Function>().ok()?;
            f.call1(&ctor, &blob).ok()?.as_string()
        })();
        let Some(obj) = made else { return };
        // 交接前计划可能已经变了：不是「要播的那首」就丢掉，别占内存
        let wanted = PLAN.with(|c| {
            c.borrow()
                .as_ref()
                .map(|(_, id)| id.as_str() == want.as_str())
                .unwrap_or(false)
        });
        if !wanted {
            revoke_object_url(&obj);
            return;
        }
        PREFETCH_BLOB.with(|c| {
            if let Some((_, old)) = c.borrow_mut().replace((want, obj)) {
                revoke_object_url(&old);
            }
        });
        dbg_count("pf_blob");
    });
}

fn revoke_object_url(u: &str) {
    let Some(win) = web_sys::window() else { return };
    // 可观测：`pf_blob_revoke` 每次释放 +1（自测脚本读 window 上的计数），
    // 没这个数就看不出「Blob 到底有没有被放掉」——泄漏整首音频比多下一次更糟。
    dbg_count("pf_blob_revoke");
    let _ = (|| -> Option<()> {
        let ctor = js_sys::Reflect::get(win.as_ref(), &JsValue::from_str("URL")).ok()?;
        let f = js_sys::Reflect::get(&ctor, &JsValue::from_str("revokeObjectURL")).ok()?;
        let f = f.dyn_into::<js_sys::Function>().ok()?;
        f.call1(&ctor, &JsValue::from_str(u)).ok()?;
        Some(())
    })();
}

fn bump_decode_gen() -> u64 {
    DECODE_GEN.with(|g| {
        let v = g.get().wrapping_add(1);
        g.set(v);
        v
    })
}

fn window_fn(name: &str) -> Option<js_sys::Function> {
    let win = web_sys::window()?;
    js_sys::Reflect::get(win.as_ref(), &JsValue::from_str(name))
        .ok()?
        .dyn_into::<js_sys::Function>()
        .ok()
}

fn cancel_browser_decode() {
    if let Some(f) = window_fn("tyDecodeCancel") {
        let _ = f.call0(&JsValue::NULL);
    }
}

/// 取消当前浏览器解码任务并作废旧代号（切歌/清空队列/暂停时调用）。
fn abort_browser_decode(s: Store) {
    bump_decode_gen();
    cancel_browser_decode();
    s.decoding.set(false);
}

fn js_err_text(e: JsValue) -> String {
    if let Some(msg) = js_sys::Reflect::get(&e, &JsValue::from_str("message"))
        .ok()
        .and_then(|v| v.as_string())
    {
        if !msg.trim().is_empty() {
            return msg;
        }
    }
    if let Some(s) = e.as_string() {
        return s;
    }
    format!("{e:?}")
}

/// 让主线程的 `window.tyDecodeAudio` 在 Worker 里把原始音频解成 WAV Blob URL。
async fn decode_in_browser(url: &str, ext: &str) -> Result<(String, u32), String> {
    let f = window_fn("tyDecodeAudio").ok_or_else(|| "浏览器解码组件未加载".to_string())?;
    let pv = f
        .call2(&JsValue::NULL, &JsValue::from_str(url), &JsValue::from_str(ext))
        .map_err(js_err_text)?;
    let promise: js_sys::Promise = pv.dyn_into().map_err(|_| "解码接口返回异常".to_string())?;
    let val = wasm_bindgen_futures::JsFuture::from(promise)
        .await
        .map_err(js_err_text)?;
    let url_v = js_sys::Reflect::get(&val, &JsValue::from_str("url")).map_err(js_err_text)?;
    let url_s = url_v
        .as_string()
        .ok_or_else(|| "解码结果缺少地址".to_string())?;
    if url_s.is_empty() {
        return Err("解码结果为空".to_string());
    }
    let bytes = js_sys::Reflect::get(&val, &JsValue::from_str("bytes"))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as u32;
    Ok((url_s, bytes))
}

/// 对当前元素发起 `play()`，并处理被拒时把 UI 落回暂停态。
fn kick_play(s: Store, a: &HtmlAudioElement, want_id: &str) {
    match a.play() {
        Ok(promise) => {
            let a2 = a.clone();
            let want = want_id.to_string();
            leptos::task::spawn_local(async move {
                if wasm_bindgen_futures::JsFuture::from(promise).await.is_ok() {
                    return;
                }
                let same_track = {
                    let i = s.qindex.get_untracked();
                    i >= 0
                        && s.queue
                            .get_untracked()
                            .get(i as usize)
                            .map(|c| c.id == want)
                            .unwrap_or(false)
                };
                if same_track && a2.paused() && is_active(&a2) {
                    s.end_loading();
                    s.playing.set(false);
                }
            });
        }
        Err(_) => {
            s.end_loading();
            s.playing.set(false);
        }
    }
    s.playing.set(true);
}

/// 预取的下一首是不是已经整份在内存里（可以立刻出声）。
fn blob_ready(id: &str) -> bool {
    PREFETCH_BLOB.with(|c| {
        c.borrow()
            .as_ref()
            .map(|(i, _)| i.as_str() == id)
            .unwrap_or(false)
    })
}

/// 自测用的轻量计数：只往 `window` 上累加数字，纯观测、不参与业务逻辑。
fn dbg_count(k: &str) {
    let Some(win) = web_sys::window() else { return };
    let cur = js_sys::Reflect::get(win.as_ref(), &JsValue::from_str(k))
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let _ = js_sys::Reflect::set(
        win.as_ref(),
        &JsValue::from_str(k),
        &JsValue::from_f64(cur + 1.0),
    );
}

/// 预取时机：**已播 20 秒**或**剩余 ≤ 30 秒**（先到者），且每首只做一次。
///
/// 四种边界：
/// - 队列末尾且非循环：不预取（没有下一首）
/// - 单曲循环：不预取（ended 只会 seek 回 0）
/// - 随机播放：现在就抽定下一首并记进 `PLAN`，ended 时照它切（否则两次随机会不一致）
/// - 列表循环：末尾时预取第 0 首
fn maybe_prefetch(s: Store, pos: f64) {
    dbg_count("pf_calls");
    // 睡眠定时生效期间不预取：定了「本曲结束就停」还提前下载下一首，
    // 既浪费流量，也让「停止」变得不可信（备用元素一接上就继续出声）。
    if crate::sleep::armed(s) {
        return;
    }
    // SAFETY: 计数器定义在文件下方（dbg_count），这里只做自测观测
    let Some(cur) = s.current() else { return };
    if s.queue.get_untracked().len() < 2 || s.mode.get_untracked() == PlayMode::One || save_data() {
        return;
    }
    let dur = s.dur.get_untracked();
    let soon = pos >= 20.0 || (dur.is_finite() && dur > 0.0 && dur - pos <= 30.0);
    if !soon {
        return;
    }
    if PREFETCHED.with(|c| c.borrow().as_str() == cur.id.as_str()) {
        return;
    }
    let Some(ni) = pick_next(s, true) else { return };
    let Some(mut next) = s.queue.get_untracked().get(ni as usize).cloned() else {
        return;
    };
    // 下一首若记有替换版本，预取/播放地址必须按替换版本来（id 仍为原曲 id）
    crate::util::swap_apply(&mut next);
    // 本地曲目不做整首 Blob 预取：本地文件直接从服务端流式播放；把下一首
    // （动辄 20~40MB 的无损）整份 fetch 到内存会和正在播放的曲目抢带宽与
    // 内存，手机/远程访问时反而表现为「一卡一卡」。在线曲目才预取，因为
    // 在线取链/代理的等待才是下一首卡顿的主因。
    if !crate::util::is_online_track(&next) {
        PLAN.with(|c| *c.borrow_mut() = None);
        PREFETCHED.with(|c| *c.borrow_mut() = cur.id.clone());
        return;
    }
    let Some(aux) = aux_audio(s) else { return };
    // 已经备过同一首（Blob 已在内存）：只记计划，不重复下载
    if AUX_TRACK.with(|c| c.borrow().as_str() == next.id.as_str()) && blob_ready(&next.id) {
        PLAN.with(|c| *c.borrow_mut() = Some((ni, next.id.clone())));
        PREFETCHED.with(|c| *c.borrow_mut() = cur.id.clone());
        return;
    }
    // 用 `fetch` 把整首拉进 Blob，而不是让备用元素自己下载：
    // 备用元素缓冲完会被挂起，交接时 Chrome 会整份重取一次（见 `PREFETCH_BLOB`）。
    aux.set_volume(if s.muted.get_untracked() {
        0.0
    } else {
        s.volume.get_untracked()
    });
    start_blob_prefetch(&next);
    dbg_count("pf_start");
    AUX_TRACK.with(|c| *c.borrow_mut() = next.id.clone());
    PLAN.with(|c| *c.borrow_mut() = Some((ni, next.id.clone())));
    PREFETCHED.with(|c| *c.borrow_mut() = cur.id.clone());
}

/// 与 `advance` 同一套选曲规则，抽出来给「预取」和「切歌」共用。
fn pick_next(s: Store, auto: bool) -> Option<i32> {
    let n = s.queue.get_untracked().len() as i32;
    if n == 0 {
        return None;
    }
    let mode = s.mode.get_untracked();
    if auto && mode == PlayMode::One {
        return None;
    }
    let i = s.qindex.get_untracked();
    let ni = if mode == PlayMode::Shuffle && n > 1 {
        let r = (js_sys::Math::random() * n as f64).floor() as i32;
        if r == i {
            (r + 1) % n
        } else {
            r
        }
    } else if i + 1 >= n {
        0
    } else {
        i + 1
    };
    Some(ni)
}


/// 取 `navigator.mediaSession`；不支持时返回 None（用 Reflect，避开 web-sys 版本差异）
fn media_session() -> Option<JsValue> {
    let win = web_sys::window()?;
    let nav = win.navigator();
    let ms = js_sys::Reflect::get(&nav, &JsValue::from_str("mediaSession")).ok()?;
    if ms.is_undefined() || ms.is_null() {
        None
    } else {
        Some(ms)
    }
}

fn bind_media_actions(s: Store) {
    let Some(ms) = media_session() else { return };
    let Ok(handler) = js_sys::Reflect::get(&ms, &JsValue::from_str("setActionHandler")) else {
        return;
    };
    let Some(handler) = handler.dyn_ref::<js_sys::Function>() else {
        return;
    };
    let set = |act: &str, f: Box<dyn FnMut()>| {
        let cb = Closure::<dyn FnMut()>::new(f);
        let f_obj: &js_sys::Function = cb.as_ref().unchecked_ref();
        let _ = handler.call2(&ms, &JsValue::from_str(act), f_obj);
        cb.forget();
    };
    set("play", Box::new(move || toggle(s)));
    set("pause", Box::new(move || toggle(s)));
    set("nexttrack", Box::new(move || advance(s, false)));
    set("previoustrack", Box::new(move || back(s)));
    set("seekbackward", Box::new(move || seek_rel(s, -10.0)));
    set("seekforward", Box::new(move || seek_rel(s, 10.0)));
    // seekto 带 `details.seekTime`：单独用带参闭包，别塞进无参的 `set`
    let cb = Closure::<dyn FnMut(JsValue)>::new(move |d: JsValue| {
        let ms = js_sys::Reflect::get(&d, &JsValue::from_str("seekTime"))
            .ok()
            .and_then(|v| v.as_f64());
        if let Some(t) = ms {
            // 注意：这里只调既有 store/player 方法，不做任何 DOM 类型转换
            seek(s, t);
        }
    });
    let f_obj: &js_sys::Function = cb.as_ref().unchecked_ref();
    let _ = handler.call2(&ms, &JsValue::from_str("seekto"), f_obj);
    cb.forget();
}

/// 把当前播放位置同步到系统媒体面板（锁屏进度条 / 车机）。
/// 位置状态更新很便宜，但没必要每帧写：`timeupdate` 本来就是 ~4Hz，这里限到 1 秒。
pub fn update_position_state(s: Store) {
    thread_local! {
        static LAST: std::cell::Cell<f64> = const { std::cell::Cell::new(-1e9) };
    }
    let Some(ms) = media_session() else { return };
    let pos = s.pos.get_untracked();
    let dur = s.dur.get_untracked();
    if !(dur.is_finite() && dur > 0.0) {
        return;
    }
    let last = LAST.with(|c| c.get());
    if (pos - last).abs() < 1.0 {
        return;
    }
    LAST.with(|c| c.set(pos));
    let Ok(f) = js_sys::Reflect::get(&ms, &JsValue::from_str("setPositionState")) else {
        return;
    };
    let Some(f) = f.dyn_ref::<js_sys::Function>() else {
        return;
    };
    let o = js_sys::Object::new();
    let _ = js_sys::Reflect::set(
        &o,
        &JsValue::from_str("duration"),
        &JsValue::from_f64(dur),
    );
    let _ = js_sys::Reflect::set(
        &o,
        &JsValue::from_str("playbackRate"),
        &JsValue::from_f64(1.0),
    );
    let _ = js_sys::Reflect::set(
        &o,
        &JsValue::from_str("position"),
        &JsValue::from_f64(pos.clamp(0.0, dur)),
    );
    let _ = f.call1(&ms, &o);
}

/// 恢复上次会话：把 `<audio>` 挂到当前曲、seek 回上次进度，但**保持暂停**。
/// （`load_current` 会 `play()`，浏览器在无手势时本来也会拒绝，这里显式不播。）
pub fn restore_current(s: Store, pos: f64) {
    let Some(t) = s.current() else { return };
    let Some(a) = audio() else { return };
    let prev_blob = ACTIVE_BLOB.with(|c| c.borrow_mut().take());
    if pos > 0.0 {
        // 先登记再 load：元数据事件是异步的，但登记在 load 之前最稳。
        RESTORE_SEEK.with(|c| *c.borrow_mut() = Some((t.id.clone(), pos)));
    }
    let need_decode = crate::util::needs_browser_decode(&t);
    if need_decode {
        // 需要浏览器解码的格式先不设 src：用户点播放时由 load_current 走解码分支。
        a.set_src("");
        let _ = a.load();
    } else {
        a.set_src(&play_src(&t));
        let _ = a.load();
        let _ = a.pause();
    }
    if let Some(u) = prev_blob {
        revoke_object_url(&u);
    }
    if !need_decode {
        crate::audio_fx::on_track_loaded(&play_src(&t));
    }
    s.playing.set(false);
    s.end_loading();
    s.dur.set(t.duration as f64);
    s.lyric_for.set(t.id.clone());
    // 恢复会话同样要有歌词与在线播放信息（之前只设了 lyric_for，刷新后歌词一直空着）
    crate::lyrics::load(s, &t);
    crate::online_info::load(s, &t);
    install_media_session(s);
}

/// 把当前曲目写进系统媒体面板（失败静默）
pub fn install_media_session(s: Store) {
    let Some(t) = s.current() else { return };
    let Some(ms) = media_session() else { return };
    let artist = if t.artist.is_empty() {
        t.album_artist.clone()
    } else {
        t.artist.clone()
    };
    // 注意：`navigator.mediaSession.metadata` 的类型是 `MediaMetadata`，**不能**塞普通
    // 对象（赋值会被静默忽略，`metadata` 一直是 null，锁屏就不显示歌名）。
    // 当前 web-sys 版本没导出 `MediaMetadata` 类型，所以直接 `new MediaMetadata({...})`。
    let init = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&init, &JsValue::from_str("title"), &JsValue::from_str(&t.title));
    let _ = js_sys::Reflect::set(&init, &JsValue::from_str("artist"), &JsValue::from_str(&artist));
    let _ = js_sys::Reflect::set(&init, &JsValue::from_str("album"), &JsValue::from_str(&t.album));
    let cover = crate::util::track_cover(&t);
    if !cover.is_empty() {
        let art = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&art, &JsValue::from_str("src"), &JsValue::from_str(&cover));
        let _ = js_sys::Reflect::set(
            &art,
            &JsValue::from_str("sizes"),
            &JsValue::from_str("512x512"),
        );
        let arr = js_sys::Array::new();
        arr.push(&art);
        let _ = js_sys::Reflect::set(&init, &JsValue::from_str("artwork"), &arr);
    }
    let Ok(ctor) = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("MediaMetadata"))
        .map(|v| v.dyn_into::<js_sys::Function>())
    else {
        return;
    };
    let Ok(ctor) = ctor else { return };
    let args = js_sys::Array::of1(&init.into());
    let Ok(md) = js_sys::Reflect::construct(&ctor, &args) else {
        return;
    };
    // 会话对象本身仍走 Reflect（web-sys 的 `MediaSession` 类型没在这个版本暴露出来），
    // 但 `metadata` 必须是真 `MediaMetadata` 实例，否则赋值被静默丢弃。
    let _ = js_sys::Reflect::set(&ms, &JsValue::from_str("metadata"), &md);
    let state = if s.playing.get_untracked() {
        "playing"
    } else {
        "paused"
    };
    let _ =
        js_sys::Reflect::set(&ms, &JsValue::from_str("playbackState"), &JsValue::from_str(state));
}

/// 载入队列当前位置并开始播放
pub fn load_current(s: Store) {
    let Some(t) = s.current() else { return };
    crate::play_status::begin_track(&t);
    // 手动换歌：丢弃上一次会话恢复的待定位（哪怕它还没等到 loadedmetadata）。
    let pending_seek = RESTORE_SEEK.with(|c| c.borrow().clone());
    RESTORE_SEEK.with(|c| *c.borrow_mut() = None);
    // 手动换歌 / 点播放：预取的东西不再对应目标曲目，立刻丢弃（省一倍流量）
    clear_prefetch();
    let Some(a) = audio() else { return };
    // 浏览器原生不能播的本地格式（ape / wma / dsf / aiff 等）：下载原始流，
    // 在 Worker 里用 ffmpeg.wasm 解成 WAV 再交给 <audio>，不占服务端转码槽位。
    if crate::util::needs_browser_decode(&t) {
        let gen = bump_decode_gen();
        s.begin_loading();
        s.decoding.set(true);
        let prev_blob = ACTIVE_BLOB.with(|c| c.borrow_mut().take());
        let _ = a.pause();
        a.set_src("");
        let _ = a.load();
        if let Some(u) = prev_blob {
            revoke_object_url(&u);
        }
        s.pos.set(0.0);
        s.dur.set(t.duration as f64);
        s.playing.set(true);
        s.lyric_for.set(t.id.clone());
        crate::lyrics::load(s, &t);
        crate::online_info::load(s, &t);
        install_media_session(s);
        let want_id = t.id.clone();
        let raw_url = crate::util::raw_stream_url(&t.id);
        let ext = t.format.clone();
        let t_decode = t.clone();
        leptos::task::spawn_local(async move {
            let result = decode_in_browser(&raw_url, &ext).await;
            let still_same = DECODE_GEN.with(|g| g.get()) == gen && {
                let i = s.qindex.get_untracked();
                i >= 0
                    && s.queue
                        .get_untracked()
                        .get(i as usize)
                        .map(|c| c.id == want_id)
                        .unwrap_or(false)
            };
            if !still_same {
                if let Ok((url, _)) = result {
                    revoke_object_url(&url);
                }
                return;
            }
            s.decoding.set(false);
            let src = match result {
                Ok((url, _bytes)) => {
                    ACTIVE_BLOB.with(|c| *c.borrow_mut() = Some(url.clone()));
                    url
                }
                Err(err) => {
                    web_sys::console::warn_1(
                        &format!("[decode] 浏览器解码失败，回退服务端转码：{err}").into(),
                    );
                    play_src(&t_decode)
                }
            };
            if let Some((sid, pos)) = pending_seek.clone() {
                if sid == t_decode.id {
                    RESTORE_SEEK.with(|c| *c.borrow_mut() = Some((sid, pos)));
                }
            }
            a.set_src(&src);
            let _ = a.load();
            crate::audio_fx::on_track_loaded(&src);
            crate::persist::save(s);
            report_history(s, &t_decode);
            maybe_prefetch(s, 0.0);
            kick_play(s, &a, &want_id);
        });
        return;
    }
    s.begin_loading();
    // 正在播时切歌：先停掉旧曲再换源（不 pause 直接 load 时部分浏览器会把旧曲的
    // 缓冲/播放状态拖进新曲，表现为切歌后一直转圈）。
    let prev_blob = ACTIVE_BLOB.with(|c| c.borrow_mut().take());
    let _ = a.pause();
    a.set_src(&play_src(&t));
    let _ = a.load();
    if let Some(u) = prev_blob {
        revoke_object_url(&u);
    }
    crate::audio_fx::on_track_loaded(&play_src(&t));
    s.pos.set(0.0);
    s.dur.set(t.duration as f64);
    let want_id = t.id.clone();
    kick_play(s, &a, &want_id);
    s.lyric_for.set(t.id.clone());
    crate::lyrics::load(s, &t);
    crate::online_info::load(s, &t);
    install_media_session(s);
    // 切歌了：立刻把「当前是哪首」落盘，别等 5 秒节流
    crate::persist::save(s);
    report_history(s, &t);
    // 短曲目：一开始就满足「剩余 ≤30 秒」，这里直接预取
    maybe_prefetch(s, 0.0);
}

fn report_history(s: Store, t: &Track) {
    let same = LAST_REPORTED.with(|c| c.borrow().as_str() == t.id.as_str());
    if same {
        return;
    }
    LAST_REPORTED.with(|c| *c.borrow_mut() = t.id.clone());
    let source = if t.online_source.is_empty() {
        "local".to_string()
    } else {
        t.online_source.clone()
    };
    let body = serde_json::json!({
        "trackId": t.id,
        "source": source,
        "position": 0
    })
    .to_string();
    let me = s;
    leptos::task::spawn_local(async move {
        let _ = api::post_json::<serde_json::Value>("/api/history", &body).await;
        // 只通知「最近播放 / 播放历史」刷新，不整页重取（否则切歌时页面闪一下）。
        me.history_rev.update(|n| *n += 1);
    });
}

pub fn toggle(s: Store) {
    let Some(a) = audio() else { return };
    if a.paused() {
        if s.decoding.get() {
            abort_browser_decode(s);
            s.end_loading();
            s.playing.set(false);
            return;
        }
        // 注意：`<audio>.src` 是 IDL 属性，`set_src("")` 后它会被解析成页面地址，
        // 并不为空。这里要看内容属性，判断当前元素是否真的还没挂上音源
        // （会话恢复时，需要浏览器解码的曲目就是这种空 src 状态）。
        let no_src = a
            .get_attribute("src")
            .map(|v| v.trim().is_empty())
            .unwrap_or(true);
        if no_src {
            if s.qindex.get() < 0 && !s.queue.get().is_empty() {
                s.qindex.set(0);
            }
            load_current(s);
        } else {
            // 暂停时还没缓冲到可播就继续加载：重新亮起「加载中…」，等 canplay/playing 再收。
            if a.ready_state() < 3 {
                s.begin_loading();
            }
            crate::audio_fx::resume_if_enabled();
            let _ = a.play();
        }
    } else {
        a.pause().ok();
    }
}

pub fn seek(s: Store, t: f64) {
    if let Some(a) = audio() {
        let d = a.duration();
        let t = if d.is_finite() && d > 0.0 { t.clamp(0.0, d) } else { t.max(0.0) };
        a.set_current_time(t);
        s.pos.set(t);
        crate::lyrics::tick(s);
    }
}

pub fn seek_rel(s: Store, d: f64) {
    let t = s.pos.get_untracked() + d;
    seek(s, t);
}

pub fn apply_volume(s: Store) {
    let v = if s.muted.get_untracked() {
        0.0
    } else {
        s.volume.get_untracked()
    };
    if let Some(a) = audio() {
        a.set_volume(v);
    }
    // 预取元素也要跟着调，否则交接瞬间会「啪」一下变回旧音量
    if let Some(aux) = AUX.with(|c| c.borrow().clone()) {
        aux.set_volume(v);
    }
}

pub fn toggle_mute(s: Store) {
    let m = !s.muted.get_untracked();
    s.muted.set(m);
    apply_volume(s);
}

pub fn cycle_mode(s: Store) {
    let m = s.mode.get_untracked().next();
    s.mode.set(m);
    s.toast(m.label());
}

/// 与设置页「试听音质」一致的档位（`value` 写入 `settings.preview_quality`）。
pub const PREVIEW_QUALITIES: &[(&str, &str)] = &[
    ("auto", "自动"),
    ("flac24bit", "Hi-Res"),
    ("flac", "FLAC"),
    ("320k", "320k"),
    ("128k", "128k"),
];

/// 当前已保存音质的短标签（未知值原样展示，避免丢信息）。
pub fn preview_quality_label(q: &str) -> String {
    let q = q.trim();
    PREVIEW_QUALITIES
        .iter()
        .find(|(v, _)| *v == q)
        .map(|(_, l)| (*l).to_string())
        .unwrap_or_else(|| if q.is_empty() { "自动".to_string() } else { q.to_string() })
}

/// 切换「试听音质」：立即写 `settings.preview_quality`，保存到服务端（失败回滚），
/// 并让当前在线曲目按新音质重新解析 / 重载；重载期间走正常的加载反馈。
pub fn set_preview_quality(s: Store, quality: &str) {
    let q = quality.trim().to_string();
    if q.is_empty() {
        return;
    }
    let prev = s.settings.get_untracked().preview_quality.clone();
    if prev.trim() == q {
        return;
    }
    // 1) 本地立即生效：play_src / online_info::load 下一次读取就是新档位
    s.settings.update(|st| st.preview_quality = q.clone());
    let label = preview_quality_label(&q);
    // 2) 持久化：与设置页同一个接口和字段；失败回滚，避免本地与服务端不一致
    let q2 = q.clone();
    let prev2 = prev.clone();
    leptos::task::spawn_local(async move {
        let body = serde_json::json!({ "previewQuality": q2 });
        match api::update_settings(body).await {
            Ok(_) => {
                s.settings_err.set(None);
            }
            Err(e) => {
                s.settings.update(|st| {
                    if st.preview_quality == q2 {
                        st.preview_quality = prev2.clone();
                    }
                });
                s.settings_err
                    .set(Some(("previewQuality".to_string(), e.clone())));
                s.toast(format!("试听音质保存失败，已恢复为 {}：{e}", preview_quality_label(&prev2)));
            }
        }
    });
    // 3) 重新解析 / 重载当前在线曲目
    let Some(t) = s.current() else {
        s.toast(format!("试听音质已切换为 {label}"));
        return;
    };
    if !crate::util::is_online_track(&t) {
        s.toast(format!("试听音质已切换为 {label}（在线曲目生效）"));
        return;
    }
    let was_playing = s.playing.get_untracked();
    let pos = s.pos.get_untracked();
    if was_playing {
        // 播放中：走 load_current，LoadingHint / NowInfo「解析中」会直接给出加载反馈
        load_current(s);
        s.toast(format!("试听音质已切换为 {label}，正在重新加载…"));
    } else {
        // 暂停中：重新解析并换上新音质的 src，但保持暂停与原进度
        discard_prefetch();
        restore_current(s, pos);
        s.toast(format!("试听音质已切换为 {label}，正在重新解析…"));
    }
}

pub fn back(s: Store) {
    let n = s.queue.get_untracked().len() as i32;
    if n == 0 {
        return;
    }
    let i = s.qindex.get_untracked();
    let ni = if i <= 0 { n - 1 } else { i - 1 };
    s.qindex.set(ni);
    load_current(s);
}

/// `auto` = 由 ended 触发（单曲循环在这里生效）
pub fn advance(s: Store, auto: bool) {
    if s.queue.get_untracked().is_empty() {
        return;
    }
    if auto && s.mode.get_untracked() == PlayMode::One {
        seek(s, 0.0);
        if let Some(a) = audio() {
            crate::audio_fx::resume_if_enabled();
            let _ = a.play();
        }
        return;
    }
    let Some(ni) = pick_next(s, auto) else { return };
    s.qindex.set(ni);
    load_current(s);
}

pub fn play_at(s: Store, idx: usize) {
    if idx < s.queue.get_untracked().len() {
        s.qindex.set(idx as i32);
        load_current(s);
    }
}

/// 队列内曲目的身份键：用于去重 / 「已在队列」判断。
///
/// - 本地曲目（磁盘上有文件）：用数据库 id；
/// - 在线虚拟曲目：用规范化后的 `online:{平台短码}:{平台 id}`，同一首歌从不同入口
///   进来时平台别名（netease / wy）或随机 id 不同也不会重复入队。
pub fn queue_key(t: &Track) -> String {
    if crate::util::is_online_track(t)
        && !t.online_source.trim().is_empty()
        && !t.online_id.trim().is_empty()
    {
        format!(
            "online:{}:{}",
            crate::source::canonical_key(&t.online_source),
            t.online_id.trim()
        )
    } else {
        t.id.clone()
    }
}

/// `insert_next_pure` 的结果（纯数据，方便单测）。
struct InsertNextOutcome {
    queue: Vec<Track>,
    current: usize,
    /// 实际插到当前曲之后的数量（含从队列别处挪过来的）
    added: usize,
    /// 其中原本已在队列、这次被挪到下一首的
    moved: usize,
    /// 被跳过的数量（与当前曲相同 / 同一批里重复）
    skipped: usize,
    /// 因「就是当前正在播放的这首」而跳过的数量
    skipped_current: usize,
}

/// 把 `list` 插到 `current` 之后（保持批内顺序）：
/// - 与当前曲相同的条目跳过（正在播放，无需再插一份）；
/// - 队列别处已有的曲目先摘下来再挪到下一首（不产生重复项）；
/// - 批内重复只保留第一份。
fn insert_next_pure(queue: Vec<Track>, current: usize, list: Vec<Track>) -> InsertNextOutcome {
    let total = list.len();
    let Some(cur_track) = queue.get(current) else {
        return InsertNextOutcome {
            queue,
            current,
            added: 0,
            moved: 0,
            skipped: total,
            skipped_current: 0,
        };
    };
    let cur_key = queue_key(cur_track);
    let mut seen: HashSet<String> = HashSet::new();
    let mut incoming: Vec<Track> = Vec::new();
    let mut skipped_current = 0usize;
    for t in list {
        let k = queue_key(&t);
        if k == cur_key {
            skipped_current += 1;
            continue;
        }
        if seen.insert(k) {
            incoming.push(t);
        }
    }
    if incoming.is_empty() {
        return InsertNextOutcome {
            queue,
            current,
            added: 0,
            moved: 0,
            skipped: total,
            skipped_current,
        };
    }
    // 先把队列里「已在 incoming 中」的非当前项摘掉，并修正当前索引
    let mut kept: Vec<Track> = Vec::with_capacity(queue.len() + incoming.len());
    let mut new_cur = current;
    let mut moved = 0usize;
    for (i, t) in queue.into_iter().enumerate() {
        let k = queue_key(&t);
        if k != cur_key && seen.contains(&k) {
            moved += 1;
            if i < current {
                new_cur -= 1;
            }
            continue;
        }
        kept.push(t);
    }
    let added = incoming.len();
    let at = new_cur + 1;
    kept.splice(at..at, incoming);
    InsertNextOutcome {
        queue: kept,
        current: new_cur,
        added,
        moved,
        skipped: total - added,
        skipped_current,
    }
}

/// `append_pure` 的结果。
struct AppendOutcome {
    queue: Vec<Track>,
    added: usize,
    skipped: usize,
}

/// 追加到队尾，按 `queue_key` 去重（已在队列里的跳过，不产生重复项）。
fn append_pure(mut queue: Vec<Track>, list: Vec<Track>) -> AppendOutcome {
    let total = list.len();
    let mut keys: HashSet<String> = queue.iter().map(queue_key).collect();
    let mut added = 0usize;
    for t in list {
        if keys.insert(queue_key(&t)) {
            queue.push(t);
            added += 1;
        }
    }
    AppendOutcome {
        queue,
        added,
        skipped: total - added,
    }
}

/// 「下一首播放」：把 `list` 插到当前曲之后（保持批内顺序），不打断正在播放的曲目。
///
/// - 队列为空 / 没有当前曲：直接开始播放这批里的第一首；
/// - 已在队列里的曲目：不重复添加，而是挪到当前曲之后（与当前曲相同则跳过并提示）；
/// - 队列里的当前曲、其余曲目及其顺序不受影响。
pub fn queue_play_next(s: Store, list: Vec<Track>) {
    let list: Vec<Track> = list.into_iter().filter(|t| !t.id.is_empty()).collect();
    if list.is_empty() {
        return;
    }
    let q = s.queue.get_untracked();
    let cur = s.qindex.get_untracked();
    if q.is_empty() || cur < 0 || (cur as usize) >= q.len() {
        s.play_list(list, 0);
        s.toast("队列为空，已开始播放");
        return;
    }
    let out = insert_next_pure(q, cur as usize, list);
    if out.added == 0 {
        if out.skipped_current > 0 {
            s.toast("正在播放这首歌，无需重复加入");
        } else {
            s.toast("已在队列中");
        }
        return;
    }
    s.queue.set(out.queue);
    s.qindex.set(out.current as i32);
    // 下一首变了：旧的预取计划 / 已下载的备用 Blob 作废，按新顺序重排
    clear_prefetch();
    crate::persist::save(s);
    let fresh = out.added - out.moved;
    let msg = if fresh == 0 {
        if out.added == 1 {
            "已在队列中，已移到下一首播放".to_string()
        } else {
            format!("{} 首已在队列中，已移到下一首播放", out.moved)
        }
    } else if out.moved > 0 {
        format!(
            "已插入 {} 首到下一首播放（其中 {} 首原已在队列）",
            out.added, out.moved
        )
    } else if out.skipped > 0 {
        format!("已设为下一首播放 {} 首（{} 首重复已跳过）", out.added, out.skipped)
    } else if out.added == 1 {
        "已设为下一首播放".to_string()
    } else {
        format!("已插入 {} 首到下一首播放", out.added)
    };
    s.toast(msg);
}

/// 「加入播放队列」：追加到队尾，自动去重；已在队列里的曲目跳过并提示。
///
/// 队列为空时只把曲目挂到队列里（不自动出声），等用户点播放。
pub fn queue_append(s: Store, list: Vec<Track>) {
    let list: Vec<Track> = list.into_iter().filter(|t| !t.id.is_empty()).collect();
    if list.is_empty() {
        return;
    }
    let q = s.queue.get_untracked();
    let cur = s.qindex.get_untracked();
    if q.is_empty() {
        let out = append_pure(Vec::new(), list);
        if out.added == 0 {
            return;
        }
        let n = out.added;
        s.queue.set(out.queue);
        s.qindex.set(0);
        s.pos.set(0.0);
        restore_current(s, 0.0);
        crate::persist::save(s);
        s.toast(if n == 1 {
            "已加入播放队列".to_string()
        } else {
            format!("已加入播放队列 {n} 首")
        });
        return;
    }
    if cur < 0 {
        // 队列里有曲目但还没有「当前曲」（例如恢复失败后的残留）：只追加，不擅自开播
        let out = append_pure(q, list);
        if out.added == 0 {
            s.toast("已在队列中");
            return;
        }
        let msg = if out.skipped > 0 {
            format!("已加入 {} 首，{} 首已在队列中", out.added, out.skipped)
        } else if out.added == 1 {
            "已加入播放队列".to_string()
        } else {
            format!("已加入播放队列 {} 首", out.added)
        };
        s.queue.set(out.queue);
        crate::persist::save(s);
        s.toast(msg);
        return;
    }
    let old_len = q.len();
    let out = append_pure(q, list);
    if out.added == 0 {
        s.toast("已在队列中");
        return;
    }
    s.queue.set(out.queue);
    // 追加在当前曲之后时「下一首」会变（例如队列原本只有当前这一首），预取要重排
    if (cur as usize) + 1 >= old_len {
        clear_prefetch();
    }
    crate::persist::save(s);
    let msg = if out.skipped > 0 {
        format!("已加入 {} 首，{} 首已在队列中", out.added, out.skipped)
    } else if out.added == 1 {
        "已加入播放队列".to_string()
    } else {
        format!("已加入播放队列 {} 首", out.added)
    };
    s.toast(msg);
}

/// 调整队列顺序：把 `from` 位置的曲目移到 `to` 位置，当前曲身份不变
/// （若移动的正是当前曲，当前索引跟着走；跨过当前曲时当前索引相应平移）。
pub fn move_at(s: Store, from: usize, to: usize) {
    if from == to {
        return;
    }
    let mut q = s.queue.get_untracked();
    if from >= q.len() || to >= q.len() {
        return;
    }
    let cur = s.qindex.get_untracked();
    let item = q.remove(from);
    q.insert(to, item);
    let new_cur = if cur < 0 {
        cur
    } else {
        let c = cur as usize;
        let nc = if c == from {
            to
        } else if from < c && to >= c {
            c - 1
        } else if from > c && to <= c {
            c + 1
        } else {
            c
        };
        nc as i32
    };
    s.queue.set(q);
    if new_cur != cur {
        s.qindex.set(new_cur);
    }
    clear_prefetch();
    crate::persist::save(s);
}

/// 「清空未播放」：保留当前曲及它之前的已播放曲目，丢掉当前曲之后的所有曲目。
/// 当前曲继续播放不受影响；没有当前曲时整条队列都算未播放。
pub fn clear_upcoming(s: Store) {
    let mut q = s.queue.get_untracked();
    if q.is_empty() {
        return;
    }
    let cur = s.qindex.get_untracked();
    if cur < 0 {
        let n = q.len();
        clear_queue(s);
        s.toast(format!("已清空 {n} 首未播放"));
        return;
    }
    let keep = (cur as usize + 1).min(q.len());
    let removed = q.len() - keep;
    if removed == 0 {
        s.toast("没有未播放的曲目");
        return;
    }
    q.truncate(keep);
    s.queue.set(q);
    clear_prefetch();
    crate::persist::save(s);
    s.toast(format!("已清空 {removed} 首未播放"));
}

pub fn remove_at(s: Store, idx: usize) {
    let mut q = s.queue.get_untracked();
    if idx >= q.len() {
        return;
    }
    let cur = s.qindex.get_untracked();
    q.remove(idx);
    let empty = q.is_empty();
    let len = q.len() as i32;
    s.queue.set(q);
    if empty {
        abort_browser_decode(s);
        s.qindex.set(-1);
        s.playing.set(false);
        s.end_loading();
        if let Some(a) = audio() {
            let prev_blob = ACTIVE_BLOB.with(|c| c.borrow_mut().take());
            a.pause().ok();
            a.set_src("");
            let _ = a.load();
            if let Some(u) = prev_blob {
                revoke_object_url(&u);
            }
        }
    } else if (idx as i32) < cur {
        s.qindex.set(cur - 1);
    } else if idx as i32 == cur {
        s.qindex.set(cur.min(len - 1));
        load_current(s);
        return;
    } else {
        // 删掉的是当前曲之后的曲目：下一首可能变了，预取计划作废
        clear_prefetch();
    }
    crate::persist::save(s);
}

pub fn clear_queue(s: Store) {
    clear_prefetch();
    abort_browser_decode(s);
    s.queue.set(Vec::new());
    s.qindex.set(-1);
    s.playing.set(false);
    s.end_loading();
    s.now_info.set(None);
    if let Some(a) = audio() {
        let prev_blob = ACTIVE_BLOB.with(|c| c.borrow_mut().take());
        a.pause().ok();
        a.set_src("");
        let _ = a.load();
        if let Some(u) = prev_blob {
            revoke_object_url(&u);
        }
    }
    crate::persist::save(s);
    s.toast("已清空播放队列");
}

pub fn shuffle_all(s: Store) {
    let mut q = s.queue.get_untracked();
    if q.len() < 2 {
        return;
    }
    let n = q.len();
    for i in (1..n).rev() {
        let j = (js_sys::Math::random() * (i + 1) as f64).floor() as usize;
        q.swap(i, j.min(n - 1));
    }
    s.queue.set(q);
    s.qindex.set(0);
    load_current(s);
}

pub fn title_now(s: Store) -> String {
    match s.current() {
        Some(t) => format!(
            "{} — {}",
            t.title,
            if t.artist.is_empty() { t.album_artist } else { t.artist }
        ),
        None => "听屿".into(),
    }
}

pub fn progress_text(s: Store) -> String {
    format!(
        "{} / {}",
        fmt_dur(s.pos.get()),
        fmt_dur(s.dur.get().max(0.0))
    )
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    fn t(id: &str) -> Track {
        Track {
            id: id.to_string(),
            title: id.to_string(),
            ..Default::default()
        }
    }

    fn vt(src: &str, oid: &str) -> Track {
        Track {
            id: format!("online:{src}:{oid}"),
            online_source: src.to_string(),
            online_id: oid.to_string(),
            ..Default::default()
        }
    }

    fn ids(q: &[Track]) -> Vec<&str> {
        q.iter().map(|x| x.id.as_str()).collect()
    }

    #[test]
    fn queue_key_canonicalizes_virtual_tracks() {
        assert_eq!(queue_key(&vt("netease", "123")), "online:wy:123");
        assert_eq!(queue_key(&vt("wy", "123")), "online:wy:123");
        assert_eq!(queue_key(&vt("kugou", "9")), "online:kg:9");
        // 本地曲目（磁盘上有文件）用数据库 id，不按在线身份合并
        let mut local = t("local-1");
        local.path = "/music/a.flac".into();
        local.online_source = "netease".into();
        local.online_id = "123".into();
        assert_eq!(queue_key(&local), "local-1");
    }

    #[test]
    fn insert_next_puts_tracks_right_after_current() {
        let q = vec![t("a"), t("b"), t("c")];
        let out = insert_next_pure(q, 0, vec![t("x"), t("y")]);
        assert_eq!(ids(&out.queue), ["a", "x", "y", "b", "c"]);
        assert_eq!(out.current, 0);
        assert_eq!((out.added, out.moved, out.skipped), (2, 0, 0));
    }

    #[test]
    fn insert_next_moves_existing_instead_of_duplicating() {
        // c 已在队列尾部：不重复，直接挪到当前 a 之后
        let q = vec![t("a"), t("b"), t("c"), t("d")];
        let out = insert_next_pure(q, 0, vec![t("c")]);
        assert_eq!(ids(&out.queue), ["a", "c", "b", "d"]);
        assert_eq!(out.current, 0);
        assert_eq!((out.added, out.moved, out.skipped), (1, 1, 0));
    }

    #[test]
    fn insert_next_moves_existing_from_before_current_and_fixes_index() {
        // 当前是 c(2)，把前面的 a 挪到 c 之后：a 摘掉后当前索引左移一位
        let q = vec![t("a"), t("b"), t("c"), t("d")];
        let out = insert_next_pure(q, 2, vec![t("a")]);
        assert_eq!(ids(&out.queue), ["b", "c", "a", "d"]);
        assert_eq!(out.current, 1);
        assert_eq!(out.queue[out.current].id, "c");
    }

    #[test]
    fn insert_next_skips_current_and_batch_duplicates() {
        let q = vec![t("a"), t("b")];
        let out = insert_next_pure(q.clone(), 0, vec![t("a")]);
        assert_eq!(ids(&out.queue), ["a", "b"]);
        assert_eq!(out.added, 0);
        assert_eq!(out.skipped_current, 1);
        // 同一批里重复的只留一份
        let out = insert_next_pure(q, 1, vec![t("x"), t("x"), t("y")]);
        assert_eq!(ids(&out.queue), ["a", "b", "x", "y"]);
        assert_eq!(out.added, 2);
        assert_eq!(out.skipped, 1);
    }

    #[test]
    fn insert_next_dedups_virtual_tracks_across_source_aliases() {
        let q = vec![t("a"), vt("netease", "123")];
        let out = insert_next_pure(q, 0, vec![vt("wy", "123")]);
        assert_eq!(out.queue.len(), 2);
        assert_eq!(out.moved, 1);
        // 去重按规范化后的平台身份，但队列里留下的是这次明确要播的那一条
        assert_eq!(out.queue[1].id, "online:wy:123");
    }

    #[test]
    fn append_skips_tracks_already_in_queue() {
        let q = vec![t("a"), t("b")];
        let out = append_pure(q, vec![t("b"), t("c"), t("c"), t("d")]);
        assert_eq!(ids(&out.queue), ["a", "b", "c", "d"]);
        assert_eq!((out.added, out.skipped), (2, 2));
        // 全部已在队列：不变
        let q = vec![t("a"), t("b")];
        let out = append_pure(q.clone(), vec![t("a"), t("b")]);
        assert_eq!(ids(&out.queue), ["a", "b"]);
        assert_eq!((out.added, out.skipped), (0, 2));
    }
}
