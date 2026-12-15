//! 歌单列表页（`#/playlists`）。侧栏「歌单」入口的落地页：
//! 只做「列出全部歌单 + 空态引导」，点进去仍是既有的 `#/playlist/<id>` 详情页。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::components::cards::tags_of;
use crate::components::highlight::highlight;
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{Empty, ErrLine, PageHead, Spinner};

#[component]
pub fn Playlists() -> impl IntoView {
    let s = store();
    let items = RwSignal::new(Vec::<api::Playlist>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let loaded = RwSignal::new(false);
    let q = RwSignal::new(String::new());

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        spawn_local(async move {
            match api::playlists().await {
                Ok(r) => {
                    items.set(r.items);
                    err.set(String::new());
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
            loaded.set(true);
        });
    });

    // 本地过滤 + 命中高亮：歌单最多几十个，不值得为「按名字筛」再打一次接口。
    let term = move || crate::search_hist::norm(&q.get()).to_lowercase();
    let shown = move || {
        let t = term();
        items
            .get()
            .into_iter()
            .filter(|p| t.is_empty() || p.name.to_lowercase().contains(&t))
            .collect::<Vec<_>>()
    };
    // `Signal` 是 Copy：下面要在「计数文案」和「是否为空」两处同时用它，
    // 直接用裸闭包会被第一处 move 掉（编译器报 mismatched types，不报 move）。
    let hit_count = Signal::derive(move || shown().len());
    let cards = move || {
        let t = term();
        shown()
            .into_iter()
            .map(|p| {
                let href = format!("#/playlist/{}", crate::util::enc(&p.id));
                let sub = if p.owner.is_empty() {
                    format!("{} 首", p.track_ids.len())
                } else {
                    format!("{} · {} 首", p.owner, p.track_ids.len())
                };
                let name = highlight(&p.name, &t);
                let tags = tags_of(&p.comment);
                view! {
                    <a class="pl-hit" href=href>
                        <span class="pl-hit-name">{name}</span>
                        <span class="pl-tags">
                            {tags
                                .iter()
                                .map(|x| view! { <span class="tag">{x.clone()}</span> })
                                .collect_view()}
                        </span>
                        <span class="dim small">{sub}</span>
                    </a>
                }
            })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <PageHead title="歌单" sub="你创建的歌单" />
            <div class="ty-toolbar">
                <div class="ty-search inline">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="按名称筛选歌单…"
                        aria-label="按名称筛选歌单"
                        prop:value=move || q.get()
                        on:input=move |ev| q.set(event_target_value(&ev))
                    />
                </div>
                <span class="dim small">
                    {move || format!("共 {} 个", hit_count.get())}
                </span>
            </div>
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show
                when=move || loaded.get() && items.get().is_empty() && err.get().is_empty()
                fallback=move || {
                    view! {
                        <Show
                            when=move || hit_count.get() != 0
                            fallback=move || {
                                view! {
                                    <div class="empty state-view">
                                        <p class="hint">
                                            {move || format!("没有匹配「{}」的歌单", q.get())}
                                        </p>
                                        <div class="ty-actions">
                                            <button
                                                class="ty-btn ghost"
                                                on:click=move |_| q.set(String::new())
                                            >
                                                "清空筛选"
                                            </button>
                                        </div>
                                    </div>
                                }
                            }
                        >
                            <div class="pl-hits">{cards()}</div>
                        </Show>
                    }
                }
            >
                <Empty text="还没有歌单：在曲目行点「加入歌单」→「新建歌单」即可创建" />
            </Show>
        </div>
    }
}
