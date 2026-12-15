//! 艺术家详情页。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::ArtistDetail;
use crate::components::cards::AlbumCard;
use crate::components::icons::Icon;
use crate::components::tracklist::TrackTable;
use crate::logic::library;
use crate::state::store;
use crate::util::artist_cover;
use crate::views::{Empty, ErrLine, Spinner};

#[component]
pub fn ArtistPage(#[prop(into)] id: String) -> impl IntoView {
    let s = store();
    let detail = RwSignal::new(Option::<ArtistDetail>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let tracks = RwSignal::new(Vec::new());
    let id_sv = StoredValue::new(id.clone());
    // Show 的 children 必须可重复渲染（Fn），id 放 StoredValue 里按需取值（避免 E0525）。
    let id_play = StoredValue::new(id.clone());
    // 404 / 数据缺失时：只渲染空态 + 返回，不渲染任何可执行按钮。
    let has_detail = move || detail.get().is_some();

    Effect::new(move |_| {
        let _ = s.reload.get();
        let id = id_sv.get_value();
        loading.set(true);
        spawn_local(async move {
            match library::artist(&id).await {
                Ok(v) => {
                    tracks.set(v.tracks.clone());
                    detail.set(Some(v));
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let name = move || {
        detail
            .get()
            .map(|d| d.artist.name)
            .unwrap_or_else(|| "艺术家".into())
    };
    let sub = move || {
        detail
            .get()
            .map(|d| format!("{} 张专辑 · {} 首曲目", d.artist.album_count, d.artist.track_count))
            .unwrap_or_default()
    };
    let cover = move || {
        detail
            .get()
            .map(|d| artist_cover(&d.artist))
            .unwrap_or_default()
    };
    let albums = move || {
        detail
            .get()
            .map(|d| {
                d.albums
                    .into_iter()
                    .map(|a| view! { <AlbumCard album=a /> })
                    .collect_view()
            })
            .unwrap_or_default()
    };

    view! {
        <div class="ty-page">
            <div class="ty-hero">
                <div class="ty-hero-cover round">
                    <img src=cover alt="" />
                </div>
                <div class="ty-hero-body">
                    <p class="eyebrow">"艺术家"</p>
                    <h1>{name}</h1>
                    <p class="dim">{sub}</p>
                    <Show when=has_detail fallback=|| ()>
                        <div class="ty-actions">
                            <button class="ty-btn" on:click=move |_| library::play_artist(s, id_play.get_value())>
                                <Icon name="i-play" />
                                "播放全部"
                            </button>
                        </div>
                    </Show>
                </div>
            </div>
            <Show
                when=move || !loading.get() && !has_detail() && !err.get().is_empty()
                fallback=move || view! { <ErrLine err=err /> }
            >
                <div class="empty">
                    <p class="hint">{move || err.get()}</p>
                    <a class="ty-btn ghost" href="#/artists">"返回艺术家列表"</a>
                </div>
            </Show>
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"专辑"</h2>
                </div>
                <div class="grid-cards">{albums}</div>
            </section>
            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"曲目"</h2>
                </div>
                <Show
                    when=move || !tracks.get().is_empty()
                    fallback=|| view! { <Empty text="没有曲目" /> }
                >
                    <TrackTable tracks=tracks />
                </Show>
            </section>
        </div>
    }
}
