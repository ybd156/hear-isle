//! 榜单独立页（`#/charts`，侧栏「在线 → 榜单」入口）。
//!
//! 数据来自 `/api/online/charts`（在线页已去掉榜单 tab，侧栏「榜单」是唯一入口）。
//! 这里按来源分组展示，封面走服务端缓存代理（`img_src` → `/api/proxy/image`），
//! 点卡片进榜单详情 `#/online/pl/<id>?source=<source>&from=charts`（详情页据此返回榜单）。
//! 榜单目录有前端缓存：进入先立即渲染缓存，再后台静默刷新；内容相同不重绘。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, OnlineChartEntry};
use crate::components::icons::Icon;
use crate::state::store;
use crate::util::{enc, img_src_size, COVER_LARGE};
use crate::views::{Empty, ErrLine, PageHead};

/// 来源展示顺序：网易云 → QQ 音乐 → 酷狗；其它来源排在最后。
const SOURCE_ORDER: [&str; 3] = ["wy", "tx", "kg"];

/// 首屏骨架占位：5 个来源分组（wy/tx/kg/kw/mg），每组建榜目录最多 4 张卡片。
const SKELETON_GROUPS: usize = 5;
const SKELETON_CARDS: usize = 4;

fn source_rank(source: &str) -> usize {
    SOURCE_ORDER
        .iter()
        .position(|s| *s == source)
        .unwrap_or(SOURCE_ORDER.len())
}

/// 按来源归组，组内保持服务端返回顺序；返回 `(source, 带全局下标的条目)`。
fn group_by_source(items: Vec<OnlineChartEntry>) -> Vec<(String, Vec<(usize, OnlineChartEntry)>)> {
    let mut grouped: Vec<(String, Vec<(usize, OnlineChartEntry)>)> = Vec::new();
    for (i, item) in items.into_iter().enumerate() {
        let key = item.source.clone();
        match grouped.iter_mut().find(|(s, _)| *s == key) {
            Some((_, list)) => list.push((i, item)),
            None => grouped.push((key, vec![(i, item)])),
        }
    }
    grouped.sort_by_key(|(s, _)| source_rank(s));
    grouped
}

/// 无缓存首屏骨架：先摆出各来源分组标题与卡片框架，数据回来后原地替换。
fn charts_skeleton() -> impl IntoView {
    (0..SKELETON_GROUPS)
        .map(|_| {
            let cards = (0..SKELETON_CARDS)
                .map(|_| {
                    view! {
                        <div class="oas-card charts-skel-card" aria-hidden="true">
                            <div class="charts-skel-cover charts-skel"></div>
                            <div class="charts-skel-body">
                                <div class="charts-skel-line charts-skel-line--title charts-skel"></div>
                                <div class="charts-skel-line charts-skel-line--meta charts-skel"></div>
                            </div>
                        </div>
                    }
                })
                .collect_view();
            view! {
                <section class="charts-group charts-skel-group" aria-hidden="true">
                    <div class="charts-group-head charts-skel-head">
                        <div class="charts-skel-title charts-skel"></div>
                    </div>
                    <div class="oas-cards">{cards}</div>
                </section>
            }
        })
        .collect_view()
}

thread_local! {
    /// 榜单目录前端缓存（module-level，跨路由切换保留）。
    static CHARTS_CACHE: std::cell::RefCell<Option<Vec<OnlineChartEntry>>> =
        const { std::cell::RefCell::new(None) };
}

/// 内容相同就不 set 信号，避免后台静默刷新触发重绘/滚动跳动。
fn same_chart_list(a: &[OnlineChartEntry], b: &[OnlineChartEntry]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(x, y)| {
            x.source == y.source
                && x.id == y.id
                && x.name == y.name
                && x.cover == y.cover
                && x.count == y.count
        })
}

