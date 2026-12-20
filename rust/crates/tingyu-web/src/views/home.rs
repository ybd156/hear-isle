//! 首页：资料库概览（Workbench 重做）。
//!
//! 布局自上而下：页头「资料库」+ 操作（全部曲目 / 随机漫游）→ 紧凑统计条
//! （曲目 / 专辑 / 艺术家）→「听歌记录」卡片（最近播放 / 最常听 标签切换，
//! 单表、无内部滚动条）→「继续听」卡片 → 按 `prefs::home_cards_shown()` 顺序与显隐
//! 渲染的「漫游 / 收藏 / 最近添加」卡片 → 折叠的系统状态面板（仅管理员）。
//!
//! 数据全部来自现成接口：`/api/stats`、`/api/stats/recent`、`/api/stats/top?window=30d`、
//! 最近专辑、以及 t122 落盘的队列前 6 首；首页不做任何统计计算。
//!
//! 空态一律给「可点的下一步」，不留空白区块：空白区块用户只会以为页面坏了。
//! 系统状态 30 秒刷新一次，页面不可见时停（后台标签页每秒拉指标既没用又浪费 CPU）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use leptos::prelude::*;

use crate::api::{Album, Metrics, StatItem, Stats, Track};
use crate::components::cards::AlbumCard;
use crate::components::icons::Icon;
use crate::components::tracklist::TrackTable;
use crate::logic::library;
use crate::prefs;
use crate::state::store;
use crate::util::{fmt_dur, navigate};
use crate::views::ErrLine;

/// 「最近播放」「最常听」各取多少行（紧凑表格一屏能扫完的量）
const STAT_N: usize = 12;
/// 「听歌记录」卡片首屏最多展示多少行（接口仍取 12 条，这里只截断渲染，
/// 避免首页被长表格撑长、出现内部滚动条）
const SHOW_N: usize = 8;
/// 「继续听」取上次队列前几首
const CONTINUE_N: usize = 6;
/// 指标刷新间隔。30 秒够看出「是不是卡住了」，又不至于把 /api/system/metrics
/// 刷成热点（它的 `lx.hostRunning` 要探子进程，300ms 上限）。
const METRICS_EVERY_MS: u32 = 30_000;

/// 点一行统计曲目：按 id 取完整曲目后开播（沿用原统计卡的点击逻辑）。
fn play_stat(it: StatItem, s: crate::state::Store) {
    let id = it.id.clone();
    leptos::task::spawn_local(async move {
        if let Ok(t) = crate::api::track(&id).await {
            library::play(s, vec![t], 0);
        }
    });
}

/// 统计表格的一行：28px 小封面（可选）+ 曲名（下方格式 / 码率 / 来源标签）/ 歌手 / 专辑 / 播放次数，整行点击即播。
fn stat_row(it: StatItem, s: crate::state::Store) -> impl IntoView {
    let title = if it.title.is_empty() {
        "未知歌曲".to_string()
    } else {
        it.title.clone()
    };
    let artist = if it.artist.is_empty() {
        "未知歌手".to_string()
    } else {
        it.artist.clone()
    };
    let artist_tip = artist.clone();
    let album = if it.album.is_empty() {
        "—".to_string()
    } else {
        it.album.clone()
    };
    let album_tip = album.clone();
    let cover = it.cover.clone();
    let has_cover = !cover.is_empty();
    let plays = it.plays;
    // 副信息标签：格式 / 码率 / 在线平台来源（与「继续听」同一套 chip，本地曲目没有来源标签）
    let mut chips: Vec<(String, String)> = Vec::new();
    let fmt = it.format.trim().to_ascii_uppercase();
    if !fmt.is_empty() {
        chips.push(("wb-h-chip fmt".to_string(), fmt));
    }
    if it.bitrate > 0 {
        // 扫描器写入的是 kbps，旧数据可能是 bps，做一次归一（与检查器一致）
        let kbps = if it.bitrate >= 10_000 {
            (it.bitrate as f64 / 1000.0).round() as i64
        } else {
            it.bitrate as i64
        };
        if kbps > 0 {
            chips.push(("wb-h-chip br".to_string(), format!("{kbps}kbps")));
        }
    }
    let src = it.online_source.trim().to_string();
    if !src.is_empty() {
        chips.push(("wb-h-chip src".to_string(), crate::source::label(&src)));
    }
    let meta = (!chips.is_empty()).then(|| {
        view! {
            <span class="wb-h-meta">
                {chips
                    .into_iter()
                    .map(|(cls, txt)| view! { <span class=cls>{txt}</span> })
                    .collect_view()}
            </span>
        }
    });
    let tip = format!("{title} · 播放 {plays} 次");
    let it_click = it.clone();
    let it_key = it;
    view! {
        <tr
            class="wb-h-row"
            tabindex="0"
            title=tip
            on:click=move |_| play_stat(it_click.clone(), s)
            on:keydown=move |ev| {
                if ev.key() == "Enter" || ev.key() == " " {
                    ev.prevent_default();
                    play_stat(it_key.clone(), s);
                }
            }
        >
            <td class="wb-h-c-title">
                <div class="tt">
                    <Show when=move || has_cover fallback=|| ()>
                        <span class="row-cover">
                            <img src=cover.clone() alt="" loading="lazy" />
                        </span>
                    </Show>
                    <span class="tt-txt">
                        <span class="tt-name">{title.clone()}</span>
                        {meta}
                    </span>
                </div>
            </td>
            <td class="wb-h-c-artist">
                <span class="dim-2" title=artist_tip.clone()>
                    {artist.clone()}
                </span>
            </td>
            <td class="wb-h-c-album">
                <span class="dim-2" title=album_tip.clone()>
                    {album.clone()}
                </span>
            </td>
            <td class="num wb-h-c-plays">{plays}</td>
        </tr>
    }
}

