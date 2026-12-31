//! 首页：资料库概览（Workbench 重做）。
//!
//! 布局自上而下：页头「资料库」+ 操作（全部曲目 / 随机漫游）→ 紧凑统计条
//! （曲目 / 专辑 / 艺术家）→「听歌记录」卡片（最近播放 / 最常听 标签切换，
//! 单表、无内部滚动条）→「继续听」卡片 → 按 `prefs::home_cards_shown()` 顺序与显隐
//! 渲染的「漫游 / 收藏 / 最近添加」卡片。系统状态（仅管理员）收进页头右上角的
//! 紧凑入口，点开后在右上角浮层里看指标，不再占首页底部一整块。
//!
//! 数据全部来自现成接口：`/api/stats`、`/api/stats/recent`、`/api/stats/top?window=30d`、
//! 最近专辑、以及 t122 落盘的队列前 6 首；首页不做任何统计计算。
//!
//! 空态一律给「可点的下一步」，不留空白区块：空白区块用户只会以为页面坏了。
//! 系统状态 30 秒刷新一次，页面不可见时停（后台标签页每秒拉指标既没用又浪费 CPU）。

use leptos::prelude::*;

use crate::api::{Album, StatItem, Stats, Track};
use crate::components::cards::AlbumCard;
use crate::components::compact_table::{CompactTrackTable, StatCompactTable};
use crate::components::icons::Icon;
use crate::logic::library;
use crate::prefs;
use crate::state::store;
use crate::util::{fmt_dur, img_src, navigate, track_cover};
use crate::views::ErrLine;

/// 「最近播放」「最常听」各取多少行（紧凑表格一屏能扫完的量）
const STAT_N: usize = 12;
/// 「听歌记录」卡片首屏最多展示多少行（接口仍取 12 条，这里只截断渲染，
/// 避免首页被长表格撑长、出现内部滚动条）
const SHOW_N: usize = 8;
/// 「继续听」取上次队列前几首
const CONTINUE_N: usize = 6;
/// 加载骨架（.sk-list 样式来自 workbench.css）
#[component]
fn Skel(#[prop(default = 6)] rows: usize) -> impl IntoView {
    view! {
        <div class="sk-list wb-h-sk-list" aria-busy="true" aria-live="polite">
            {(0..rows)
                .map(|_| view! { <div class="sk wb-h-sk"></div> })
                .collect_view()}
        </div>
    }
}

/// 空态 + 可点的下一步
#[component]
fn NextStep(
    #[prop(into)] hint: String,
    #[prop(into)] label: String,
    #[prop(into)] href: String,
    #[prop(into)] icon: String,
) -> impl IntoView {
    let href_click = href.clone();
    view! {
        <div class="empty state-view wb-h-empty">
            <p class="hint">{hint.clone()}</p>
            <div class="ty-actions">
                <button
                    class="ty-btn ghost"
                    type="button"
                    on:click=move |_| navigate(&href_click)
                >
                    <Icon name=icon.clone() />
                    {label.clone()}
                </button>
            </div>
        </div>
    }
}

