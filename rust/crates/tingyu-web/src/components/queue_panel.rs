//! 内嵌播放队列面板：全屏播放页右侧栏「播放列表」标签使用。
//!
//! 队列的唯一数据源仍是 `Store::queue` / `Store::qindex`，这里只负责渲染与
//! 调用 `player::play_at` / `remove_at` / `move_at` / `clear_queue` /
//! `clear_upcoming` / `queue_play_next`，不再维护第二份队列。
//!
//! 排序有两套入口，共用 `player::move_at`：
//! - 鼠标 / 触控板：拖住行首的六点手柄（`span.q-drag`，HTML5 Drag & Drop），
//!   落点行高亮，松手把被拖项移动到落点项的索引；
//! - 键盘 / 触屏：行尾的「上移一位 / 下移一位」按钮，逐格移动，焦点随行保留。
//!
//! 拖拽中的源 / 落点只存在于组件本地信号里（不进 `Store`）：它是一次瞬时交互，
//! 不需要跨组件共享，也不该触发持久化。

use leptos::prelude::*;

use crate::components::icons::Icon;
use crate::player;
use crate::state::store;
use crate::util::{fmt_dur, track_cover};

/// 拖拽时写入 `DataTransfer` 的 MIME。自定义类型避免把队列索引误当成从别处
/// （桌面文件、选中的文字）拖进来的内容；同时仍会写一份 `text/plain` 兜底，
/// 个别浏览器在 `dragover` 阶段只暴露标准类型。
const DRAG_MIME: &str = "application/x-tingyu-queue-index";

