//! 设置 · 播放：音量、播放模式、速度、睡眠定时、试听阈值、通知、每页条数、歌词字号。
//! 这张卡里的值全部只存在本设备（localStorage），改完即时生效。

use leptos::prelude::*;

use crate::components::icons::Icon;
use crate::player;
use crate::prefs;
use crate::state::{store, PlayMode};
use crate::views::PageHead;
use crate::views::settings::select_options_owned;

#[component]
pub fn Playback() -> impl IntoView {
    let s = store();

    let vol = RwSignal::new((s.volume.get_untracked() * 100.0).round() as i64);
    let mode = RwSignal::new(prefs::mode());
    let rate = RwSignal::new(prefs::rate());
    let sleep = RwSignal::new(prefs::sleep_mode());
    let sleep_remain = RwSignal::new(prefs::sleep_remain_text());
    let clip = RwSignal::new(prefs::short_clip_limit());
    let clip_off = RwSignal::new(prefs::short_clip_off());
    let notify = RwSignal::new(prefs::notify_on());
    let page = RwSignal::new(prefs::page_size());
    let ly_font = RwSignal::new(prefs::ly_font());

    let refresh_sleep = move || sleep_remain.set(prefs::sleep_remain_text());

    // t161：四个下拉的选项都自带 `selected`（旧写法只给 `<select>` 设 `prop:value`，
    // 选项是 `collect_view` 动态渲染的——值先设、选项后到，浏览器匹配不到就显示空白，
    // 于是速率/睡眠/阈值/条数在刷新后全变空）。标签要运行时拼，所以用 owned 版本。
    let rate_opts = move || -> Vec<(String, String)> {
        prefs::RATES
            .iter()
            .map(|v| {
                let label = if *v == "1" {
                    "1.0×".to_string()
                } else {
                    format!("{v}×")
                };
                (v.to_string(), label)
            })
            .collect()
    };
    let sleep_opts = move || -> Vec<(String, String)> {
        prefs::SLEEP_CHOICES
            .iter()
            .map(|(v, n)| (v.to_string(), n.to_string()))
            .collect()
    };
    let clip_opts = move || -> Vec<(String, String)> {
        prefs::CLIP_LIMITS
            .iter()
            .map(|v| (v.to_string(), format!("{v} 秒")))
            .collect()
    };
    let page_opts = move || -> Vec<(String, String)> {
        [10usize, 20, 30, 50, 100]
            .into_iter()
            .map(|v| (v.to_string(), format!("{v} 条")))
            .collect()
    };

    view! {
        <div class="ty-settings">
            <PageHead title="播放" sub="只存在这台设备，换设备不跟随" />

            <section class="ty-card">
                <h2>"播放器"</h2>

                <div class="ty-field">
                    <label for="st-playback-1">"默认音量"</label>
                    <input id="st-playback-1"
                        type="range"
                        min="0"
                        max="100"
                        prop:value=move || vol.get().to_string()
                        on:input=move |ev| {
                            let v: i64 = event_target_value(&ev).parse().unwrap_or(70);
                            vol.set(v);
                            s.volume.set((v as f64) / 100.0);
                            s.muted.set(false);
                            player::apply_volume(s);
                        }
                    />
                </div>

                <div class="ty-field">
                    <label for="st-playback-2">"播放模式"</label>
                    <select id="st-playback-2"
                        class="ty-select"
                        prop:value=move || mode.get()
                        on:change=move |ev| {
                            let v = event_target_value(&ev);
                            let pm = match v.as_str() {
                                "one" => PlayMode::One,
                                "shuffle" => PlayMode::Shuffle,
                                _ => PlayMode::Loop,
                            };
                            s.mode.set(pm);
                            prefs::set_mode(pm.as_str());
                            mode.set(pm.as_str().to_string());
                        }
                    >
                        <option value="loop">"列表循环"</option>
                        <option value="one">"单曲循环"</option>
                        <option value="shuffle">"随机播放"</option>
                    </select>
                </div>

                <div class="ty-field">
                    <label for="st-playback-3">"播放速度"</label>
                    <select id="st-playback-3"
                        class="ty-select"
                        prop:value=move || rate.get()
                        on:change=move |ev| {
                            let v = event_target_value(&ev);
                            prefs::set_rate(&v);
                            rate.set(prefs::rate());
                        }
                    >
                        {move || select_options_owned(rate.get(), &rate_opts())}
                    </select>
                </div>

                <div class="ty-field">
                    <label for="st-playback-4">"睡眠定时"</label>
                    <select id="st-playback-4"
                        class="ty-select"
                        prop:value=move || sleep.get()
                        on:change=move |ev| {
                            let v = event_target_value(&ev);
                            prefs::set_sleep(&v);
                            sleep.set(prefs::sleep_mode());
                            refresh_sleep();
                        }
                    >
                        {move || select_options_owned(sleep.get(), &sleep_opts())}
                    </select>
                </div>

                <Show when=move || sleep.get() != "0">
                    <div class="ty-field">
                        <label>"剩余时间"</label>
                        <span class="dim">{move || sleep_remain.get()}</span>
                    </div>
                </Show>

                <div class="ty-field">
                    <label for="st-playback-5">"试听片段阈值"</label>
                    <select id="st-playback-5"
                        class="ty-select"
                        prop:value=move || clip.get().to_string()
                        on:change=move |ev| {
                            let v: i64 = event_target_value(&ev).parse().unwrap_or(60);
                            prefs::set_short_clip_limit(v);
                            clip.set(prefs::short_clip_limit());
                        }
                    >
                        {move || select_options_owned(clip.get().to_string(), &clip_opts())}
                    </select>
                </div>

                <div class="ty-field">
                    <label for="st-playback-6">"跳过试听片段"</label>
                    <input id="st-playback-6"
                        type="checkbox"
                        prop:checked=move || !clip_off.get()
                        on:change=move |ev| {
                            let off = !event_target_checked(&ev);
                            prefs::set_short_clip_off(off);
                            clip_off.set(off);
                        }
                    />
                </div>

                <div class="ty-field">
                    <label for="st-playback-7">"桌面通知"</label>
                    <input id="st-playback-7"
                        type="checkbox"
                        prop:checked=move || notify.get()
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            prefs::set_notify_on(on);
                            notify.set(on);
                        }
                    />
                </div>

                <div class="ty-field">
                    <label for="st-playback-8">"列表每页条数"</label>
                    <select id="st-playback-8"
                        class="ty-select"
                        prop:value=move || page.get().to_string()
                        on:change=move |ev| {
                            let v: usize = event_target_value(&ev).parse().unwrap_or(30);
                            prefs::set_page_size(v);
                            page.set(prefs::page_size());
                        }
                    >
                        {move || select_options_owned(page.get().to_string(), &page_opts())}
                    </select>
                </div>

                <div class="ty-field">
                    <label>"歌词字号"</label>
                    <div class="ty-toolbar">
                        <input
                            type="range"
                            min="14"
                            max="28"
                            prop:value=move || ly_font.get().to_string()
                            on:input=move |ev| {
                                let v: i32 = event_target_value(&ev).parse().unwrap_or(17);
                                prefs::set_ly_font(v);
                                ly_font.set(prefs::ly_font());
                            }
                        />
                        <em class="dim">{move || format!("{}px", ly_font.get())}</em>
                    </div>
                </div>

                <p class="dim small">
                    <Icon name="i-info" />
                    " 这张卡即时生效：音量、播放模式、字号改完立刻起作用，不用保存。"
                </p>
            </section>
        </div>
    }
}
