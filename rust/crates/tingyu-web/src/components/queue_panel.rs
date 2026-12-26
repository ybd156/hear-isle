//! 内嵌播放队列面板：全屏播放页右侧栏「播放列表」标签使用。
//!
//! 队列的唯一数据源仍是 `Store::queue` / `Store::qindex`，这里只负责渲染与
//! 调用 `player::play_at` / `remove_at` / `clear_queue`，不再维护第二份队列。

use leptos::prelude::*;

use crate::components::icons::Icon;
use crate::player;
use crate::state::store;
use crate::util::{fmt_dur, track_cover_size, COVER_SMALL};

#[component]
pub fn QueuePanel() -> impl IntoView {
    let s = store();
    let total = move || {
        s.queue
            .get()
            .iter()
            .map(|t| t.duration.max(0))
            .sum::<i64>()
    };
    let count = move || s.queue.get().len();
    let empty = move || s.queue.get().is_empty();
    let items = move || {
        s.queue
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, t)| {
                let cover = track_cover_size(&t, COVER_SMALL);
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
                view! {
                    <li class="q-item" class:on=move || s.qindex.get() == i as i32>
                        <div class="q-main-row">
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
                            <span class="q-src" class:local=src_local title=src_title>
                                {src}
                            </span>
                            <span class="q-dur num">{dur}</span>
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
            </div>
            <div class="wb-m-now-queue-body">
                <div class="wb-m-now-queue-empty" class:hidden=move || !empty()>
                    <span class="wb-m-now-queue-empty-title">"播放列表是空的"</span>
                    <span class="wb-m-now-queue-empty-hint">"从曲库挑一首歌开始播放，队列会出现在这里。"</span>
                </div>
                <ul class="q-list wb-m-queue-list wb-m-now-queue-list" class:hidden=empty>
                    {items}
                </ul>
            </div>
        </div>
    }
}