#[component]
pub fn ChartsPage() -> impl IntoView {
    let s = store();
    let cached = CHARTS_CACHE.with(|c| c.borrow().clone());
    let charts = RwSignal::new(cached.unwrap_or_default());
    let loading = RwSignal::new(charts.get_untracked().is_empty());
    let err = RwSignal::new(String::new());
    let refreshing = RwSignal::new(false);

    // fresh=false：先用前端缓存立即渲染，再后台静默刷新（内容相同不重绘）；
    // fresh=true：「刷新」按钮强制带 fresh=1 拉取。
    let load = move |fresh: bool| {
        let has_data = !charts.get_untracked().is_empty();
        if !has_data {
            loading.set(true);
        }
        if fresh {
            refreshing.set(true);
            err.set(String::new());
        }
        spawn_local(async move {
            let res = if fresh {
                api::online_charts_fresh().await
            } else {
                api::online_charts().await
            };
            match res {
                Ok(v) => {
                    let items = v.items;
                    CHARTS_CACHE.with(|c| *c.borrow_mut() = Some(items.clone()));
                    let cur = charts.get_untracked();
                    if !same_chart_list(&cur, &items) {
                        charts.set(items);
                    }
                    if !err.get_untracked().is_empty() {
                        err.set(String::new());
                    }
                    if loading.get_untracked() {
                        loading.set(false);
                    }
                }
                Err(e) => {
                    // 有缓存时的后台静默刷新失败不清空页面；无缓存或手动刷新才报错
                    let has_data = !charts.get_untracked().is_empty();
                    if !has_data || fresh {
                        err.set(e);
                    }
                    if loading.get_untracked() {
                        loading.set(false);
                    }
                }
            }
            if fresh {
                refreshing.set(false);
            }
        });
    };
    // 首次加载直接发起，不依赖 Effect 的首轮调度：从榜单详情按浏览器「后退」回本页时
    // 曾出现 Effect 未触发、页面永久停在「正在拉取榜单…」且不发请求的情况。
    load(false);
    let first_effect = StoredValue::new(true);
    Effect::new(move |_| {
        let _ = s.reload.get();
        if first_effect.get_value() {
            first_effect.set_value(false);
            return;
        }
        load(false);
    });

    let groups = move || {
        group_by_source(charts.get())
            .into_iter()
            .map(|(source, entries)| {
                let cards = entries
                    .into_iter()
                    .map(|(i, c)| {
                        let href = format!(
                            "#/online/pl/{}?source={}&from=charts",
                            enc(&c.id),
                            enc(&c.source)
                        );
                        view! {
                            <a class="oas-card" href=href>
                                <div class="oas-card-cover">
                                    <img src=img_src_size(&c.cover, COVER_LARGE) alt="" loading="lazy" />
                                    <span class="oas-card-no">{format!("{:02}", i + 1)}</span>
                                </div>
                                <div class="oas-card-body">
                                    <span class="oas-card-name">{c.name}</span>
                                    <span class="oas-card-meta">
                                        {format!(
                                            "{} 首 · {}",
                                            c.count,
                                            crate::source::label(&c.source)
                                        )}
                                    </span>
                                </div>
                            </a>
                        }
                    })
                    .collect_view();
                view! {
                    <section class="charts-group">
                        <h2 class="charts-group-head">
                            <span>{crate::source::label(&source)}</span>
                        </h2>
                        <div class="oas-cards">{cards}</div>
                    </section>
                }
            })
            .collect_view()
    };

    view! {
        <div class="ty-page oas charts-page">
            <PageHead title="榜单" sub="各来源热门榜单 · 点开查看完整歌曲" />
            <div class="charts-toolbar">
                <button
                    type="button"
                    class="ty-btn small"
                    disabled=move || refreshing.get()
                    on:click=move |_| load(true)
                >
                    <Icon name="i-swap" />
                    {move || if refreshing.get() { "刷新中…" } else { "刷新" }}
                </button>
            </div>
            <ErrLine err=err />
            <Show
                when=move || !loading.get() && charts.get().is_empty() && err.get().is_empty()
                fallback=|| ()
            >
                <Empty text="暂时没有榜单数据" />
            </Show>
            <div
                class="charts-groups"
                aria-busy=move || {
                    if loading.get() && charts.get().is_empty() { "true" } else { "false" }
                }
            >
                {move || {
                    if loading.get() && charts.get().is_empty() {
                        charts_skeleton().into_any()
                    } else {
                        groups().into_any()
                    }
                }}
            </div>
        </div>
    }
}
