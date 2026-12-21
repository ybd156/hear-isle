//! 搜索结果页（曲目 / 专辑 / 艺术家 / 歌单）。
//!
//! 结果按资料库的工作台风格组织：曲目与歌单走表格，专辑与艺术家走紧凑封面网格；
//! 关键词高亮、搜索历史与空态动作保持原逻辑。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::SearchResult;
use crate::components::cards::{AlbumCard, ArtistCard};
use crate::components::highlight::highlight;
use crate::components::icons::Icon;
use crate::components::tracklist::TrackTable;
use crate::state::store;
use crate::util::navigate;
use crate::views::{ErrLine, PageHead, Spinner};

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

    // 请求代次：只采纳最新一次搜索的结果。连续输入 / 提交新词时，先发出的慢请求
    // 回来不能把新结果盖回旧词（也不能在清空搜索后把旧结果重新标成 done）。
    let req_gen = RwSignal::new(0u64);
    Effect::new(move |_| {
        let _ = s.reload.get();
        let term = kw.get();
        let my = req_gen.get_untracked().wrapping_add(1);
        req_gen.set(my);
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
            let r = crate::api::search(&crate::search_hist::norm(&term)).await;
            if req_gen.get_untracked() != my {
                return;
            }
            match r {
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

    let term_now = move || crate::search_hist::norm(&kw.get());
    // 提交搜索：写历史 + 改地址栏（地址栏变化会由路由把 q 传回本组件）。
    let submit = move |_| {
        let v = crate::search_hist::norm(&kw.get_untracked());
        if v.is_empty() {
            return;
        }
        crate::search_hist::push(&v);
        hist.set(crate::search_hist::list());
        navigate(&format!("#/search/{}", crate::util::enc(&v)));
    };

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
    let n_tracks = Signal::derive(move || res.get().tracks.len());
    let n_albums = Signal::derive(move || res.get().albums.len());
    let n_artists = Signal::derive(move || res.get().artists.len());
    let n_playlists = Signal::derive(move || res.get().playlists.len());
    let n_total = Signal::derive(move || total());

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

    // 命中高亮：关键词取自输入框（`kw`），纯前端切词包 `<mark>`。
    // 歌单命中走表格行；`highlight` 返回的视图直接放进名字单元格。
    let playlist_rows = move || {
        let term = crate::search_hist::norm(&kw.get());
        res.get()
            .playlists
            .into_iter()
            .map(|p| {
                let href = format!("#/playlist/{}", crate::util::enc(&p.id));
                let name = highlight(&p.name, &term);
                let owner = if p.owner.is_empty() {
                    "—".to_string()
                } else {
                    p.owner.clone()
                };
                let owner_tip = owner.clone();
                let owner_show = owner.clone();
                view! {
                    <tr>
                        <td class="wb-l-cell-main">
                            <a class="wb-l-link" href=href title=p.name.clone()>
                                {name}
                            </a>
                        </td>
                        <td class="wb-l-cell-owner">
                            <span class="dim-2" title=owner_tip>
                                {owner_show}
                            </span>
                        </td>
                        <td class="wb-l-cell-num">
                            {format!("{} 首", p.track_count)}
                        </td>
                    </tr>
                }
            })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <PageHead title="搜索" sub="歌曲 · 专辑 · 歌手 · 歌单" />
            <div class="ty-toolbar wb-l-toolbar">
                <div class="ty-search inline wb-l-search">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="搜索歌曲 / 专辑 / 歌手 / 歌单…"
                        aria-label="搜索曲库"
                        prop:value=move || kw.get()
                        on:input=move |ev| kw.set(event_target_value(&ev))
                        on:keydown=move |ev| {
                            if ev.key() == "Enter" {
                                submit(());
                            }
                        }
                    />
                </div>
                <button class="ty-btn ghost" on:click=move |_| submit(())>
                    "搜索"
                </button>
                <span class="wb-l-count" role="status">
                    {move || {
                        let term = term_now();
                        if term.is_empty() {
                            "输入关键词开始搜索".to_string()
                        } else {
                            format!("“{term}” 共 {} 条结果", n_total.get())
                        }
                    }}
                </span>
                <Show when=move || !term_now().is_empty() fallback=|| ()>
                    <button
                        class="ty-btn ghost"
                        on:click=move |_| {
                            kw.set(String::new());
                            navigate("#/search/");
                        }
                    >
                        "清空"
                    </button>
                </Show>
            </div>
            <ErrLine err=err />
            <Show when=move || term_now().is_empty() fallback=|| ()>
                <section class="ty-sec">
                    <div class="ty-sec-head">
                        <h2>"搜索历史"</h2>
                        <Show when=move || !hist.get().is_empty() fallback=|| ()>
                            <button
                                class="ty-btn ghost"
                                on:click=move |_| {
                                    crate::search_hist::clear();
                                    hist.set(Vec::new());
                                }
                            >
                                "清空历史"
                            </button>
                        </Show>
                    </div>
                    <Show
                        when=move || !hist.get().is_empty()
                        fallback=|| view! {
                            <p class="wb-l-note">"还没有搜索历史，输入关键词开始搜索。"</p>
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
                    when=move || { n_total.get() > 0 }
                    fallback=move || {
                        let term = move || crate::search_hist::norm(&kw.get());
                        view! {
                            <div class="wb-l-empty state-view">
                                <p class="hint">
                                    {move || format!("没有匹配「{}」的歌曲、专辑、歌手或歌单", term())}
                                </p>
                                <div class="ty-actions wb-l-empty-actions">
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
                    <Show when=move || { n_tracks.get() > 0 } fallback=|| ()>
                        <section class="ty-sec">
                            <div class="ty-sec-head">
                                <h2>"歌曲"</h2>
                                <span class="wb-l-count">{move || format!("{} 首", n_tracks.get())}</span>
                            </div>
                            <TrackTable tracks=tracks />
                        </section>
                    </Show>
                    <Show when=move || { n_playlists.get() > 0 } fallback=|| ()>
                        <section class="ty-sec">
                            <div class="ty-sec-head">
                                <h2>"歌单"</h2>
                                <span class="wb-l-count">{move || format!("{} 个", n_playlists.get())}</span>
                            </div>
                            <div class="ty-tablewrap wb-l-tablewrap">
                                <table class="ty-table wb-l-table">
                                    <thead>
                                        <tr>
                                            <th class="wb-l-cell-main">"歌单"</th>
                                            <th class="wb-l-cell-owner">"所有者"</th>
                                            <th class="wb-l-cell-num">"歌曲数"</th>
                                        </tr>
                                    </thead>
                                    <tbody>{playlist_rows}</tbody>
                                </table>
                            </div>
                        </section>
                    </Show>
                    <Show when=move || { n_albums.get() > 0 } fallback=|| ()>
                        <section class="ty-sec">
                            <div class="ty-sec-head">
                                <h2>"专辑"</h2>
                                <span class="wb-l-count">{move || format!("{} 张", n_albums.get())}</span>
                            </div>
                            <div class="grid-cards">{albums}</div>
                        </section>
                    </Show>
                    <Show when=move || { n_artists.get() > 0 } fallback=|| ()>
                        <section class="ty-sec">
                            <div class="ty-sec-head">
                                <h2>"歌手"</h2>
                                <span class="wb-l-count">{move || format!("{} 位", n_artists.get())}</span>
                            </div>
                            <div class="grid-cards">{artists}</div>
                        </section>
                    </Show>
                </Show>
            </Show>
        </div>
    }
}
