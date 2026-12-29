use leptos::prelude::*;

use crate::components::inspector::InspMode;
use crate::components::icons::Icon;
use crate::player;
use crate::state::{store, PlayMode};
use crate::util::{fmt_dur, track_cover};

/// 点封面 / 曲名进入「正在播放」全屏页（t159）：先记住来源页，返回时才回得去。
fn open_now() {
    crate::views::now::remember_from();
    crate::util::navigate("#/now");
}

/// `role="button"` 的 div 不会自己处理键盘 —— Enter / Space 与点击等价。
fn now_key(ev: web_sys::KeyboardEvent) {
    let k = ev.key();
    if k == "Enter" || k == " " {
        ev.prevent_default();
        open_now();
    }
}

#[component]
pub fn PlayerBar() -> impl IntoView {
    let s = store();
    // current() 内部是 untracked 快照读取；这里显式读两个底层 signal 建立响应式依赖。
    let cur = move || {
        let _ = (s.queue.get(), s.qindex.get());
        s.current()
    };
    let cover = move || cur().map(|t| track_cover(&t)).unwrap_or_default();
    // 封面可能为空串（没封面）或 404（在线源挂了）——两种情况都要回落占位图，
    // 不能让 <img src=""> 变成破图图标。失败标记只用一个信号，切曲时复位。
    let cover_fail = RwSignal::new(false);
    Effect::new(move |_| {
        let _ = cover();
        cover_fail.set(false);
    });
    // 封面 404 的判定：`error` 不冒泡、Leptos 的委托接不到（实测 `on:error` 在 <img>
    // 上不触发，挂原生 listener 也因挂载时机对不上而失效），所以改成「载入后看
    // naturalWidth」——宽度为 0 就是解码失败/404。两次采样覆盖慢网络。
    let cover_img = NodeRef::<leptos::html::Img>::new();
    Effect::new(move |_| {
        let src = cover();
        cover_fail.set(false);
        if src.is_empty() {
            return;
        }
        leptos::task::spawn_local(async move {
            for _ in 0..2 {
                gloo_timers::future::TimeoutFuture::new(900).await;
                // 只有「已载完（complete）且 naturalWidth=0」才算坏图：新换 src 还在加载时
                // complete=false，不能误判成 404，否则点歌后底栏封面会先闪成占位图。
                let bad = match cover_img.get() {
                    Some(el) => crate::util::img_broken(&el),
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
            .map(|t| t.title)
            .unwrap_or_else(|| "未在播放".to_string())
    };
    let sub = move || {
        cur()
            .map(|t| {
                let base = if t.artist.is_empty() {
                    t.album.clone()
                } else {
                    format!("{} · {}", t.artist, t.album)
                };
                // 来源永远可见：本地歌曲 / 网易云 / 酷狗 / 咪咕 / LX 自定义源 …
                let src = if crate::util::is_local_track(&t) {
                    crate::util::LOCAL_BADGE.to_string()
                } else {
                    crate::source::label(&t.online_source)
                };
                format!("{} · {}", base, src)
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
    let seek = move |ev: web_sys::Event| {
        let v = event_target_value(&ev).parse::<f64>().unwrap_or(0.0);
        let d = s.dur.get_untracked();
        player::seek(s, d * v / 100.0);
    };
    let vol = move |ev: web_sys::Event| {
        let v = event_target_value(&ev).parse::<f64>().unwrap_or(0.0);
        s.set_volume(v / 100.0);
    };
    let is_fav = move || cur().map(|t| s.is_fav(&t.id)).unwrap_or(false);
    let muted = move || s.muted.get() || s.volume.get() <= 0.001;
    // 换源面板：底部播放条对任何在线曲目都给出主动入口（不依赖解析失败）
    let can_swap = move || cur().map(|t| crate::util::is_online_track(&t)).unwrap_or(false);
    let swap_open = crate::views::now::swap_open();
    let on_now = move || matches!(s.route.get(), crate::router::Route::Now);
    let queue_on = move || {
        if on_now() {
            crate::views::now::queue_panel_active(s)
        } else {
            crate::components::inspector::insp_mode_is(InspMode::Queue)
        }
    };
    let on_queue = move |_: web_sys::MouseEvent| {
        if matches!(s.route.get_untracked(), crate::router::Route::Now) {
            crate::views::now::toggle_queue_panel(s);
        } else {
            crate::components::inspector::toggle_insp_mode(InspMode::Queue);
        }
    };
    let swap_on = move || {
        if on_now() {
            swap_open.get()
        } else {
            crate::components::inspector::insp_mode_is(InspMode::Swap)
        }
    };
    let on_swap = move |_: web_sys::MouseEvent| {
        if matches!(s.route.get_untracked(), crate::router::Route::Now) {
            crate::views::now::toggle_swap_panel();
        } else {
            crate::components::inspector::toggle_insp_mode(InspMode::Swap);
        }
    };
    let quality = move || {
        let q = s.settings.get().preview_quality;
        if q.trim().is_empty() {
            "auto".to_string()
        } else {
            q
        }
    };
    let set_quality = move |ev: web_sys::Event| {
        let q = event_target_value(&ev);
        player::set_preview_quality(s, &q);
    };
    // 自动档解析完成后，在音质下拉旁显示当前实际拿到的音质（如 FLAC / 320k · mp3）。
    let actual_quality = move || {
        if quality() != "auto" {
            return String::new();
        }
        let Some(t) = s.current() else {
            return String::new();
        };
        if !crate::util::is_online_track(&t) {
            return String::new();
        }
        s.now_info
            .get()
            .filter(|ni| ni.track_id == t.id)
            .map(|ni| crate::online_info::quality_badge_text(&ni))
            .unwrap_or_default()
    };

    view! {
        <footer class="player" aria-label="播放控制">
            <div class="pl-left">
                <div
                    class="pl-cover"
                    role="button"
                    tabindex="0"
                    title="打开正在播放"
                    aria-label="打开正在播放"
                    on:click=move |_| open_now()
                    on:keydown=now_key
                >
                    <div class="pl-cover-ph" class:hidden=move || show_cover() aria-hidden="true">
                        <span>"♪"</span>
                    </div>
                    <img
                        node_ref=cover_img
                        src=cover
                        alt=""
                        loading="lazy"
                        decoding="async"
                        class:hidden=move || !show_cover()
                    />
                </div>
                <div
                    class="pl-meta"
                    role="button"
                    tabindex="0"
                    title="打开正在播放"
                    aria-label="打开正在播放"
                    on:click=move |_| open_now()
                    on:keydown=now_key
                >
                    <div class="pl-title" title=title>{title}</div>
                    <div class="pl-sub" title=sub>{sub}</div>
                    <crate::components::play_info::LoadingHint
                        active=Signal::derive(move || s.loading.get())
                        detail=Signal::derive(move || {
                            let _ = (s.queue.get(), s.qindex.get());
                            crate::components::play_info::loading_detail(s)
                        })
                    />
                    <crate::components::play_info::NowInfoView compact=true />
                </div>
                <button
                    class="icon-btn fav"
                    class:on=is_fav
                    title="收藏"
                    on:click=move |ev| {
                        // 收藏按钮在可点区域旁边：显式阻止冒泡，别顺手把页面带走。
                        ev.stop_propagation();
                        if let Some(t) = s.current() {
                            s.toggle_fav(&t.id);
                        }
                    }
                >
                    <span class="ico" class:hidden=move || !is_fav()><Icon name="i-heart-fill" /></span>
                    <span class="ico" class:hidden=is_fav><Icon name="i-heart" /></span>
                </button>
            </div>

            <div class="pl-center">
                <div class="pl-btns">
                    <button class="icon-btn" title="播放模式" on:click=move |_| player::cycle_mode(s)>
                        <span class="ico" class:hidden=move || s.mode.get() != PlayMode::Loop>
                            <Icon name="i-mode-loop" />
                        </span>
                        <span class="ico" class:hidden=move || s.mode.get() != PlayMode::One>
                            <Icon name="i-mode-one" />
                        </span>
                        <span class="ico" class:hidden=move || s.mode.get() != PlayMode::Shuffle>
                            <Icon name="i-mode-shuffle" />
                        </span>
                    </button>
                    <button class="icon-btn" title="上一首" on:click=move |_| player::back(s)>
                        <Icon name="i-prev" />
                    </button>
                    <button class="icon-btn play" title="播放/暂停" on:click=move |_| player::toggle(s)>
                        <span class="ico" class:hidden=move || s.playing.get()><Icon name="i-play" /></span>
                        <span class="ico" class:hidden=move || !s.playing.get()><Icon name="i-pause" /></span>
                    </button>
                    <button class="icon-btn" title="下一首" on:click=move |_| player::advance(s, false)>
                        <Icon name="i-next" />
                    </button>
                    <button
                        class="icon-btn"
                        title="播放列表"
                        aria-label="播放列表"
                        class:on=queue_on
                        on:click=on_queue
                    >
                        <Icon name="i-queue" />
                    </button>
                    <Show when=can_swap>
                        <button
                            class="icon-btn pl-swap"
                            title="换源 / 其他版本"
                            aria-label="换源 / 其他版本"
                            class:on=swap_on
                            on:click=on_swap
                        >
                            <Icon name="i-swap" />
                        </button>
                    </Show>
                </div>
                <div class="pl-seek">
                    <span class="t num pl-cur">{move || fmt_dur(s.pos.get())}</span>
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
                    <span class="t num pl-dur">{move || fmt_dur(s.dur.get())}</span>
                </div>
            </div>

            <div class="pl-right">
                // 睡眠定时（t129）：按钮上带当前态，菜单里四个时长 + 本曲结束 + 关闭。
                // 菜单是绝对定位的小浮层，点任一选项即关闭（set_* 里统一 `sleep_open=false`）。
                <div class="sleep-wrap">
                    <button
                        class="icon-btn"
                        class:on=move || s.sleep.get().is_on()
                        title=move || crate::sleep::label(s)
                        aria-label=move || crate::sleep::label(s)
                        aria-expanded=move || if s.sleep_open.get() { "true" } else { "false" }
                        on:click=move |_| s.sleep_open.update(|v| *v = !*v)
                    >
                        <Icon name="i-mode-one" />
                    </button>
                    <div
                        class="sleep-pop"
                        class:hidden=move || !s.sleep_open.get()
                        role="menu"
                        aria-label="睡眠定时"
                    >
                        <div class="sleep-h">{move || crate::sleep::label(s)}</div>
                        <button class="sleep-i" role="menuitem" on:click=move |_| crate::sleep::set_minutes(s, 15)>
                            "15 分钟"
                        </button>
                        <button class="sleep-i" role="menuitem" on:click=move |_| crate::sleep::set_minutes(s, 30)>
                            "30 分钟"
                        </button>
                        <button class="sleep-i" role="menuitem" on:click=move |_| crate::sleep::set_minutes(s, 60)>
                            "60 分钟"
                        </button>
                        <button class="sleep-i" role="menuitem" on:click=move |_| crate::sleep::set_minutes(s, 90)>
                            "90 分钟"
                        </button>
                        <button
                            class="sleep-i"
                            role="menuitem"
                            on:click=move |_| crate::sleep::set_end_of_track(s)
                        >
                            "本曲结束"
                        </button>
                        <button
                            class="sleep-i danger"
                            role="menuitem"
                            class:hidden=move || !s.sleep.get().is_on()
                            on:click=move |_| crate::sleep::cancel(s)
                        >
                            "关闭"
                        </button>
                    </div>
                </div>
                <button
                    class="icon-btn pl-params"
                    title="音频参数"
                    aria-label="音频参数"
                    class:on=move || crate::components::inspector::insp_mode_is(InspMode::Params)
                    on:click=move |_| crate::components::inspector::toggle_insp_mode(InspMode::Params)
                >
                    <Icon name="i-info" />
                </button>
                <button
                    class="icon-btn"
                    title="歌词"
                    aria-label="歌词"
                    class:on=move || crate::components::inspector::insp_mode_is(InspMode::Lyrics)
                    on:click=move |_| crate::components::inspector::toggle_insp_mode(InspMode::Lyrics)
                >
                    <Icon name="i-lyrics" />
                </button>
                <button
                    class="icon-btn pl-fx"
                    title="音效 / 均衡器 / 全景声"
                    aria-label="音效与均衡器"
                    class:on=move || {
                        crate::components::inspector::insp_mode_is(InspMode::Fx)
                            || crate::audio_fx::open_sig().get()
                    }
                    on:click=move |_| crate::components::inspector::toggle_insp_mode(InspMode::Fx)
                >
                    <Icon name="i-sparkle" />
                </button>
                <label class="pl-quality" title="试听音质（在线曲目）">
                    <span class="pl-q-label">"音质"</span>
                    <select class="pl-q-sel" aria-label="试听音质" on:change=set_quality>
                        <For
                            each={move || player::PREVIEW_QUALITIES.iter().copied().collect::<Vec<_>>()}
                            key={|(v, _)| *v}
                            children={move |(value, label)| {
                                view! {
                                    <option
                                        value=value
                                        selected=move || quality() == value
                                    >
                                        {label}
                                    </option>
                                }
                            }}
                        />
                    </select>
                    <span
                        class="pl-q-now"
                        class:hidden=move || actual_quality().is_empty()
                        title="当前实际音质"
                    >
                        {move || actual_quality()}
                    </span>
                </label>
                <span class="pl-vol">
                    <button class="icon-btn" title="静音" on:click=move |_| player::toggle_mute(s)>
                        <span class="ico" class:hidden=muted><Icon name="i-volume" /></span>
                        <span class="ico" class:hidden=move || !muted()><Icon name="i-volume-off" /></span>
                    </button>
                    <input
                        class="range vol"
                        type="range"
                        min="0"
                        max="100"
                        step="1"
                        aria-label="音量"
                        prop:value=move || {
                            let v = if s.muted.get() { 0.0 } else { s.volume.get() };
                            format!("{:.0}", v * 100.0)
                        }
                        style=move || {
                            let v = if s.muted.get() { 0.0 } else { s.volume.get() };
                            format!("--fill:{v:.4}")
                        }
                        on:input=vol
                    />
                </span>
            </div>
        </footer>
    }
}
