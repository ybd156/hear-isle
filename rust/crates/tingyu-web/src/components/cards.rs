use leptos::prelude::*;

use crate::api::{Album, Artist, Playlist};
use crate::components::icons::{BrandDot, Icon};
use crate::state::store;
use crate::util::{album_cover, artist_cover, enc, img_src};

/// 首页横滑卡片：方形封面 + 播放按钮
#[component]
pub fn RailCard(album: Album) -> impl IntoView {
    let s = store();
    let cover = album_cover(&album);
    let has_cover = !cover.is_empty();
    let cover_img = cover.clone();
    let href = format!("#/album/{}", enc(&album.id));
    let name = album.name.clone();
    let name_title = name.clone();
    let name_aria = name.clone();
    let sub = if album.artist.is_empty() {
        "未知艺术家".to_string()
    } else {
        album.artist.clone()
    };
    let sub_title = sub.clone();
    let aid = album.id.clone();
    let aid2 = album.id.clone();
    let ari = name_aria.clone();

    view! {
        <article class="rail-card">
            <a class="rail-cover" href=href.clone() aria-label=format!("查看专辑《{ari}》")>
                <Show
                    when=move || has_cover
                    fallback=move || view! { <span class="rail-ph" aria-hidden="true"><BrandDot /></span> }
                >
                    <img src=cover_img.clone() alt="" loading="lazy" />
                </Show>
            </a>
            <button
                class="play-fab"
                type="button"
                title="播放专辑"
                aria-label="播放专辑"
                on:click=move |ev| {
                    ev.stop_propagation();
                    let id = aid2.clone();
                    leptos::task::spawn_local(async move {
                        match crate::logic::library::album(&id).await {
                            Ok(d) => s.play_list(d.tracks, 0),
                            Err(e) => s.toast(e),
                        }
                    });
                }
            >
                <Icon name="i-play" />
            </button>
            <a class="t" href=format!("#/album/{}", enc(&aid)) title=name_title.clone()>{name}</a>
            <div class="s" title=sub_title.clone()>{sub}</div>
        </article>
    }
}

#[component]
pub fn AlbumCard(album: Album) -> impl IntoView {
    let cover = album_cover(&album);
    let has_cover = !cover.is_empty();
    let cover_img = cover.clone();
    let href = format!("#/album/{}", enc(&album.id));
    let name = album.name.clone();
    let name_title = name.clone();
    let name_aria = name.clone();
    let artist = if album.artist.is_empty() {
        "未知艺术家".to_string()
    } else {
        album.artist.clone()
    };
    let artist_title = artist.clone();
    let meta = if album.year > 0 {
        format!("{} 首 · {}", album.track_count, album.year)
    } else {
        format!("{} 首", album.track_count)
    };

    view! {
        <a class="card album-card" href=href aria-label=format!("查看专辑《{name_aria}》")>
            <div class="rail-cover">
                <Show
                    when=move || has_cover
                    fallback=move || view! { <span class="rail-ph" aria-hidden="true"><BrandDot /></span> }
                >
                    <img src=cover_img.clone() alt="" loading="lazy" />
                </Show>
            </div>
            <div class="t" title=name_title.clone()>{name}</div>
            <div class="s" title=artist_title.clone()>{artist}</div>
            <div class="s">{meta}</div>
        </a>
    }
}

#[component]
pub fn ArtistCard(artist: Artist) -> impl IntoView {
    let cover = artist_cover(&artist);
    let has_cover = !cover.is_empty();
    let cover_img = cover.clone();
    let href = format!("#/artist/{}", enc(&artist.id));
    let name = artist.name.clone();
    let name_title = name.clone();
    let meta = format!("{} 张专辑 · {} 首", artist.album_count, artist.track_count);

    view! {
        <a class="artist-card" href=href>
            <Show
                when=move || has_cover
                fallback=move || {
                    view! { <span class="artist-face artist-face-ph"><Icon name="i-artist" /></span> }
                }
            >
                <span class="artist-face">
                    <img src=cover_img.clone() alt="" loading="lazy" />
                </span>
            </Show>
            <span class="artist-meta">
                <span class="t" title=name_title.clone()>{name}</span>
                <span class="s">{meta}</span>
            </span>
        </a>
    }
}

#[component]
pub fn PlaylistCard(pl: Playlist) -> impl IntoView {
    let cover = img_src(&pl.cover);
    let has_cover = !cover.is_empty();
    let cover_img = cover.clone();
    let href = format!("#/playlist/{}", enc(&pl.id));
    let name = pl.name.clone();
    let name_title = name.clone();
    let meta = format!("{} 首", pl.track_ids.len());

    view! {
        <a class="card playlist-card" href=href>
            <div class="rail-cover">
                <Show
                    when=move || has_cover
                    fallback=move || view! { <span class="rail-ph"><Icon name="i-queue" /></span> }
                >
                    <img src=cover_img.clone() alt="" loading="lazy" />
                </Show>
            </div>
            <div class="t" title=name_title.clone()>{name}</div>
            <div class="s">{meta}</div>
        </a>
    }
}
