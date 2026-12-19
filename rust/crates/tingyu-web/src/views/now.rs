//! 「正在播放」全屏页（t159）：大封面 / 进度 / 控制 / 同步歌词 / 返回。
//!
//! 歌词的解析、偏移与高亮**全部复用 `lyrics.rs`**（同一份 `lyric_lines` /
//! `lyric_idx` / `lyric_offset` / `ty_lyric_offset`），这里只负责排版和
//! 「把当前行滚到容器中部」；不复制第二份解析逻辑，也不另建播放状态。
//!
//! 进入时的来源页 hash 存在 sessionStorage（`ty_now_from`），返回是一次性的：
//! 取走即删，取不到就回首页。

use std::cell::RefCell;

use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

use crate::api::{OnlineItem, Track};
use crate::components::icons::Icon;
use crate::components::lyric_search::LyricSearchButton;
use crate::components::play_info::{LoadingHint, NowInfoView};
use crate::lyrics;
use crate::player;
use crate::state::{store, PlayMode};
use crate::util::{current_hash, fmt_dur, navigate, track_cover, ss_del, ss_get, ss_set};

/// 把当前在线曲目还原成 `OnlineItem`，供下载队列复用现有入队接口。
fn track_as_online_item(t: &Track) -> OnlineItem {
    OnlineItem {
        source: t.online_source.trim().to_string(),
        id: t.online_id.trim().to_string(),
        name: t.title.clone(),
        singer: t.artist.clone(),
        album: t.album.clone(),
        cover: t.online_cover.clone(),
        ext: t.format.trim().trim_start_matches('.').to_string(),
        duration: t.duration,
        duration_s: t.duration as f64,
        ..Default::default()
    }
}

// 搜相似候选的独立试听 `<audio>`：只服务面板里的「试听」，不进入播放队列，
// 也不碰主播放器的状态（与 player.rs 的 `#audio` 完全分开）。
thread_local! {
    static SIM_AUDIO: RefCell<Option<web_sys::HtmlAudioElement>> = const { RefCell::new(None) };
    static SIM_AUDIO_ENDED: RefCell<Option<Closure<dyn FnMut()>>> = const { RefCell::new(None) };
    static SIM_AUDIO_ERROR: RefCell<Option<Closure<dyn FnMut()>>> = const { RefCell::new(None) };
}

/// 候选行的稳定标识（与 `<For>` 的 key 一致）。
fn sim_key(it: &OnlineItem) -> String {
    format!("{}:{}", it.source.trim(), it.id.trim())
}

fn sim_audio() -> Option<web_sys::HtmlAudioElement> {
    SIM_AUDIO.with(|c| {
        if c.borrow().is_none() {
            let a = crate::util::doc()
                .create_element("audio")
                .ok()?
                .dyn_into::<web_sys::HtmlAudioElement>()
                .ok()?;
            let _ = a.set_attribute("data-role", "sim-preview");
            let _ = a.set_attribute("preload", "auto");
            let _ = a.set_attribute("playsinline", "");
            if let Some(body) = crate::util::doc().body() {
                let _ = body.append_child(&a);
            }
            *c.borrow_mut() = Some(a);
        }
        c.borrow().clone()
    })
}

fn sim_audio_clear_listeners(a: &web_sys::HtmlAudioElement) {
    SIM_AUDIO_ENDED.with(|c| {
        if let Some(cb) = c.borrow_mut().take() {
            let _ = a.remove_event_listener_with_callback("ended", cb.as_ref().unchecked_ref());
        }
    });
    SIM_AUDIO_ERROR.with(|c| {
        if let Some(cb) = c.borrow_mut().take() {
            let _ = a.remove_event_listener_with_callback("error", cb.as_ref().unchecked_ref());
        }
    });
}

/// 停掉试听并释放 src（不触碰主播放器与播放队列）。
fn sim_audio_stop() {
    SIM_AUDIO.with(|c| {
        if let Some(a) = c.borrow().as_ref() {
            sim_audio_clear_listeners(a);
            let _ = a.pause();
            let _ = a.set_current_time(0.0);
            a.set_src("");
        }
    });
}

