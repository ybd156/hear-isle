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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use leptos::prelude::*;

use crate::api::{Album, Metrics, StatItem, Stats, Track};
use crate::components::cards::AlbumCard;
use crate::components::compact_table::{CompactTrackTable, StatCompactTable};
use crate::components::icons::Icon;
use crate::logic::library;
use crate::prefs;
use crate::state::store;
use crate::util::navigate;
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
    let metrics = RwSignal::new(Option::<Metrics>::None);
    let favs = RwSignal::new(Vec::<Track>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let order = RwSignal::new(prefs::home_cards_shown());
    // 「系统状态」默认折叠：它不是日常要看的东西，展开一次就记住（组件生命周期内）
    let metrics_open = RwSignal::new(false);
    // 「听歌记录」当前标签：recent = 最近播放，top = 最常听（近 30 天）
    let tab = RwSignal::new("recent");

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
                    // ── 系统状态（仅管理员 + 指标已到达才显示；右上角紧凑入口 + 浮层）──
                    <Show when=move || s.admin.get() && metrics.get().is_some()>
                        <button
                            class="ty-btn ghost wb-h-metrics-btn"
                            type="button"
                            aria-haspopup="true"
                            aria-expanded=move || if metrics_open.get() { "true" } else { "false" }
                            aria-controls="wb-h-metrics-pop"
                            on:click=move |_| metrics_open.update(|v| *v = !*v)
                            on:keydown=move |ev| {
                                if ev.key() == "Escape" && metrics_open.get_untracked() {
                                    ev.prevent_default();
                                    metrics_open.set(false);
                                }
                            }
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
                        </button>
                        <Show when=move || metrics_open.get()>
                            // 透明遮罩：点浮层外部任意位置收起（不用读 DOM，避开 wasm debug 下的 trap）；
                            // z-index 低于浮层与播放条，不会挡住播放条。
                            <div
                                class="wb-h-metrics-scrim"
                                aria-hidden="true"
                                on:click=move |_| metrics_open.set(false)
                            ></div>
                            <div
                                class="wb-h-metrics-pop"
                                id="wb-h-metrics-pop"
                                role="region"
                                aria-label="系统状态指标"
                                on:keydown=move |ev| {
                                    if ev.key() == "Escape" {
                                        ev.prevent_default();
                                        metrics_open.set(false);
                                    }
                                }
                            >
                                <div class="wb-h-metrics-pop-head">
                                    <span class="wb-h-metrics-pop-title">"系统状态"</span>
                                    <span class="wb-h-metrics-pop-sub">"每 30 秒刷新"</span>
                                </div>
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
                            </div>
                        </Show>
                    </Show>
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

#[cfg(test)]
mod tests {
    use super::fmt_uptime;

    const HOME_SRC: &str = include_str!("home.rs");
    const HOME_CSS: &str = include_str!("../../assets/css/wb-home.css");

    // 注意：断言里的字面量一律用 concat! 拆开写，避免测试代码自身出现在
    // HOME_SRC 里造成「自证」或「自己把自己判红」。
    fn src_has(needle: &str) -> bool {
        HOME_SRC.contains(needle)
    }

    #[test]
    fn fmt_uptime_units() {
        assert_eq!(fmt_uptime(0), "0 秒");
        assert_eq!(fmt_uptime(59), "59 秒");
        assert_eq!(fmt_uptime(60), "1 分钟");
        assert_eq!(fmt_uptime(3599), "59 分钟");
        assert_eq!(fmt_uptime(3600), "1 小时 0 分");
        assert_eq!(fmt_uptime(16_020), "4 小时 27 分");
        assert_eq!(fmt_uptime(86_400), "1 天 0 小时");
        assert_eq!(fmt_uptime(-5), "0 秒");
    }

    /// 系统状态不再占首页底部一整块：页面里没有底部 section 卡片，而是页头
    /// `.ty-actions` 里的紧凑入口 + 右上角浮层；六项指标一个都不能少。
    #[test]
    fn metrics_live_in_header_popover_not_bottom_section() {
        assert!(!src_has(concat!("ty-sec ", "wb-h-metrics")));
        assert!(!src_has(concat!("wb-h-metrics-", "toggle")));
        let actions_at = HOME_SRC
            .find(concat!("class=\"ty-", "actions\""))
            .expect("页头 .ty-actions 存在");
        let trigger_at = HOME_SRC
            .find(concat!("wb-h-metrics-", "btn"))
            .expect("触发按钮存在");
        let header_end = HOME_SRC[actions_at..]
            .find("</header>")
            .map(|i| actions_at + i)
            .expect("</header> 存在");
        assert!(
            trigger_at > actions_at && trigger_at < header_end,
            "触发按钮必须在页头 .ty-actions 内（右上角），而不是页面底部"
        );
        assert!(src_has(concat!("aria-controls=\"wb-h-metrics-", "pop\"")));
        assert!(src_has(concat!("class=\"wb-h-metrics-", "pop\"")));
        assert!(src_has(concat!("class=\"wb-h-metrics-", "scrim\"")));
        // 入口仍然只在管理员 + 指标到达后出现
        assert!(src_has(concat!(
            "s.admin.get() && metrics.get()",
            ".is_some()"
        )));
        for label in [
            concat!("运行", "时长"),
            concat!("歌", "曲"),
            concat!("24 小时", "播放"),
            concat!("HTTP ", "p95"),
            concat!("下载", "中"),
            concat!("LX ", "后端"),
        ] {
            assert!(src_has(label), "浮层缺少指标 {label}");
        }
    }

    /// 浮层定位与层级：绝对定位在页头右侧下方、不超出内容宽度、层级高于卡片
    /// 且低于播放条（--z-player: 40）；遮罩固定铺满、透明；动效只用透明度。
    #[test]
    fn metrics_popover_css_stays_above_cards_below_player() {
        let pop = HOME_CSS
            .find(concat!(".ty-shell .wb-h-metrics-", "pop {"))
            .expect("浮层样式存在");
        let pop_block = &HOME_CSS[pop..pop + HOME_CSS[pop..].find('}').unwrap_or(0)];
        assert!(pop_block.contains("position: absolute;"));
        assert!(pop_block.contains("right: 0;"));
        assert!(pop_block.contains("max-width: 100%;"));
        assert!(pop_block.contains("z-index: 30;"));
        assert!(
            !pop_block.contains("translate"),
            "浮层动效不能带 translate，避免再引入位移"
        );

        let scrim = HOME_CSS
            .find(concat!(".ty-shell .wb-h-metrics-", "scrim {"))
            .expect("遮罩样式存在");
        let scrim_block = &HOME_CSS[scrim..scrim + HOME_CSS[scrim..].find('}').unwrap_or(0)];
        assert!(scrim_block.contains("position: fixed;"));
        assert!(scrim_block.contains("inset: 0;"));
        assert!(scrim_block.contains("z-index: 29;"));
        assert!(scrim_block.contains("background: transparent;"));

        // 页头本身是浮层的定位参照
        assert!(HOME_CSS.contains(concat!(".ty-shell .wb-home ", ".ty-page-head {")));
    }
}
