//! 歌单详情页。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::PlaylistDetail;
use crate::components::icons::Icon;
use crate::components::tracklist::TrackTable;
use crate::logic::{library, playlists};
use crate::state::store;
use crate::util::img_src;
use crate::views::{Empty, ErrLine, Spinner};

#[component]
pub fn PlaylistPage(#[prop(into)] id: String) -> impl IntoView {
    let s = store();
    let detail = RwSignal::new(Option::<PlaylistDetail>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let tracks = RwSignal::new(Vec::new());
    let id_sv = StoredValue::new(id.clone());
    let id_play = id.clone();
    let id_ren = id.clone();
    let id_del = id.clone();
    let id_fav = id.clone();

    Effect::new(move |_| {
        let _ = s.reload.get();
        let id = id_sv.get_value();
        loading.set(true);
        spawn_local(async move {
            match library::playlist(&id).await {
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
            .map(|d| d.playlist.name)
            .unwrap_or_else(|| "歌单".into())
    };
    let sub = move || {
        detail
            .get()
            .map(|d| format!("{} 首", d.tracks.len()))
            .unwrap_or_default()
    };
    let cover = move || {
        detail
            .get()
            .map(|d| img_src(&d.cover))
            .unwrap_or_default()
    };

    view! {
        <div class="ty-page">
            <div class="ty-hero">
                <div class="ty-hero-cover">
                    <img src=cover alt="" />
                </div>
                <div class="ty-hero-body">
                    <p class="eyebrow">"歌单"</p>
                    <h1>{name}</h1>
                    <p class="dim">{sub}</p>
                    <div class="ty-actions">
                        <button class="ty-btn" on:click=move |_| library::play_playlist(s, id_play.clone())>
                            <Icon name="i-play" />
                            "播放"
                        </button>
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                let cur = detail.get().map(|d| d.playlist.name).unwrap_or_default();
                                let pid = id_ren.clone();
                                s.prompt(
                                    "重命名歌单",
                                    "给这个歌单换个名字。",
                                    &cur,
                                    "歌单名称",
                                    "保存",
                                    move |v: String| {
                                        if !v.trim().is_empty() {
                                            playlists::rename(s, pid.clone(), v.trim().to_string());
                                        }
                                    },
                                );
                            }
                        >
                            <Icon name="i-settings" />
                            "重命名"
                        </button>
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                let pid = id_del.clone();
                                let nm = detail.get().map(|d| d.playlist.name).unwrap_or_default();
                                s.confirm(
                                    "删除歌单",
                                    &format!("确定删除歌单「{nm}」？曲目不会被删除。"),
                                    "删除",
                                    true,
                                    move || playlists::remove(s, pid.clone(), String::new()),
                                );
                            }
                        >
                            <Icon name="i-trash" />
                            "删除"
                        </button>
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                let pid = id_fav.clone();
                                spawn_local(async move {
                                    match library::favorites().await {
                                        Ok(v) => {
                                            let ids: Vec<String> = v.into_iter().map(|t| t.id).collect();
                                            let _ = pid;
                                            s.pl_pick.set(Some(ids));
                                        }
                                        Err(e) => crate::state::toast_err(&e),
                                    }
                                });
                            }
                        >
                            <Icon name="i-plus" />
                            "添加收藏"
                        </button>
                    </div>
                </div>
            </div>
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show
                when=move || !tracks.get().is_empty()
                fallback=|| view! { <Empty text="这个歌单还是空的" /> }
            >
                <TrackTable tracks=tracks removable=true remove_label="移出" />
            </Show>
        </div>
    }
}