/// 在独立音频元素上播放试听地址。失败（同步拒绝 / Promise 拒绝 / error 事件）
/// 通过行内错误 + toast 反馈；切行或停止导致的 `play()` 中断按当前 key 过滤，不误报。
fn sim_audio_start(
    url: &str,
    key: String,
    sim_playing_key: RwSignal<Option<String>>,
    sim_prev_err: RwSignal<String>,
    s: crate::state::Store,
    alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    let Some(a) = sim_audio() else {
        return Err("浏览器不支持试听播放".to_string());
    };
    sim_audio_clear_listeners(&a);
    let _ = a.pause();
    let _ = a.set_current_time(0.0);

    // 自然播完：按钮文案与行高亮收回「试听」。
    let alive_end = alive.clone();
    let on_ended = Closure::<dyn FnMut()>::new(move || {
        if !alive_end.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        sim_playing_key.set(None);
    });
    let _ = a.add_event_listener_with_callback("ended", on_ended.as_ref().unchecked_ref());
    SIM_AUDIO_ENDED.with(|c| *c.borrow_mut() = Some(on_ended));

    // 加载/解码失败（网络、源不可用、代理 404…）。
    let alive_err = alive.clone();
    let key_err = key.clone();
    let on_err = Closure::<dyn FnMut()>::new(move || {
        if !alive_err.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if sim_playing_key.get_untracked().as_deref() == Some(key_err.as_str()) {
            sim_playing_key.set(None);
            sim_prev_err.set("试听加载失败，换一条或稍后再试".to_string());
            s.toast("试听加载失败");
        }
    });
    let _ = a.add_event_listener_with_callback("error", on_err.as_ref().unchecked_ref());
    SIM_AUDIO_ERROR.with(|c| *c.borrow_mut() = Some(on_err));

    a.set_src(url);
    match a.play() {
        Ok(promise) => {
            let key_play = key;
            leptos::task::spawn_local(async move {
                if wasm_bindgen_futures::JsFuture::from(promise).await.is_ok() {
                    return;
                }
                if !alive.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                if sim_playing_key.get_untracked().as_deref() == Some(key_play.as_str()) {
                    sim_playing_key.set(None);
                    sim_prev_err.set("试听播放失败，可能被浏览器拦下，再点一次试试".to_string());
                    s.toast("试听播放失败");
                }
            });
            Ok(())
        }
        Err(_) => Err("试听播放失败，再点一次试试".to_string()),
    }
}

/// 复制当前在线曲目的可播放链接：优先解析出的直链，解析未完成时退回复制
/// 带 token 的试听地址（绝对地址，便于直接发给别人/浏览器打开）。
fn copy_current_link(s: crate::state::Store) {
    let Some(t) = s.current() else { return };
    if !crate::util::is_online_track(&t) {
        let link = crate::util::play_src(&t);
        crate::util::copy_text(&link);
        return;
    }
    let resolved = {
        let _ = (s.queue.get(), s.qindex.get());
        s.now_info
            .get_untracked()
            .filter(|ni| ni.track_id == t.id)
            .map(|ni| ni.url)
            .unwrap_or_default()
    };
    if !resolved.trim().is_empty() {
        crate::util::copy_text(resolved.trim());
        return;
    }
    let origin = web_sys::window()
        .and_then(|w| w.location().origin().ok())
        .unwrap_or_default();
    let url = format!("{origin}{}", crate::util::play_src(&t));
    crate::util::copy_text(&url);
}

/// 进入前所在页的 hash（sessionStorage）。
pub const FROM_KEY: &str = "ty_now_from";

/// 点播放条进全屏页之前调用：记住来源页。
/// 已经在 `#/now` 上时不覆盖 —— 否则返回目标会被改成自己。
pub fn remember_from() {
    let h = current_hash();
    if h.is_empty() || h == "#" || h == "#/" || h == "#/now" {
        return;
    }
    ss_set(FROM_KEY, &h);
}

/// 返回来源页：来源是一次性的（取走即删）；没有或非法就回首页。
pub fn leave() {
    let target = ss_get(FROM_KEY)
        .filter(|h| !h.is_empty() && h != "#" && h != "#/" && h != "#/now")
        .unwrap_or_else(|| "#/home".to_string());
    ss_del(FROM_KEY);
    navigate(&target);
}

