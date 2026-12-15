//! 歌单详情页。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::PlaylistDetail;
use crate::components::cards::tags_of;
use crate::components::icons::Icon;
use crate::components::pager::Pager;
use crate::components::tracklist::TrackTable;
use crate::logic::{library, playlists};
use crate::state::store;
use crate::util::img_src;
use crate::views::{Empty, ErrLine, Spinner};

/// 每页条数：服务端一个歌单可能有几百首（实测 491 首那个），
/// 一次性 `<TrackTable>` 全渲染会卡住主线程，所以详情页也走分页。
const PER: usize = 100;

#[component]
pub fn PlaylistPage(#[prop(into)] id: String) -> impl IntoView {
    let s = store();
    let detail = RwSignal::new(Option::<PlaylistDetail>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let tracks = RwSignal::new(Vec::new());
    let page = RwSignal::new(1usize);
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
            .map(|d| {
                if d.tracks.len() > PER {
                    format!("{} 首 · 每页 {PER} 首", d.tracks.len())
                } else {
                    format!("{} 首", d.tracks.len())
                }
            })
            .unwrap_or_default()
    };
    // 流派标签：服务端每个 Track 自带 `genre`，这里就地统计出现最多的 3 个。
    // 不额外打接口 —— 歌单详情已经把全部曲目拉回来了。
    let genre_tags = Signal::derive(move || {
        let mut m: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for t in tracks.get() {
            // 服务端偶发给 "Pop;Rock" 这种多值，只取第一个当主标签。
            let g = t.genre.split(';').next().unwrap_or("").trim().to_string();
            if !g.is_empty() {
                *m.entry(g).or_default() += 1;
            }
        }
        let mut v: Vec<(String, usize)> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v.into_iter().take(3).collect::<Vec<_>>()
    });
    // 曲目没有流派时退回歌单备注里的 hashtag —— 自己建的歌单基本都没 genre。
    let comment_tags = Signal::derive(move || {
        detail
            .get()
            .map(|d| tags_of(&d.playlist.comment))
            .unwrap_or_default()
    });
    let tags = Signal::derive(move || {
        let g = genre_tags.get();
        if g.is_empty() {
            comment_tags
                .get()
                .into_iter()
                .map(|t| (t, 0usize))
                .collect::<Vec<_>>()
        } else {
            g
        }
    });
    let total = Signal::derive(move || tracks.get().len());
    // `TrackTable` 收的是 `RwSignal<Vec<Track>>`，所以这里用信号 + Effect 切片，
    // 而不是派生一个 `Signal`（类型对不上）。
    let shown = RwSignal::new(Vec::new());
    Effect::new(move |_| {
        let all = tracks.get();
        let start = (page.get().max(1) - 1) * PER;
        shown.set(all.into_iter().skip(start).take(PER).collect::<Vec<_>>());
    });
    // 换歌单 / 重新加载后曲目变少时，页码可能超出范围，回到第一页。
    Effect::new(move |_| {
        let n = tracks.get().len();
        let max = ((n + PER - 1) / PER).max(1);
        if page.get_untracked() > max {
            page.set(max);
        }
    });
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
                    <Show when=move || !tags.get().is_empty() fallback=|| ()>
                        <div class="pl-tags">
                            <For
                                each=move || tags.get()
                                key=|(g, _)| g.clone()
                                let:item
                            >
                                <span class="tag">{item.0.clone()}</span>
                            </For>
                        </div>
                    </Show>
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
                <TrackTable tracks=shown removable=true remove_label="移出" />
                <Pager page=page total=total per=PER />
            </Show>
        </div>
    }
}
