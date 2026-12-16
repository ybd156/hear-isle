//! 歌单列表页（`#/playlists`）。侧栏「歌单」入口的落地页：
//! 列出全部歌单 + 页内搜索 + 空态引导，点进去仍是既有的 `#/playlist/<id>` 详情页。
//!
//! 搜索分两层：
//! 1. **本地过滤**（名字 / 备注 / 曲目数）：数据就在内存里，输入即筛、零请求。
//! 2. **远端兜底**：本地无命中时防抖 300ms 打 `/api/search?q=` 取 `playlists` 段，
//!    覆盖「本页加载后别处新建的歌单」；切换关键词时用序号丢弃过期响应。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::components::cards::tags_of;
use crate::components::highlight::highlight;
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{Empty, ErrLine, PageHead, Spinner};

/// 远端兜底防抖（毫秒）。契约要求 ≥250ms。
const REMOTE_DEBOUNCE_MS: u32 = 300;

/// 曲目数命中：`3`、`3 首`、`3首` 都算命中「3 首」的歌单；非纯数字不按数量匹配。
fn count_hit(n: usize, t: &str) -> bool {
    let digits = t.trim().trim_end_matches('首').trim();
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    digits.parse::<usize>().ok() == Some(n)
}

/// 本地过滤：名字 / 备注 / 曲目数（`t` 已小写）。
fn matches(p: &api::Playlist, t: &str) -> bool {
    if t.is_empty() {
        return true;
    }
    p.name.to_lowercase().contains(t)
        || p.comment.to_lowercase().contains(t)
        || count_hit(p.count(), t)
}

