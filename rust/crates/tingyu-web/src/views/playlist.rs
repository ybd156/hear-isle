//! 歌单详情页：紧凑头部（封面 + 元数据 + 操作）+ 分页曲目表。

use std::cell::RefCell;
use std::collections::HashMap;

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{PlaylistDetail, Track};
use crate::components::cards::tags_of;
use crate::components::icons::{BrandDot, Icon};
use crate::components::pager::Pager;
use crate::components::state_view::{self, SkeletonKind, StateView};
use crate::components::tracklist::TrackTable;
use crate::logic::{library, playlists};
use crate::state::store;
use crate::util::{fmt_dur, img_src};
use crate::views::Empty;

thread_local! {
    /// 歌单详情缓存：key = 歌单 id，value = (s.reload 代次, 详情)。
    /// 离开再回到歌单页（组件重挂）且代次未变时直接用缓存，不再无条件重拉；
    /// 重命名 / 增删曲目 / 删除歌单会 bump `s.reload`，代次不符自然失效。
    static CACHE: RefCell<HashMap<String, (u32, PlaylistDetail)>> = RefCell::new(HashMap::new());
}

#[component]
pub fn PlaylistPage(#[prop(into)] id: String) -> impl IntoView {
    let s = store();
    let detail = RwSignal::new(Option::<PlaylistDetail>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let tracks = RwSignal::new(Vec::new());
    let page = RwSignal::new(1usize);
    // 每页条数：默认 30，可在 10/30/50 之间切换；服务端一个歌单可能有几百首，
    // 一次性 `<TrackTable>` 全渲染会卡住主线程，所以详情页只渲染当前页。
    let per = RwSignal::new(crate::prefs::page_size().max(1));
    let id_sv = StoredValue::new(id.clone());
    let id_play = StoredValue::new(id.clone());
    let id_ren = StoredValue::new(id.clone());
    let id_del = StoredValue::new(id.clone());
    let id_pl = StoredValue::new(id.clone());
    let id_share = StoredValue::new(id.clone());
    // 「全部下载」：是否正在提交 / 已处理条数 / 本次总条数（进度直接写在按钮文案上）。
    let dl_busy = RwSignal::new(false);
    let dl_done = RwSignal::new(0usize);
    let dl_total = RwSignal::new(0usize);

    // `TrackTable` 收的是 `RwSignal<Vec<Track>>`，所以当前页的曲目放在 `shown` 里。
    //
    // 以前 `shown` 只靠一个 Effect 从 `tracks` 派生：数据到达后 `TrackTable` 先以
    // 「空表」挂载，下一拍 Effect 才把行填进去 —— 中间那一帧表头下先露出空态文案，
    // 紧接着整张表长出来（加载解析时页面再跳一下）。现在数据到达的同一段同步代码里
    // 先把 `shown` 写好再发布 `tracks`，`TrackTable` 一挂载就是有行的；
    // `view_key` 记下这次写入对应的 (page, per)，翻页 Effect 只在两者真的变了才重写。
    let shown = RwSignal::new(Vec::new());
    let view_key = StoredValue::new((0usize, 0usize));
    let apply_page = move |all: &[Track]| {
        let ps = per.get_untracked().max(1);
        let pg = page.get_untracked().max(1);
        let start = (pg - 1) * ps;
        view_key.set_value((pg, ps));
        shown.set(all.iter().skip(start).take(ps).cloned().collect::<Vec<_>>());
    };
    let apply_tracks = move |list: Vec<Track>| {
        // 先按新数据把页码收进合法范围、把当前页写好，再发布 `tracks`。
        let ps = per.get_untracked().max(1);
        let max = ((list.len() + ps - 1) / ps).max(1);
        if page.get_untracked() > max {
            page.set(max);
        }
        apply_page(&list);
        tracks.set(list);
    };

    Effect::new(move |_| {
        let gen = s.reload.get();
        let id = id_sv.get_value();
        let cached = CACHE.with(|c| {
            c.borrow()
                .get(&id)
                .filter(|(g, _)| *g == gen)
                .map(|(_, d)| d.clone())
        });
        if let Some(v) = cached {
            err.set(String::new());
            apply_tracks(v.tracks.clone());
            detail.set(Some(v));
            loading.set(false);
            return;
        }
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            match library::playlist(&id).await {
                Ok(v) => {
                    CACHE.with(|c| {
                        let mut m = c.borrow_mut();
                        // 只留当前代次的条目，避免歌单删改后旧代次越攒越多。
                        m.retain(|_, (g, _)| *g == gen);
                        m.insert(id.clone(), (gen, v.clone()));
                    });
                    err.set(String::new());
                    apply_tracks(v.tracks.clone());
                    detail.set(Some(v));
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let has_detail = move || detail.get().is_some();
    let name = move || {
        detail
            .get()
            .map(|d| d.playlist.name)
            .unwrap_or_else(|| "歌单".into())
    };
    // 元数据行：曲目数 ·（超过一页时注明每页条数）· 总时长。
    let meta = move || {
        let per_now = per.get().max(1);
        detail
            .get()
            .map(|d| {
                let n = d.tracks.len();
                let dur: f64 = d.tracks.iter().map(|t| t.duration.max(0) as f64).sum();
                if n > per_now {
                    format!("{n} 首 · 每页 {per_now} 首 · {}", fmt_dur(dur))
                } else {
                    format!("{n} 首 · {}", fmt_dur(dur))
                }
            })
            .unwrap_or_default()
    };
    // 流派标签：服务端每个 Track 自带 `genre`，这里就地统计出现最多的 3 个。
    // 不额外打接口 —— 歌单详情已经把全部曲目拉回来了。
    let genre_tags = Signal::derive(move || {
        let mut m: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for t in tracks.get() {
            // 服务端偶发给 "Pop;Rock" 这种多值，只取第一个当主标签。
            let g = t.genre.split(';').next().unwrap_or("").trim().to_string();
            if !g.is_empty() {
                *m.entry(g).or_default() += 1;
            }
        }
        let mut v: Vec<(String, usize)> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v.into_iter().take(3).collect::<Vec<_>>()
    });
    // 曲目没有流派时退回歌单备注里的 hashtag —— 自己建的歌单基本都没 genre。
    let comment_tags = Signal::derive(move || {
        detail
            .get()
            .map(|d| tags_of(&d.playlist.comment))
            .unwrap_or_default()
    });
    let tags = Signal::derive(move || {
        let g = genre_tags.get();
        if g.is_empty() {
            comment_tags
                .get()
                .into_iter()
                .map(|t| (t, 0usize))
                .collect::<Vec<_>>()
        } else {
            g
        }
    });
    let total = Signal::derive(move || tracks.get().len());
    // 在线曲目数 = 虚拟曲目（有在线源、尚无本地文件）且带在线 id 的条数。
    // 歌单里没有在线曲目时整个「全部下载」按钮都不出现。
    let online_count = Signal::derive(move || {
        tracks
            .get()
            .iter()
            .filter(|t| t.is_virtual() && !t.online_id.trim().is_empty())
            .count()
    });
    let dl_label = move || {
        if dl_busy.get() {
            format!("加入中 {}/{}", dl_done.get(), dl_total.get())
        } else {
            "全部下载".to_string()
        }
    };
    // 翻页 / 改每页条数时重算当前页。数据到达那一路已经在 `apply_tracks` 里同步写过
    // `shown`（`view_key` 就是那次写入的 (page, per)），这里只在页码或每页条数真的
    // 变了才重写，避免同一份数据被写两遍、整张表被重建一次。
    Effect::new(move |_| {
        let ps = per.get().max(1);
        let pg = page.get().max(1);
        if view_key.get_value() == (pg, ps) {
            return;
        }
        let _ = tracks.get();
        apply_page(&tracks.get_untracked());
    });
    // 换歌单 / 重新加载后曲目变少时，页码可能超出范围，回到第一页。
    Effect::new(move |_| {
        let n = tracks.get().len();
        let ps = per.get().max(1);
        let max = ((n + ps - 1) / ps).max(1);
        if page.get_untracked() > max {
            page.set(max);
        }
    });
    let cover = move || {
        detail
            .get()
            .map(|d| img_src(&d.cover))
            .unwrap_or_default()
    };

    // 五态：详情是否拿到（0/1）。首屏加载走骨架，错误态带重试；顶部「返回歌单」常驻。
    let has_sig = Signal::derive(move || if has_detail() { 1 } else { 0 });
    let retry = Callback::new(move |_| s.reload.update(|n| *n += 1));
    let vs = state_view::derive_state(loading, err, has_sig, "没有找到这个歌单", retry);

    view! {
        <div class="ty-page">
            <div class="wb-l-crumbs">
                <a class="wb-l-back" href="#/playlists" aria-label="返回歌单列表">
                    <Icon name="i-arrow-left" />
                    <span>"歌单"</span>
                </a>
            </div>
            <StateView state=vs rows=8 skeleton=SkeletonKind::Detail />
            <Show when=move || has_detail() fallback=|| ()>
                <header class="wb-l-hero">
                    <div class="wb-l-hero-cover">
                        <Show
                            when=move || !cover().is_empty()
                            fallback=move || view! { <BrandDot /> }
                        >
                            <img src=cover alt="" />
                        </Show>
                    </div>
                    <div class="wb-l-hero-body">
                        <p class="wb-l-eyebrow">"歌单"</p>
                        <h1>{name}</h1>
                        <p class="wb-l-meta">{meta}</p>
                        <Show when=move || !tags.get().is_empty() fallback=|| ()>
                            <div class="wb-l-hero-tags">
                                <For each=move || tags.get() key=|(g, _)| g.clone() let:item>
                                    <span class="ty-chip">{item.0.clone()}</span>
                                </For>
                            </div>
                        </Show>
                        <div class="wb-l-hero-actions">
                            <button
                                class="ty-btn primary"
                                on:click=move |_| library::play_playlist(s, id_play.get_value())
                            >
                                <Icon name="i-play" />
                                "播放"
                            </button>
                            <Show when=move || { online_count.get() > 0 } fallback=|| ()>
                                <button
                                    class="ty-btn ghost wb-l-dlall"
                                    disabled=move || dl_busy.get()
                                    title=move || {
                                        format!(
                                            "把歌单里的 {} 首在线曲目加入下载队列（跳过本地曲目和已下载/下载中的曲目）",
                                            online_count.get(),
                                        )
                                    }
                                    on:click=move |_| {
                                        if dl_busy.get_untracked() {
                                            return;
                                        }
                                        let all = tracks.get_untracked();
                                        if all.is_empty() {
                                            s.toast("这个歌单还是空的");
                                            return;
                                        }
                                        // 只挑虚拟曲目（在线源 + 无本地文件）：本地曲目（含已下载
                                        // 回填了 online_source 的本地曲目，path 非空）一律跳过。
                                        let mut seen = std::collections::HashSet::<String>::new();
                                        let mut candidates: Vec<(String, crate::api::OnlineItem)> =
                                            Vec::new();
                                        let mut local_skipped = 0usize;
                                        for t in &all {
                                            let oid = t.online_id.trim();
                                            if !t.is_virtual() || oid.is_empty() {
                                                local_skipped += 1;
                                                continue;
                                            }
                                            // 换过源的歌：下载替换后的版本；去重 / 跳过已下载也按
                                            // 替换后的身份算，否则会下错版本或重复排。
                                            let item = crate::logic::online::apply_swap_item(
                                                crate::api::OnlineItem {
                                                    source: t.online_source.clone(),
                                                    id: oid.to_string(),
                                                    name: t.title.clone(),
                                                    singer: t.artist.clone(),
                                                    album: t.album.clone(),
                                                    cover: t.online_cover.clone(),
                                                    duration: t.duration.max(0),
                                                    ..Default::default()
                                                },
                                            );
                                            let src = item.source.trim().to_ascii_lowercase();
                                            let oid = item.id.trim().to_string();
                                            // 同一首歌在歌单里重复出现只排一次。
                                            if !seen.insert(format!("{src}:{oid}")) {
                                                continue;
                                            }
                                            candidates.push((format!("{src}:{oid}"), item));
                                        }
                                        if candidates.is_empty() {
                                            s.toast("这个歌单里没有需要下载的在线曲目");
                                            return;
                                        }
                                        dl_busy.set(true);
                                        dl_done.set(0);
                                        dl_total.set(candidates.len());
                                        spawn_local(async move {
                                            // 已下载成功 / 仍在队列里的曲目跳过（下载记录的 id 就是
                                            // 在线音源 id；失败记录不算已下载，允许重新排队）。
                                            let (done_keys, active_keys) =
                                                match crate::api::downloads(5000).await {
                                                    Ok(v) => {
                                                        let done = v
                                                            .items
                                                            .iter()
                                                            .filter(|d| d.ok)
                                                            .map(|d| {
                                                                format!(
                                                                    "{}:{}",
                                                                    d.source.trim().to_ascii_lowercase(),
                                                                    d.id.trim(),
                                                                )
                                                            })
                                                            .collect::<std::collections::HashSet<_>>();
                                                        let active = v
                                                            .tasks
                                                            .iter()
                                                            .filter_map(|t| {
                                                                let st = t
                                                                    .get("status")
                                                                    .or_else(|| t.get("state"))
                                                                    .and_then(|x| x.as_str())
                                                                    .unwrap_or("");
                                                                if matches!(
                                                                    st,
                                                                    "done" | "failed" | "cancelled"
                                                                ) {
                                                                    return None;
                                                                }
                                                                let src = t
                                                                    .get("source")
                                                                    .and_then(|x| x.as_str())
                                                                    .unwrap_or("")
                                                                    .trim()
                                                                    .to_ascii_lowercase();
                                                                let guid = t
                                                                    .get("guid")
                                                                    .and_then(|x| x.as_str())
                                                                    .unwrap_or("")
                                                                    .trim()
                                                                    .to_string();
                                                                if guid.is_empty() {
                                                                    return None;
                                                                }
                                                                Some(format!("{src}:{guid}"))
                                                            })
                                                            .collect::<std::collections::HashSet<_>>();
                                                        (done, active)
                                                    }
                                                    // 列表拿不到时退化为不跳过，别让「全部下载」卡死。
                                                    Err(_) => (
                                                        std::collections::HashSet::new(),
                                                        std::collections::HashSet::new(),
                                                    ),
                                                };
                                            let already_skipped = candidates
                                                .iter()
                                                .filter(|(k, _)| {
                                                    done_keys.contains(k) || active_keys.contains(k)
                                                })
                                                .count();
                                            let todo: Vec<crate::api::OnlineItem> = candidates
                                                .into_iter()
                                                .filter(|(k, _)| {
                                                    !done_keys.contains(k) && !active_keys.contains(k)
                                                })
                                                .map(|(_, it)| it)
                                                .collect();
                                            if todo.is_empty() {
                                                dl_busy.set(false);
                                                s.toast(format!(
                                                    "歌单里的在线曲目都已下载或在下载队列中（已跳过 {already_skipped} 首）"
                                                ));
                                                return;
                                            }
                                            let total = todo.len();
                                            dl_total.set(total);
                                            dl_done.set(0);
                                            let st = s.settings.get_untracked();
                                            let fmt = st.prefer_format;
                                            let src_pref = st.prefer_source;
                                            // 音质档位与试听 / 在线歌单页 / 换源面板同口径：
                                            // 取设置里的「试听音质」preview_quality。
                                            let quality = st.preview_quality.trim().to_string();
                                            let mut queued = 0usize;
                                            let mut failed = 0usize;
                                            let mut last_err = String::new();
                                            let mut processed = 0usize;
                                            // 服务端单次最多收 200 首；这里 50 首一片，进度更新更细。
                                            for chunk in todo.chunks(50) {
                                                match crate::api::online_download_batch(
                                                    chunk, &fmt, &quality, &src_pref,
                                                )
                                                .await
                                                {
                                                    Ok(v) => {
                                                        let q = v
                                                            .get("queued")
                                                            .and_then(|x| x.as_u64())
                                                            .unwrap_or(0)
                                                            as usize;
                                                        let fails = v
                                                            .get("failed")
                                                            .and_then(|x| x.as_array());
                                                        let f = fails.map(|a| a.len()).unwrap_or(0);
                                                        queued += q;
                                                        failed += f;
                                                        if f > 0 && last_err.is_empty() {
                                                            last_err = fails
                                                                .and_then(|a| a.first())
                                                                .and_then(|x| {
                                                                    x.get("error")
                                                                        .or_else(|| x.get("name"))
                                                                })
                                                                .and_then(|x| x.as_str())
                                                                .unwrap_or("")
                                                                .to_string();
                                                        }
                                                    }
                                                    Err(e) => {
                                                        failed += chunk.len();
                                                        if last_err.is_empty() {
                                                            last_err = e;
                                                        }
                                                    }
                                                }
                                                processed += chunk.len();
                                                dl_done.set(processed.min(total));
                                            }
                                            dl_busy.set(false);
                                            // 队列已开始跑：bump 一次让侧栏/曲库/下载页立刻反映
                                            // 新任务；收尾与入库由 app.rs 的队列监听自动刷新。
                                            s.reload.update(|n| *n += 1);
                                            let mut parts: Vec<String> = Vec::new();
                                            if queued > 0 {
                                                parts.push(format!("已加入下载队列 {queued} 首"));
                                            }
                                            if failed > 0 {
                                                parts.push(if last_err.is_empty() {
                                                    format!("{failed} 首加入失败")
                                                } else {
                                                    format!("{failed} 首加入失败：{last_err}")
                                                });
                                            }
                                            if already_skipped > 0 {
                                                parts.push(format!(
                                                    "跳过已下载/下载中 {already_skipped} 首"
                                                ));
                                            }
                                            if local_skipped > 0 {
                                                parts.push(format!(
                                                    "跳过本地曲目 {local_skipped} 首"
                                                ));
                                            }
                                            let msg = parts.join("，");
                                            if queued == 0 && failed > 0 {
                                                crate::state::toast_err(&format!(
                                                    "加入下载失败：{msg}"
                                                ));
                                            } else {
                                                s.toast(msg);
                                            }
                                        });
                                    }
                                >
                                    <Icon name="i-download" />
                                    {dl_label}
                                </button>
                            </Show>
                            <button
                                class="ty-btn ghost"
                                on:click=move |_| {
                                    let cur =
                                        detail.get().map(|d| d.playlist.name).unwrap_or_default();
                                    let pid = id_ren.get_value();
                                    s.prompt(
                                        "重命名歌单",
                                        "给这个歌单换个名字。",
                                        &cur,
                                        "歌单名称",
                                        "保存",
                                        move |v: String| {
                                            if !v.trim().is_empty() {
                                                playlists::rename(
                                                    s,
                                                    pid.clone(),
                                                    v.trim().to_string(),
                                                );
                                            }
                                        },
                                    );
                                }
                            >
                                <Icon name="i-settings" />
                                "重命名"
                            </button>
                            <button
                                class="ty-btn ghost"
                                on:click=move |_| {
                                    let pid = id_del.get_value();
                                    let nm =
                                        detail.get().map(|d| d.playlist.name).unwrap_or_default();
                                    s.confirm(
                                        "删除歌单",
                                        &format!("确定删除歌单「{nm}」？歌曲不会被删除。"),
                                        "删除",
                                        true,
                                        move || playlists::remove(s, pid.clone(), String::new()),
                                    );
                                }
                            >
                                <Icon name="i-trash" />
                                "删除"
                            </button>
                            <button
                                class="ty-btn ghost"
                                on:click=move |_| {
                                    let all = tracks.get_untracked();
                                    if all.is_empty() {
                                        s.toast("这个歌单还是空的");
                                        return;
                                    }
                                    spawn_local(async move {
                                        let have = s.favs.get_untracked();
                                        let mut seen = std::collections::HashSet::new();
                                        let todo: Vec<String> = all
                                            .iter()
                                            .map(|t| t.id.clone())
                                            .filter(|id| !have.contains(id) && seen.insert(id.clone()))
                                            .collect();
                                        if todo.is_empty() {
                                            s.toast("歌单里的歌曲都已收藏");
                                            return;
                                        }
                                        let total = todo.len();
                                        let mut ok_ids: Vec<String> = Vec::with_capacity(total);
                                        let mut last_err = String::new();
                                        for id in todo {
                                            match crate::api::set_favorite(&id, true).await {
                                                Ok(_) => ok_ids.push(id),
                                                Err(e) => last_err = e,
                                            }
                                        }
                                        let ok = ok_ids.len();
                                        if ok > 0 {
                                            let mut set = s.favs.get_untracked();
                                            for id in ok_ids {
                                                set.insert(id);
                                            }
                                            s.favs.set(set);
                                        }
                                        if ok == total {
                                            s.toast(format!("已收藏 {total} 首"));
                                        } else if ok == 0 {
                                            s.toast(format!("收藏失败：{last_err}"));
                                        } else {
                                            s.toast(format!("已收藏 {ok}/{total} 首：{last_err}"));
                                        }
                                    });
                                }
                            >
                                <Icon name="i-plus" />
                                "添加收藏"
                            </button>
                            <button
                                class="ty-btn ghost"
                                disabled=move || detail.get().is_none()
                                on:click=move |_| {
                                    let pid = id_share.get_value();
                                    crate::components::tracklist::share_and_copy("playlist", &pid);
                                }
                            >
                                <Icon name="i-share" />
                                "分享"
                            </button>
                        </div>
                    </div>
                </header>
                <Show
                    when=move || !tracks.get().is_empty()
                    fallback=|| view! { <Empty text="这个歌单还是空的" /> }
                >
                    <TrackTable
                        tracks=shown
                        playlist_id=id_pl.get_value()
                        removable=true
                        remove_label="移出"
                    />
                    <Pager page=page total=total per=per />
                </Show>
            </Show>
        </div>
    }
}
