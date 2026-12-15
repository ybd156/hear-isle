//! 歌单列表页（`#/playlists`）。侧栏「歌单」入口的落地页：
//! 只做「列出全部歌单 + 空态引导」，点进去仍是既有的 `#/playlist/<id>` 详情页。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::components::cards::PlaylistCard;
use crate::state::store;
use crate::views::{Empty, ErrLine, PageHead, Spinner};

#[component]
pub fn Playlists() -> impl IntoView {
    let s = store();
    let items = RwSignal::new(Vec::<api::Playlist>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let loaded = RwSignal::new(false);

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

    let cards = move || {
        items
            .get()
            .into_iter()
            .map(|p| view! { <PlaylistCard pl=p /> })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <PageHead title="歌单" sub="你创建的歌单" />
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show
                when=move || loaded.get() && items.get().is_empty() && err.get().is_empty()
                fallback=move || view! { <div class="grid-cards">{cards()}</div> }
            >
                <Empty text="还没有歌单：在曲目行点「加入歌单」→「新建歌单」即可创建" />
            </Show>
        </div>
    }
}
