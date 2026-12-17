use leptos::prelude::*;

use crate::components::icons::Icon;

#[component]
pub fn Pager(
    page: RwSignal<usize>,
    #[prop(into)] total: Signal<usize>,
    // 默认每页条数跟随「设置 · 播放 · 列表每页条数」（ty_page_size2）。
    #[prop(default = crate::prefs::page_size())] per: usize,
) -> impl IntoView {
    let pages = move || {
        let t = total.get();
        ((t + per - 1) / per).max(1)
    };
    let go = move |d: i32| {
        let p = page.get_untracked() as i32 + d;
        let max = pages() as i32;
        page.set(p.clamp(1, max) as usize);
    };
    let at_first = move || page.get() <= 1;
    let at_last = move || page.get() >= pages();
    view! {
        <div class="pager wb-l-pager" class:hidden=move || pages() < 2>
            <button
                class="btn ghost small"
                type="button"
                disabled=at_first
                aria-label="上一页"
                on:click=move |_| go(-1)
            >
                <Icon name="i-arrow-left" />
                <span>"上一页"</span>
            </button>
            <span class="hint">
                {move || format!("第 {} / {} 页 · 共 {} 条", page.get(), pages(), total.get())}
            </span>
            <button
                class="btn ghost small"
                type="button"
                disabled=at_last
                aria-label="下一页"
                on:click=move |_| go(1)
            >
                <span>"下一页"</span>
                <Icon name="i-arrow-right" />
            </button>
        </div>
    }
}