#[component]
pub fn Playlists() -> impl IntoView {
    let s = store();
    let items = RwSignal::new(Vec::<api::Playlist>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let loaded = RwSignal::new(false);
    let q = RwSignal::new(String::new());
    // 远端兜底结果（`/api/search` 的 `playlists` 段）与请求序号。
    let remote = RwSignal::new(Vec::<api::SearchPlaylist>::new());
    let seq = RwSignal::new(0u32);

    // 组件卸载后仍在飞的请求回来时不再碰信号（on_cleanup 要求 Send + Sync，用 Arc<AtomicBool>）。
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let alive_drop = alive.clone();
    on_cleanup(move || alive_drop.store(false, std::sync::atomic::Ordering::Relaxed));

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        spawn_local(async move {
            match api::playlists().await {
                Ok(r) => {
                    items.set(r.items);
                    err.set(String::new());
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
            loaded.set(true);
        });
    });

    let term = move || crate::search_hist::norm(&q.get()).to_lowercase();
    let shown = move || {
        let t = term();
        items
            .get()
            .into_iter()
            .filter(|p| matches(p, &t))
            .collect::<Vec<_>>()
    };
    // `Signal` 是 Copy：下面要在「计数文案」和「是否为空」两处同时用它，
    // 直接用裸闭包会被第一处 move 掉（编译器报 mismatched types，不报 move）。
    let hit_count = Signal::derive(move || shown().len());
    let remote_count = Signal::derive(move || remote.get().len());

    // 远端兜底：只在「本地列表已就绪 + 关键词非空 + 本地零命中」时发请求。
    Effect::new(move |_| {
        let raw = crate::search_hist::norm(&q.get());
        let t = raw.to_lowercase();
        let ready = loaded.get() && !loading.get() && err.get().is_empty();
        let local_n = if ready { shown().len() } else { 0 };
        // 每次关键词/列表变化都换号：旧请求回来时对不上号直接丢弃。
        let my = seq.get_untracked().wrapping_add(1);
        seq.set(my);
        if !ready || t.is_empty() || local_n > 0 {
            remote.set(Vec::new());
            return;
        }
        let alive = alive.clone();
        spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(REMOTE_DEBOUNCE_MS).await;
            if !alive.load(std::sync::atomic::Ordering::Relaxed)
                || seq.get_untracked() != my
            {
                return;
            }
            let res = api::search(&raw).await;
            if !alive.load(std::sync::atomic::Ordering::Relaxed)
                || seq.get_untracked() != my
            {
                return;
            }
            remote.set(res.map(|r| r.playlists).unwrap_or_default());
        });
    });

    let cards = move || {
        let t = term();
        shown()
            .into_iter()
            .map(|p| {
                let href = format!("#/playlist/{}", crate::util::enc(&p.id));
                let sub = if p.owner.is_empty() {
                    format!("{} 首", p.count())
                } else {
                    format!("{} · {} 首", p.owner, p.count())
                };
                let name = highlight(&p.name, &t);
                let tags = tags_of(&p.comment);
                let cover = crate::util::img_src(&p.cover);
                view! {
                    <a class="pl-hit" href=href>
                        <img class="pl-hit-cover" src=cover alt="" loading="lazy" />
                        <span class="pl-hit-name">{name}</span>
                        <span class="pl-tags">
                            {tags
                                .iter()
                                .map(|x| view! { <span class="tag">{x.clone()}</span> })
                                .collect_view()}
                        </span>
                        <span class="dim small">{sub}</span>
                    </a>
                }
            })
            .collect_view()
    };

    let remote_cards = move || {
        let t = term();
        remote
            .get()
            .into_iter()
            .map(|p| {
                let href = format!("#/playlist/{}", crate::util::enc(&p.id));
                let sub = if p.owner.is_empty() {
                    format!("{} 首", p.track_count)
                } else {
                    format!("{} · {} 首", p.owner, p.track_count)
                };
                let name = highlight(&p.name, &t);
                let cover = crate::util::img_src(&p.cover);
                view! {
                    <a class="pl-hit" href=href>
                        <img class="pl-hit-cover" src=cover alt="" loading="lazy" />
                        <span class="pl-hit-name">{name}</span>
                        <span class="dim small">{sub}</span>
                    </a>
                }
            })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <PageHead title="歌单" sub="你创建的歌单" />
            <div class="ty-toolbar">
                <div class="ty-search inline">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="搜索歌单（名称 / 备注 / 曲目数）…"
                        aria-label="搜索歌单"
                        prop:value=move || q.get()
                        on:input=move |ev| q.set(event_target_value(&ev))
                    />
                </div>
                <span class="dim small">
                    {move || {
                        if hit_count.get() == 0 && remote_count.get() > 0 {
                            format!("本机 0 个 · 全局 {} 个", remote_count.get())
                        } else {
                            format!("共 {} 个", hit_count.get())
                        }
                    }}
                </span>
            </div>
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show
                when=move || loaded.get() && items.get().is_empty() && err.get().is_empty()
                fallback=move || {
                    view! {
                        <Show
                            when=move || hit_count.get() != 0
                            fallback=move || {
                                view! {
                                    <Show
                                        when=move || remote_count.get() != 0
                                        fallback=move || {
                                            view! {
                                                <div class="empty state-view">
                                                    <p class="hint">
                                                        {move || {
                                                            format!(
                                                                "没找到包含「{}」的歌单",
                                                                crate::search_hist::norm(&q.get()),
                                                            )
                                                        }}
                                                    </p>
                                                    <div class="ty-actions">
                                                        <button
                                                            class="ty-btn ghost"
                                                            on:click=move |_| q.set(String::new())
                                                        >
                                                            "清空筛选"
                                                        </button>
                                                    </div>
                                                </div>
                                            }
                                        }
                                    >
                                        <p class="dim small" role="status">
                                            "本机没有匹配的歌单，以下是全局搜索命中"
                                        </p>
                                        <div class="pl-hits">{remote_cards()}</div>
                                    </Show>
                                }
                            }
                        >
                            <div class="pl-hits">{cards()}</div>
                        </Show>
                    }
                }
            >
                <Empty text="还没有歌单：在曲目页选中曲目后点「加入歌单」→「新建歌单」即可创建" />
            </Show>
        </div>
    }
}
