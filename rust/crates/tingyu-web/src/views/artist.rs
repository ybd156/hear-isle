//! 艺术家详情页：紧凑头部 + 专辑网格 + 曲目表。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::ArtistDetail;
use crate::components::cards::AlbumCard;
use crate::components::icons::Icon;
use crate::components::state_view::{self, SkeletonKind, StateView};
use crate::components::tracklist::TrackTable;
use crate::logic::library;
use crate::state::store;
use crate::util::artist_cover;
use crate::views::Empty;

#[component]
pub fn ArtistPage(#[prop(into)] id: String) -> impl IntoView {
    let s = store();
    let detail = RwSignal::new(Option::<ArtistDetail>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let tracks = RwSignal::new(Vec::new());
    let id_sv = StoredValue::new(id.clone());
    let has_detail = move || detail.get().is_some();

    Effect::new(move |_| {
        let _ = s.reload.get();
        let id = id_sv.get_value();
        loading.set(true);
        err.set(String::new());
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
            .unwrap_or_else(|| "歌手".into())
    };
    let meta = move || match detail.get() {
        Some(d) => {
            let a = d.artist;
            let mut parts: Vec<AnyView> = Vec::new();
            parts.push(view! { <span>{format!("{} 张专辑", a.album_count)}</span> }.into_any());
            parts.push(
                view! { <span>{format!("{} 首歌曲", a.track_count)}</span> }.into_any(),
            );
            if !a.cover_key.is_empty() {
                // cover_key 只用于拼封面地址，元数据行不直接展示它。
            }
            parts.into_iter().collect_view().into_any()
        }
        None => ().into_any(),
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
    let album_count = Signal::derive(move || detail.get().map(|d| d.albums.len()).unwrap_or(0));
    let track_count = Signal::derive(move || tracks.get().len());
    let has_detail_sig = Signal::derive(move || if has_detail() { 1 } else { 0 });
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, has_detail_sig, "没有找到这位歌手", retry);

    view! {
        <div class="ty-page">
            <div class="wb-l-crumbs">
                <a class="wb-l-back" href="#/artists">
                    <Icon name="i-arrow-left" />
                    <span>"歌手"</span>
                </a>
            </div>
            <StateView state=vs rows=8 skeleton=SkeletonKind::Detail />
            <Show when=move || has_detail() fallback=|| ()>
                <header class="wb-l-hero">
                    <div class="wb-l-hero-cover">
                        <Show
                            when=move || !cover().is_empty()
                            fallback=move || view! { <Icon name="i-artist" /> }
                        >
                            <img src=cover alt="" />
                        </Show>
                    </div>
                    <div class="wb-l-hero-body">
                        <p class="wb-l-eyebrow">"歌手"</p>
                        <h1>{name}</h1>
                        <p class="wb-l-meta">{meta}</p>
                        <div class="wb-l-hero-actions">
                            <button
                                class="ty-btn primary"
                                on:click=move |_| {
                                    let list = tracks.get_untracked();
                                    library::play(s, list, 0);
                                }
                            >
                                <Icon name="i-play" />
                                "播放全部"
                            </button>
                        </div>
                    </div>
                </header>
                <Show when=move || { album_count.get() > 0 } fallback=|| ()>
                    <section class="ty-sec">
                        <div class="ty-sec-head">
                            <h2>"专辑"</h2>
                            <span class="wb-l-count">{move || format!("{} 张", album_count.get())}</span>
                        </div>
                        <div class="grid-cards">{albums}</div>
                    </section>
                </Show>
                <section class="ty-sec">
                    <div class="ty-sec-head">
                        <h2>"歌曲"</h2>
                        <span class="wb-l-count">{move || format!("{} 首", track_count.get())}</span>
                    </div>
                    <Show
                        when=move || { track_count.get() > 0 }
                        fallback=|| view! { <Empty text="没有歌曲" /> }
                    >
                        <TrackTable tracks=tracks />
                    </Show>
                </section>
            </Show>
        </div>
    }
}
