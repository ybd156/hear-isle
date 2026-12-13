//! 在线视图：聚合搜索 / 榜单 / 歌单导入 / 试听 / 下载。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, OnlineChartEntry, OnlineItem, OnlinePlaylist};
use crate::components::icons::Icon;
use crate::logic::online;
use crate::state::store;
use crate::util::{enc, fmt_dur, img_src};
use crate::views::{Empty, ErrLine, PageHead, Spinner};

fn preview(url: &str) {
    if let Some(a) = crate::player::audio() {
        a.set_src(url);
        let _ = a.play();
    }
}

/// 一行在线曲目
#[component]
fn OnlineRow(
    item: OnlineItem,
    #[prop(default = "mp3".to_string())] format: String,
    #[prop(default = "320k".to_string())] quality: String,
) -> impl IntoView {
    let s = store();
    let it = StoredValue::new(item.clone());
    let it_dl = item.clone();
    let fmt = format.clone();
    let q = quality.clone();
    let cover = img_src(&item.cover);
    let dur = fmt_dur(item.duration_s);
    let dur_flag = dur.clone();

    view! {
        <div class="q-item">
            <img class="q-cover" src=cover alt="" loading="lazy" />
            <div class="q-main">
                <div class="q-title">{item.name.clone()}</div>
                <div class="q-sub">
                    <span>{item.singer.clone()}</span>
                    <span class="dot">"·"</span>
                    <span>{item.album.clone()}</span>
                    <Show when=move || !dur_flag.is_empty() fallback=|| ()>
                        <span class="dot">"·"</span>
                        <span>{dur.clone()}</span>
                    </Show>
                    <span class="tag src" title=item.source.clone()>
                        {crate::source::label(&item.source)}
                    </span>
                </div>
            </div>
            <div class="q-acts">
                <button
                    class="icon-btn"
                    title="试听"
                    on:click=move |_| {
                        let it = it.get_value();
                        let q = q.clone();
                        spawn_local(async move {
                            match online::resolve_full(&it, &q).await {
                                Ok(r) => {
                                    // 回退要说出来：走了哪个源、为什么换源
                                    if let Some(msg) = r.notice() {
                                        crate::state::toast(&msg);
                                    }
                                    preview(&r.url);
                                }
                                Err(e) => crate::state::toast_err(&e),
                            }
                        });
                    }
                >
                    <Icon name="i-play" />
                </button>
                <button
                    class="icon-btn"
                    title="下载"
                    on:click=move |_| {
                        let f = fmt.clone();
                        online::download(s, &it_dl, &f);
                    }
                >
                    <Icon name="i-download" />
                </button>
            </div>
        </div>
    }
}

