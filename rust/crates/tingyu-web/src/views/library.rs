//! 库视图：专辑 / 艺术家 / 风格 / 曲目 / 收藏 / 历史 / 文件夹。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, Album, Artist, FolderResp, RootItem, Track};
use crate::components::cards::{AlbumCard, ArtistCard, CardPick};
use crate::components::icons::Icon;
use crate::components::pager::Pager;
use crate::components::state_view::{self, StateView};
use crate::components::tracklist::TrackTable;
use crate::logic::library;
use crate::state::store;
use crate::util::{enc, navigate};
use crate::views::{Empty, ErrLine, PageHead, Spinner};

// ───────────────────────── 专辑 ─────────────────────────

#[component]
pub fn Albums(#[prop(default = false)] recent: bool) -> impl IntoView {
    let s = store();
    let q = RwSignal::new(String::new());
    let albums = RwSignal::new(Vec::<Album>::new());
    // t112：服务端 /api/albums 返回 {items,total}，「共 N 张」要用 total，
    // 不能拿本页条数冒充（客户端没有分页裁剪时两者相等，但语义不同）。
    let srv_total = RwSignal::new(0i64);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    Effect::new(move |_| {
        let _ = s.reload.get();
        let query = q.get();
        loading.set(true);
        spawn_local(async move {
            // 「最近添加」= 固定 sort=recent，再叠用户输入的其他条件（若为空则只有 sort）
            let query = if recent {
                let q = query.trim();
                if q.is_empty() {
                    "?sort=recent".to_string()
                } else {
                    format!("?sort=recent&{q}")
                }
            } else {
                let q = query.trim();
                if q.is_empty() {
                    String::new()
                } else if q.starts_with('?') {
                    q.to_string()
                } else {
                    format!("?{q}")
                }
            };
            match api::albums(query.trim()).await {
                Ok(l) => {
                    srv_total.set(l.total);
                    albums.set(l.items);
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    // t151：专辑多选 → 批量删除（mode=lib 只出库，不动磁盘文件）。
    let sel_on = RwSignal::new(false);
    let sel = RwSignal::new(std::collections::HashSet::<String>::new());
    let sel_n = Signal::derive(move || sel.get().len());
    let pick = CardPick { on: sel_on, picked: sel };
    let cards = move || {
        albums
            .get()
            .into_iter()
            .map(|a| view! { <AlbumCard album=a pick=pick /> })
            .collect_view()
    };
    // t109：与曲目页同一套五态判定（错误/离线/空互斥，重试 = 重拉本页）
    let count = Signal::derive(move || albums.get().len());
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, count, "没有找到专辑", retry);

    view! {
        <div class="ty-page">
            <PageHead title=if recent { "最近添加" } else { "专辑" } />
            <div class="ty-toolbar">
                <div class="ty-search inline">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="搜索专辑…"
                        prop:value=move || q.get()
                        on:input=move |ev| q.set(event_target_value(&ev))
                    />
                </div>
                <span class="dim">
                    {move || {
                        let n = srv_total.get();
                        let m = albums.get().len();
                        if n > 0 { format!("共 {n} 张 · 已加载 {m} 张") } else { format!("已加载 {m} 张") }
                    }}
                </span>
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
                                albums.get_untracked().into_iter().map(|a| a.id).collect();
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
                                    "将删除 {n} 张专辑下的 {tracks} 首曲目，文件按「设置 → 存储」里的删除策略处理。"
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
                                                "已删除 {ok} 张专辑，移除 {removed} 首曲目"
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
    let all = RwSignal::new(Vec::<Artist>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        spawn_local(async move {
            match library::artists().await {
                Ok(v) => all.set(v),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let cards = move || {
        let kw = q.get().to_lowercase();
        all.get()
            .into_iter()
            .filter(|a| kw.is_empty() || a.name.to_lowercase().contains(&kw))
            .map(|a| view! { <ArtistCard artist=a /> })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <PageHead title="艺术家" />
            <div class="ty-toolbar">
                <div class="ty-search inline">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="搜索艺术家…"
                        prop:value=move || q.get()
                        on:input=move |ev| q.set(event_target_value(&ev))
                    />
                </div>
                <span class="dim">{move || format!("共 {} 位", all.get().len())}</span>
            </div>
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show
                when=move || !all.get().is_empty()
                fallback=|| view! { <Empty text="没有找到艺术家" /> }
            >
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
        spawn_local(async move {
            match library::albums("").await {
                Ok(v) => albums.set(v),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let genres = move || {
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
        out.sort_by(|a, b| b.1.cmp(&a.1));
        out.into_iter()
            .map(|(g, n)| {
                let href = format!("#/tracks?genre={}", enc(&g));
                view! {
                    <a class="ty-chip" href=href>
                        <Icon name="i-genre" />
                        <span>{g}</span>
                        <em>{n}</em>
                    </a>
                }
            })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <PageHead title="风格" sub="按专辑风格聚合" />
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show
                when=move || !albums.get().is_empty()
                fallback=|| view! { <Empty text="曲库还没有风格信息" /> }
            >
                <div class="ty-chips">{genres}</div>
            </Show>
        </div>
    }
}

// ───────────────────────── 曲目 ─────────────────────────

#[component]
pub fn Tracks() -> impl IntoView {
    let s = store();
    let q = RwSignal::new(String::new());
    let page = RwSignal::new(0usize);
    let tracks = RwSignal::new(Vec::<Track>::new());
    // t112：「共 N 条」取服务端 total（/api/tracks → {items,total}）
    let srv_total = RwSignal::new(0i64);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    Effect::new(move |_| {
        let _ = s.reload.get();
        let query = q.get();
        loading.set(true);
        spawn_local(async move {
            match api::tracks(query.trim()).await {
                Ok(l) => {
                    srv_total.set(l.total);
                    tracks.set(l.items);
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let shown = RwSignal::new(Vec::<Track>::new());
    Effect::new(move |_| {
        let all = tracks.get();
        let per = 100usize;
        let p = page.get();
        let start = (p * per).min(all.len());
        let end = (start + per).min(all.len());
        shown.set(all[start..end].to_vec());
    });

    let total = Signal::derive(move || tracks.get().len());
    // t109：加载/错误/离线/空 走互斥的 StateView，重试 = 重新触发本页 Effect
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, total, "没有曲目", retry);

    // t110：多选 → 刮削。选中结果通过 hash query（`#/scrape?ids=a,b,c`）交给刮削页，
    // 沿用那边自己的 POST /api/scrape；这里不另造请求，也不引全局共享状态。
    let sel_on = RwSignal::new(false);
    let sel = RwSignal::new(std::collections::HashSet::<String>::new());
    let sel_n = Signal::derive(move || sel.get().len());
    let pick_ctl = crate::components::tracklist::PickCtl { on: sel_on, picked: sel };

    view! {
        <div class="ty-page">
            <PageHead title="曲目" />
            <div class="ty-toolbar">
                <div class="ty-search inline">
                    <Icon name="i-search" />
                    <input
                        type="search"
                        placeholder="搜索曲目 / 艺术家 / 专辑…"
                        prop:value=move || q.get()
                        on:input=move |ev| {
                            page.set(0);
                            q.set(event_target_value(&ev));
                        }
                    />
                </div>
                <button class="ty-btn ghost" on:click=move |_| library::rescan(s, false)>
                    <Icon name="i-sparkle" />
                    "重新扫描"
                </button>
                <span class="dim small">
                    {move || {
                        let n = srv_total.get();
                        let m = tracks.get().len();
                        if n > 0 {
                            format!("共 {n} 条 · 已加载 {m} 条")
                        } else {
                            format!("已加载 {m} 条")
                        }
                    }}
                </span>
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
                                "批量删除曲目",
                                &format!(
                                    "将删除 {n} 首曲目，文件按「设置 → 存储」里的删除策略处理。"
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
            <StateView state=vs rows=8 />
            <Show when=move || vs.get().is_ready() fallback=|| ()>
                <TrackTable
                    tracks=shown
                    removable=true
                    remove_label="删除"
                    pick=Some(pick_ctl)
                    empty_hint="曲库还是空的：到「设置」里添加曲库目录，再回来点「重新扫描」"
                />
                <Pager page=page total=total per=100 />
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

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        spawn_local(async move {
            match library::favorites().await {
                Ok(v) => tracks.set(v),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    view! {
        <div class="ty-page">
            <PageHead title="收藏" />
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show
                when=move || !tracks.get().is_empty()
                fallback=|| view! { <Empty text="还没有收藏的曲目" /> }
            >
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

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        spawn_local(async move {
            match library::history(200).await {
                Ok(v) => tracks.set(v),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    view! {
        <div class="ty-page">
            <PageHead title="最近播放" />
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show
                when=move || !tracks.get().is_empty()
                fallback=|| view! { <Empty text="还没有播放记录" /> }
            >
                <TrackTable tracks=tracks />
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

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        let root = root_sv.get_value();
        let path = path_sv.get_value();
        spawn_local(async move {
            match api::roots().await {
                Ok(v) => roots.set(v.items),
                Err(e) => err.set(e),
            }
            match api::folders(&root, &path).await {
                Ok(v) => cur.set(Some(v)),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let root_sel = {
        let root = root.clone();
        let path = path.clone();
        move || {
            let path = path.clone();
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
        }
    };

    let dirs = {
        let root = root.clone();
        move || {
            let root = root.clone();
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
                            view! {
                                <a class="ty-row" href=href>
                                    <Icon name="i-folder" />
                                    <span class="name">{d.name}</span>
                                    <span class="dim">{format!("{} 首", d.tracks)}</span>
                                </a>
                            }
                        })
                        .collect_view()
                })
                .unwrap_or_default()
        }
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

    view! {
        <div class="ty-page">
            <PageHead title="文件夹" sub="按磁盘目录浏览" />
            <div class="ty-chips">{root_sel}</div>
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <div class="ty-crumbs">
                <Show when=move || up.get().is_some() fallback=|| ()>
                    <a class="link" href=move || up.get().unwrap_or_default()>
                        <Icon name="i-arrow-up" />
                        "上一级"
                    </a>
                </Show>
                <span class="dim">{move || path.clone()}</span>
                <button
                    class="ty-btn ghost"
                    on:click=move |_| navigate("#/settings/storage")
                >
                    <Icon name="i-settings" />
                    "管理曲库根"
                </button>
            </div>
            <div class="ty-dirlist">{dirs}</div>
            <Show
                when=move || !tracks.get().is_empty()
                fallback=|| view! { <Empty text="这个目录下没有曲目" /> }
            >
                <TrackTable tracks=tracks />
            </Show>
        </div>
    }
}