/// 「继续听」的一行：本地曲目对象，整行点击按列表内 idx 开播（保留原队列行为）。
fn cont_row(t: Track, s: crate::state::Store, list: Vec<Track>, idx: usize) -> impl IntoView {
    let title = if t.title.is_empty() {
        t.path.clone()
    } else {
        t.title.clone()
    };
    let artist = if t.artist.is_empty() {
        t.album_artist.clone()
    } else {
        t.artist.clone()
    };
    let artist_tip = artist.clone();
    let album = t.album.clone();
    let album_tip = album.clone();
    let dur = fmt_dur(t.duration as f64);
    let cover = crate::util::track_cover(&t);
    // 副信息标签：格式 / 码率 / 在线平台来源（本地曲目没有来源标签）
    let mut chips: Vec<(String, String)> = Vec::new();
    let fmt = t.format.trim().to_ascii_uppercase();
    if !fmt.is_empty() {
        chips.push(("wb-h-chip fmt".to_string(), fmt));
    }
    if t.bitrate > 0 {
        // 扫描器写入的是 kbps，旧数据可能是 bps，做一次归一（与检查器一致）
        let kbps = if t.bitrate >= 10_000 {
            (t.bitrate as f64 / 1000.0).round() as i64
        } else {
            t.bitrate
        };
        if kbps > 0 {
            chips.push(("wb-h-chip br".to_string(), format!("{kbps}kbps")));
        }
    }
    let src = t.online_source.trim().to_string();
    if !src.is_empty() {
        chips.push(("wb-h-chip src".to_string(), crate::source::label(&src)));
    }
    let meta = (!chips.is_empty()).then(|| {
        view! {
            <span class="wb-h-meta">
                {chips
                    .into_iter()
                    .map(|(cls, txt)| view! { <span class=cls>{txt}</span> })
                    .collect_view()}
            </span>
        }
    });
    let tip = format!("继续听：{title}");
    let list_key = list.clone();
    view! {
        <tr
            class="wb-h-row"
            tabindex="0"
            title=tip
            on:click=move |_| library::play(s, list.clone(), idx)
            on:keydown=move |ev| {
                if ev.key() == "Enter" || ev.key() == " " {
                    ev.prevent_default();
                    library::play(s, list_key.clone(), idx);
                }
            }
        >
            <td class="wb-h-c-title">
                <div class="tt">
                    <span class="row-cover">
                        <img src=cover alt="" loading="lazy" />
                    </span>
                    <span class="tt-txt">
                        <span class="tt-name">{title}</span>
                        {meta}
                    </span>
                </div>
            </td>
            <td class="wb-h-c-artist">
                <span class="dim-2" title=artist_tip.clone()>
                    {artist.clone()}
                </span>
            </td>
            <td class="wb-h-c-album">
                <span class="dim-2" title=album_tip.clone()>
                    {album.clone()}
                </span>
            </td>
            <td class="num wb-h-c-dur">{dur}</td>
        </tr>
    }
}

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