#[component]
pub fn Online() -> impl IntoView {
    let s = store();
    let kw = RwSignal::new(String::new());
    let sources = RwSignal::new(Vec::<String>::new());
    let picked = RwSignal::new(std::collections::HashSet::<String>::new());
    let items = RwSignal::new(Vec::<OnlineItem>::new());
    let errors = RwSignal::new(Vec::<String>::new());
    let charts = RwSignal::new(Vec::<OnlineChartEntry>::new());
    let pl_url = RwSignal::new(String::new());
    let pl = RwSignal::new(Option::<OnlinePlaylist>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(false);
    let tab = RwSignal::new("search");
    let format = RwSignal::new("mp3".to_string());
    let quality = RwSignal::new("320k".to_string());

    Effect::new(move |_| {
        let _ = s.reload.get();
        spawn_local(async move {
            match api::lx_scripts().await {
                Ok(v) => sources.set(v.sources),
                Err(_) => sources.set(Vec::new()),
            }
            match online::charts().await {
                Ok(v) => charts.set(v),
                Err(e) => err.set(e),
            }
        });
    });

    let do_search = move || {
        let term = kw.get().trim().to_string();
        if term.is_empty() {
            return;
        }
        let src: Vec<String> = picked.get().into_iter().collect();
        let src = src.join(",");
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            match online::search(&term, &src, 30).await {
                Ok(v) => {
            errors.set(
                v.errors
                    .iter()
                    .map(|e| format!("{}：{}", crate::source::label(&e.source), e.error))
                    .collect(),
            );
                    items.set(v.items);
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    };

    let source_chips = move || {
        sources
            .get()
            .into_iter()
            .map(|name| {
                let n = name.clone();
                let active = picked.get().contains(&name);
                view! {
                    <button
                        class="ty-chip"
                        class:active=active
                        on:click=move |_| {
                            let mut set = picked.get();
                            if !set.remove(&n) {
                                set.insert(n.clone());
                            }
                            picked.set(set);
                        }
                    >
                        {name}
                    </button>
                }
            })
            .collect_view()
    };

    let rows = move || {
        let f = format.get();
        let q = quality.get();
        items
            .get()
            .into_iter()
            .map(|it| view! { <OnlineRow item=it format=f.clone() quality=q.clone() /> })
            .collect_view()
    };

    let chart_cards = move || {
        charts
            .get()
            .into_iter()
            .map(|c| {
                let href = format!("#/online/playlist?source={}&id={}", enc(&c.source), enc(&c.id));
                view! {
                    <a class="ty-chart-card" href=href>
                        <img src=img_src(&c.cover) alt="" loading="lazy" />
                        <div class="meta">
                            <span class="name">{c.name}</span>
                    <span class="dim">
                        {format!("{} 首 · {}", c.count, crate::source::label(&c.source))}
                    </span>
                        </div>
                    </a>
                }
            })
            .collect_view()
    };

    let pl_items = move || {
        let f = format.get();
        let q = quality.get();
        pl.get()
            .map(|p| {
                p.items
                    .into_iter()
                    .map(|it| view! { <OnlineRow item=it format=f.clone() quality=q.clone() /> })
                    .collect_view()
            })
            .unwrap_or_default()
    };

    view! {
        <div class="ty-page">
            <PageHead title="在线" sub="多源聚合搜索与下载" />

            <div class="ty-toolbar">
                <div class="ty-search inline grow">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="歌曲 / 歌手 / 专辑…"
                        prop:value=move || kw.get()
                        on:input=move |ev| kw.set(event_target_value(&ev))
                        on:keydown=move |ev| {
                            if ev.key() == "Enter" {
                                do_search();
                            }
                        }
                    />
                </div>
                <select
                    class="ty-select"
                    prop:value=move || format.get()
                    on:change=move |ev| format.set(event_target_value(&ev))
                >
                    <option value="mp3">"MP3"</option>
                    <option value="flac">"FLAC"</option>
                    <option value="m4a">"M4A"</option>
                    <option value="opus">"Opus"</option>
                </select>
                <select
                    class="ty-select"
                    prop:value=move || quality.get()
                    on:change=move |ev| quality.set(event_target_value(&ev))
                >
                    <option value="128k">"128k"</option>
                    <option value="320k">"320k"</option>
                    <option value="flac">"无损"</option>
                </select>
                <button class="ty-btn" on:click=move |_| do_search()>
                    <Icon name="i-search" />
                    "搜索"
                </button>
            </div>

            <div class="ty-chips">{source_chips}</div>

            <div class="ty-tabs">
                <button class="ty-tab" class:active=move || tab.get() == "search" on:click=move |_| tab.set("search")>
                    "搜索"
                </button>
                <button class="ty-tab" class:active=move || tab.get() == "charts" on:click=move |_| tab.set("charts")>
                    "榜单"
                </button>
                <button class="ty-tab" class:active=move || tab.get() == "link" on:click=move |_| tab.set("link")>
                    "歌单链接"
                </button>
            </div>

            <ErrLine err=err />

            <Show when=move || !errors.get().is_empty() fallback=|| ()>
                <p class="ty-warn">{move || errors.get().join("；")}</p>
            </Show>

            <Show when=move || tab.get() == "search" fallback=|| ()>
                <Show when=move || loading.get() fallback=|| ()>
                    <Spinner text="搜索中…" />
                </Show>
                <Show
                    when=move || !items.get().is_empty()
                    fallback=|| view! { <Empty text="输入关键词后回车搜索" /> }
                >
                    <div class="ty-actions">
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                let f = format.get();
                                online::download_batch(s, items.get(), &f);
                            }
                        >
                            <Icon name="i-download" />
                            "全部下载"
                        </button>
                        <span class="dim">{move || format!("{} 条结果", items.get().len())}</span>
                    </div>
                    <div class="q-list">{rows}</div>
                </Show>
            </Show>

            <Show when=move || tab.get() == "charts" fallback=|| ()>
                <Show
                    when=move || !charts.get().is_empty()
                    fallback=|| view! { <Empty text="暂无榜单（先配置音源脚本）" /> }
                >
                    <div class="ty-chart-grid">{chart_cards}</div>
                </Show>
            </Show>

            <Show when=move || tab.get() == "link" fallback=|| ()>
                <div class="ty-toolbar">
                    <div class="ty-search inline grow">
                        <Icon name="i-share" />
                        <input
                            type="text"
                            placeholder="粘贴歌单链接或 ID…"
                            prop:value=move || pl_url.get()
                            on:input=move |ev| pl_url.set(event_target_value(&ev))
                        />
                    </div>
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            let v = pl_url.get().trim().to_string();
                            if v.is_empty() {
                                return;
                            }
                            loading.set(true);
                            spawn_local(async move {
                                match online::playlist("", &v).await {
                                    Ok(p) => pl.set(Some(p)),
                                    Err(e) => err.set(e),
                                }
                                loading.set(false);
                            });
                        }
                    >
                        <Icon name="i-search" />
                        "解析"
                    </button>
                </div>
                <Show when=move || pl.get().is_some() fallback=|| ()>
                    <div class="ty-sec-head">
                        <h2>{move || pl.get().map(|p| p.name).unwrap_or_default()}</h2>
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                let f = format.get();
                                if let Some(p) = pl.get() {
                                    online::download_batch(s, p.items, &f);
                                }
                            }
                        >
                            <Icon name="i-download" />
                            "下载全部"
                        </button>
                    </div>
                    <div class="q-list">{pl_items}</div>
                </Show>
            </Show>
        </div>
    }
}

