use leptos::prelude::*;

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
    view! {
        <div class="pager" class:hidden=move || pages() < 2>
            <button class="btn ghost small" type="button" on:click=move |_| go(-1)>
                "上一页"
            </button>
            <span class="hint">
                {move || format!("第 {} / {} 页", page.get(), pages())}
            </span>
            <button class="btn ghost small" type="button" on:click=move |_| go(1)>
                "下一页"
            </button>
        </div>
    }
}
