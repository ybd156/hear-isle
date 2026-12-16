//! 搜索结果页（曲目 / 专辑 / 艺术家）。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::SearchResult;
use crate::components::cards::{AlbumCard, ArtistCard};
use crate::components::highlight::highlight;
use crate::components::icons::Icon;
use crate::components::tracklist::TrackTable;
use crate::state::store;
use crate::util::navigate;
use crate::views::{ErrLine, Spinner};

#[component]
pub fn SearchPage(#[prop(into, default = String::new())] q: String) -> impl IntoView {
    let s = store();
    let kw = RwSignal::new(q.clone());
    let res = RwSignal::new(SearchResult {
        tracks: Vec::new(),
        albums: Vec::new(),
        artists: Vec::new(),
        playlists: Vec::new(),
    });
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let done = RwSignal::new(false);
    let tracks = RwSignal::new(Vec::new());
    let hist = RwSignal::new(crate::search_hist::list());

    Effect::new(move |_| {
        let _ = s.reload.get();
        let term = kw.get();
        if term.trim().is_empty() {
            err.set(String::new());
            loading.set(false);
            done.set(false);
            hist.set(crate::search_hist::list());
            return;
        }
        err.set(String::new());
        loading.set(true);
        spawn_local(async move {
            match crate::api::search(&crate::search_hist::norm(&term)).await {
                Ok(v) => {
                    tracks.set(v.tracks.clone());
                    res.set(v);
                    done.set(true);
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let albums = move || {
        res.get()
            .albums
            .into_iter()
            .map(|a| view! { <AlbumCard album=a /> })
            .collect_view()
    };
    let artists = move || {
        res.get()
            .artists
            .into_iter()
            .map(|a| view! { <ArtistCard artist=a /> })
            .collect_view()
    };
    let total = move || {
        let r = res.get();
        r.tracks.len() + r.albums.len() + r.artists.len() + r.playlists.len()
    };
    let hist_rows = move || {
        hist.get()
            .into_iter()
            .map(|term| {
                let pick = term.clone();
                let label = term.clone();
                view! {
                    <button
                        class="ty-chip"
                        type="button"
                        title=term
                        on:click=move |_| {
                            let v = pick.clone();
                            crate::search_hist::push(&v);
                            hist.set(crate::search_hist::list());
                            kw.set(v.clone());
                            navigate(&format!("#/search/{}", crate::util::enc(&v)));
                        }
                    >
                        <Icon name="i-history" />
                        <span>{label}</span>
                    </button>
                }
            })
            .collect_view()
    };

    // 命中高亮：关键词取自输入框（`kw`），纯前端切词包 <mark>。
    let playlists = move || {
        let term = crate::search_hist::norm(&kw.get());
        res.get()
            .playlists
            .into_iter()
            .map(|p| {
                let href = format!("#/playlist/{}", crate::util::enc(&p.id));
                let sub = if p.owner.is_empty() {
                    format!("{} 首", p.track_count)
                } else {
                    format!("{} · {} 首", p.owner, p.track_count)
                };
                let name = highlight(&p.name, &term);
                view! {
                    <a class="pl-hit" href=href>
                        <span class="pl-hit-name">{name}</span>
                        <span class="dim small">{sub}</span>
                    </a>
                }
            })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <header class="ty-page-head">
                <h1>"搜索"</h1>
                <p class="dim">
                    {move || {
                        let term = crate::search_hist::norm(&kw.get());
                        if term.is_empty() {
                            "输入关键词搜索，或从搜索历史中选择".to_string()
                        } else {
                            format!("“{}” 共 {} 条结果", term, total())
                        }
                    }}
                </p>
            </header>
            <div class="ty-toolbar">
                <div class="ty-search inline">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="搜索曲目 / 专辑 / 艺术家…"
                        prop:value=move || kw.get()
                        on:input=move |ev| kw.set(event_target_value(&ev))
                        on:keydown=move |ev| {
                            if ev.key() == "Enter" {
                                let v = crate::search_hist::norm(&kw.get_untracked());
                                if v.is_empty() {
                                    return;
                                }
                                crate::search_hist::push(&v);
                                hist.set(crate::search_hist::list());
                                navigate(&format!("#/search/{}", crate::util::enc(&v)));
                            }
                        }
                    />
                </div>
            </div>
            <ErrLine err=err />
            <Show when=move || crate::search_hist::norm(&kw.get()).is_empty() fallback=|| ()>
                <section class="ty-sec">
                    <div class="ty-sec-head">
                        <h2>"搜索历史"</h2>
                        <Show when=move || !hist.get().is_empty() fallback=|| ()>
                            <button
                                class="ty-btn ghost"
                                style="margin-left:auto"
                                on:click=move |_| {
                                    crate::search_hist::clear();
                                    hist.set(Vec::new());
                                }
                            >
                                "清空"
                            </button>
                        </Show>
                    </div>
                    <Show
                        when=move || !hist.get().is_empty()
                        fallback=|| view! {
                            <p class="dim small">"还没有搜索历史，输入关键词开始搜索。"</p>
                        }
                    >
                        <div class="ty-chips">{hist_rows}</div>
                    </Show>
                </section>
            </Show>
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner text="搜索中…" />
            </Show>
            <Show when=move || done.get() fallback=|| ()>
                <Show
                    when=move || { total() > 0 }
                    fallback=move || {
                        let term = move || crate::search_hist::norm(&kw.get());
                        view! {
                            <div class="empty state-view">
                                <p class="hint">
                                    {move || format!("没有匹配「{}」的曲目、专辑、艺术家或歌单", term())}
                                </p>
                                <div class="ty-actions">
                                    <button
                                        class="ty-btn"
                                        on:click=move |_| {
                                            let v = term();
                                            if v.is_empty() {
                                                return;
                                            }
                                            navigate(
                                                &format!("#/online?q={}", crate::util::enc(&v)),
                                            );
                                        }
                                    >
                                        {move || format!("到在线源搜「{}」", term())}
                                    </button>
                                    <button
                                        class="ty-btn ghost"
                                        on:click=move |_| {
                                            kw.set(String::new());
                                            navigate("#/search/");
                                        }
                                    >
                                        "清空筛选"
                                    </button>
                                </div>
                            </div>
                        }
                    }
                >
                    <section class="ty-sec">
                        <div class="ty-sec-head">
                            <h2>"歌单"</h2>
                            <span class="dim">{move || res.get().playlists.len()}</span>
                        </div>
                        <Show
                            when=move || !res.get().playlists.is_empty()
                            fallback=move || {
                                view! {
                                    <p class="dim small">"没有匹配的歌单"</p>
                                }
                            }
                        >
                            <div class="pl-hits">{playlists}</div>
                        </Show>
                    </section>
                    <section class="ty-sec">
                        <div class="ty-sec-head">
                            <h2>"曲目"</h2>
                            <span class="dim">{move || res.get().tracks.len()}</span>
                        </div>
                        <Show when=move || !tracks.get().is_empty() fallback=|| ()>
                            <TrackTable tracks=tracks />
                        </Show>
                    </section>
                    <section class="ty-sec">
                        <div class="ty-sec-head">
                            <h2>"专辑"</h2>
                            <span class="dim">{move || res.get().albums.len()}</span>
                        </div>
                        <div class="grid-cards">{albums}</div>
                    </section>
                    <section class="ty-sec">
                        <div class="ty-sec-head">
                            <h2>"艺术家"</h2>
                            <span class="dim">{move || res.get().artists.len()}</span>
                        </div>
                        <div class="grid-cards">{artists}</div>
                    </section>
                </Show>
            </Show>
        </div>
    }
}