/// 在线歌单/榜单详情页（`#/online/playlist?source=&id=`）
#[component]
pub fn OnlinePlaylistPage(
    #[prop(into, default = String::new())] source: String,
    #[prop(into, default = String::new())] id: String,
) -> impl IntoView {
    let s = store();
    let items = RwSignal::new(Vec::<OnlineItem>::new());
    let name = RwSignal::new(String::new());
    let cover = RwSignal::new(String::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let format = RwSignal::new("mp3".to_string());
    let quality = RwSignal::new("320k".to_string());
    let src_sv = StoredValue::new(source.clone());
    let id_sv = StoredValue::new(id.clone());

    Effect::new(move |_| {
        let _ = s.reload.get();
        let source = src_sv.get_value();
        let id = id_sv.get_value();
        loading.set(true);
        spawn_local(async move {
            match online::chart(&source, &id).await {
                Ok(c) => {
                    name.set(c.name);
                    cover.set(c.cover);
                    items.set(c.items);
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let rows = move || {
        let f = format.get();
        let q = quality.get();
        items
            .get()
            .into_iter()
            .map(|it| view! { <OnlineRow item=it format=f.clone() quality=q.clone() /> })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <div class="ty-hero">
                <div class="ty-hero-cover">
                    <img src=move || img_src(&cover.get()) alt="" />
                </div>
                <div class="ty-hero-body">
                    <p class="eyebrow">{move || source.clone()}</p>
                    <h1>{move || name.get()}</h1>
                    <p class="dim">{move || format!("{} 首", items.get().len())}</p>
                    <div class="ty-actions">
                        <select
                            class="ty-select"
                            prop:value=move || format.get()
                            on:change=move |ev| format.set(event_target_value(&ev))
                        >
                            <option value="mp3">"MP3"</option>
                            <option value="flac">"FLAC"</option>
                        </select>
                        <button
                            class="ty-btn"
                            on:click=move |_| {
                                let f = format.get();
                                online::download_batch(s, items.get(), &f);
                            }
                        >
                            <Icon name="i-download" />
                            "下载全部"
                        </button>
                    </div>
                </div>
            </div>
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show
                when=move || !items.get().is_empty()
                fallback=|| view! { <Empty text="这个歌单没有曲目" /> }
            >
                <div class="q-list">{rows}</div>
            </Show>
        </div>
    }
}
