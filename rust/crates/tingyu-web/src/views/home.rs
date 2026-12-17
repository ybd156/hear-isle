//! 首页（t129 重排）。
//!
//! 首屏三段：**最近播放**（`/api/stats/recent`）、**最常听**（`/api/stats/top?window=30d`）、
//! **继续听**（t122 落盘的队列前 6 首）。三段都用现成数据，首页不算任何统计。
//!
//! 后面保留原来的漫游 / 最近添加 / 收藏三张卡（顺序与显隐仍由 `prefs::home_cards()`
//! 决定），最后是折叠的「系统状态」面板——**仅管理员**，30 秒刷新一次，
//! 页面不可见时停（后台标签页每秒拉一次指标既没用又浪费 CPU）。
//!
//! 空态一律给「可点的下一步」，不留空白区块：空白区块用户只会以为页面坏了。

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
use crate::util::{navigate, track_cover};
use crate::views::{Empty, ErrLine, PageHead};

/// 两段统计各自取多少张卡（横向 rail 一屏能放下的量）
const RAIL_N: usize = 12;
/// 「继续听」取上次队列前几首
const CONTINUE_N: usize = 6;
/// 指标刷新间隔。30 秒够看出「是不是卡住了」，又不至于把 /api/system/metrics
/// 刷成热点（它的 `lx.hostRunning` 要探子进程，300ms 上限）。
const METRICS_EVERY_MS: u32 = 30_000;

/// 一张统计卡（最近播放 / 最常听共用）：封面 + 标题 + 艺术家 + 播放次数。
fn stat_card(it: StatItem, s: crate::state::Store) -> impl IntoView {
    let id = it.id.clone();
    let cover = it.cover.clone();
    let title = it.title.clone();
    let sub = if it.artist.is_empty() { it.album.clone() } else { it.artist.clone() };
    let plays = it.plays;
    let tip = format!("{title} · 播放 {plays} 次");
    view! {
        <button
            class="card stat-card"
            data-id=id.clone()
            title=tip
            on:click=move |_| {
                let id = id.clone();
                leptos::task::spawn_local(async move {
                    if let Ok(t) = crate::api::track(&id).await {
                        library::play(s, vec![t], 0);
                    }
                });
            }
        >
            <div class="cover">
                <img src=cover alt="" loading="lazy" class:hidden=move || false />
                <span class="ph" aria-hidden="true">"♪"</span>
            </div>
            <div class="t">{title}</div>
            <div class="s">{sub}</div>
            <div class="s num meta">{format!("{plays} 次")}</div>
        </button>
    }
}