/// 「最近播放」/「最常听」共用的紧凑统计表。
#[component]
fn StatTable(items: RwSignal<Vec<StatItem>>, #[prop(into)] label: String) -> impl IntoView {
    let s = store();
    view! {
        <div class="tracks-wrap wb-h-wrap">
            <table class="tracks wb-h-table wb-h-table-stat" aria-label=label>
                <thead>
                    <tr>
                        <th class="wb-h-c-title">"曲名"</th>
                        <th class="wb-h-c-artist">"歌手"</th>
                        <th class="wb-h-c-album">"专辑"</th>
                        <th class="num wb-h-c-plays">"播放次数"</th>
                    </tr>
                </thead>
                <tbody>
                    {move || {
                        items
                            .get()
                            .into_iter()
                            .take(SHOW_N)
                            .map(|it| stat_row(it, s))
                            .collect_view()
                    }}
                </tbody>
            </table>
        </div>
    }
}

/// 「继续听」紧凑表：封面 + 曲名 / 副信息标签 / 歌手 / 专辑 / 时长。
#[component]
fn ContTable(list: RwSignal<Vec<Track>>) -> impl IntoView {
    let s = store();
    let rows = move || {
        let all = list.get();
        all.clone()
            .into_iter()
            .enumerate()
            .map(|(i, t)| cont_row(t, s, all.clone(), i))
            .collect_view()
    };
    view! {
        <div class="tracks-wrap wb-h-wrap">
            <table class="tracks wb-h-table wb-h-table-cont" aria-label="继续听">
                <thead>
                    <tr>
                        <th class="wb-h-c-title">"曲名"</th>
                        <th class="wb-h-c-artist">"歌手"</th>
                        <th class="wb-h-c-album">"专辑"</th>
                        <th class="num wb-h-c-dur">"时长"</th>
                    </tr>
                </thead>
                <tbody>{rows}</tbody>
            </table>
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
    let metrics = RwSignal::new(Option::<Metrics>::None);
    let favs = RwSignal::new(Vec::<Track>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let order = RwSignal::new(prefs::home_cards_shown());
    // 「系统状态」默认折叠：它不是日常要看的东西，展开一次就记住（组件生命周期内）
    let metrics_open = RwSignal::new(false);
    // 「听歌记录」当前标签：recent = 最近播放，top = 最常听（近 30 天）
    let tab = RwSignal::new("recent");

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        order.set(prefs::home_cards_shown());
        // 5 个请求互不依赖：并发发出，全部回来后关 loading。
        // 原来串行 await，任一接口慢都会把整页拖在「加载中」。
        let bar = crate::logic::par::Barrier::new(5, move || loading.set(false));
        let b = bar.clone();
        leptos::task::spawn_local(async move {
            match crate::api::stats().await {
                Ok(v) => stats.set(v),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        leptos::task::spawn_local(async move {
            match library::albums("?sort=recent&limit=12").await {
                Ok(v) => albums.set(v),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        leptos::task::spawn_local(async move {
            match crate::api::stats_top(STAT_N, "30d").await {
                Ok(v) => top.set(v),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        leptos::task::spawn_local(async move {
            cont.set(crate::persist::saved_tracks(CONTINUE_N).await);
            b.finish();
        });
        let b = bar.clone();
        leptos::task::spawn_local(async move {
            match library::favorites().await {
                Ok(v) => favs.set(v.into_iter().take(8).collect()),
                Err(e) => err.set(e),
            }
            b.finish();
        });
    });

    // 「最近播放」单独刷新：切歌上报历史后只重取这一块，不整页 loading。
    Effect::new(move |_| {
        let _ = s.reload.get();
        let _ = s.history_rev.get();
        if s.auth.get() != crate::state::Auth::LoggedIn {
            return;
        }
        leptos::task::spawn_local(async move {
            match crate::api::stats_recent(STAT_N).await {
                Ok(v) => recents.set(v),
                Err(e) => err.set(e),
            }
        });
    });

    // 系统指标：只有管理员拉，30 秒一次，页面不可见时跳过这一轮。
    // 用 `Arc<AtomicBool>` 而不是 `Rc<Cell>`：`on_cleanup` 的闭包要求 Send + Sync。
    Effect::new(move |_| {
        let is_admin = s.admin.get();
        if !is_admin {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        on_cleanup(move || stop2.store(true, Ordering::Relaxed));
        leptos::task::spawn_local(async move {
            loop {
                match crate::api::metrics().await {
                    Ok(m) => metrics.set(Some(m)),
                    Err(e) => err.set(e),
                }
                gloo_timers::future::TimeoutFuture::new(METRICS_EVERY_MS).await;
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                // 页面不可见：这一轮不请求，等下次醒来
                while crate::util::doc().hidden() {
                    gloo_timers::future::TimeoutFuture::new(1000).await;
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                }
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
                    <TrackTable tracks=favs />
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

    view! {
        <div class="ty-page ty-home wb-home">
            <header class="ty-page-head">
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
                                <StatTable items=top label="最常听" />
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
                        <StatTable items=recents label="最近播放" />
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
                    <ContTable list=cont />
                </Show>
            </section>

            {sections}

            // ── 系统状态（仅管理员，默认折叠）────────────────────────────
            <Show when=move || s.admin.get() && metrics.get().is_some()>
                <section class="ty-sec wb-h-metrics">
                    <button
                        class="wb-h-metrics-toggle"
                        type="button"
                        aria-expanded=move || if metrics_open.get() { "true" } else { "false" }
                        on:click=move |_| metrics_open.update(|v| *v = !*v)
                    >
                        <Icon name="i-info" />
                        <span class="wb-h-metrics-title">"系统状态"</span>
                        <span class="wb-h-metrics-up">
                            {move || {
                                metrics
                                    .get()
                                    .map(|m| format!("uptime {}", fmt_uptime(m.uptime_sec)))
                                    .unwrap_or_default()
                            }}
                        </span>
                        <Icon name="i-chevron-down" />
                    </button>
                    <Show when=move || metrics_open.get()>
                        <div class="wb-h-metrics-grid">
                            {move || {
                                metrics
                                    .get()
                                    .map(|m| {
                                        view! {
                                            <div class="wb-h-metric">
                                                <span class="lbl">"运行时长"</span>
                                                <span class="num">{fmt_uptime(m.uptime_sec)}</span>
                                            </div>
                                            <div class="wb-h-metric">
                                                <span class="lbl">"歌曲"</span>
                                                <span class="num">{m.tracks}</span>
                                            </div>
                                            <div class="wb-h-metric">
                                                <span class="lbl">"24 小时播放"</span>
                                                <span class="num">{m.plays24h}</span>
                                            </div>
                                            <div class="wb-h-metric">
                                                <span class="lbl">"HTTP p95"</span>
                                                <span class="num">{format!("{} ms", m.http.p95_ms)}</span>
                                            </div>
                                            <div class="wb-h-metric">
                                                <span class="lbl">"下载中"</span>
                                                <span class="num">{m.downloads.running}</span>
                                            </div>
                                            <div class="wb-h-metric">
                                                <span class="lbl">"LX 后端"</span>
                                                <span class="num">{m.lx.backend}</span>
                                            </div>
                                        }
                                            .into_any()
                                    })
                                    .unwrap_or_else(|| {
                                        view! { <div class="dim small">"暂无指标"</div> }.into_any()
                                    })
                            }}
                        </div>
                    </Show>
                </section>
            </Show>
        </div>
    }
}

/// 秒 → 「3 天 4 小时」这种人话。超过一天就不要精确到秒了。
fn fmt_uptime(sec: i64) -> String {
    let s = sec.max(0);
    if s < 60 {
        format!("{s} 秒")
    } else if s < 3600 {
        format!("{} 分钟", s / 60)
    } else if s < 86400 {
        format!("{} 小时 {} 分", s / 3600, (s % 3600) / 60)
    } else {
        format!("{} 天 {} 小时", s / 86400, (s % 86400) / 3600)
    }
}
