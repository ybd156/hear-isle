use leptos::prelude::*;

use crate::components::icons::Icon;
use crate::player;
use crate::state::store;
use crate::util::{fmt_dur, track_cover};

#[component]
pub fn LyricsDrawer() -> impl IntoView {
    let s = store();
    let empty = move || s.lyric_lines.get().is_empty();
    let lines = move || {
        s.lyric_lines
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, (t, text))| {
                view! {
                    <p
                        class="lx-line"
                        class:on=move || s.lyric_idx.get() == i as i32
                        on:click=move |_| player::seek(s, t)
                    >
                        {text}
                    </p>
                }
            })
            .collect_view()
    };

    view! {
        <aside class="drawer lyrics" class:open=move || s.lyrics_open.get()>
            <header class="drawer-head">
                <span class="grow">"歌词"</span>
                <button class="icon-btn" title="关闭" on:click=move |_| s.lyrics_open.set(false)>
                    <Icon name="i-close" />
                </button>
            </header>
            <div class="drawer-body lx-body">
                <div class="empty small" class:hidden=move || !empty()>
                    "这首歌还没有歌词"
                </div>
                <div class="lx-lines">{lines}</div>
            </div>
        </aside>
    }
}

#[component]
pub fn QueueDrawer() -> impl IntoView {
    let s = store();
    let total = move || {
        s.queue
            .get()
            .iter()
            .map(|t| t.duration.max(0))
            .sum::<i64>()
    };
    let count = move || s.queue.get().len();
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
                let src = crate::source::label(&src_key);
                let src_local = crate::source::is_local(&src_key);
                let src_title = if src_local {
                    "本地曲库".to_string()
                } else {
                    format!("来源：{src}")
                };
                view! {
                    <li class="q-item" class:on=move || s.qindex.get() == i as i32>
                        <button class="q-play" on:click=move |_| player::play_at(s, i)>
                            <img class="q-cover" src=cover alt="" loading="lazy" />
                            <span class="q-meta">
                                <span class="q-title">{title}</span>
                                <span class="q-sub">{sub}</span>
                            </span>
                        </button>
                        <span
                            class="q-src"
                            class:local=src_local
                            title=src_title
                        >
                            {src}
                        </span>
                        <span class="q-dur num">{dur}</span>
                        <button
                            class="icon-btn"
                            title="移出队列"
                            on:click=move |_| player::remove_at(s, i)
                        >
                            <Icon name="i-close" />
                        </button>
                    </li>
                }
            })
            .collect_view()
    };

    view! {
        <aside class="drawer queue" class:open=move || s.queue_open.get()>
            <header class="drawer-head">
                <span class="grow">"播放队列"</span>
                <span class="dim">
                    {move || format!("{} 首 · {}", count(), fmt_dur(total() as f64))}
                </span>
                <button class="icon-btn" title="清空" on:click=move |_| player::clear_queue(s)>
                    <Icon name="i-trash" />
                </button>
                <button class="icon-btn" title="关闭" on:click=move |_| s.queue_open.set(false)>
                    <Icon name="i-close" />
                </button>
            </header>
            <div class="drawer-body">
                <div class="empty small" class:hidden=move || !s.queue.get().is_empty()>
                    "队列是空的"
                </div>
                <ul class="q-list">{items}</ul>
            </div>
        </aside>
    }
}
