use leptos::prelude::*;

use crate::components::icons::Icon;
use crate::lyrics;
use crate::player;
use crate::state::store;
use crate::util::{fmt_dur, track_cover};

/// 抽屉「关闭态」的唯一开关点（t108 待定项 / t109）。
///
/// 关闭时：`visibility:hidden`（视觉 + 命中）、`pointer-events:none`（防误点）、
/// `aria-hidden="true"`（读屏）、`tabindex="-1"`（Tab 顺序）；打开时逐项撤掉。
/// **刻意不用 `display:none`** —— 那会让 t104 的 `transform` 滑入过渡失去起始帧，
/// 动画会变成「啪一下出现」。模板里也不再散写 `class:hidden`。
fn set_sheet_closed(el: Option<web_sys::HtmlElement>, closed: bool) {
    let Some(el) = el else { return };
    let st = el.style();
    let _ = st.set_property("visibility", if closed { "hidden" } else { "visible" });
    let _ = st.set_property("pointer-events", if closed { "none" } else { "" });
    let _ = el.set_attribute("aria-hidden", if closed { "true" } else { "false" });
    if closed {
        let _ = el.set_attribute("tabindex", "-1");
    } else {
        let _ = el.remove_attribute("tabindex");
    }
}

#[component]
pub fn LyricsDrawer() -> impl IntoView {
    let s = store();
    let sheet = NodeRef::<leptos::html::Aside>::new();
    Effect::new(move |_| set_sheet_closed(sheet.get(), !s.lyrics_open.get()));
    let empty = move || s.lyric_lines.get().is_empty();
    // 纯文本兜底：没有 `[mm:ss]` 时间轴时照原样展示，不报错、也不假装「没有歌词」。
    let plain = move || s.lyric_plain.get();
    let plain_show = move || s.lyric_lines.get().is_empty() && !s.lyric_plain.get().trim().is_empty();
    let offset = move || s.lyric_offset.get();
    let off_label = move || format!("偏移 {:+.1}s", offset());
    let off_aria = move || {
        format!(
            "歌词偏移 {:.1} 秒（正数表示歌词提前，负数表示歌词延后）",
            offset()
        )
    };
    let lines = move || {
        s.lyric_lines
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, (t, text))| {
                view! {
                    <p
                        class="lx-line wb-m-lx-line"
                        class:on=move || s.lyric_idx.get() == i as i32
                        class:next=move || s.lyric_idx.get() + 1 == i as i32
                        title="点击跳到这一句"
                        on:click=move |_| lyrics::seek_line(s, t)
                    >
                        {text}
                    </p>
                }
            })
            .collect_view()
    };

    view! {
        <aside
            node_ref=sheet
            class="drawer lyrics wb-m-drawer wb-m-lyrics"
            class:open=move || s.lyrics_open.get()
            aria-hidden="true"
            tabindex="-1"
        >
            <header class="drawer-head">
                <span class="grow">"歌词"</span>
                <button class="icon-btn" title="关闭" on:click=move |_| s.lyrics_open.set(false)>
                    <Icon name="i-close" />
                </button>
            </header>
            <div class="drawer-body lx-body wb-m-lyrics-body">
                <div class="empty small" class:hidden=move || !empty() || plain_show()>
                    "这首歌还没有歌词"
                </div>
                <div class="lx-plain wb-m-lyrics-plain" class:hidden=move || !plain_show()>
                    {plain}
                </div>
                <div class="lx-lines wb-m-lyrics-lines">{lines}</div>
            </div>
            <footer class="lx-foot wb-m-lyrics-foot">
                <button
                    class="btn ghost small"
                    title="歌词延后 0.5 秒"
                    aria-label=move || format!("{}，点此让歌词延后 0.5 秒", off_aria())
                    on:click=move |_| lyrics::set_offset(s, -lyrics::OFFSET_STEP)
                >
                    "−0.5s"
                </button>
                <button
                    class="lx-off wb-m-lyrics-off"
                    title="点此把偏移归零"
                    aria-label=move || format!("{}，点此归零", off_aria())
                    on:click=move |_| lyrics::reset_offset(s)
                >
                    {off_label}
                </button>
                <button
                    class="btn ghost small"
                    title="歌词提前 0.5 秒"
                    aria-label=move || format!("{}，点此让歌词提前 0.5 秒", off_aria())
                    on:click=move |_| lyrics::set_offset(s, lyrics::OFFSET_STEP)
                >
                    "+0.5s"
                </button>
            </footer>
        </aside>
    }
}

#[component]
pub fn QueueDrawer() -> impl IntoView {
    let s = store();
    let sheet = NodeRef::<leptos::html::Aside>::new();
    Effect::new(move |_| set_sheet_closed(sheet.get(), !s.queue_open.get()));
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
        <aside
            node_ref=sheet
            class="drawer queue wb-m-drawer wb-m-queue"
            class:open=move || s.queue_open.get()
            aria-hidden="true"
            tabindex="-1"
        >
            <header class="drawer-head">
                <span class="grow">"播放队列"</span>
                <span class="dim wb-m-queue-count">
                    {move || format!("{} 首 · {}", count(), fmt_dur(total() as f64))}
                </span>
                <button class="icon-btn" title="清空" on:click=move |_| player::clear_queue(s)>
                    <Icon name="i-trash" />
                </button>
                <button class="icon-btn" title="关闭" on:click=move |_| s.queue_open.set(false)>
                    <Icon name="i-close" />
                </button>
            </header>
            <div class="drawer-body wb-m-queue-body">
                <div class="empty small" class:hidden=move || !s.queue.get().is_empty()>
                    "队列是空的"
                </div>
                <ul class="q-list wb-m-queue-list">{items}</ul>
            </div>
        </aside>
    }
}