#[component]
pub fn QueuePanel() -> impl IntoView {
    let s = store();
    // 正在拖拽的队列索引（拖拽开始写入，dragend / drop 清空）。
    let drag_from = RwSignal::new(None::<usize>);
    // 当前悬停的落点行索引（用于高亮插入目标）。
    let drag_over = RwSignal::new(None::<usize>);

    let total = move || {
        s.queue
            .get()
            .iter()
            .map(|t| t.duration.max(0))
            .sum::<i64>()
    };
    let count = move || s.queue.get().len();
    let empty = move || s.queue.get().is_empty();
    // 当前播放之后还有没有未播放项：决定「清空未播放」是否可用。
    let has_upcoming = move || {
        let n = s.queue.get().len() as i32;
        if n == 0 {
            return false;
        }
        let cur = s.qindex.get();
        cur < 0 || cur + 1 < n
    };
    let items = move || {
        s.queue
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, t)| {
                let cover = track_cover(&t);
                let title = t.title.clone();
                let sub = if t.artist.is_empty() {
                    t.album.clone()
                } else {
                    t.artist.clone()
                };
                let dur = fmt_dur(t.duration as f64);
                let src_key = t.online_source.clone();
                // 本地曲目（磁盘上有文件）统一显示「本地歌曲」徽标；在线曲目才显示平台来源。
                let src_local = crate::util::is_local_track(&t);
                let src = if src_local {
                    crate::util::LOCAL_BADGE.to_string()
                } else {
                    crate::source::label(&src_key)
                };
                let src_title = if src_local {
                    "本地文件（已下载到磁盘）".to_string()
                } else {
                    format!("来源：{src}")
                };
                let title_tip = title.clone();
                let sub_tip = sub.clone();

                let is_current = move || s.qindex.get() == i as i32;
                // 紧随当前播放项之后的那一行（qindex 为 -1 时首行就是下一首）。
                let is_next = move || {
                    let cur = s.qindex.get();
                    cur >= -1 && i as i32 == cur + 1
                };
                // 当前播放项之前的行已经播过，视觉上压暗，鼠标悬停恢复。
                let is_played = move || {
                    let cur = s.qindex.get();
                    cur >= 0 && (i as i32) < cur
                };

                // —— 拖拽源：行首手柄 ——
                let on_drag_start = move |ev: leptos::ev::DragEvent| {
                    drag_from.set(Some(i));
                    drag_over.set(None);
                    if let Some(dt) = ev.data_transfer() {
                        let _ = dt.set_data(DRAG_MIME, &i.to_string());
                        let _ = dt.set_data("text/plain", &i.to_string());
                        dt.set_effect_allowed("move");
                    }
                };
                let on_drag_end = move |_ev: leptos::ev::DragEvent| {
                    drag_from.set(None);
                    drag_over.set(None);
                };

                // —— 落点：整行可接收 ——
                let on_drag_over = move |ev: leptos::ev::DragEvent| {
                    // 只接受队列内部的拖拽；外部拖进来的文字/文件不拦。
                    if drag_from.get_untracked().is_none() {
                        return;
                    }
                    ev.prevent_default();
                    if let Some(dt) = ev.data_transfer() {
                        dt.set_drop_effect("move");
                    }
                    if drag_over.get_untracked() != Some(i) {
                        drag_over.set(Some(i));
                    }
                };
                let on_drop = move |ev: leptos::ev::DragEvent| {
                    ev.prevent_default();
                    let from = drag_from.get_untracked().or_else(|| {
                        ev.data_transfer()
                            .and_then(|dt| dt.get_data(DRAG_MIME).ok())
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    });
                    drag_from.set(None);
                    drag_over.set(None);
                    if let Some(from) = from {
                        if from != i {
                            player::move_at(s, from, i);
                        }
                    }
                };

                let next_title = move || {
                    if is_current() {
                        "正在播放"
                    } else if is_next() {
                        "已是下一首"
                    } else {
                        "下一首播放"
                    }
                };
                let t_next = t.clone();
                let up_title = if i == 0 { "已在队首" } else { "上移一位" };
                let down_title = "下移一位";
                let can_down = move || i + 1 < s.queue.get().len();

                view! {
                    <li
                        class="q-item"
                        class:on=is_current
                        class:played=is_played
                        class:dragging=move || drag_from.get() == Some(i)
                        class:drag-over=move || drag_from.get() != Some(i) && drag_over.get() == Some(i)
                        on:dragover=on_drag_over
                        on:drop=on_drop
                    >
                        <div class="q-main-row">
                            <span
                                class="q-drag"
                                draggable="true"
                                title="拖动排序"
                                aria-hidden="true"
                                on:dragstart=on_drag_start
                                on:dragend=on_drag_end
                            >
                                <Icon name="i-grip" />
                            </span>
                            <button
                                class="q-play"
                                type="button"
                                title="播放这一首"
                                on:click=move |_| player::play_at(s, i)
                            >
                                <img class="q-cover" src=cover alt="" loading="lazy" decoding="async" />
                                <span class="q-meta">
                                    <span class="q-title" title=title_tip>{title}</span>
                                    <span class="q-sub" title=sub_tip>{sub}</span>
                                </span>
                            </button>
                            <button
                                class="icon-btn q-del"
                                type="button"
                                title="移出队列"
                                aria-label="移出队列"
                                on:click=move |_| player::remove_at(s, i)
                            >
                                <Icon name="i-close" />
                            </button>
                        </div>
                        <div class="q-foot">
                            <Show when=move || is_current() fallback=|| ()>
                                <span class="q-flag now">"正在播放"</span>
                            </Show>
                            <Show when=move || is_next() && !is_current() fallback=|| ()>
                                <span class="q-flag next">"下一首"</span>
                            </Show>
                            <span class="q-src" class:local=src_local title=src_title>
                                {src}
                            </span>
                            <span class="q-dur num">{dur}</span>
                            <span class="q-move">
                                <button
                                    class="icon-btn q-up"
                                    type="button"
                                    title=up_title
                                    aria-label=up_title
                                    disabled=move || i == 0
                                    on:click=move |_| player::move_at(s, i, i.saturating_sub(1))
                                >
                                    <Icon name="i-arrow-up" />
                                </button>
                                <button
                                    class="icon-btn q-down"
                                    type="button"
                                    title=down_title
                                    aria-label=down_title
                                    disabled=move || !can_down()
                                    on:click=move |_| player::move_at(s, i, i + 1)
                                >
                                    <Icon name="i-arrow-down" />
                                </button>
                                <button
                                    class="icon-btn q-next"
                                    type="button"
                                    title=next_title
                                    aria-label=next_title
                                    disabled=move || is_current() || is_next()
                                    on:click=move |_| player::queue_play_next(s, vec![t_next.clone()])
                                >
                                    <Icon name="i-next" />
                                </button>
                            </span>
                        </div>
                    </li>
                }
            })
            .collect_view()
    };

    view! {
        <div class="wb-m-now-queue">
            <div class="wb-m-now-queue-head">
                <span class="wb-m-now-queue-count">
                    {move || {
                        if count() == 0 {
                            "队列为空".to_string()
                        } else {
                            format!("{} 首 · {}", count(), fmt_dur(total() as f64))
                        }
                    }}
                </span>
                <span class="wb-m-now-queue-acts">
                    <button
                        class="btn ghost small wb-m-now-queue-clear"
                        type="button"
                        title="清空当前之后的未播放曲目"
                        disabled=move || !has_upcoming()
                        on:click=move |_| player::clear_upcoming(s)
                    >
                        <Icon name="i-next" />
                        <span>"清空未播放"</span>
                    </button>
                    <button
                        class="btn ghost small wb-m-now-queue-clear"
                        type="button"
                        title="清空播放队列"
                        disabled=move || empty()
                        on:click=move |_| player::clear_queue(s)
                    >
                        <Icon name="i-trash" />
                        <span>"清空"</span>
                    </button>
                </span>
            </div>
            <div class="wb-m-now-queue-body">
                <div class="wb-m-now-queue-empty" class:hidden=move || !empty()>
                    <span class="wb-m-now-queue-empty-title">"播放列表是空的"</span>
                    <span class="wb-m-now-queue-empty-hint">"从曲库挑一首歌开始播放；在曲目行的「更多」菜单里可以「下一首播放」或「加入播放队列」。"</span>
                </div>
                <ul class="q-list wb-m-queue-list wb-m-now-queue-list" class:hidden=empty>
                    {items}
                </ul>
            </div>
        </div>
    }
}
