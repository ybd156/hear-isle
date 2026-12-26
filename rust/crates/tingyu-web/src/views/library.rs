//! 库视图：专辑 / 艺术家 / 风格 / 曲目 / 收藏 / 历史 / 文件夹。
//!
//! Workbench 布局：统一 `PageHead` + 紧凑工具条（搜索 / 排序 / 计数 / 批量操作）+ 网格或表格。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, Album, Artist, FolderResp, RootItem, Track};
use crate::components::cards::{AlbumCard, ArtistCard, CardPick};
use crate::components::compact_table::CompactTrackTable;
use crate::components::icons::Icon;
use crate::components::pager::Pager;
use crate::components::state_view::{self, StateView};
use crate::components::tracklist::{PickCtl, TrackTable};
use crate::logic::library;
use crate::prefs;
use crate::state::store;
use crate::util::{enc, navigate};
use crate::views::PageHead;

// ───────────────────────── 专辑 ─────────────────────────

#[component]
pub fn Albums(#[prop(default = false)] recent: bool) -> impl IntoView {
    let s = store();
    let q = RwSignal::new(String::new());
    // 服务端 /api/albums 支持 sort=name|artist|recent；「最近添加」页固定 recent。
    let sort = RwSignal::new(if recent { "recent" } else { "name" }.to_string());
    let albums = RwSignal::new(Vec::<Album>::new());
    // t112：服务端 /api/albums 返回 {items,total}，「共 N 张」要用 total。
    let srv_total = RwSignal::new(0i64);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    Effect::new(move |_| {
        let _ = s.reload.get();
        let sort_v = if recent {
            "recent".to_string()
        } else {
            sort.get()
        };
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            let query = format!("sort={sort_v}");
            match api::albums(&query).await {
                Ok(l) => {
                    srv_total.set(l.total);
                    albums.set(l.items);
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    // 服务端 /api/albums 不认 q → 搜索在客户端过滤（名称 / 艺术家）。
    let filtered = move || {
        let kw = q.get().trim().to_lowercase();
        albums
            .get()
            .into_iter()
            .filter(|a| {
                kw.is_empty()
                    || a.name.to_lowercase().contains(&kw)
                    || a.artist.to_lowercase().contains(&kw)
            })
            .collect::<Vec<_>>()
    };

    // t151：专辑多选 → 批量删除（mode=lib 只出库，不动磁盘文件）。
    let sel_on = RwSignal::new(false);
    let sel = RwSignal::new(std::collections::HashSet::<String>::new());
    let sel_n = Signal::derive(move || sel.get().len());
    let pick = CardPick { on: sel_on, picked: sel };
    let cards = move || {
        filtered()
            .into_iter()
            .map(|a| view! { <AlbumCard album=a pick=pick /> })
            .collect_view()
    };
    // t109：五态判定（错误/离线/空互斥，重试 = 重拉本页）
    let count = Signal::derive(move || filtered().len());
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, count, "没有找到专辑", retry);

    let count_text = move || {
        let total = srv_total.get().max(0) as usize;
        let loaded = albums.get().len();
        if q.get().trim().is_empty() {
            let n = total.max(loaded);
            if n > loaded {
                format!("共 {n} 张 · 已加载 {loaded} 张")
            } else {
                format!("共 {loaded} 张")
            }
        } else {
            format!("匹配 {} 张 · 共 {} 张", count.get(), total.max(loaded))
        }
    };

    view! {
        <div class="ty-page">
            <PageHead title=if recent { "最近添加" } else { "专辑" } />
            <div class="ty-toolbar wb-l-toolbar">
                <div class="ty-search inline wb-l-search">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="搜索专辑 / 歌手…"
                        prop:value=move || q.get()
                        on:input=move |ev| q.set(event_target_value(&ev))
                    />
                </div>
                <Show when=move || !recent fallback=|| ()>
                    <select
                        class="wb-l-select"
                        aria-label="专辑排序"
                        prop:value=move || sort.get()
                        on:change=move |ev| sort.set(event_target_value(&ev))
                    >
                        <option value="name">"按名称"</option>
                        <option value="artist">"按歌手"</option>
                        <option value="recent">"最近添加"</option>
                    </select>
                </Show>
                <span class="wb-l-count">{count_text}</span>
                <div class="ty-actions">
                    <button
                        class="ty-btn ghost"
                        aria-pressed=move || if sel_on.get() { "true" } else { "false" }
                        on:click=move |_| {
                            let next = !sel_on.get_untracked();
                            sel_on.set(next);
                            if !next {
                                sel.set(Default::default());
                            }
                        }
                    >
                        <Icon name="i-check" />
                        {move || if sel_on.get() { "退出多选" } else { "多选" }}
                    </button>
                    <Show when=move || sel_on.get() fallback=|| ()>
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                let ids: std::collections::HashSet<String> =
                                    filtered().into_iter().map(|a| a.id).collect();
                                sel.set(ids);
                            }
                        >
                            "全选本页"
                        </button>
                    </Show>
                    <Show when=move || sel_on.get() && (sel_n.get() > 0) fallback=|| ()>
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                sel.set(Default::default());
                            }
                        >
                            "清空选择"
                        </button>
                    </Show>
                    <Show when=move || sel_on.get() && (sel_n.get() > 0) fallback=|| ()>
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                let picked = sel.get_untracked();
                                let n = picked.len();
                                if n == 0 {
                                    return;
                                }
                                let tracks: i64 = albums
                                    .get_untracked()
                                    .into_iter()
                                    .filter(|a| picked.contains(&a.id))
                                    .map(|a| a.track_count)
                                    .sum();
                                let mut ids: Vec<String> = picked.into_iter().collect();
                                ids.sort();
                                s.confirm(
                                    "批量删除专辑",
                                    &format!(
                                        "将删除 {n} 张专辑下的 {tracks} 首歌曲，文件按「设置 → 存储」里的删除策略处理。"
                                    ),
                                    "删除",
                                    true,
                                    move || {
                                        let ids = ids.clone();
                                        spawn_local(async move {
                                            let mut ok = 0usize;
                                            let mut removed = 0i64;
                                            let mut failed = 0i64;
                                            let mut first_err = String::new();
                                            for id in &ids {
                                                match api::delete_album(id, "").await {
                                                    Ok(v) => {
                                                        let f = v
                                                            .get("failed")
                                                            .and_then(|x| x.as_i64())
                                                            .unwrap_or(0);
                                                        let e = v
                                                            .get("error")
                                                            .and_then(|x| x.as_str())
                                                            .unwrap_or("")
                                                            .to_string();
                                                        failed += f;
                                                        if !e.is_empty() && first_err.is_empty() {
                                                            first_err = e;
                                                        }
                                                        if f > 0 {
                                                            continue;
                                                        }
                                                        ok += 1;
                                                        removed += v
                                                            .get("removed")
                                                            .and_then(|x| x.as_i64())
                                                            .unwrap_or(0);
                                                    }
                                                    Err(e) => {
                                                        if first_err.is_empty() {
                                                            first_err = e;
                                                        }
                                                    }
                                                }
                                            }
                                            sel_on.set(false);
                                            sel.set(Default::default());
                                            if first_err.is_empty() && failed == 0 {
                                                s.toast(&format!(
                                                    "已删除 {ok} 张专辑，移除 {removed} 首歌曲"
                                                ));
                                            } else {
                                                crate::state::toast_err(&format!(
                                                    "删除 {ok} 张专辑、移除 {removed} 首；失败 {failed}：{first_err}"
                                                ));
                                            }
                                            s.reload.update(|n| *n += 1);
                                        });
                                    },
                                );
                            }
                        >
                            {move || format!("删除 {} 张", sel_n.get())}
                        </button>
                    </Show>
                </div>
            </div>
            <StateView state=vs rows=6 />
            <Show when=move || vs.get().is_ready() fallback=|| ()>
                <div class="grid-cards">{cards}</div>
            </Show>
        </div>
    }
}

