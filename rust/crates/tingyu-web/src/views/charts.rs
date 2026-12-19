//! 榜单独立页（`#/charts`，侧栏「在线 → 榜单」入口）。
//!
//! 数据和在线页「榜单」标签页同源（`/api/online/charts`）。这里按来源分组展示，
//! 封面走服务端缓存代理（`img_src` → `/api/proxy/image`），点卡片进榜单详情
//! `#/online/pl/<id>?source=<source>`。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, OnlineChartEntry};
use crate::components::icons::Icon;
use crate::state::store;
use crate::util::{enc, img_src};
use crate::views::{Empty, ErrLine, PageHead, Spinner};

/// 来源展示顺序：网易云 → QQ 音乐 → 酷狗；其它来源排在最后。
const SOURCE_ORDER: [&str; 3] = ["wy", "tx", "kg"];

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

#[component]
pub fn ChartsPage() -> impl IntoView {
    let s = store();
    let charts = RwSignal::new(Vec::<OnlineChartEntry>::new());
    let loading = RwSignal::new(true);
    let err = RwSignal::new(String::new());
    let reload = RwSignal::new(0u32);

    let load = move || {
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            match api::online_charts().await {
                Ok(v) => charts.set(v.items),
                Err(e) => {
                    charts.set(Vec::new());
                    err.set(e);
                }
            }
            loading.set(false);
        });
    };
    // 首次加载直接发起，不依赖 Effect 的首轮调度：从榜单详情按浏览器「后退」回本页时
    // 曾出现 Effect 未触发、页面永久停在「正在拉取榜单…」且不发请求的情况。
    load();
    let first_effect = StoredValue::new(true);
    Effect::new(move |_| {
        let _ = reload.get();
        let _ = s.reload.get();
        if first_effect.get_value() {
            first_effect.set_value(false);
            return;
        }
        load();
    });

    let groups = move || {
        group_by_source(charts.get())
            .into_iter()
            .map(|(source, entries)| {
                let cards = entries
                    .into_iter()
                    .map(|(i, c)| {
                        let href = format!(
                            "#/online/pl/{}?source={}",
                            enc(&c.id),
                            enc(&c.source)
                        );
                        view! {
                            <a class="oas-card" href=href>
                                <div class="oas-card-cover">
                                    <img src=img_src(&c.cover) alt="" loading="lazy" />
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
                    on:click=move |_| reload.update(|n| *n = n.wrapping_add(1))
                >
                    <Icon name="i-swap" />
                    "刷新"
                </button>
            </div>
            <ErrLine err=err />
            <Show when=move || loading.get() && charts.get().is_empty() fallback=|| ()>
                <Spinner text="正在拉取榜单…" />
            </Show>
            <Show
                when=move || !loading.get() && charts.get().is_empty() && err.get_untracked().is_empty()
                fallback=|| ()
            >
                <Empty text="暂时没有榜单数据" />
            </Show>
            <div class="charts-groups">{groups}</div>
        </div>
    }
}