/// 「继续听」的一张卡：走本地数据结构（来自 t122 的持久化队列）。
fn track_card(t: Track, s: crate::state::Store, list: Vec<Track>, idx: usize) -> impl IntoView {
    let cover = track_cover(&t);
    let id = t.id.clone();
    let title = t.title.clone();
    let sub = if t.artist.is_empty() { t.album.clone() } else { t.artist.clone() };
    let tip = format!("继续听：{title}");
    view! {
        <button
            class="card stat-card"
            data-id=id.clone()
            title=tip
            on:click=move |_| library::play(s, list.clone(), idx)
        >
            <div class="cover">
                <img src=cover alt="" loading="lazy" />
                <span class="ph" aria-hidden="true">"♪"</span>
            </div>
            <div class="t">{title}</div>
            <div class="s">{sub}</div>
        </button>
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

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        order.set(prefs::home_cards_shown());
        // 6 个请求互不依赖：并发发出，全部回来后关 loading。
        // 原来串行 await，任一接口慢都会把整页拖在「加载中」。
        let bar = crate::logic::par::Barrier::new(6, move || loading.set(false));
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
            match crate::api::stats_recent(RAIL_N).await {
                Ok(v) => recents.set(v),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        leptos::task::spawn_local(async move {
            match crate::api::stats_top(RAIL_N, "30d").await {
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
                "added" => added_card().into_any(),
                // t144：`recent`（最近播放）已经是首屏固定的那一段，这里不能再渲染一遍；
                // 以前的 `_ =>` 兜底会把「最近添加」渲染两次（同一张卡出现两遍）。
                // 未知 id 一律不渲染，旧配置也不该把同一张卡重复画出来。
                _ => view! { <span></span> }.into_any(),
            })
            .collect_view()
    };

    view! {
        <div class="ty-page ty-home">
            <PageHead title="听屿" sub="你的私人音乐库" />
            <ErrLine err=err />

            // 曲库统计条放首屏顶部：原来压在页面最底下，要滚到底才看得到。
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
                </div>
            </section>

            // ── 三段主内容 ─────────────────────────────────────────────
            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"最近播放"</h2>
                    <a class="link" href="#/history">"播放历史"</a>
                </div>
                <Show
                    when=move || !recents.get().is_empty()
                    fallback=move || {
                        view! {
                            <div class="empty state-view">
                                <p class="hint">"还没有播放记录"</p>
                                <div class="ty-actions">
                                    <button class="ty-btn" on:click=move |_| navigate("#/tracks")>
                                        <Icon name="i-music" />
                                        "去曲库挑一首"
                                    </button>
                                </div>
                            </div>
                        }
                    }
                >
                    <div class="rail">
                        {move || recents.get().into_iter().map(|it| stat_card(it, s)).collect_view()}
                    </div>
                </Show>
            </section>

            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"最常听"</h2>
                    <span class="dim small">"近 30 天"</span>
                </div>
                <Show
                    when=move || !top.get().is_empty()
                    fallback=move || {
                        view! {
                            <div class="empty state-view">
                                <p class="hint">"近 30 天还没什么播放记录"</p>
                                <div class="ty-actions">
                                    <button class="ty-btn ghost" on:click=move |_| library::shuffle_library(s)>
                                        <Icon name="i-swap" />
                                        "随机漫游"
                                    </button>
                                </div>
                            </div>
                        }
                    }
                >
                    <div class="rail">
                        {move || top.get().into_iter().map(|it| stat_card(it, s)).collect_view()}
                    </div>
                </Show>
            </section>

            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"继续听"</h2>
                    <span class="dim small">"上次听到的队列"</span>
                </div>
                <Show
                    when=move || !cont.get().is_empty()
                    fallback=move || {
                        view! {
                            <div class="empty state-view">
                                <p class="hint">"上次没有留下队列"</p>
                                <div class="ty-actions">
                                    <button class="ty-btn ghost" on:click=move |_| navigate("#/playlists")>
                                        <Icon name="i-queue" />
                                        "看看歌单"
                                    </button>
                                </div>
                            </div>
                        }
                    }
                >
                    <div class="rail">
                        {move || {
                            let list = cont.get();
                            list.clone()
                                .into_iter()
                                .enumerate()
                                .map(|(i, t)| track_card(t, s, list.clone(), i))
                                .collect_view()
                        }}
                    </div>
                </Show>
            </section>

            {sections}

            // ── 系统状态（仅管理员，默认折叠）────────────────────────────
            <Show when=move || s.admin.get() && metrics.get().is_some()>
                <section class="ty-sec metrics">
                    <button
                        class="metrics-toggle"
                        aria-expanded=move || if metrics_open.get() { "true" } else { "false" }
                        on:click=move |_| metrics_open.update(|v| *v = !*v)
                    >
                        <Icon name="i-info" />
                        <span>"系统状态"</span>
                        <span class="dim small">{move || {
                            metrics
                                .get()
                                .map(|m| format!("uptime {}", fmt_uptime(m.uptime_sec)))
                                .unwrap_or_default()
                        }}</span>
                        <Icon name="i-chevron-down" />
                    </button>
                    <Show when=move || metrics_open.get()>
                        <div class="metrics-grid">
                            {move || {
                                metrics
                                    .get()
                                    .map(|m| {
                                        view! {
                                            <div class="metric">
                                                <span class="lbl">"运行时长"</span>
                                                <span class="num">{fmt_uptime(m.uptime_sec)}</span>
                                            </div>
                                            <div class="metric">
                                                <span class="lbl">"曲目"</span>
                                                <span class="num">{m.tracks}</span>
                                            </div>
                                            <div class="metric">
                                                <span class="lbl">"24 小时播放"</span>
                                                <span class="num">{m.plays24h}</span>
                                            </div>
                                            <div class="metric">
                                                <span class="lbl">"HTTP p95"</span>
                                                <span class="num">{format!("{} ms", m.http.p95_ms)}</span>
                                            </div>
                                            <div class="metric">
                                                <span class="lbl">"下载中"</span>
                                                <span class="num">{m.downloads.running}</span>
                                            </div>
                                            <div class="metric">
                                                <span class="lbl">"LX 后端"</span>
                                                <span class="num">{m.lx.backend}</span>
                                            </div>
                                        }
                                            .into_any()
                                    })
                                    .unwrap_or_else(|| view! { <div class="dim small">"暂无指标"</div> }.into_any())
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