#[component]
pub fn NowPage() -> impl IntoView {
    let s = store();
    // `current()` 内部是 untracked 快照；显式读两个底层 signal 建立响应式依赖。
    let cur = move || {
        let _ = (s.queue.get(), s.qindex.get());
        s.current()
    };
    let has = move || cur().is_some();

    let cover = move || cur().map(|t| track_cover(&t)).unwrap_or_default();
    // 封面可能为空串（没封面）或 404（在线源挂了）：两种都回落占位图，
    // 不能让 `<img src="">` 变破图。判定沿用播放条那套「看 naturalWidth」——
    // `error` 不冒泡，Leptos 的委托接不到。
    let cover_fail = RwSignal::new(false);
    let cover_img = NodeRef::<leptos::html::Img>::new();
    // 组件卸载（返回上一页）后，还在 sleep 的封面探测任务必须立刻收手：
    // 去读已释放的 NodeRef / 写已释放的 `cover_fail` 会让 reactive_graph panic
    // （实测 Esc 返回时报 "Tried to access a reactive value that has already been disposed"）。
    // 用一个普通 Arc<AtomicBool> 标记存活（on_cleanup 要求 Send + Sync），on_cleanup 置 false。
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let alive_drop = alive.clone();
    on_cleanup(move || alive_drop.store(false, std::sync::atomic::Ordering::Relaxed));
    // 试听回调持有的存活标记（StoredValue 是 Copy，闭包才能保持 Copy 进事件处理器）。
    let alive_sv = StoredValue::new(alive.clone());
    // 离开「正在播放」页：停掉独立试听元素。
    on_cleanup(move || sim_audio_stop());
    Effect::new(move |_| {
        let src = cover();
        cover_fail.set(false);
        if src.is_empty() {
            return;
        }
        let alive = alive.clone();
        leptos::task::spawn_local(async move {
            for _ in 0..2 {
                gloo_timers::future::TimeoutFuture::new(900).await;
                if !alive.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                let bad = match cover_img.get() {
                    Some(el) => js_sys::Reflect::get(&el, &"naturalWidth".into())
                        .ok()
                        .and_then(|v| v.as_f64())
                        .map(|w| w <= 0.0)
                        .unwrap_or(false),
                    None => false,
                };
                if bad {
                    cover_fail.set(true);
                    return;
                }
            }
        });
    });
    let show_cover = move || !cover().is_empty() && !cover_fail.get();

    let title = move || {
        cur()
            .map(|t| if t.title.is_empty() { "未命名歌曲".to_string() } else { t.title })
            .unwrap_or_else(|| "未在播放".to_string())
    };
    let sub = move || {
        cur()
            .map(|t| match (t.artist.is_empty(), t.album.is_empty()) {
                (false, false) => format!("{} · {}", t.artist, t.album),
                (false, true) => t.artist,
                (true, false) => t.album,
                (true, true) => "未知歌手".to_string(),
            })
            .unwrap_or_default()
    };

    let pct = move || {
        let d = s.dur.get();
        if d > 0.0 {
            (s.pos.get() / d * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    };
    let vol_pct = move || (s.volume.get() * 100.0).clamp(0.0, 100.0);
    let muted = move || s.muted.get() || s.volume.get() <= 0.001;
    let is_online = move || cur().map(|t| crate::util::is_online_track(&t)).unwrap_or(false);
    // 下载按钮：在线曲目解析中或明确不可下载时置灰（本地曲目不显示这一行）。
    let dl_blocked = move || {
        let _ = (s.queue.get(), s.qindex.get());
        let Some(t) = s.current() else { return true };
        if !crate::util::is_online_track(&t) {
            return true;
        }
        match s.now_info.get() {
            Some(ni) if ni.track_id == t.id => ni.pending || !ni.downloadable,
            _ => false,
        }
    };

    // ---------------------------------------------------- 搜相似 / 换源替换当前曲目
    // 判定匹配错了（版本不对、翻唱、音源太差、歌词对不上）：按当前歌名/歌手搜其他
    // 平台与版本，挑一条替换队列里当前这首并立刻播放。
    let sim_open = RwSignal::new(false);
    let sim_q = RwSignal::new(String::new());
    let sim_items = RwSignal::new(Vec::<OnlineItem>::new());
    let sim_loading = RwSignal::new(false);
    let sim_err = RwSignal::new(String::new());
    let sim_done = RwSignal::new(false);
    // 试听状态：正在试听的候选 key（`source:id`），与搜索错误分开展示。
    let sim_playing_key = RwSignal::new(Option::<String>::None);
    let sim_prev_err = RwSignal::new(String::new());
    // 上次同步到搜索框的曲目 id：只有当前曲目真的换了才覆盖输入框，手动输入不被抢。
    let sim_last_id = RwSignal::new(String::new());
    // 搜索请求代次：换歌/重新搜索后，迟到的旧响应一律丢弃。
    let sim_gen = RwSignal::new(0u32);

    let run_sim = move || {
        let q = sim_q.get_untracked().trim().to_string();
        if q.is_empty() {
            sim_err.set("先输入歌名或歌手".to_string());
            return;
        }
        let gen = sim_gen.get_untracked().wrapping_add(1);
        sim_gen.set(gen);
        sim_loading.set(true);
        sim_err.set(String::new());
        sim_done.set(false);
        leptos::task::spawn_local(async move {
            let res = crate::api::online_search(&q, "", 30).await;
            if sim_gen.get_untracked() != gen {
                return;
            }
            match res {
                Ok(res) => {
                    sim_items.set(res.items);
                    sim_loading.set(false);
                    sim_done.set(true);
                }
                Err(e) => {
                    sim_loading.set(false);
                    sim_err.set(e);
                }
            }
        });
    };

    // 换歌后：搜索框跟随当前歌曲（歌名 歌手），清掉旧结果/错误/试听状态；
    // 面板开着时自动按新歌名重搜。只有当前曲目 id 变化才覆盖，手动输入不受影响。
    Effect::new(move |_| {
        let _ = (s.queue.get(), s.qindex.get());
        let Some(t) = s.current() else { return };
        let id = t.id.clone();
        if sim_last_id.get_untracked() == id {
            return;
        }
        sim_last_id.set(id);
        sim_audio_stop();
        sim_playing_key.set(None);
        sim_prev_err.set(String::new());
        let q = format!("{} {}", t.title.trim(), t.artist.trim());
        let q = q.trim().to_string();
        sim_q.set(q.clone());
        sim_items.set(Vec::new());
        sim_err.set(String::new());
        sim_done.set(false);
        sim_loading.set(false);
        sim_gen.set(sim_gen.get_untracked().wrapping_add(1));
        if sim_open.get_untracked() && !q.is_empty() {
            run_sim();
        }
    });

    let toggle_sim = move |_| {
        let opening = !sim_open.get_untracked();
        sim_open.set(opening);
        if !opening {
            // 面板收起：停掉试听，避免后台继续出声。
            sim_audio_stop();
            sim_playing_key.set(None);
            return;
        }
        if sim_q.get_untracked().trim().is_empty() {
            if let Some(t) = cur() {
                let q = format!("{} {}", t.title.trim(), t.artist.trim());
                sim_q.set(q.trim().to_string());
            }
        }
    };
    let replace_with = move |it: OnlineItem| {
        let source = it.source.trim().to_string();
        let oid = it.id.trim().to_string();
        if source.is_empty() || oid.is_empty() {
            return;
        }
        // 替换即换歌：先停试听、关面板，避免换歌 Effect 在面板仍开着时白搜一次。
        sim_audio_stop();
        sim_playing_key.set(None);
        sim_prev_err.set(String::new());
        sim_open.set(false);
        let dur = if it.duration > 0 {
            it.duration
        } else {
            it.duration_s.round() as i64
        };
        let t = Track {
            id: format!("online:{source}:{oid}"),
            path: String::new(),
            title: it.name.clone(),
            artist: it.singer.clone(),
            album: it.album.clone(),
            duration: dur,
            format: it.ext.trim().trim_start_matches('.').to_string(),
            online_source: source.clone(),
            online_id: oid,
            online_cover: it.cover.clone(),
            ..Default::default()
        };
        if !s.replace_current(t.clone()) {
            s.play_list(vec![t], 0);
        }
        s.toast(format!(
            "已替换为 {} — {}（{}）",
            it.name,
            it.singer,
            crate::source::label(&source)
        ));
    };

    // 试听一行候选：独立 `<audio>` 播放 `/api/online/preview`（与主播放同一套地址逻辑），
    // 不改队列；再点停止；切行先停上一条；关闭面板/替换/换歌/离开页面都会停。
    let toggle_preview = move |it: OnlineItem| {
        let source = it.source.trim().to_string();
        let oid = it.id.trim().to_string();
        if source.is_empty() || oid.is_empty() {
            sim_prev_err.set("这条结果缺少音源信息，换一条试试".to_string());
            return;
        }
        let key = format!("{source}:{oid}");
        if sim_playing_key.get_untracked().as_deref() == Some(key.as_str()) {
            sim_audio_stop();
            sim_playing_key.set(None);
            return;
        }
        sim_audio_stop();
        sim_prev_err.set(String::new());
        let dur = if it.duration > 0 {
            it.duration
        } else {
            it.duration_s.round() as i64
        };
        let t = Track {
            id: format!("online:{source}:{oid}"),
            path: String::new(),
            title: it.name.clone(),
            artist: it.singer.clone(),
            album: it.album.clone(),
            duration: dur,
            format: it.ext.trim().trim_start_matches('.').to_string(),
            online_source: source.clone(),
            online_id: oid,
            online_cover: it.cover.clone(),
            ..Default::default()
        };
        let url = crate::util::play_src(&t);
        sim_playing_key.set(Some(key.clone()));
        if let Err(e) = sim_audio_start(
            &url,
            key,
            sim_playing_key,
            sim_prev_err,
            s,
            alive_sv.get_value(),
        ) {
            sim_audio_stop();
            sim_playing_key.set(None);
            sim_prev_err.set(e.clone());
            s.toast(e);
        }
    };

    let seek = move |ev: web_sys::Event| {
        let v = event_target_value(&ev).parse::<f64>().unwrap_or(0.0);
        let d = s.dur.get_untracked();
        player::seek(s, d * v / 100.0);
    };
    let vol = move |ev: web_sys::Event| {
        let v = event_target_value(&ev).parse::<f64>().unwrap_or(0.0);
        s.set_volume(v / 100.0);
    };

    // ---------------------------------------------------------------- 歌词
    // 暂停时没有 timeupdate，高亮不会跟着 pos 走；这里显式跟随
    // 歌词/偏移/进度重算一次（`tick` 内部是 untracked 读取，不会成环）。
    Effect::new(move |_| {
        let _ = s.lyric_lines.get();
        let _ = s.lyric_offset.get();
        let _ = s.pos.get();
        // 时长元数据晚到时，歌词时间轴缩放（0.8x/1.2x 变速版）要跟着重算。
        let _ = s.dur.get();
        lyrics::tick(s);
    });

    // 当前行滚到容器中部（抽屉那套 `el("ty-lyrics")` 在开关页里不存在，
    // 这里用自己的容器 NodeRef 做同样的几何计算）。
    let lines_ref = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if s.lyric_idx.get() < 0 {
            return;
        }
        let Some(box_el) = lines_ref.get() else {
            return;
        };
        let Ok(Some(active)) = box_el.query_selector(".wb-m-now-line.on") else {
            return;
        };
        let Ok(el) = active.dyn_into::<web_sys::HtmlElement>() else {
            return;
        };
        let box_h = box_el.client_height() as f64;
        let target = (el.offset_top() as f64 - box_h / 2.0 + el.offset_height() as f64 / 2.0).max(0.0);
        box_el.set_scroll_top(target as i32);
    });

    let lines = move || {
        s.lyric_lines
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, (t, text))| {
                let idx = i as i32;
                view! {
                    <p
                        class="wb-m-now-line"
                        class:on=move || s.lyric_idx.get() == idx
                        class:next=move || s.lyric_idx.get() + 1 == idx
                        title="点击跳到这一句"
                        on:click=move |_| lyrics::seek_line(s, t)
                    >
                        {text}
                    </p>
                }
            })
            .collect_view()
    };
    let plain = move || s.lyric_plain.get();
    // 有时间轴 → 双行歌词；只有纯文本 → 整段展示；两者都没有 → 明确的空态（不留空白）。
    let plain_show = move || s.lyric_lines.get().is_empty() && !s.lyric_plain.get().trim().is_empty();
    let no_lyric = move || s.lyric_lines.get().is_empty() && s.lyric_plain.get().trim().is_empty();

    let off_label = move || format!("偏移 {:+.1}s", s.lyric_offset.get());
    let off_aria = move || {
        format!(
            "歌词偏移 {:.1} 秒（正数表示歌词提前，负数表示歌词延后）",
            s.lyric_offset.get()
        )
    };

    view! {
        <div class="ty-page wb-m-now" class:playing=move || s.playing.get()>
            // 氛围背景：封面模糊放大 + 渐变遮罩（纯装饰，不参与交互）
            <div class="wb-m-now-bg" aria-hidden="true">
                <img
                    class="wb-m-now-bgimg"
                    src=cover
                    alt=""
                    class:hidden=move || !show_cover()
                />
            </div>
            <div class="wb-m-now-top">
                <button
                    class="ty-btn ghost wb-m-now-back"
                    title="返回（Esc）"
                    aria-label="返回"
                    on:click=move |_| leave()
                >
                    <Icon name="i-arrow-left" />
                    <span>"返回"</span>
                </button>
                <span class="wb-m-now-crumb">"正在播放"</span>
            </div>

            <Show
                when=has
                fallback=|| {
                    view! {
                        <div class="wb-m-now-empty">
                            <div class="empty small">"还没有在播放的歌曲"</div>
                            <p class="hint">"到曲库里挑一首，或在上面的搜索框里找点新东西。"</p>
                        </div>
                    }
                }
            >
                <div class="wb-m-now-body">
                    <section class="wb-m-now-left">
                        <div class="wb-m-now-cover">
                            <div
                                class="pl-cover-ph"
                                class:hidden=move || show_cover()
                                aria-hidden="true"
                            >
                                <span>"♪"</span>
                            </div>
                            <img
                                node_ref=cover_img
                                src=cover
                                alt=""
                                class:hidden=move || !show_cover()
                            />
                        </div>

                        <div class="wb-m-now-meta">
                            <h1 class="wb-m-now-title" title=title>
                                {title}
                            </h1>
                            <p class="wb-m-now-sub" title=sub>
                                {sub}
                            </p>
                        </div>

                        // 加载反馈：正在解析音源时显示计时 + 当前平台/曲名，不让人干等
                        <LoadingHint
                            active=Signal::derive(move || s.loading.get())
                            detail=Signal::derive(move || {
                                let _ = (s.queue.get(), s.qindex.get());
                                crate::components::play_info::loading_detail(s)
                            })
                        />
                        // 在线播放信息：平台 / LX 脚本与版本 / 音质 / 大小 / 链接形态 / 可下载
                        <NowInfoView />
                        <div class="wb-m-now-actions">
                            <button
                                class="btn ghost small"
                                title="当前这首匹配不对？搜同名的其他版本或其他音源，点一下替换当前曲目"
                                on:click=toggle_sim
                            >
                                <span class="ico"><Icon name="i-search" /></span>
                                <span>"搜相似歌曲"</span>
                            </button>
                        </div>
                        <Show when=move || sim_open.get()>
                            <div class="wb-m-sim">
                                <div class="wb-m-sim-bar">
                                    <input
                                        class="wb-m-sim-inp"
                                        type="text"
                                        placeholder="歌名 歌手"
                                        prop:value=sim_q
                                        on:input=move |ev| sim_q.set(event_target_value(&ev))
                                        on:keydown=move |ev| {
                                            if ev.key() == "Enter" {
                                                run_sim();
                                            }
                                        }
                                    />
                                    <button
                                        class="btn small"
                                        disabled=move || sim_loading.get()
                                        on:click=move |_| run_sim()
                                    >
                                        {move || if sim_loading.get() { "搜索中…" } else { "搜索" }}
                                    </button>
                                </div>
                                <Show when=move || !sim_err.get().trim().is_empty()>
                                    <p class="wb-m-sim-msg err">{move || sim_err.get()}</p>
                                </Show>
                                <Show when=move || !sim_prev_err.get().trim().is_empty()>
                                    <p class="wb-m-sim-msg err">{move || sim_prev_err.get()}</p>
                                </Show>
                                <Show when=move || sim_loading.get() && sim_items.get().is_empty()>
                                    <p class="wb-m-sim-msg">"正在各平台搜索…"</p>
                                </Show>
                                <Show when=move || {
                                    sim_done.get()
                                        && sim_items.get().is_empty()
                                        && sim_err.get().trim().is_empty()
                                }>
                                    <p class="wb-m-sim-msg">"没有搜到同名歌曲，换个关键词试试。"</p>
                                </Show>
                                <div class="wb-m-sim-list">
                                    <For
                                        each=move || sim_items.get()
                                        key=|it: &OnlineItem| sim_key(it)
                                        let:item
                                    >
                                        {
                                            let row_key = sim_key(&item);
                                            let row_key_on = row_key.clone();
                                            let row_key_btn = row_key.clone();
                                            let row_key_txt = row_key;
                                            view! {
                                                <div
                                                    class="wb-m-sim-row"
                                                    class:on=move || {
                                                        sim_playing_key.get().as_deref()
                                                            == Some(row_key_on.as_str())
                                                    }
                                                >
                                                    <div class="wb-m-sim-main">
                                                        <span class="wb-m-sim-name">
                                                            {item.name.clone()}
                                                        </span>
                                                        <span class="wb-m-sim-sub">
                                                            {format!("{} · {}", item.singer, item.album)}
                                                        </span>
                                                    </div>
                                                    <span class="wb-m-sim-src">
                                                        {crate::source::label(&item.source)}
                                                    </span>
                                                    <span class="wb-m-sim-q">{item.quality.clone()}</span>
                                                    <button
                                                        class="btn ghost small wb-m-sim-try"
                                                        class:on=move || {
                                                            sim_playing_key.get().as_deref()
                                                                == Some(row_key_btn.as_str())
                                                        }
                                                        title="试听这条候选（不改变当前播放队列）"
                                                        on:click={
                                                            let it = item.clone();
                                                            move |_| toggle_preview(it.clone())
                                                        }
                                                    >
                                                        {move || {
                                                            if sim_playing_key.get().as_deref()
                                                                == Some(row_key_txt.as_str())
                                                            {
                                                                "停止"
                                                            } else {
                                                                "试听"
                                                            }
                                                        }}
                                                    </button>
                                                    <button
                                                        class="btn small"
                                                        on:click={
                                                            let it = item.clone();
                                                            move |_| replace_with(it.clone())
                                                        }
                                                    >
                                                        "替换"
                                                    </button>
                                                </div>
                                            }
                                        }
                                    </For>
                                </div>
                            </div>
                        </Show>
                        <Show when=is_online fallback=|| ()>
                            <div class="wb-m-now-actions">
                                <button
                                    class="btn ghost small"
                                    title="复制可播放链接"
                                    on:click=move |_| copy_current_link(s)
                                >
                                    <span class="ico"><Icon name="i-share" /></span>
                                    <span>"复制链接"</span>
                                </button>
                                <button
                                    class="btn ghost small"
                                    title=move || if dl_blocked() { "解析中或该歌曲不可下载" } else { "加入下载队列" }
                                    disabled=move || dl_blocked()
                                    on:click=move |_| {
                                        if let Some(t) = s.current() {
                                            if !crate::util::is_online_track(&t) {
                                                return;
                                            }
                                            let it = track_as_online_item(&t);
                                            let st = s.settings.get_untracked();
                                            let f = st.prefer_format;
                                            let q = st.preview_quality;
                                            crate::logic::online::download(s, &it, &f, &q);
                                        }
                                    }
                                >
                                    <span class="ico"><Icon name="i-download" /></span>
                                    <span>"下载"</span>
                                </button>
                            </div>
                        </Show>

                        <div class="wb-m-now-seek">
                            <span class="t num">{move || fmt_dur(s.pos.get())}</span>
                            <input
                                class="range"
                                type="range"
                                min="0"
                                max="100"
                                step="0.1"
                                aria-label="播放进度"
                                prop:value=move || format!("{:.2}", pct())
                                style=move || format!("--fill:{:.4}", pct() / 100.0)
                                on:input=seek
                            />
                            <span class="t num">{move || fmt_dur(s.dur.get())}</span>
                        </div>

                        <div class="wb-m-now-btns">
                            <button
                                class="icon-btn"
                                title=move || s.mode.get().label()
                                aria-label=move || s.mode.get().label()
                                on:click=move |_| player::cycle_mode(s)
                            >
                                <span class="ico" class:hidden=move || s.mode.get() != PlayMode::Loop>
                                    <Icon name="i-mode-loop" />
                                </span>
                                <span class="ico" class:hidden=move || s.mode.get() != PlayMode::One>
                                    <Icon name="i-mode-one" />
                                </span>
                                <span
                                    class="ico"
                                    class:hidden=move || s.mode.get() != PlayMode::Shuffle
                                >
                                    <Icon name="i-mode-shuffle" />
                                </span>
                            </button>
                            <button
                                class="icon-btn"
                                title="上一首"
                                aria-label="上一首"
                                on:click=move |_| player::back(s)
                            >
                                <Icon name="i-prev" />
                            </button>
                            <button
                                class="wb-m-now-play"
                                title="播放/暂停"
                                aria-label="播放/暂停"
                                on:click=move |_| player::toggle(s)
                            >
                                <span class="ico" class:hidden=move || s.playing.get()>
                                    <Icon name="i-play" />
                                </span>
                                <span class="ico" class:hidden=move || !s.playing.get()>
                                    <Icon name="i-pause" />
                                </span>
                            </button>
                            <button
                                class="icon-btn"
                                title="下一首"
                                aria-label="下一首"
                                on:click=move |_| player::advance(s, false)
                            >
                                <Icon name="i-next" />
                            </button>
                            <div class="wb-m-now-vol">
                                <button
                                    class="icon-btn"
                                    title=move || if muted() { "取消静音" } else { "静音" }
                                    aria-label=move || if muted() { "取消静音" } else { "静音" }
                                    on:click=move |_| player::toggle_mute(s)
                                >
                                    <span class="ico" class:hidden=muted>
                                        <Icon name="i-volume" />
                                    </span>
                                    <span class="ico" class:hidden=move || !muted()>
                                        <Icon name="i-volume-off" />
                                    </span>
                                </button>
                                <input
                                    class="range"
                                    type="range"
                                    min="0"
                                    max="100"
                                    step="1"
                                    aria-label="音量"
                                    prop:value=move || format!("{:.0}", vol_pct())
                                    style=move || format!("--fill:{:.4}", vol_pct() / 100.0)
                                    on:input=vol
                                />
                            </div>
                        </div>
                    </section>

                    <section class="wb-m-now-lyr" aria-label="歌词">
                        <div class="wb-m-now-lyr-head">
                            <h2>"歌词"</h2>
                            <p class="hint">"点某一句直接跳到那里；时间轴不准时用下面的偏移微调。"</p>
                            <LyricSearchButton track_id=Signal::derive(move || s.lyric_for.get()) />
                        </div>
                        <div
                            class="wb-m-now-lines"
                            class:hidden=move || s.lyric_lines.get().is_empty()
                            node_ref=lines_ref
                        >
                            {lines}
                        </div>
                        <div class="wb-m-now-plain" class:hidden=move || !plain_show()>
                            {plain}
                        </div>
                        <div class="empty small wb-m-now-nolyr" class:hidden=move || !no_lyric()>
                            "这首歌没有歌词"
                        </div>
                        <footer class="wb-m-now-lxfoot">
                            <span class="wb-m-now-offset-label" aria-hidden="true">
                                "歌词偏移"
                            </span>
                            <div class="wb-m-now-offset-ctl">
                                <button
                                    class="btn ghost small"
                                    title="歌词延后 0.5 秒"
                                    aria-label="歌词延后 0.5 秒"
                                    on:click=move |_| lyrics::set_offset(s, -lyrics::OFFSET_STEP)
                                >
                                    "−0.5s"
                                </button>
                                <button
                                    class="wb-m-now-off"
                                    title="点此把偏移归零"
                                    aria-label=off_aria
                                    on:click=move |_| lyrics::reset_offset(s)
                                >
                                    {off_label}
                                </button>
                                <button
                                    class="btn ghost small"
                                    title="歌词提前 0.5 秒"
                                    aria-label="歌词提前 0.5 秒"
                                    on:click=move |_| lyrics::set_offset(s, lyrics::OFFSET_STEP)
                                >
                                    "+0.5s"
                                </button>
                            </div>
                        </footer>
                    </section>
                </div>
            </Show>
        </div>
    }
}
