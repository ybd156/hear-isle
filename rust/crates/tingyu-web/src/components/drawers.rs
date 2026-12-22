use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::components::icons::Icon;
use crate::lyrics;
use crate::state::store;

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
            <LyricsBody />
        </aside>
    }
}

/// 歌词正文（空态 / 纯文本兜底 / 逐行歌词 / 偏移控制）。
///
/// 抽屉与右侧「正在播放」检查器共用这一份内容；`follow_scroll = true` 时把当前
/// 高亮行滚动到容器中部（检查器里歌词区高度固定，需要主动跟随）。
#[component]
pub fn LyricsBody(#[prop(optional)] follow_scroll: bool) -> impl IntoView {
    let s = store();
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

    // 检查器内跟随当前行：用容器 NodeRef 查询 `.lx-line.on`，几何算法与全屏页一致。
    let lines_ref = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if !follow_scroll {
            return;
        }
        let _ = s.lyric_lines.get();
        if s.lyric_idx.get() < 0 {
            return;
        }
        let Some(box_el) = lines_ref.get() else {
            return;
        };
        let Ok(Some(active)) = box_el.query_selector(".lx-line.on") else {
            return;
        };
        let Ok(el) = active.dyn_into::<web_sys::HtmlElement>() else {
            return;
        };
        let box_h = box_el.client_height() as f64;
        let target =
            (el.offset_top() as f64 - box_h / 2.0 + el.offset_height() as f64 / 2.0).max(0.0);
        box_el.set_scroll_top(target as i32);
    });

    view! {
        <>
            <div class="drawer-body lx-body wb-m-lyrics-body">
                <div class="empty small" class:hidden=move || !empty() || plain_show()>
                    "这首歌还没有歌词"
                </div>
                <div class="lx-plain wb-m-lyrics-plain" class:hidden=move || !plain_show()>
                    {plain}
                </div>
                <div class="lx-lines wb-m-lyrics-lines" node_ref=lines_ref>{lines}</div>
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
        </>
    }
}