// ───────────────────────── 艺术家 ─────────────────────────

#[component]
pub fn Artists() -> impl IntoView {
    let s = store();
    let q = RwSignal::new(String::new());
    let sort = RwSignal::new("name".to_string());
    let all = RwSignal::new(Vec::<Artist>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            match library::artists().await {
                Ok(v) => all.set(v),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    // 服务端 artists 列表不分页，过滤与排序都在客户端（名称 / 专辑数 / 曲目数）。
    let filtered = move || {
        let kw = q.get().trim().to_lowercase();
        let mut list: Vec<Artist> = all
            .get()
            .into_iter()
            .filter(|a| kw.is_empty() || a.name.to_lowercase().contains(&kw))
            .collect();
        let by_name = |a: &Artist, b: &Artist| a.name.to_lowercase().cmp(&b.name.to_lowercase());
        match sort.get().as_str() {
            "albums" => list.sort_by(|a, b| {
                b.album_count
                    .cmp(&a.album_count)
                    .then_with(|| b.track_count.cmp(&a.track_count))
                    .then_with(|| by_name(a, b))
            }),
            "tracks" => list.sort_by(|a, b| {
                b.track_count
                    .cmp(&a.track_count)
                    .then_with(|| b.album_count.cmp(&a.album_count))
                    .then_with(|| by_name(a, b))
            }),
            _ => list.sort_by(by_name),
        }
        list
    };

    let count = Signal::derive(move || filtered().len());
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, count, "没有找到歌手", retry);

    let cards = move || {
        filtered()
            .into_iter()
            .map(|a| view! { <ArtistCard artist=a /> })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <PageHead title="歌手" />
            <div class="ty-toolbar wb-l-toolbar">
                <div class="ty-search inline wb-l-search">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="搜索歌手…"
                        prop:value=move || q.get()
                        on:input=move |ev| q.set(event_target_value(&ev))
                    />
                </div>
                <select
                    class="wb-l-select"
                    aria-label="歌手排序"
                    prop:value=move || sort.get()
                    on:change=move |ev| sort.set(event_target_value(&ev))
                >
                    <option value="name">"按名称"</option>
                    <option value="albums">"按专辑数"</option>
                    <option value="tracks">"按歌曲数"</option>
                </select>
                <span class="wb-l-count">
                    {move || {
                        let total = all.get().len();
                        if q.get().trim().is_empty() {
                            format!("共 {total} 位")
                        } else {
                            format!("匹配 {} 位 · 共 {total} 位", count.get())
                        }
                    }}
                </span>
            </div>
            <StateView state=vs rows=6 />
            <Show when=move || vs.get().is_ready() fallback=|| ()>
                <div class="grid-cards">{cards}</div>
            </Show>
        </div>
    }
}

// ───────────────────────── 风格 ─────────────────────────

#[component]
pub fn Genres() -> impl IntoView {
    let s = store();
    let albums = RwSignal::new(Vec::<Album>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            match library::albums("").await {
                Ok(v) => albums.set(v),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let pairs = move || {
        let mut out: Vec<(String, usize)> = Vec::new();
        for a in albums.get() {
            let g = a.genre.trim().to_string();
            if g.is_empty() {
                continue;
            }
            match out.iter_mut().find(|(k, _)| *k == g) {
                Some((_, n)) => *n += 1,
                None => out.push((g, 1)),
            }
        }
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out
    };

    let count = Signal::derive(move || pairs().len());
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, count, "曲库还没有风格信息", retry);

    let genres = move || {
        pairs()
            .into_iter()
            .map(|(g, n)| {
                let href = format!("#/tracks?genre={}", enc(&g));
                let g_title = g.clone();
                view! {
                    <a class="wb-l-genre" href=href title=g_title>
                        <Icon name="i-genre" />
                        <span class="wb-l-genre-name">{g}</span>
                        <span class="wb-l-genre-n">{format!("{n} 张")}</span>
                    </a>
                }
            })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <PageHead title="风格" sub="按专辑风格聚合" />
            <StateView state=vs rows=6 />
            <Show when=move || vs.get().is_ready() fallback=|| ()>
                <div class="wb-l-genres">{genres}</div>
            </Show>
        </div>
    }
}

// ───────────────────────── 曲目 ─────────────────────────

#[component]
pub fn Tracks() -> impl IntoView {
    let s = store();
    let q = RwSignal::new(String::new());
    // 服务端 /api/tracks 支持 sort=default|title|recent|album|artist|duration。
    let sort = RwSignal::new("default".to_string());
    let page = RwSignal::new(1usize);
    // 分页默认 30 条/页（跟随设置），分页条内可在 10/30/50 之间切换。
    let page_size = RwSignal::new(prefs::page_size().max(1));
    let req_gen = RwSignal::new(0u64);
    let tracks = RwSignal::new(Vec::<Track>::new());
    // t112：「共 N 条」取服务端 total（/api/tracks → {items,total}）
    let srv_total = RwSignal::new(0i64);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    Effect::new(move |_| {
        let _ = s.reload.get();
        let kw = q.get();
        let sort_v = sort.get();
        let my = req_gen.get_untracked().wrapping_add(1);
        req_gen.set(my);
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            // 搜索框连续输入时合并请求：150ms 内的后一次输入会取代前一次。
            if !kw.trim().is_empty() {
                gloo_timers::future::TimeoutFuture::new(150).await;
            }
            if req_gen.get_untracked() != my {
                return;
            }
            let mut parts: Vec<String> = Vec::new();
            let kw = kw.trim();
            if !kw.is_empty() {
                parts.push(format!("q={}", enc(kw)));
            }
            if sort_v != "default" {
                parts.push(format!("sort={sort_v}"));
            }
            let query = parts.join("&");
            match api::tracks(&query).await {
                Ok(l) => {
                    if req_gen.get_untracked() != my {
                        return;
                    }
                    srv_total.set(l.total);
                    tracks.set(l.items);
                }
                Err(e) => {
                    if req_gen.get_untracked() != my {
                        return;
                    }
                    err.set(e);
                }
            }
            loading.set(false);
        });
    });

    let shown = RwSignal::new(Vec::<Track>::new());
    Effect::new(move |_| {
        let all = tracks.get();
        let per = page_size.get().max(1);
        let pages = ((all.len() + per - 1) / per).max(1);
        let p = page.get().clamp(1, pages);
        // 删歌 / 换每页条数后当前页可能越界：把 page 收回有效范围，
        // 避免分页条显示「第 1 页」而 page 信号仍停在旧页。
        if p != page.get_untracked() {
            page.set(p);
        }
        let start = (p - 1) * per;
        let end = (start + per).min(all.len());
        shown.set(all[start..end].to_vec());
    });

    let total = Signal::derive(move || tracks.get().len());
    // t109：加载/错误/离线/空 走互斥的 StateView，重试 = 重新触发本页 Effect
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, total, "没有歌曲", retry);

    // t110：多选 → 刮削。选中结果通过 hash query（`#/scrape?ids=a,b,c`）交给刮削页，
    // 沿用那边自己的 POST /api/scrape；这里不另造请求，也不引全局共享状态。
    let sel_on = RwSignal::new(false);
    let sel = RwSignal::new(std::collections::HashSet::<String>::new());
    let sel_n = Signal::derive(move || sel.get().len());
    let pick_ctl = PickCtl { on: sel_on, picked: sel };

    view! {
        <div class="ty-page">
            <PageHead title="歌曲" />
            <div class="ty-toolbar wb-l-toolbar">
                <div class="ty-search inline wb-l-search">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="搜索歌曲 / 歌手 / 专辑…"
                        prop:value=move || q.get()
                        on:input=move |ev| {
                            page.set(1);
                            q.set(event_target_value(&ev));
                        }
                    />
                </div>
                <select
                    class="wb-l-select"
                    aria-label="歌曲排序"
                    prop:value=move || sort.get()
                    on:change=move |ev| {
                        page.set(1);
                        sort.set(event_target_value(&ev));
                    }
                >
                    <option value="default">"默认顺序"</option>
                    <option value="title">"按标题"</option>
                    <option value="artist">"按歌手"</option>
                    <option value="album">"按专辑"</option>
                    <option value="duration">"按时长"</option>
                    <option value="recent">"最近添加"</option>
                </select>
                <button class="ty-btn ghost" on:click=move |_| library::rescan(s, false)>
                    <Icon name="i-sparkle" />
                    "重新扫描"
                </button>
                <span class="wb-l-count">
                    {move || {
                        let n = srv_total.get();
                        let m = tracks.get().len() as i64;
                        if n > m {
                            format!("共 {n} 条 · 已加载 {m} 条")
                        } else {
                            format!("共 {m} 条")
                        }
                    }}
                </span>
                <div class="ty-actions">
                    <button
                        class="ty-btn ghost"
                        aria-pressed=move || if sel_on.get() { "true" } else { "false" }
                        on:click=move |_| {
                            let next = !sel_on.get_untracked();
                            sel_on.set(next);
                            if !next {
                                sel.set(Default::default());
                            }
                        }
                    >
                        <Icon name="i-check" />
                        {move || if sel_on.get() { "退出多选" } else { "多选" }}
                    </button>
                    <Show when=move || sel_on.get() fallback=|| ()>
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                let ids: std::collections::HashSet<String> =
                                    shown.get_untracked().into_iter().map(|t| t.id).collect();
                                sel.set(ids);
                            }
                        >
                            "全选本页"
                        </button>
                    </Show>
                    <Show when=move || sel_on.get() && (sel_n.get() > 0) fallback=|| ()>
                        <button
                            class="ty-btn"
                            on:click=move |_| {
                                let mut ids: Vec<String> = sel.get_untracked().into_iter().collect();
                                ids.sort();
                                if ids.is_empty() {
                                    return;
                                }
                                sel_on.set(false);
                                sel.set(Default::default());
                                navigate(&format!("#/scrape?ids={}", ids.join(",")));
                            }
                        >
                            {move || format!("刮削 {} 首", sel_n.get())}
                        </button>
                    </Show>
                    <Show when=move || sel_on.get() && (sel_n.get() > 0) fallback=|| ()>
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                let mut ids: Vec<String> = sel.get_untracked().into_iter().collect();
                                ids.sort();
                                let n = ids.len();
                                if n == 0 {
                                    return;
                                }
                                s.confirm(
                                    "批量删除歌曲",
                                    &format!(
                                        "将删除 {n} 首歌曲，文件按「设置 → 存储」里的删除策略处理。"
                                    ),
                                    "删除",
                                    true,
                                    move || {
                                        let ids = ids.clone();
                                        spawn_local(async move {
                                            match api::delete_tracks(&ids, "").await {
                                                Ok(v) => {
                                                    let removed = v
                                                        .get("removed")
                                                        .and_then(|x| x.as_i64())
                                                        .unwrap_or(0);
                                                    let failed = v
                                                        .get("failed")
                                                        .and_then(|x| x.as_i64())
                                                        .unwrap_or(0);
                                                    let msg = v
                                                        .get("error")
                                                        .and_then(|x| x.as_str())
                                                        .unwrap_or("")
                                                        .to_string();
                                                    if failed > 0 || removed == 0 {
                                                        crate::state::toast_err(&format!(
                                                            "已移除 {removed} 首，{failed} 首失败：{msg}"
                                                        ));
                                                    } else {
                                                        s.toast(&format!("已删除 {removed} 首"));
                                                    }
                                                }
                                                Err(e) => crate::state::toast_err(&e),
                                            }
                                            sel_on.set(false);
                                            sel.set(Default::default());
                                            s.reload.update(|n| *n += 1);
                                        });
                                    },
                                );
                            }
                        >
                            {move || format!("删除 {} 条", sel_n.get())}
                        </button>
                    </Show>
                </div>
            </div>
            <StateView state=vs rows=8 />
            <Show when=move || vs.get().is_ready() fallback=|| ()>
                <TrackTable
                    tracks=shown
                    removable=true
                    remove_label="删除"
                    pick=Some(pick_ctl)
                    empty_hint="曲库还是空的：到「设置」里添加曲库目录，再回来点「重新扫描」"
                />
                <Pager page=page total=total per=page_size />
            </Show>
        </div>
    }
}

