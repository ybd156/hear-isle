//! 曲目行「更多」操作菜单：下一首播放 / 加入播放队列 / 分享。
//!
//! 为什么是全局单例：曲目表每行都塞一个下拉容器会让几百行的 DOM 变重，而且
//! `table` / `overflow: hidden` 的祖先会裁掉绝对定位的菜单。这里只在 `Store`
//! 里放一个 `track_menu` 状态，由 `App` 挂载一次 `TrackMenuHost`，用 `position: fixed`
//! 按触发按钮的 `getBoundingClientRect()` 定位，任何滚动容器里都不会被裁。

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::api::Track;
use crate::components::icons::Icon;
use crate::components::tracklist::share_and_copy;
use crate::player;
use crate::state::{store, Store};

/// 菜单当前指向的曲目与视口坐标（`x`/`y` 已是最终 `left`/`top`，单位 px）。
#[derive(Clone, PartialEq)]
pub struct TrackMenuState {
    pub track: Track,
    pub x: f64,
    pub y: f64,
}

/// 菜单宽高估算值（与 `wb-misc.css` 的 `.track-menu` 尺寸保持一致），用于贴边翻转。
const MENU_W: f64 = 176.0;
const MENU_H: f64 = 136.0;

/// 在触发按钮旁边打开菜单：默认贴按钮下方左对齐（向右溢出则改右对齐），
/// 下方放不下且上方有空间就翻到按钮上方。
pub fn open_for(s: Store, track: Track, btn: &web_sys::HtmlElement) {
    let Some(win) = web_sys::window() else { return };
    let win_w = win.inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(1024.0);
    let win_h = win.inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(768.0);
    let r = btn.get_bounding_client_rect();
    let mut x = r.left();
    if x + MENU_W > win_w - 8.0 {
        x = r.right() - MENU_W;
    }
    let x = x.max(8.0).min((win_w - MENU_W - 8.0).max(8.0));
    let below = r.bottom() + 6.0;
    let above = r.top() - 6.0 - MENU_H;
    let y = if below + MENU_H <= win_h - 8.0 {
        below
    } else if above >= 8.0 {
        above
    } else {
        (win_h - MENU_H - 8.0).max(8.0)
    };
    s.track_menu.set(Some(TrackMenuState { track, x, y }));
}

/// 从点击事件里取出触发按钮并打开菜单（取不到目标元素时静默放弃）。
pub fn open_from_event(s: Store, track: Track, ev: &leptos::ev::MouseEvent) {
    let Some(btn) = ev
        .current_target()
        .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok())
    else {
        return;
    };
    open_for(s, track, &btn);
}

/// 全局唯一的曲目操作菜单宿主（挂载在 `App` 根节点，紧挨 `DialogHost`）。
#[component]
pub fn TrackMenuHost() -> impl IntoView {
    let s = store();
    view! {
        <Show when=move || s.track_menu.get().is_some() fallback=|| ()>
            {move || {
                let Some(m) = s.track_menu.get() else {
                    return ().into_any();
                };
                let t_next = m.track.clone();
                let t_append = m.track.clone();
                let shareable = !m.track.is_virtual();
                // 子视图闭包会被反复调用（Fn），分享按钮的处理器在这里就地构造，
                // 让 id 的所有权留在本次调用内（不能跨 <Show> 的子闭包移动）。
                let share_btn = if shareable {
                    let id_share = m.track.id.clone();
                    view! {
                        <button
                            class="track-menu-item"
                            type="button"
                            role="menuitem"
                            on:click=move |_| {
                                s.track_menu.set(None);
                                share_and_copy("track", &id_share);
                            }
                        >
                            <Icon name="i-share" />
                            <span>"分享"</span>
                        </button>
                    }
                    .into_any()
                } else {
                    ().into_any()
                };
                let style = format!("left:{}px;top:{}px;", m.x.round(), m.y.round());
                view! {
                    <div
                        class="track-menu-mask"
                        on:click=move |_| s.track_menu.set(None)
                        on:contextmenu=move |ev| {
                            ev.prevent_default();
                            s.track_menu.set(None);
                        }
                    ></div>
                    <div class="track-menu" role="menu" aria-label="歌曲操作" style=style>
                        <button
                            class="track-menu-item"
                            type="button"
                            role="menuitem"
                            on:click=move |_| {
                                s.track_menu.set(None);
                                player::queue_play_next(s, vec![t_next.clone()]);
                            }
                        >
                            <Icon name="i-next" />
                            <span>"下一首播放"</span>
                        </button>
                        <button
                            class="track-menu-item"
                            type="button"
                            role="menuitem"
                            on:click=move |_| {
                                s.track_menu.set(None);
                                player::queue_append(s, vec![t_append.clone()]);
                            }
                        >
                            <Icon name="i-plus" />
                            <span>"加入播放队列"</span>
                        </button>
                        {share_btn}
                    </div>
                }
                .into_any()
            }}
        </Show>
    }
}
