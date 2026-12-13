//! 专辑详情页。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::AlbumDetail;
use crate::components::icons::Icon;
use crate::components::tracklist::TrackTable;
use crate::logic::library;
use crate::state::store;
use crate::util::{album_cover, fmt_dur};
use crate::views::{Empty, ErrLine, Spinner};

#[component]
pub fn AlbumPage(#[prop(into)] id: String) -> impl IntoView {
    let s = store();
    let detail = RwSignal::new(Option::<AlbumDetail>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let tracks = RwSignal::new(Vec::new());
    let id_sv = StoredValue::new(id.clone());
    let id_play = id.clone();

    Effect::new(move |_| {
        let _ = s.reload.get();
        let id = id_sv.get_value();
        loading.set(true);
        spawn_local(async move {
            match library::album(&id).await {
                Ok(v) => {
                    tracks.set(v.tracks.clone());
                    detail.set(Some(v));
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let title = move || {
        detail
            .get()
            .map(|d| d.album.name)
            .unwrap_or_else(|| "专辑".into())
    };
    let sub = move || {
        detail
            .get()
            .map(|d| {
                let a = d.album;
                let dur = fmt_dur(a.duration as f64);
                let mut parts = vec![a.artist];
                if a.year > 0 {
                    parts.push(a.year.to_string());
                }
                parts.push(format!("{} 首", a.track_count));
                parts.push(dur);
                parts.join(" · ")
            })
            .unwrap_or_default()
    };
    let cover = move || {
        detail
            .get()
            .map(|d| album_cover(&d.album))
            .unwrap_or_default()
    };
    let id_a = id_play.clone();
    let id_b = id_play.clone();

    view! {
        <div class="ty-page">
            <div class="ty-hero">
                <div class="ty-hero-cover">
                    <img src=cover alt="" />
                </div>
                <div class="ty-hero-body">
                    <p class="eyebrow">"专辑"</p>
                    <h1>{title}</h1>
                    <p class="dim">{sub}</p>
                    <div class="ty-actions">
                        <button class="ty-btn" on:click=move |_| library::play_album(s, id_a.clone())>
                            <Icon name="i-play" />
                            "播放"
                        </button>
                        <button class="ty-btn ghost" on:click=move |_| library::play_album(s, id_b.clone())>
                            <Icon name="i-swap" />
                            "随机播放"
                        </button>
                        <a class="ty-btn ghost" href=move || {
                            detail.get().map(|d| format!("#/artist/{}", d.album.artist)).unwrap_or_default()
                        }>
                            <Icon name="i-artist" />
                            "艺术家"
                        </a>
                    </div>
                </div>
            </div>
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show
                when=move || !tracks.get().is_empty()
                fallback=|| view! { <Empty text="这张专辑没有曲目" /> }
            >
                <TrackTable tracks=tracks show_album=false />
            </Show>
        </div>
    }
}