// ───────────────────────── 收藏 ─────────────────────────

#[component]
pub fn Favorites() -> impl IntoView {
    let s = store();
    let tracks = RwSignal::new(Vec::<Track>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    // 请求代次：reload 连发时只采纳最新一次结果，避免慢响应把列表盖回旧值。
    let req_gen = RwSignal::new(0u64);

    Effect::new(move |_| {
        let _ = s.reload.get();
        let my = req_gen.get_untracked().wrapping_add(1);
        req_gen.set(my);
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            let r = library::favorites().await;
            if req_gen.get_untracked() != my {
                return;
            }
            match r {
                Ok(v) => tracks.set(v),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let count = Signal::derive(move || tracks.get().len());
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, count, "还没有收藏的歌曲", retry);

    view! {
        <div class="ty-page">
            <PageHead title="收藏" />
            <div class="ty-toolbar wb-l-toolbar">
                <span class="wb-l-count">
                    {move || {
                        if loading.get() {
                            String::new()
                        } else {
                            format!("共 {} 首", tracks.get().len())
                        }
                    }}
                </span>
            </div>
            <StateView state=vs rows=8 />
            <Show when=move || vs.get().is_ready() fallback=|| ()>
                <TrackTable tracks=tracks />
            </Show>
        </div>
    }
}

// ───────────────────────── 历史 ─────────────────────────

#[component]
pub fn History() -> impl IntoView {
    let s = store();
    let tracks = RwSignal::new(Vec::<Track>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    // 请求代次：切歌（history_rev）与 reload 连发时只采纳最新一次结果。
    let req_gen = RwSignal::new(0u64);

    Effect::new(move |_| {
        let _ = s.reload.get();
        let _ = s.history_rev.get();
        let my = req_gen.get_untracked().wrapping_add(1);
        req_gen.set(my);
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            let r = library::history(200).await;
            if req_gen.get_untracked() != my {
                return;
            }
            match r {
                Ok(v) => tracks.set(v),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let count = Signal::derive(move || tracks.get().len());
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, count, "还没有播放记录", retry);

    view! {
        // 反馈第 6 项：最近播放页专用作用域（.wb-hist-page）——只有这一页的紧凑表
        // 面板是 85% 透明并横向贴边，样式见 wb-tables.css 第 4 节，不影响首页 / 下载页。
        <div class="ty-page wb-hist-page">
            <PageHead title="最近播放" />
            <div class="ty-toolbar wb-l-toolbar">
                <span class="wb-l-count">
                    {move || {
                        if loading.get() {
                            String::new()
                        } else {
                            format!("最近 {} 首", tracks.get().len())
                        }
                    }}
                </span>
            </div>
            <StateView state=vs rows=8 />
            <Show when=move || vs.get().is_ready() fallback=|| ()>
                // 与首页「最近播放 / 继续听」同一张紧凑表（曲名含封面/格式/来源 chip、歌手、专辑、时长）
                <CompactTrackTable tracks=tracks label="最近播放" />
            </Show>
        </div>
    }
}

// ───────────────────────── 文件夹 ─────────────────────────

#[component]
pub fn Folders(
    #[prop(into, default = String::new())] root: String,
    #[prop(into, default = String::new())] path: String,
) -> impl IntoView {
    let s = store();
    let roots = RwSignal::new(Vec::<RootItem>::new());
    let cur = RwSignal::new(Option::<FolderResp>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let root_sv = StoredValue::new(root.clone());
    let path_sv = StoredValue::new(path.clone());
    // 请求代次：快速切目录 / reload 连发时只采纳最新一次（roots + folders 两次请求都受它保护）。
    let req_gen = RwSignal::new(0u64);

    Effect::new(move |_| {
        let _ = s.reload.get();
        let my = req_gen.get_untracked().wrapping_add(1);
        req_gen.set(my);
        loading.set(true);
        err.set(String::new());
        let root = root_sv.get_value();
        let path = path_sv.get_value();
        spawn_local(async move {
            let r = api::roots().await;
            if req_gen.get_untracked() != my {
                return;
            }
            match r {
                Ok(v) => roots.set(v.items),
                Err(e) => err.set(e),
            }
            let r = api::folders(&root, &path).await;
            if req_gen.get_untracked() != my {
                return;
            }
            match r {
                Ok(v) => cur.set(Some(v)),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    // 注意：这两个闭包会被放进 `<Show>` 的子闭包里反复调用（需要 `Fn`），
    // 所以只捕获 Copy 的 `StoredValue` / `RwSignal`，让闭包本身也是 Copy。
    let root_sel = move || {
        let root = root_sv.get_value();
        let path = path_sv.get_value();
        roots
            .get()
            .into_iter()
            .map(|r| {
                let active = r.path == root;
                let href = format!("#/folders?root={}", enc(&r.path));
                let p = path.clone();
                view! {
                    <a class="ty-chip" class:active=active href=href title=p>
                        <Icon name="i-folder" />
                        <span>{r.path.clone()}</span>
                        <em>{r.track_count}</em>
                    </a>
                }
            })
            .collect_view()
    };

    let dirs = move || {
        let root = root_sv.get_value();
        cur.get()
            .map(|f| {
                f.dirs
                    .into_iter()
                    .map(|d| {
                        let href = format!(
                            "#/folders?root={}&path={}",
                            enc(&root),
                            enc(&d.path)
                        );
                        let title = d.path.clone();
                        view! {
                            <a class="wb-l-row" href=href title=title>
                                <span class="wb-l-cell wb-l-cell-main">
                                    <Icon name="i-folder" />
                                    <span class="wb-l-ell">{d.name}</span>
                                </span>
                                <span class="wb-l-cell wb-l-cell-num">
                                    {format!("{} 首", d.tracks)}
                                </span>
                            </a>
                        }
                    })
                    .collect_view()
            })
            .unwrap_or_default()
    };

    let tracks = RwSignal::new(Vec::<Track>::new());
    Effect::new(move |_| {
        let f = cur.get();
        tracks.set(f.map(|f| f.tracks).unwrap_or_default());
    });

    let up = {
        let root = root.clone();
        let path = path.clone();
        Memo::new(move |_| {
            if path.is_empty() {
                None
            } else {
                let p = path
                    .rsplit_once('/')
                    .map(|(a, _)| a.to_string())
                    .unwrap_or_default();
                Some(format!("#/folders?root={}&path={}", enc(&root), enc(&p)))
            }
        })
    };
    let has_dirs = Signal::derive(move || cur.get().map(|f| !f.dirs.is_empty()).unwrap_or(false));
    let count = Signal::derive(move || {
        cur.get()
            .map(|f| f.dirs.len() + f.tracks.len())
            .unwrap_or(0)
    });
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, count, "这个目录下没有歌曲", retry);
    let path_text = path.clone();
    let path_title = path.clone();

    view! {
        <div class="ty-page">
            <PageHead title="文件夹" sub="按磁盘目录浏览" />
            <div class="wb-l-rootbar">{root_sel}</div>
            <div class="wb-l-crumbbar">
                <Show when=move || up.get().is_some() fallback=|| ()>
                    <a class="wb-l-crumb-up" href=move || up.get().unwrap_or_default()>
                        <Icon name="i-arrow-up" />
                        <span>"上一级"</span>
                    </a>
                </Show>
                <span class="wb-l-path" title=move || path_title.clone()>
                    {move || {
                        if path_text.is_empty() {
                            "全部曲库".to_string()
                        } else {
                            path_text.clone()
                        }
                    }}
                </span>
                <button
                    class="ty-btn ghost"
                    on:click=move |_| navigate("#/settings/storage")
                >
                    <Icon name="i-settings" />
                    "管理曲库根"
                </button>
            </div>
            <StateView state=vs rows=4 />
            <Show when=move || vs.get().is_ready() fallback=|| ()>
                <Show when=move || has_dirs.get() fallback=|| ()>
                    <div class="wb-l-rows wb-l-dir" style="--wb-cols:minmax(0,1fr) auto">
                        {dirs}
                    </div>
                </Show>
                <Show when=move || !tracks.get().is_empty() fallback=|| ()>
                    <TrackTable tracks=tracks />
                </Show>
            </Show>
        </div>
    }
}