#[component]
pub fn Home() -> impl IntoView {
    let s = store();
    let stats = RwSignal::new(Stats::default());
    let albums = RwSignal::new(Vec::<Album>::new());
    let recents = RwSignal::new(Vec::<StatItem>::new());
    let top = RwSignal::new(Vec::<StatItem>::new());
    let cont = RwSignal::new(Vec::<Track>::new());
    let favs = RwSignal::new(Vec::<Track>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let order = RwSignal::new(prefs::home_cards_shown());
    // 「听歌记录」当前标签：recent = 最近播放，top = 最常听（近 30 天）
    let tab = RwSignal::new("recent");
    // 移动端首页搜索框（桌面端隐藏；提交后跳到搜索页）
    let mobile_q = RwSignal::new(String::new());

    // 请求代次：只采纳最新一次刷新的结果。reload 连发时旧批次既不能把新数据盖回旧值，
    // 也不能提前把 loading 关掉（旧 Barrier 数满 5 就会回调，让骨架提前消失）。
    let req_gen = RwSignal::new(0u64);
    Effect::new(move |_| {
        let _ = s.reload.get();
        let my = req_gen.get_untracked().wrapping_add(1);
        req_gen.set(my);
        loading.set(true);
        order.set(prefs::home_cards_shown());
        // 5 个请求互不依赖：并发发出，全部回来后关 loading。
        // 原来串行 await，任一接口慢都会把整页拖在「加载中」。
        let bar = crate::logic::par::Barrier::new(5, move || {
            if req_gen.get_untracked() == my {
                loading.set(false);
            }
        });
        let b = bar.clone();
        leptos::task::spawn_local(async move {
            let r = crate::api::stats().await;
            if req_gen.get_untracked() != my {
                return;
            }
            match r {
                Ok(v) => stats.set(v),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        leptos::task::spawn_local(async move {
            let r = library::albums("?sort=recent&limit=12").await;
            if req_gen.get_untracked() != my {
                return;
            }
            match r {
                Ok(v) => albums.set(v),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        leptos::task::spawn_local(async move {
            let r = crate::api::stats_top(STAT_N, "30d").await;
            if req_gen.get_untracked() != my {
                return;
            }
            match r {
                Ok(v) => top.set(v),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        leptos::task::spawn_local(async move {
            let v = crate::persist::saved_tracks(CONTINUE_N).await;
            if req_gen.get_untracked() != my {
                return;
            }
            cont.set(v);
            b.finish();
        });
        let b = bar.clone();
        leptos::task::spawn_local(async move {
            let r = library::favorites().await;
            if req_gen.get_untracked() != my {
                return;
            }
            match r {
                Ok(v) => favs.set(v.into_iter().take(8).collect()),
                Err(e) => err.set(e),
            }
            b.finish();
        });
    });

    // 「最近播放」单独刷新：切歌上报历史后只重取这一块，不整页 loading。
    let recent_gen = RwSignal::new(0u64);
    Effect::new(move |_| {
        let _ = s.reload.get();
        let _ = s.history_rev.get();
        if s.auth.get() != crate::state::Auth::LoggedIn {
            return;
        }
        let my = recent_gen.get_untracked().wrapping_add(1);
        recent_gen.set(my);
        leptos::task::spawn_local(async move {
            let r = crate::api::stats_recent(STAT_N).await;
            if recent_gen.get_untracked() != my {
                return;
            }
            match r {
                Ok(v) => recents.set(v),
                Err(e) => err.set(e),
            }
        });
    });

    let added_card = move || {
        view! {
            <section class="ty-sec wb-h-card">
                <div class="ty-sec-head">
                    <h2>"最近添加"</h2>
                    <a class="link" href="#/albums?sort=recent">"全部"</a>
                </div>
                <Show
                    when=move || !albums.get().is_empty()
                    fallback=move || {
                        if loading.get() {
                            view! { <Skel rows=2 /> }.into_any()
                        } else {
                            view! {
                                <NextStep
                                    hint="还没有专辑，先添加曲库目录并扫描一次"
                                    label="去设置"
                                    icon="i-settings"
                                    href="#/settings"
                                />
                            }
                            .into_any()
                        }
                    }
                >
                    <div class="grid-cards wb-h-grid">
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

    let fav_card = move || {
        view! {
            <section class="ty-sec wb-h-card">
                <div class="ty-sec-head">
                    <h2>"收藏"</h2>
                    <a class="link" href="#/favorites">"全部"</a>
                </div>
                <Show
                    when=move || !favs.get().is_empty()
                    fallback=move || {
                        if loading.get() {
                            view! { <Skel rows=4 /> }.into_any()
                        } else {
                            view! {
                                <NextStep
                                    hint="还没有收藏，在歌曲表里点右侧的心形"
                                    label="去曲库逛逛"
                                    icon="i-heart"
                                    href="#/tracks"
                                />
                            }
                            .into_any()
                        }
                    }
                >
                    // 首页卡片预览走紧凑表（与「继续听 / 最近播放」同一张表），完整操作留给收藏页
                    <CompactTrackTable tracks=favs label="收藏" limit=6 />
                </Show>
            </section>
        }
    };

    let roam_card = move || {
        view! {
            <section class="ty-sec wb-h-card wb-h-roam">
                <div class="wb-h-roam-row">
                    <div class="wb-h-roam-txt">
                        <h2>"漫游"</h2>
                        <span class="meta">"换一种听法"</span>
                    </div>
                    <div class="ty-toolbar">
                        <button
                            class="ty-btn primary"
                            type="button"
                            on:click=move |_| library::shuffle_library(s)
                        >
                            <Icon name="i-swap" />
                            "随机播全部"
                        </button>
                        <button
                            class="ty-btn"
                            type="button"
                            on:click=move |_| navigate("#/tracks")
                        >
                            <Icon name="i-music" />
                            "全部歌曲"
                        </button>
                        <button
                            class="ty-btn ghost"
                            type="button"
                            on:click=move |_| navigate("#/artists")
                        >
                            <Icon name="i-artist" />
                            "歌手"
                        </button>
                    </div>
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
                "added" => added_card().into_any(),
                // t144：`recent`（最近播放）已经是首屏固定的那一段，这里不能再渲染一遍；
                // 未知 id 一律不渲染，旧配置也不该把同一张卡重复画出来。
                _ => view! { <span></span> }.into_any(),
            })
            .collect_view()
    };

    // 移动端首屏问候（桌面隐藏，见 uplift.css 的 .wb-m-greet）
    let hour = js_sys::Date::new_0().get_hours();
    let greeting = match hour {
        0..=4 => "夜深了",
        5..=8 => "早上好",
        9..=11 => "上午好",
        12..=17 => "下午好",
        _ => "晚上好",
    };

    view! {
        <div class="ty-page ty-home wb-home">
            <header class="ty-page-head">
                <span class="wb-m-greet">{greeting}</span>
                <span class="wb-m-greet-sub">"今晚想听点什么？曲库和在线音乐都在这里。"</span>
                <h1>"资料库"</h1>
                <p class="sub">"歌曲、专辑与播放统计的本地总览"</p>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        type="button"
                        on:click=move |_| navigate("#/tracks")
                    >
                        <Icon name="i-music" />
                        "全部歌曲"
                    </button>
                    <button
                        class="ty-btn primary"
                        type="button"
                        on:click=move |_| library::shuffle_library(s)
                    >
                        <Icon name="i-swap" />
                        "随机漫游"
                    </button>
                </div>
            </header>
            <ErrLine err=err />

            <div class="wb-m-searchbar">
                <form
                    class="wb-m-search-form"
                    role="search"
                    on:submit=move |ev| {
                        ev.prevent_default();
                        let q = mobile_q.get_untracked().trim().replace(' ', "%20");
                        if !q.is_empty() {
                            navigate(&format!("#/search/{q}"));
                        }
                    }
                >
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="搜索歌曲、歌手、专辑"
                        aria-label="搜索歌曲、歌手、专辑"
                        prop:value=mobile_q
                        on:input=move |ev| mobile_q.set(event_target_value(&ev))
                    />
                </form>
            </div>

            <div class="wb-m-quick" aria-label="快捷入口">
                <button
                    class="wb-m-qbtn"
                    type="button"
                    on:click=move |_| library::shuffle_library(s)
                >
                    <span class="wb-m-q-ico"><Icon name="i-swap" /></span>
                    <em>"随机漫游"</em>
                </button>
                <a href="#/tracks">
                    <span class="wb-m-q-ico"><Icon name="i-music" /></span>
                    <em>"本地曲库"</em>
                </a>
                <a href="#/online">
                    <span class="wb-m-q-ico"><Icon name="i-cloud" /></span>
                    <em>"在线音乐"</em>
                </a>
                <Show
                    when=move || s.admin.get()
                    fallback=move || view! {
                        <a href="#/playlists">
                            <span class="wb-m-q-ico"><Icon name="i-library" /></span>
                            <em>"歌单"</em>
                        </a>
                    }
                >
                    <a href="#/downloads">
                        <span class="wb-m-q-ico"><Icon name="i-download" /></span>
                        <em>"下载管理"</em>
                    </a>
                </Show>
            </div>

            // ── 移动端首页主体：按确认稿重排（桌面端隐藏）──────────────────
            <div class="wb-m-home-extra">
                {move || {
                    let _ = (s.queue.get(), s.qindex.get(), cont.get());
                    let t = s.current().or_else(|| cont.get().first().cloned());
                    let Some(t) = t else {
                        return view! {
                            <section class="wb-m-hero is-empty" aria-label="开始听">
                                <div class="wb-m-hero-art g1"><Icon name="i-music" /></div>
                                <div class="wb-m-hero-main">
                                    <span class="wb-m-hero-kicker">"开始听"</span>
                                    <strong>"从曲库随机漫游"</strong>
                                    <span class="wb-m-hero-sub">"还没有播放记录，点一下就开始"</span>
                                </div>
                                <button
                                    class="wb-m-hero-play"
                                    type="button"
                                    aria-label="随机漫游"
                                    on:click=move |_| library::shuffle_library(s)
                                >
                                    <Icon name="i-play" />
                                </button>
                            </section>
                        }
                        .into_any();
                    };
                        let cover = track_cover(&t);
                        let source = if crate::util::is_local_track(&t) {
                            "本地音乐".to_string()
                        } else {
                            crate::source::label(&t.online_source)
                        };
                        let sub = if t.artist.is_empty() {
                            source
                        } else {
                            format!("{} · {}", t.artist, source)
                        };
                        let title = if t.title.is_empty() { "未知歌曲".to_string() } else { t.title.clone() };
                        let is_current = s.current().is_some();
                        let pct = move || {
                            let d = s.dur.get();
                            if d > 0.0 { (s.pos.get() / d * 100.0).clamp(0.0, 100.0) } else { 0.0 }
                        };
                        let pos_txt = move || fmt_dur(s.pos.get());
                        let dur_txt = move || fmt_dur(s.dur.get());
                        let playing = move || s.playing.get() && is_current;
                        view! {
                            <section class="wb-m-hero" aria-label="继续听">
                                <div class="wb-m-hero-art g1">
                                    {(!cover.is_empty()).then(|| view! { <img src=img_src(&cover) alt="" loading="lazy" /> })}
                                </div>
                                <div class="wb-m-hero-main">
                                    <span class="wb-m-hero-kicker">"继续听"</span>
                                    <strong>{title}</strong>
                                    <span class="wb-m-hero-sub">{sub}</span>
                                    <div class="wb-m-hero-progress"><i style=move || format!("width:{:.1}%", pct())></i></div>
                                    <div class="wb-m-hero-times"><span>{pos_txt}</span><span>{dur_txt}</span></div>
                                </div>
                                <button
                                    class="wb-m-hero-play"
                                    type="button"
                                    aria-label=move || if playing() { "暂停" } else { "播放" }
                                    on:click=move |_| {
                                        if s.current().is_some() {
                                            crate::player::toggle(s);
                                        } else {
                                            let list = cont.get();
                                            if !list.is_empty() {
                                                library::play(s, list, 0);
                                            }
                                        }
                                    }
                                >
                                    {move || if playing() {
                                        view! { <Icon name="i-pause" /> }.into_any()
                                    } else {
                                        view! { <Icon name="i-play" /> }.into_any()
                                    }}
                                </button>
                            </section>
                        }
                        .into_any()
                }}

                <Show when=move || !albums.get().is_empty()>
                    <section class="wb-m-sec">
                        <div class="wb-m-sec-head">
                            <h2>"最近添加"</h2>
                            <a href="#/albums">"全部"</a>
                        </div>
                        <div class="wb-m-albums">
                            {move || albums.get().into_iter().take(6).enumerate().map(|(i, a)| {
                                let cover = if a.cover.is_empty() { String::new() } else { img_src(&a.cover) };
                                let name = if a.name.is_empty() { "未知专辑".to_string() } else { a.name.clone() };
                                let sub = if a.artist.is_empty() { "未知艺术家".to_string() } else { a.artist.clone() };
                                let href = format!("#/album/{}", a.id);
                                view! {
                                    <a class="wb-m-album" href=href>
                                        <span class=format!("wb-m-album-art g{}", (i % 4) + 1)>
                                            {(!cover.is_empty()).then(|| view! { <img src=cover alt="" loading="lazy" /> })}
                                        </span>
                                        <strong>{name}</strong>
                                        <span>{sub}</span>
                                    </a>
                                }
                            }).collect_view()}
                        </div>
                    </section>
                </Show>

                <Show when=move || !recents.get().is_empty()>
                    <section class="wb-m-sec">
                        <div class="wb-m-sec-head">
                            <h2>"最近播放"</h2>
                            <a href="#/history">"历史"</a>
                        </div>
                        <div class="wb-m-recent">
                            {move || recents.get().into_iter().take(5).enumerate().map(|(i, it)| {
                                let cover = if it.cover.is_empty() { String::new() } else { img_src(&it.cover) };
                                let title = if it.title.is_empty() { "未知歌曲".to_string() } else { it.title.clone() };
                                let artist = if it.artist.is_empty() { "未知歌手".to_string() } else { it.artist.clone() };
                                let it_click = it.clone();
                                view! {
                                    <button class="wb-m-recent-row" type="button" on:click=move |_| crate::components::compact_table::play_stat(it_click.clone(), s)>
                                        <span class=format!("wb-m-recent-art g{}", (i % 4) + 1)>
                                            {(!cover.is_empty()).then(|| view! { <img src=cover alt="" loading="lazy" /> })}
                                        </span>
                                        <span class="wb-m-recent-txt">
                                            <strong>{title}</strong>
                                            <span>{artist}</span>
                                        </span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                    </section>
                </Show>
            </div>

            // 曲库规模：紧凑一行（继续听数量由下方「继续听」区块表达，不再重复）
            <section class="wb-h-stats" aria-label="曲库统计">
                <div class="wb-h-stat">
                    <span class="num">{move || stats.get().tracks}</span>
                    <span class="lbl">"歌曲"</span>
                </div>
                <div class="wb-h-stat">
                    <span class="num">{move || stats.get().albums}</span>
                    <span class="lbl">"专辑"</span>
                </div>
                <div class="wb-h-stat">
                    <span class="num">{move || stats.get().artists}</span>
                    <span class="lbl">"歌手"</span>
                </div>
            </section>

            // ── 听歌记录：最近播放 / 最常听 合并为一张卡片，标签切换 ──────────
            <section class="ty-sec wb-h-card wb-h-listen">
                <div class="ty-sec-head wb-h-listen-head">
                    <div class="wb-h-tabs" role="tablist" aria-label="听歌记录">
                        <button
                            class="wb-h-tab"
                            class:on=move || tab.get() == "recent"
                            type="button"
                            role="tab"
                            aria-selected=move || if tab.get() == "recent" { "true" } else { "false" }
                            on:click=move |_| tab.set("recent")
                        >
                            "最近播放"
                        </button>
                        <button
                            class="wb-h-tab"
                            class:on=move || tab.get() == "top"
                            type="button"
                            role="tab"
                            aria-selected=move || if tab.get() == "top" { "true" } else { "false" }
                            on:click=move |_| tab.set("top")
                        >
                            "最常听"
                        </button>
                    </div>
                    <Show
                        when=move || tab.get() == "recent"
                        fallback=move || view! { <span class="meta">"近 30 天"</span> }
                    >
                        <a class="link" href="#/history">"播放历史"</a>
                    </Show>
                </div>
                <Show
                    when=move || tab.get() == "recent"
                    fallback=move || {
                        view! {
                            <Show
                                when=move || !top.get().is_empty()
                                fallback=move || {
                                    if loading.get() {
                                        view! { <Skel rows=6 /> }.into_any()
                                    } else {
                                        view! {
                                            <div class="empty state-view wb-h-empty">
                                                <p class="hint">"近 30 天还没什么播放记录"</p>
                                                <div class="ty-actions">
                                                    <button
                                                        class="ty-btn ghost"
                                                        type="button"
                                                        on:click=move |_| library::shuffle_library(s)
                                                    >
                                                        <Icon name="i-swap" />
                                                        "随机漫游"
                                                    </button>
                                                </div>
                                            </div>
                                        }
                                        .into_any()
                                    }
                                }
                            >
                                <StatCompactTable items=top label="最常听" limit=SHOW_N />
                            </Show>
                        }
                    }
                >
                    <Show
                        when=move || !recents.get().is_empty()
                        fallback=move || {
                            if loading.get() {
                                view! { <Skel rows=6 /> }.into_any()
                            } else {
                                view! {
                                    <NextStep
                                        hint="还没有播放记录"
                                        label="去曲库挑一首"
                                        icon="i-music"
                                        href="#/tracks"
                                    />
                                }
                                .into_any()
                            }
                        }
                    >
                        <StatCompactTable items=recents label="最近播放" limit=SHOW_N />
                    </Show>
                </Show>
            </section>

            // ── 继续听：上次队列（曲名 / 艺术家 / 专辑 / 时长）──────────────
            <section class="ty-sec wb-h-card">
                <div class="ty-sec-head">
                    <h2>"继续听"</h2>
                    <span class="meta">"上次听到的队列"</span>
                </div>
                <Show
                    when=move || !cont.get().is_empty()
                    fallback=move || {
                        if loading.get() {
                            view! { <Skel rows=4 /> }.into_any()
                        } else {
                            view! {
                                <NextStep
                                    hint="上次没有留下队列"
                                    label="看看歌单"
                                    icon="i-queue"
                                    href="#/playlists"
                                />
                            }
                            .into_any()
                        }
                    }
                >
                    // 与「最近播放」页共用同一张紧凑表（components/compact_table.rs）
                    <CompactTrackTable tracks=cont label="继续听" />
                </Show>
            </section>

            {sections}
        </div>
    }
}
