//! 设置 · 界面：主题、强调色、列表密度、动效强度、界面字号、首页卡片顺序与显隐。
//! 全部是设备本地偏好，切换即时生效。

use leptos::prelude::*;

use crate::components::icons::Icon;
use crate::motion;
use crate::prefs;
use crate::theme;
use crate::views::PageHead;

#[component]
pub fn Appearance() -> impl IntoView {
    let cur_theme = RwSignal::new(theme::current());
    let cur_accent = RwSignal::new(theme::accent());
    let cur_density = RwSignal::new(theme::density());
    let cur_motion = RwSignal::new(
        if motion::enabled() {
            "normal".to_string()
        } else {
            "reduced".to_string()
        },
    );
    let cur_font = RwSignal::new(theme::font_size());
    let cards = RwSignal::new(prefs::home_cards());

    let seg = move |value: &'static str, label: &'static str, cur: RwSignal<String>, apply: fn(&'static str)| {
        view! {
            <button
                class="ty-chip"
                class:active=move || cur.get() == value
                on:click=move |_| {
                    apply(value);
                    cur.set(value.to_string());
                }
            >
                {label}
            </button>
        }
    };

    let move_card = move |idx: usize, up: bool| {
        cards.update(|list| {
            let to = if up {
                if idx == 0 {
                    return;
                }
                idx - 1
            } else {
                if idx + 1 >= list.len() {
                    return;
                }
                idx + 1
            };
            list.swap(idx, to);
        });
        prefs::save_home_cards(&cards.get_untracked());
    };

    let card_rows = move || {
        cards
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, c)| {
                let id = c.id;
                let shown = c.shown;
                // `>=` 不能直接写在 view! 的属性里：宏会把 `>` 当成标签结束，
                // 后面的 token 会漏成页面文本。移到外面闭包里。
                let is_last = move || i + 1 >= cards.get().len();
                view! {
                    <div class="ty-row">
                        <input
                            type="checkbox"
                            prop:checked=shown
                            on:change=move |ev| {
                                let on = event_target_checked(&ev);
                                cards.update(|list| {
                                    if let Some(it) = list.get_mut(i) {
                                        it.shown = on;
                                    }
                                });
                                prefs::save_home_cards(&cards.get_untracked());
                            }
                        />
                        <span class="name">{prefs::home_card_label(id)}</span>
                        <span class="dim small">{id}</span>
                        <div class="ty-actions">
                            <button
                                class="icon-btn"
                                title="上移"
                                disabled=move || i == 0
                                on:click=move |_| move_card(i, true)
                            >
                                <Icon name="i-arrow-up" />
                            </button>
                            <button
                                class="icon-btn"
                                title="下移"
                                disabled=move || is_last()
                                on:click=move |_| move_card(i, false)
                            >
                                <Icon name="i-arrow-down" />
                            </button>
                        </div>
                    </div>
                }
            })
            .collect_view()
    };

    view! {
        <div class="ty-settings">
            <PageHead title="界面" sub="只存在这台设备的浏览器里，换设备不跟随" />

            <section class="ty-card">
                <h2>"外观"</h2>

                <div class="ty-field">
                    <label>"主题"</label>
                    <div class="ty-chips">
                        {seg("auto", "跟随系统", cur_theme, |v: &'static str| {
                            theme::set(v);
                        })}
                        {seg("light", "浅色", cur_theme, |v: &'static str| {
                            theme::set(v);
                        })}
                        {seg("dark", "深色", cur_theme, |v: &'static str| {
                            theme::set(v);
                        })}
                    </div>
                </div>

                <div class="ty-field">
                    <label>"强调色"</label>
                    <div class="ty-chips">
                        {theme::ACCENTS
                            .iter()
                            .map(|(k, n)| {
                                let key = *k;
                                view! {
                                    <button
                                        class="ty-chip"
                                        class:active=move || cur_accent.get() == key
                                        on:click=move |_| {
                                            theme::set_accent(key);
                                            cur_accent.set(key.to_string());
                                        }
                                    >
                                        {*n}
                                    </button>
                                }
                            })
                            .collect_view()}
                    </div>
                </div>

                <div class="ty-field">
                    <label>"列表密度"</label>
                    <div class="ty-chips">
                        {theme::DENSITIES
                            .iter()
                            .map(|(k, n)| {
                                let key = *k;
                                view! {
                                    <button
                                        class="ty-chip"
                                        class:active=move || cur_density.get() == key
                                        on:click=move |_| {
                                            theme::set_density(key);
                                            cur_density.set(key.to_string());
                                        }
                                    >
                                        {*n}
                                    </button>
                                }
                            })
                            .collect_view()}
                    </div>
                </div>

                <div class="ty-field">
                    <label>"动效强度"</label>
                    <div class="ty-chips">
                        {seg("normal", "正常", cur_motion, |_: &'static str| {
                            motion::set_enabled(true);
                        })}
                        {seg("reduced", "减弱", cur_motion, |_: &'static str| {
                            motion::set_enabled(false);
                        })}
                    </div>
                </div>

                <div class="ty-field">
                    <label>"界面字号"</label>
                    <div class="ty-chips">
                        {seg("small", "小（兼容旧版）", cur_font, |v: &'static str| {
                            theme::set_font_size(v);
                        })}
                        {seg("normal", "标准", cur_font, |v: &'static str| {
                            theme::set_font_size(v);
                        })}
                        {seg("large", "大", cur_font, |v: &'static str| {
                            theme::set_font_size(v);
                        })}
                    </div>
                </div>

                <p class="dim small">
                    "选「跟随系统」时与系统的深色模式同步；兼容旧版字号正文 13px，低于推荐可读下限。"
                </p>
            </section>

            <section class="ty-card">
                <h2>"首页卡片"</h2>
                <p class="dim small">"勾选控制显示，上移、下移调顺序，首页按这里的顺序铺卡片。"</p>
                <div class="ty-list">{card_rows}</div>
                <div class="ty-actions">
                    <button
                        class="ty-btn ghost"
                        on:click=move |_| {
                            let d = prefs::home_cards_default();
                            prefs::save_home_cards(&d);
                            cards.set(d);
                        }
                    >
                        "恢复默认"
                    </button>
                </div>
            </section>
        </div>
    }
}
