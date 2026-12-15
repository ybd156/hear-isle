//! `<audio>` 封装：播放/暂停、进度、音量、Media Session、下一首、历史记录。

use std::cell::RefCell;

use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::HtmlAudioElement;

use crate::api::{self, Track};
use crate::state::{PlayMode, Store};
use crate::util::{fmt_dur, stream_url};

pub const AUDIO_ID: &str = "audio";

thread_local! {
    static AUDIO: RefCell<Option<HtmlAudioElement>> = const { RefCell::new(None) };
    static LAST_REPORTED: RefCell<String> = const { RefCell::new(String::new()) };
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

fn on(a: &HtmlAudioElement, ev: &str, f: impl FnMut() + 'static) {
    let cb = Closure::<dyn FnMut()>::new(f);
    let _ = a.add_event_listener_with_callback(ev, cb.as_ref().unchecked_ref());
    cb.forget();
}

thread_local! {
    /// 连续加载失败计数：整条队列都播不了时停下来解释，而不是无限静默跳歌。
    static FAILS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub fn init(s: Store) {
    let Some(a) = audio() else { return };
    a.set_volume(s.volume.get_untracked());

    {
        let a2 = a.clone();
        on(&a, "timeupdate", move || {
            s.pos.set(a2.current_time());
            crate::lyrics::tick(s);
            // 进度节流落盘（每 5 秒最多一次），刷新/重启后能接着听
            crate::persist::tick(s);
            update_position_state(s);
        });
    }
    {
        let a2 = a.clone();
        on(&a, "durationchange", move || {
            let d = a2.duration();
            if d.is_finite() && d > 0.0 {
                s.dur.set(d);
            }
        });
    }
    on(&a, "play", move || s.playing.set(true));
    on(&a, "pause", move || {
        s.playing.set(false);
        // 暂停是最可靠的落盘点（用户随时可能关页面）
        crate::persist::save(s);
    });
    on(&a, "playing", move || FAILS.with(|c| c.set(0)));
    on(&a, "ended", move || advance(s, true));
    {
        let me = s;
        let a2 = a.clone();
        on(&a, "error", move || {
            // 不静默跳歌：说清是哪个源的直链坏了；连续全坏就停下并解释。
            let n = FAILS.with(|c| {
                let n = c.get() + 1;
                c.set(n);
                n
            });
            let len = me.queue.get_untracked().len();
            let src = me
                .current()
                .map(|t| crate::source::label(&t.online_source))
                .unwrap_or_else(|| "本地库".to_string());
            if len <= 1 || n >= len {
                FAILS.with(|c| c.set(0));
                me.toast(format!(
                    "该曲目在当前网络环境下不可用（{src} 直链不可播），曲目已保留在队列中"
                ));
                let _ = a2.pause();
                me.playing.set(false);
            } else {
                me.toast(format!("{src} 直链不可用，已跳到下一首（曲目保留在队列中）"));
                advance(me, true);
            }
        });
    }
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
    a.set_src(&stream_url(&t.id));
    let _ = a.load();
    let _ = a.pause();
    s.playing.set(false);
    s.dur.set(t.duration as f64);
    s.lyric_for.set(t.id.clone());
    if pos > 0.0 {
        // metadata 到位前 seek 会被丢掉，等 `loadedmetadata` 再跳
        let a2 = a.clone();
        on(&a, "loadedmetadata", move || {
            let _ = a2.set_current_time(pos);
        });
    }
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
    let Some(a) = audio() else { return };
    a.set_src(&stream_url(&t.id));
    let _ = a.load();
    s.pos.set(0.0);
    s.dur.set(t.duration as f64);
    let _ = a.play();
    s.playing.set(true);
    s.lyric_for.set(t.id.clone());
    crate::lyrics::load(s, t.id.clone());
    install_media_session(s);
    // 切歌了：立刻把「当前是哪首」落盘，别等 5 秒节流
    crate::persist::save(s);
    report_history(s, &t);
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
        me.reload.update(|n| *n += 1);
    });
}

pub fn toggle(s: Store) {
    let Some(a) = audio() else { return };
    if a.paused() {
        if a.src().is_empty() {
            if s.qindex.get() < 0 && !s.queue.get().is_empty() {
                s.qindex.set(0);
            }
            load_current(s);
        } else {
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
    if let Some(a) = audio() {
        a.set_volume(if s.muted.get_untracked() { 0.0 } else { s.volume.get_untracked() });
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

pub fn back(s: Store) {
    let n = s.queue.get_untracked().len() as i32;
    if n == 0 {
        return;
    }
    if s.pos.get_untracked() > 4.0 {
        seek(s, 0.0);
        return;
    }
    let i = s.qindex.get_untracked();
    let ni = if i <= 0 { n - 1 } else { i - 1 };
    s.qindex.set(ni);
    load_current(s);
}

/// `auto` = 由 ended 触发（单曲循环在这里生效）
pub fn advance(s: Store, auto: bool) {
    let n = s.queue.get_untracked().len() as i32;
    if n == 0 {
        return;
    }
    let mode = s.mode.get_untracked();
    if auto && mode == PlayMode::One {
        seek(s, 0.0);
        if let Some(a) = audio() {
            let _ = a.play();
        }
        return;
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
        if auto && mode == PlayMode::Loop {
            0
        } else if i + 1 >= n {
            0
        } else {
            i + 1
        }
    } else {
        i + 1
    };
    s.qindex.set(ni);
    load_current(s);
}

pub fn play_at(s: Store, idx: usize) {
    if idx < s.queue.get_untracked().len() {
        s.qindex.set(idx as i32);
        load_current(s);
    }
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
        s.qindex.set(-1);
        s.playing.set(false);
        if let Some(a) = audio() {
            a.pause().ok();
            a.set_src("");
        }
    } else if (idx as i32) < cur {
        s.qindex.set(cur - 1);
    } else if idx as i32 == cur {
        s.qindex.set(cur.min(len - 1));
        load_current(s);
    }
}

pub fn clear_queue(s: Store) {
    s.queue.set(Vec::new());
    s.qindex.set(-1);
    s.playing.set(false);
    if let Some(a) = audio() {
        a.pause().ok();
        a.set_src("");
    }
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
