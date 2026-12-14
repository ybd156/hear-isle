//! 首页：概览统计 + 四张可配置卡片（漫游 / 收藏 / 最近播放 / 最近添加）。
//! 卡片顺序与显隐由 `prefs::home_cards()` 决定（设置 · 界面里可调）。

use leptos::prelude::*;

use crate::api::{Album, Stats, Track};
use crate::components::cards::AlbumCard;
use crate::components::icons::Icon;
use crate::components::tracklist::TrackTable;
use crate::logic::library;
use crate::prefs;
use crate::state::store;
use crate::util::navigate;
use crate::views::{Empty, ErrLine, PageHead, Spinner};

#[component]
pub fn Home() -> impl IntoView {
    let s = store();
    let stats = RwSignal::new(Stats::default());
    let albums = RwSignal::new(Vec::<Album>::new());
    let recent = RwSignal::new(Vec::<Track>::new());
    let favs = RwSignal::new(Vec::<Track>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let order = RwSignal::new(prefs::home_cards_shown());

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        order.set(prefs::home_cards_shown());
        leptos::task::spawn_local(async move {
            match crate::api::stats().await {
                Ok(v) => stats.set(v),
                Err(e) => err.set(e),
            }
            match library::albums("?sort=recent&limit=12").await {
                Ok(v) => albums.set(v),
                Err(e) => err.set(e),
            }
            match library::history(8).await {
                Ok(v) => recent.set(v),
                Err(e) => err.set(e),
            }
            match library::favorites().await {
                Ok(v) => favs.set(v.into_iter().take(8).collect()),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let added_card = move || {
        view! {
            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"最近添加"</h2>
                    <a class="link" href="#/albums?sort=recent">"全部"</a>
                </div>
                <Show
                    when=move || !albums.get().is_empty()
                    fallback=|| view! { <Empty text="还没有专辑，先扫描一次曲库" /> }
                >
                    <div class="rail">
                        {move || {
                            albums
                                .get()
                                .into_iter()
                                .map(|a| view! { <AlbumCard album=a /> })
                                .collect_view()
                        }}
                    </div>
                </Show>
            </section>
        }
    };

    let recent_card = move || {
        view! {
            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"继续播放"</h2>
                    <a class="link" href="#/history">"播放历史"</a>
                </div>
                <Show
                    when=move || !recent.get().is_empty()
                    fallback=|| view! { <Empty text="还没有播放记录" /> }
                >
                    <TrackTable tracks=recent />
                </Show>
            </section>
        }
    };

    let fav_card = move || {
        view! {
            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"收藏"</h2>
                    <a class="link" href="#/favorites">"全部"</a>
                </div>
                <Show
                    when=move || !favs.get().is_empty()
                    fallback=|| view! { <Empty text="还没有收藏，点曲目右侧的心形收藏" /> }
                >
                    <TrackTable tracks=favs />
                </Show>
            </section>
        }
    };

    let roam_card = move || {
        view! {
            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"漫游"</h2>
                </div>
                <div class="ty-toolbar">
                    <button class="ty-btn" on:click=move |_| library::shuffle_library(s)>
                        <Icon name="i-swap" />
                        "随机播全部"
                    </button>
                    <button class="ty-btn ghost" on:click=move |_| navigate("#/tracks")>
                        <Icon name="i-music" />
                        "全部曲目"
                    </button>
                    <button class="ty-btn ghost" on:click=move |_| navigate("#/artists")>
                        <Icon name="i-artist" />
                        "艺术家"
                    </button>
                </div>
            </section>
        }
    };

    let sections = move || {
        order
            .get()
            .into_iter()
            .map(|id| match id {
                "roam" => roam_card().into_any(),
                "fav" => fav_card().into_any(),
                "recent" => recent_card().into_any(),
                _ => added_card().into_any(),
            })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <PageHead title="听屿" sub="你的私人音乐库" />
            <ErrLine err=err />

            <section class="ty-stat-row">
                <div class="ty-stat">
                    <span class="num">{move || stats.get().tracks}</span>
                    <span class="lbl">"曲目"</span>
                </div>
                <div class="ty-stat">
                    <span class="num">{move || stats.get().albums}</span>
                    <span class="lbl">"专辑"</span>
                </div>
                <div class="ty-stat">
                    <span class="num">{move || stats.get().artists}</span>
                    <span class="lbl">"艺术家"</span>
                </div>
                <div class="ty-actions">
                    <button class="ty-btn" on:click=move |_| library::shuffle_library(s)>
                        <Icon name="i-swap" />
                        "随机漫游"
                    </button>
                    <button class="ty-btn ghost" on:click=move |_| navigate("#/tracks")>
                        <Icon name="i-music" />
                        "全部曲目"
                    </button>
                    <button class="ty-btn ghost" on:click=move |_| library::rescan(s, false)>
                        <Icon name="i-sparkle" />
                        "扫描曲库"
                    </button>
                </div>
            </section>

            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>

            {sections}
        </div>
    }
}
