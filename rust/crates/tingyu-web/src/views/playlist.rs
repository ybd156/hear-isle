//! 歌单详情页：紧凑头部（封面 + 元数据 + 操作）+ 分页曲目表。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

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

/// 单次在线体检最多检查的曲目数（与服务端默认上限一致；超出部分记为未检查）。
const HEALTH_ONLINE_LIMIT: usize = 60;

fn health_kind_label(kind: &str) -> &'static str {
    match kind {
        "local_missing" => "本地缺失",
        "no_copyright" => "无版权/无音源",
        "resolve_failed" => "解析失败",
        "unchecked" => "未检查",
        _ => "异常",
    }
}

fn health_kind_style(kind: &str) -> &'static str {
    match kind {
        "local_missing" => {
            "background:#fff1e6;color:#b45309;border:1px solid #f3d3b5;"
        }
        "no_copyright" => "background:#fdecec;color:#b91c1c;border:1px solid #f5c2c2;",
        "resolve_failed" => "background:#eef2ff;color:#4338ca;border:1px solid #c7d2fe;",
        "unchecked" => "background:#f1f5f9;color:#475569;border:1px solid #cbd5e1;",
        _ => "background:#f1f5f9;color:#475569;border:1px solid #cbd5e1;",
    }
}

fn health_mark(kind: &str) -> &'static str {
    match kind {
        "local_missing" => "本地缺失",
        "no_copyright" => "无版权/无音源",
        "resolve_failed" => "解析失败",
        "unchecked" => "未检查",
        _ => "异常",
    }
}

fn health_resolve_url(v: &serde_json::Value) -> Option<String> {
    let pick = |x: &serde_json::Value| -> String {
        x.get("url")
            .and_then(|u| u.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let direct = pick(v);
    if !direct.is_empty() {
        return Some(direct);
    }
    v.get("item").map(pick).filter(|u| !u.is_empty())
}

fn recompute_health(h: &mut crate::api::PlaylistHealth) {
    let mut counts = crate::api::HealthCounts::default();
    for i in &h.issues {
        match i.kind.as_str() {
            "local_missing" => counts.local_missing += 1,
            "no_copyright" => counts.no_copyright += 1,
            "resolve_failed" => counts.resolve_failed += 1,
            _ => counts.resolve_failed += 1,
        }
    }
    counts.unchecked = h.unchecked.len();
    h.counts = counts;
    h.checked = h.total.saturating_sub(h.unchecked.len());
    h.ok = h.checked.saturating_sub(h.issues.len());
}

fn health_marks_from(h: &crate::api::PlaylistHealth) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for i in &h.issues {
        m.insert(i.track_id.clone(), health_mark(&i.kind).to_string());
    }
    for i in &h.unchecked {
        m.entry(i.track_id.clone())
            .or_insert_with(|| health_mark(&i.kind).to_string());
    }
    m
}

/// 拉取服务端体检结果，并对本地已换源的曲目做一次复核：
/// 服务端只知道歌单里的原始音源，若本地换源后的版本可解析，则不再算缺歌；
/// 若换源后的版本也解析失败，则改判为「解析失败」。
async fn health_fetch(
    pid: &str,
    tracks: &[Track],
    quality: &str,
    token: &str,
) -> Result<crate::api::PlaylistHealth, String> {
    let mut h = crate::api::playlist_health(pid, true, HEALTH_ONLINE_LIMIT).await?;
    let mut kept = Vec::with_capacity(h.issues.len());
    for mut issue in h.issues.drain(..) {
        if issue.kind == "local_missing" {
            kept.push(issue);
            continue;
        }
        if let Some(t) = tracks.iter().find(|t| t.id == issue.track_id) {
            if let Some(sw) = crate::util::swap_lookup_track(t) {
                if !sw.source.trim().is_empty() && !sw.id.trim().is_empty() {
                    let resp = crate::api::online_resolve(
                        sw.source.trim(),
                        sw.id.trim(),
                        &sw.title,
                        &sw.artist,
                        &sw.album,
                        sw.duration,
                        quality,
                        token,
                    )
                    .await;
                    let ok = resp
                        .ok()
                        .and_then(|v| health_resolve_url(&v))
                        .is_some();
                    if ok {
                        // 本地换源后的版本可播放，不再算缺歌。
                        continue;
                    }
                    issue.kind = "resolve_failed".to_string();
                    issue.source = sw.source.clone();
                    issue.online_id = sw.id.clone();
                    issue.reason = "已换源，但替换后的音源解析失败".to_string();
                    if issue.detail.is_empty() {
                        issue.detail = "换源记录来自本地，服务端体检未包含".to_string();
                    }
                }
            }
        }
        kept.push(issue);
    }
    h.issues = kept;
    recompute_health(&mut h);
    Ok(h)
}

/// 搜索并记住一首在线曲目的替换音源。
async fn swap_one(orig: &Track) -> Result<Track, String> {
    let name = orig.title.trim();
    let singer = orig.artist.trim();
    if name.is_empty() {
        return Err("缺少歌名，无法搜索换源".to_string());
    }
    let exclude = format!(
        "{}:{}",
        orig.online_source.trim(),
        orig.online_id.trim()
    );
    let resp = crate::api::online_alternatives(name, singer, 6, &exclude).await?;
    let cand = resp
        .items
        .into_iter()
        .find(|it| {
            let src = it.source.trim();
            let oid = it.id.trim();
            !src.is_empty()
                && !oid.is_empty()
                && !(src.eq_ignore_ascii_case(orig.online_source.trim())
                    && oid == orig.online_id.trim())
        })
        .ok_or_else(|| "没有找到可替换的音源".to_string())?;
    let duration = if cand.duration > 0 {
        cand.duration
    } else {
        cand.duration_s.round() as i64
    };
    let src = cand.source.trim().to_string();
    let oid = cand.id.trim().to_string();
    let repl = Track {
        id: format!("online:{src}:{oid}"),
        path: String::new(),
        title: cand.name.clone(),
        artist: cand.singer.clone(),
        album: cand.album.clone(),
        duration,
        format: cand.ext.trim().trim_start_matches('.').to_string(),
        online_source: src,
        online_id: oid,
        online_cover: cand.cover.clone(),
        ..Default::default()
    };
    if !crate::util::swap_save_track(orig, &repl) {
        return Err("保存换源记录失败".to_string());
    }
    Ok(repl)
}

/// 按当前音源（含本地换源）重新解析一次播放地址。
async fn health_resolve_track(t: &Track, quality: &str) -> Result<(), String> {
    let mut tr = t.clone();
    crate::util::swap_apply(&mut tr);
    let src = tr.online_source.trim();
    let oid = tr.online_id.trim();
    if src.is_empty() || oid.is_empty() {
        return Err("缺少在线音源信息，无法重新解析".to_string());
    }
    let v = crate::api::online_resolve(
        src,
        oid,
        &tr.title,
        &tr.artist,
        &tr.album,
        tr.duration,
        quality,
        "",
    )
    .await?;
    if health_resolve_url(&v).is_some() {
        Ok(())
    } else {
        Err("服务端未返回可播放地址".to_string())
    }
}

fn health_download_item(t: &Track) -> crate::api::OnlineItem {
    let oid = t.online_id.trim().to_string();
    crate::logic::online::apply_swap_item(crate::api::OnlineItem {
        source: t.online_source.clone(),
        id: oid,
        name: t.title.clone(),
        singer: t.artist.clone(),
        album: t.album.clone(),
        cover: t.online_cover.clone(),
        duration: t.duration.max(0),
        ..Default::default()
    })
}

#[component]
fn HealthRow(
    issue: crate::api::HealthIssue,
    selected: RwSignal<HashSet<String>>,
    busy: Signal<bool>,
    on_swap: Callback<Vec<String>>,
    on_resolve: Callback<Vec<String>>,
    on_download: Callback<Vec<String>>,
    on_remove: Callback<Vec<String>>,
) -> impl IntoView {
    // StoredValue 是 Copy：按钮的 click 闭包嵌在 view! 的 children 闭包里，
    // 捕获非 Copy 的 String 会把外层闭包变成 FnOnce，这里统一用 Copy 句柄。
    let tid = StoredValue::new(issue.track_id.clone());
    let is_online = matches!(issue.kind.as_str(), "no_copyright" | "resolve_failed")
        && !issue.online_id.trim().is_empty()
        && !issue.source.trim().is_empty();
    let title = if issue.title.trim().is_empty() {
        "（曲目记录已不存在）".to_string()
    } else {
        issue.title.clone()
    };
    let meta = {
        let mut parts: Vec<String> = Vec::new();
        if !issue.artist.trim().is_empty() {
            parts.push(issue.artist.trim().to_string());
        }
        if !issue.album.trim().is_empty() {
            parts.push(format!("《{}》", issue.album.trim()));
        }
        if !issue.source.trim().is_empty() {
            parts.push(crate::source::label(&issue.source));
        }
        if parts.is_empty() {
            format!("曲目 ID：{}", issue.track_id)
        } else {
            parts.join(" · ")
        }
    };
    let kind_label = health_kind_label(&issue.kind);
    let kind_style = health_kind_style(&issue.kind).to_string();
    let reason = if issue.reason.trim().is_empty() {
        kind_label.to_string()
    } else {
        issue.reason.clone()
    };
    let detail = StoredValue::new(issue.detail.clone());
    let detail_text = move || {
        let d = detail.get_value();
        if d.is_empty() {
            String::new()
        } else {
            format!("详情：{d}")
        }
    };
    let on = Signal::derive(move || selected.get().contains(&tid.get_value()));
    let toggle = move |_| {
        let id = tid.get_value();
        let mut set = selected.get();
        if !set.remove(&id) {
            set.insert(id);
        }
        selected.set(set);
    };
    view! {
        <div class="pl-health-row" class:on=on>
            <input
                type="checkbox"
                class="pick-cb"
                prop:checked=move || on.get()
                on:change=toggle
            />
            <div class="pl-health-main">
                <div class="pl-health-title">
                    <strong>{title}</strong>
                    <span class="pl-health-kind" style=kind_style>
                        {kind_label}
                    </span>
                </div>
                <div class="dim small">{meta}</div>
                <div class="pl-health-reason">{reason}</div>
                <Show when=move || !detail_text().is_empty() fallback=|| ()>
                    <div class="dim small pl-health-detail" title=move || detail_text()>
                        {move || detail_text()}
                    </div>
                </Show>
            </div>
            <div class="pl-health-actions">
                <Show when=move || is_online fallback=|| ()>
                    <button
                        class="ty-btn ghost pl-health-btn"
                        disabled=move || busy.get()
                        title="搜索并替换为另一条可播放音源"
                        on:click=move |_| on_swap.run(vec![tid.get_value()])
                    >
                        <Icon name="i-swap" />
                        "换源"
                    </button>
                    <button
                        class="ty-btn ghost pl-health-btn"
                        disabled=move || busy.get()
                        title="按当前在线音源重新解析播放地址"
                        on:click=move |_| on_resolve.run(vec![tid.get_value()])
                    >
                        <Icon name="i-sparkle" />
                        "重新解析"
                    </button>
                    <button
                        class="ty-btn ghost pl-health-btn"
                        disabled=move || busy.get()
                        title="把这首歌加入下载队列"
                        on:click=move |_| on_download.run(vec![tid.get_value()])
                    >
                        <Icon name="i-download" />
                        "下载"
                    </button>
                </Show>
                <button
                    class="ty-btn ghost pl-health-btn"
                    disabled=move || busy.get()
                    title="从歌单移除这首歌"
                    on:click=move |_| on_remove.run(vec![tid.get_value()])
                >
                    <Icon name="i-trash" />
                    "移除"
                </button>
            </div>
        </div>
    }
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
    // 缺歌体检：结果、进行中标记、批量操作标记、勾选集合、曲目表角标。
    let health = RwSignal::new(Option::<crate::api::PlaylistHealth>::None);
    let health_busy = RwSignal::new(false);
    let health_batch_busy = RwSignal::new(false);
    let health_sel = RwSignal::new(HashSet::<String>::new());
    let health_marks = RwSignal::new(HashMap::<String, String>::new());
    let health_msg = RwSignal::new(String::new());
    let id_health = StoredValue::new(id.clone());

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

    // ---------- 缺歌体检与批量补救 ----------
    let quality_of = move || {
        let q = s.settings.get_untracked().preview_quality;
        let q = q.trim();
        if q.is_empty() {
            "auto".to_string()
        } else {
            q.to_string()
        }
    };
    let run_health = move || {
        if health_busy.get_untracked() || health_batch_busy.get_untracked() {
            return;
        }
        health_busy.set(true);
        health_msg.set("正在检查歌单（本地文件 + 在线音源）…".to_string());
        let pid = id_health.get_value();
        let all = tracks.get_untracked();
        let quality = quality_of();
        spawn_local(async move {
            match health_fetch(&pid, &all, &quality, "").await {
                Ok(h) => {
                    let marks = health_marks_from(&h);
                    let sel: HashSet<String> = h
                        .issues
                        .iter()
                        .filter(|i| i.kind != "unchecked")
                        .map(|i| i.track_id.clone())
                        .collect();
                    health_sel.set(sel);
                    health_marks.set(marks);
                    health_msg.set(String::new());
                    health.set(Some(h));
                }
                Err(e) => {
                    health_msg.set(format!("体检失败：{e}"));
                    crate::state::toast_err(&format!("体检失败：{e}"));
                }
            }
            health_busy.set(false);
        });
    };
    let close_health = move || {
        health.set(None);
        health_marks.set(HashMap::new());
        health_sel.set(HashSet::new());
        health_msg.set(String::new());
    };
    let select_all_issues = move || {
        if let Some(h) = health.get_untracked() {
            let all: HashSet<String> = h.issues.iter().map(|i| i.track_id.clone()).collect();
            health_sel.set(all);
        }
    };
    let clear_selection = move || health_sel.set(HashSet::new());
    let selected_issue_ids = move || -> Vec<String> {
        let sel = health_sel.get_untracked();
        health
            .get_untracked()
            .map(|h| {
                h.issues
                    .into_iter()
                    .filter(|i| sel.contains(&i.track_id))
                    .map(|i| i.track_id)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let remove_ids = move |ids: Vec<String>| {
        if ids.is_empty() || health_batch_busy.get_untracked() || health_busy.get_untracked() {
            return;
        }
        health_batch_busy.set(true);
        health_msg.set(format!("正在从歌单移除 {} 首…", ids.len()));
        let pid = id_health.get_value();
        spawn_local(async move {
            let mut ok_ids: Vec<String> = Vec::new();
            let mut failed = 0usize;
            let mut last_err = String::new();
            for tid in &ids {
                match crate::api::playlist_remove(&pid, tid).await {
                    Ok(_) => ok_ids.push(tid.clone()),
                    Err(e) => {
                        failed += 1;
                        if last_err.is_empty() {
                            last_err = e;
                        }
                    }
                }
            }
            if !ok_ids.is_empty() {
                let ok_set: HashSet<String> = ok_ids.iter().cloned().collect();
                let mut list = tracks.get_untracked();
                list.retain(|t| !ok_set.contains(&t.id));
                apply_tracks(list);
                if let Some(mut d) = detail.get_untracked() {
                    d.tracks.retain(|t| !ok_set.contains(&t.id));
                    d.playlist.track_ids.retain(|x| !ok_set.contains(x));
                    d.playlist.track_count = d.playlist.track_ids.len() as i64;
                    detail.set(Some(d));
                }
                if let Some(mut h) = health.get_untracked() {
                    h.issues.retain(|i| !ok_set.contains(&i.track_id));
                    h.unchecked.retain(|i| !ok_set.contains(&i.track_id));
                    h.total = h.total.saturating_sub(ok_ids.len());
                    recompute_health(&mut h);
                    health.set(Some(h));
                }
                let mut marks = health_marks.get_untracked();
                for tid in &ok_ids {
                    marks.remove(tid);
                }
                health_marks.set(marks);
                let mut sel = health_sel.get_untracked();
                for tid in &ok_ids {
                    sel.remove(tid);
                }
                health_sel.set(sel);
                s.reload.update(|n| *n += 1);
            }
            health_batch_busy.set(false);
            let msg = if failed == 0 {
                format!("已从歌单移除 {} 首", ok_ids.len())
            } else if ok_ids.is_empty() {
                format!("移除失败：{last_err}")
            } else {
                format!("已移除 {} 首，{} 首失败：{last_err}", ok_ids.len(), failed)
            };
            health_msg.set(msg.clone());
            if failed > 0 && ok_ids.is_empty() {
                crate::state::toast_err(&msg);
            } else {
                s.toast(msg);
            }
        });
    };
    let swap_ids = move |ids: Vec<String>| {
        if ids.is_empty() || health_batch_busy.get_untracked() || health_busy.get_untracked() {
            return;
        }
        let all = tracks.get_untracked();
        let targets: Vec<Track> = ids
            .iter()
            .filter_map(|id| all.iter().find(|t| &t.id == id).cloned())
            .filter(|t| {
                t.is_virtual()
                    && !t.online_source.trim().is_empty()
                    && !t.online_id.trim().is_empty()
            })
            .collect();
        if targets.is_empty() {
            s.toast("所选曲目里没有可换源的在线曲目");
            return;
        }
        health_batch_busy.set(true);
        let total = targets.len();
        spawn_local(async move {
            let mut ok_pairs: Vec<(String, Track)> = Vec::new();
            let mut failed = 0usize;
            let mut last_err = String::new();
            for (idx, orig) in targets.into_iter().enumerate() {
                health_msg.set(format!("正在换源 {}/{}：{}", idx + 1, total, orig.title));
                match swap_one(&orig).await {
                    Ok(repl) => ok_pairs.push((orig.id.clone(), repl)),
                    Err(e) => {
                        failed += 1;
                        if last_err.is_empty() {
                            last_err = e;
                        }
                    }
                }
            }
            if !ok_pairs.is_empty() {
                let ok_set: HashSet<String> =
                    ok_pairs.iter().map(|(id, _)| id.clone()).collect();
                let mut list = tracks.get_untracked();
                for t in list.iter_mut() {
                    if ok_set.contains(&t.id) {
                        crate::util::swap_apply(t);
                    }
                }
                apply_tracks(list);
                if let Some(mut d) = detail.get_untracked() {
                    for t in d.tracks.iter_mut() {
                        if ok_set.contains(&t.id) {
                            crate::util::swap_apply(t);
                        }
                    }
                    detail.set(Some(d));
                }
                if let Some(mut h) = health.get_untracked() {
                    h.issues.retain(|i| !ok_set.contains(&i.track_id));
                    h.unchecked.retain(|i| !ok_set.contains(&i.track_id));
                    recompute_health(&mut h);
                    health.set(Some(h));
                }
                let mut marks = health_marks.get_untracked();
                for id in &ok_set {
                    marks.remove(id);
                }
                health_marks.set(marks);
                let mut sel = health_sel.get_untracked();
                for id in &ok_set {
                    sel.remove(id);
                }
                health_sel.set(sel);
            }
            health_batch_busy.set(false);
            let msg = if failed == 0 {
                format!("已换源 {} 首，将使用替换后的音源", ok_pairs.len())
            } else if ok_pairs.is_empty() {
                format!("换源失败：{last_err}")
            } else {
                format!(
                    "已换源 {} 首，{} 首失败：{last_err}",
                    ok_pairs.len(),
                    failed
                )
            };
            health_msg.set(msg.clone());
            if failed > 0 && ok_pairs.is_empty() {
                crate::state::toast_err(&msg);
            } else {
                s.toast(msg);
            }
        });
    };
    let resolve_ids = move |ids: Vec<String>| {
        if ids.is_empty() || health_batch_busy.get_untracked() || health_busy.get_untracked() {
            return;
        }
        let all = tracks.get_untracked();
        let targets: Vec<Track> = ids
            .iter()
            .filter_map(|id| all.iter().find(|t| &t.id == id).cloned())
            .filter(|t| {
                t.is_virtual()
                    && !t.online_source.trim().is_empty()
                    && !t.online_id.trim().is_empty()
            })
            .collect();
        if targets.is_empty() {
            s.toast("所选曲目里没有可重新解析的在线曲目");
            return;
        }
        health_batch_busy.set(true);
        let total = targets.len();
        let quality = quality_of();
        spawn_local(async move {
            let mut ok_ids: Vec<String> = Vec::new();
            let mut failed = 0usize;
            let mut last_err = String::new();
            let mut fail_notes: HashMap<String, String> = HashMap::new();
            for (idx, t) in targets.into_iter().enumerate() {
                health_msg.set(format!(
                    "正在重新解析 {}/{}：{}",
                    idx + 1,
                    total,
                    t.title
                ));
                match health_resolve_track(&t, &quality).await {
                    Ok(()) => ok_ids.push(t.id.clone()),
                    Err(e) => {
                        failed += 1;
                        if last_err.is_empty() {
                            last_err = e.clone();
                        }
                        fail_notes.insert(t.id.clone(), e);
                    }
                }
            }
            if !ok_ids.is_empty() {
                let ok_set: HashSet<String> = ok_ids.iter().cloned().collect();
                if let Some(mut h) = health.get_untracked() {
                    h.issues.retain(|i| !ok_set.contains(&i.track_id));
                    h.unchecked.retain(|i| !ok_set.contains(&i.track_id));
                    recompute_health(&mut h);
                    health.set(Some(h));
                }
                let mut marks = health_marks.get_untracked();
                for id in &ok_ids {
                    marks.remove(id);
                }
                health_marks.set(marks);
                let mut sel = health_sel.get_untracked();
                for id in &ok_ids {
                    sel.remove(id);
                }
                health_sel.set(sel);
            }
            if !fail_notes.is_empty() {
                if let Some(mut h) = health.get_untracked() {
                    for i in h.issues.iter_mut() {
                        if let Some(err) = fail_notes.get(&i.track_id) {
                            i.kind = "resolve_failed".to_string();
                            i.reason = format!("重新解析失败：{err}");
                        }
                    }
                    recompute_health(&mut h);
                    health.set(Some(h));
                }
                let mut marks = health_marks.get_untracked();
                for id in fail_notes.keys() {
                    marks.insert(id.clone(), "解析失败".to_string());
                }
                health_marks.set(marks);
            }
            health_batch_busy.set(false);
            let msg = if failed == 0 {
                format!("已重新解析 {} 首，均可播放", ok_ids.len())
            } else if ok_ids.is_empty() {
                format!("重新解析失败：{last_err}")
            } else {
                format!(
                    "已解析 {} 首，{} 首仍失败：{last_err}",
                    ok_ids.len(),
                    failed
                )
            };
            health_msg.set(msg.clone());
            if failed > 0 && ok_ids.is_empty() {
                crate::state::toast_err(&msg);
            } else {
                s.toast(msg);
            }
        });
    };
    let download_ids = move |ids: Vec<String>| {
        if ids.is_empty() || health_batch_busy.get_untracked() || health_busy.get_untracked() {
            return;
        }
        let all = tracks.get_untracked();
        let mut seen = HashSet::<String>::new();
        let mut items: Vec<crate::api::OnlineItem> = Vec::new();
        for id in &ids {
            let Some(t) = all.iter().find(|t| &t.id == id) else {
                continue;
            };
            if !t.is_virtual()
                || t.online_id.trim().is_empty()
                || t.online_source.trim().is_empty()
            {
                continue;
            }
            let item = health_download_item(t);
            let key = format!(
                "{}:{}",
                item.source.trim().to_ascii_lowercase(),
                item.id.trim()
            );
            if seen.insert(key) {
                items.push(item);
            }
        }
        if items.is_empty() {
            s.toast("所选曲目里没有可下载的在线曲目");
            return;
        }
        health_batch_busy.set(true);
        let total = items.len();
        let st = s.settings.get_untracked();
        let fmt = st.prefer_format.clone();
        let src_pref = st.prefer_source.clone();
        let quality = if st.preview_quality.trim().is_empty() {
            "auto".to_string()
        } else {
            st.preview_quality.trim().to_string()
        };
        spawn_local(async move {
            let mut queued = 0usize;
            let mut failed = 0usize;
            let mut last_err = String::new();
            let mut processed = 0usize;
            for chunk in items.chunks(50) {
                health_msg.set(format!(
                    "正在加入下载 {}/{}…",
                    processed.min(total),
                    total
                ));
                match crate::api::online_download_batch(chunk, &fmt, &quality, &src_pref).await {
                    Ok(v) => {
                        let q = v
                            .get("waiting")
                            .or_else(|| v.get("pending"))
                            .or_else(|| v.get("queued"))
                            .and_then(|x| x.as_u64())
                            .unwrap_or(0) as usize;
                        let fails = v.get("failed").and_then(|x| x.as_array());
                        let f = fails.map(|a| a.len()).unwrap_or(0);
                        queued += q;
                        failed += f;
                        if f > 0 && last_err.is_empty() {
                            last_err = fails
                                .and_then(|a| a.first())
                                .and_then(|x| x.get("error").or_else(|| x.get("name")))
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
            }
            health_batch_busy.set(false);
            if queued > 0 {
                s.reload.update(|n| *n += 1);
            }
            let msg = if queued > 0 && failed == 0 {
                format!("已加入等待下载 {queued} 首，后台解析中")
            } else if queued > 0 {
                format!(
                    "已加入等待下载 {queued} 首，{} 首加入失败：{last_err}",
                    failed
                )
            } else {
                format!("加入下载失败：{last_err}")
            };
            health_msg.set(msg.clone());
            if queued == 0 {
                crate::state::toast_err(&msg);
            } else {
                s.toast(msg);
            }
        });
    };
    let cb_swap = Callback::new(move |ids: Vec<String>| swap_ids(ids));
    let cb_resolve = Callback::new(move |ids: Vec<String>| resolve_ids(ids));
    let cb_download = Callback::new(move |ids: Vec<String>| download_ids(ids));
    let cb_remove = Callback::new(move |ids: Vec<String>| remove_ids(ids));
    let health_summary = move || {
        health
            .get()
            .map(|h| {
                format!(
                    "共 {} 首 · 正常 {} · 本地缺失 {} · 无版权/无音源 {} · 解析失败 {} · 未检查 {}",
                    h.total,
                    h.ok,
                    h.counts.local_missing,
                    h.counts.no_copyright,
                    h.counts.resolve_failed,
                    h.counts.unchecked
                )
            })
            .unwrap_or_else(|| {
                if health_busy.get() {
                    "正在检查…".to_string()
                } else {
                    String::new()
                }
            })
    };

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
                                            "把歌单里的 {} 首在线曲目加入等待下载列表（跳过本地曲目和下载中/等待中的曲目）",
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
                                            // 正在下载队列 / 等待下载列表里的曲目跳过；失败记录不算。
                                            // 不再用「下载记录 ok」判断：歌从曲库删掉后下载记录仍在，
                                            // 但歌单里它已经重新变成虚拟曲目，应当允许重新下载。
                                            let active_keys = match crate::api::downloads(5000).await {
                                                Ok(v) => {
                                                    let mut active = v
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
                                                    for p in v.pending.iter() {
                                                        if matches!(
                                                            p.state.as_str(),
                                                            "waiting" | "resolving"
                                                        ) && !p.track_id.trim().is_empty()
                                                        {
                                                            active.insert(format!(
                                                                "{}:{}",
                                                                p.source.trim().to_ascii_lowercase(),
                                                                p.track_id.trim()
                                                            ));
                                                        }
                                                    }
                                                    active
                                                }
                                                // 列表拿不到时退化为不跳过，别让「全部下载」卡死。
                                                Err(_) => std::collections::HashSet::new(),
                                            };
                                            let already_skipped = candidates
                                                .iter()
                                                .filter(|(k, _)| active_keys.contains(k))
                                                .count();
                                            let todo: Vec<crate::api::OnlineItem> = candidates
                                                .into_iter()
                                                .filter(|(k, _)| !active_keys.contains(k))
                                                .map(|(_, it)| it)
                                                .collect();
                                            if todo.is_empty() {
                                                dl_busy.set(false);
                                                s.toast(format!(
                                                    "歌单里的在线曲目都在下载队列或等待下载列表中（已跳过 {already_skipped} 首）"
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
                                                            .get("waiting")
                                                            .or_else(|| v.get("pending"))
                                                            .or_else(|| v.get("queued"))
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
                                                parts.push(format!(
                                                    "已加入等待下载 {queued} 首，后台解析中"
                                                ));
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
                                                    "跳过下载中/等待中 {already_skipped} 首"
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
                                disabled=move || health_busy.get() || health_batch_busy.get()
                                title="检查歌单里哪些歌曲本地缺失、无版权/无音源或解析失败"
                                on:click=move |_| run_health()
                            >
                                <Icon name="i-info" />
                                {move || if health_busy.get() { "体检中…" } else { "缺歌体检" }}
                            </button>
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
                    when=move || {
                        health.get().is_some()
                            || health_busy.get()
                            || !health_msg.get().is_empty()
                    }
                    fallback=|| ()
                >
                    <section class="pl-health">
                        <div class="pl-health-head">
                            <div class="pl-health-head-main">
                                <strong>"缺歌体检"</strong>
                                <span class="dim small pl-health-summary">{health_summary}</span>
                            </div>
                            <div class="ty-actions">
                                <button
                                    class="ty-btn ghost pl-health-btn"
                                    disabled=move || health_busy.get() || health_batch_busy.get()
                                    on:click=move |_| run_health()
                                >
                                    <Icon name="i-sparkle" />
                                    {move || if health_busy.get() { "检查中…" } else { "重新体检" }}
                                </button>
                                <button
                                    class="ty-btn ghost pl-health-btn"
                                    disabled=move || health_busy.get() || health_batch_busy.get()
                                    on:click=move |_| close_health()
                                >
                                    <Icon name="i-close" />
                                    "关闭"
                                </button>
                            </div>
                        </div>
                        <Show when=move || !health_msg.get().is_empty() fallback=|| ()>
                            <div class="pl-health-msg dim small">{health_msg}</div>
                        </Show>
                        <Show when=move || health.get().is_some() fallback=|| ()>
                            <div class="pl-health-chips">
                                <span class="pl-health-chip" style=health_kind_style("local_missing")>
                                    {move || {
                                        health
                                            .get()
                                            .map(|h| format!("本地缺失 {}", h.counts.local_missing))
                                            .unwrap_or_default()
                                    }}
                                </span>
                                <span class="pl-health-chip" style=health_kind_style("no_copyright")>
                                    {move || {
                                        health
                                            .get()
                                            .map(|h| format!("无版权/无音源 {}", h.counts.no_copyright))
                                            .unwrap_or_default()
                                    }}
                                </span>
                                <span class="pl-health-chip" style=health_kind_style("resolve_failed")>
                                    {move || {
                                        health
                                            .get()
                                            .map(|h| format!("解析失败 {}", h.counts.resolve_failed))
                                            .unwrap_or_default()
                                    }}
                                </span>
                                <Show
                                    when=move || {
                                        health
                                            .get()
                                            .map(|h| !h.unchecked.is_empty())
                                            .unwrap_or(false)
                                    }
                                    fallback=|| ()
                                >
                                    <span class="pl-health-chip" style=health_kind_style("unchecked")>
                                        {move || {
                                            health
                                                .get()
                                                .map(|h| format!("未检查 {}", h.unchecked.len()))
                                                .unwrap_or_default()
                                        }}
                                    </span>
                                </Show>
                            </div>
                            <Show
                                when=move || {
                                    health
                                        .get()
                                        .map(|h| h.issues.is_empty())
                                        .unwrap_or(false)
                                }
                                fallback=|| ()
                            >
                                <div class="pl-health-empty">
                                    <Icon name="i-check" />
                                    "没有发现缺歌：本地文件与已检查的在线音源都可用。"
                                </div>
                            </Show>
                            <Show
                                when=move || {
                                    health
                                        .get()
                                        .map(|h| !h.issues.is_empty())
                                        .unwrap_or(false)
                                }
                                fallback=|| ()
                            >
                                <div class="pl-health-toolbar">
                                    <button
                                        class="ty-btn ghost pl-health-btn"
                                        disabled=move || health_batch_busy.get() || health_busy.get()
                                        on:click=move |_| select_all_issues()
                                    >
                                        "全选"
                                    </button>
                                    <button
                                        class="ty-btn ghost pl-health-btn"
                                        disabled=move || health_batch_busy.get() || health_busy.get()
                                        on:click=move |_| clear_selection()
                                    >
                                        "清空"
                                    </button>
                                    <span class="dim small">
                                        {move || format!("已选 {} 首", health_sel.get().len())}
                                    </span>
                                    <span class="pl-health-toolbar-spacer"></span>
                                    <button
                                        class="ty-btn ghost pl-health-btn"
                                        disabled=move || {
                                            health_batch_busy.get()
                                                || health_busy.get()
                                                || health_sel.get().is_empty()
                                        }
                                        title="为所选在线曲目搜索并替换为另一条音源"
                                        on:click=move |_| swap_ids(selected_issue_ids())
                                    >
                                        <Icon name="i-swap" />
                                        "批量换源"
                                    </button>
                                    <button
                                        class="ty-btn ghost pl-health-btn"
                                        disabled=move || {
                                            health_batch_busy.get()
                                                || health_busy.get()
                                                || health_sel.get().is_empty()
                                        }
                                        title="按当前音源重新解析所选在线曲目"
                                        on:click=move |_| resolve_ids(selected_issue_ids())
                                    >
                                        <Icon name="i-sparkle" />
                                        "批量重新解析"
                                    </button>
                                    <button
                                        class="ty-btn ghost pl-health-btn"
                                        disabled=move || {
                                            health_batch_busy.get()
                                                || health_busy.get()
                                                || health_sel.get().is_empty()
                                        }
                                        title="把所选在线曲目加入下载队列"
                                        on:click=move |_| download_ids(selected_issue_ids())
                                    >
                                        <Icon name="i-download" />
                                        "批量下载"
                                    </button>
                                    <button
                                        class="ty-btn ghost pl-health-btn"
                                        disabled=move || {
                                            health_batch_busy.get()
                                                || health_busy.get()
                                                || health_sel.get().is_empty()
                                        }
                                        title="把所选曲目从歌单移除（不删除曲库文件）"
                                        on:click=move |_| remove_ids(selected_issue_ids())
                                    >
                                        <Icon name="i-trash" />
                                        "批量移除"
                                    </button>
                                </div>
                                <div class="pl-health-list">
                                    <For
                                        each=move || {
                                            health.get().map(|h| h.issues).unwrap_or_default()
                                        }
                                        key=|i| i.track_id.clone()
                                        let:issue
                                    >
                                        <HealthRow
                                            issue=issue
                                            selected=health_sel
                                            busy=Signal::derive(move || {
                                                health_batch_busy.get() || health_busy.get()
                                            })
                                            on_swap=cb_swap
                                            on_resolve=cb_resolve
                                            on_download=cb_download
                                            on_remove=cb_remove
                                        />
                                    </For>
                                </div>
                            </Show>
                            <Show
                                when=move || {
                                    health
                                        .get()
                                        .map(|h| !h.unchecked.is_empty())
                                        .unwrap_or(false)
                                }
                                fallback=|| ()
                            >
                                <details class="pl-health-unchecked">
                                    <summary>
                                        {move || {
                                            health
                                                .get()
                                                .map(|h| {
                                                    format!(
                                                        "还有 {} 首未在线检查（单次最多检查 {HEALTH_ONLINE_LIMIT} 首，或超出在线检查时间预算）",
                                                        h.unchecked.len()
                                                    )
                                                })
                                                .unwrap_or_default()
                                        }}
                                    </summary>
                                    <div class="pl-health-unchecked-list">
                                        <For
                                            each=move || {
                                                health.get().map(|h| h.unchecked).unwrap_or_default()
                                            }
                                            key=|i| i.track_id.clone()
                                            let:issue
                                        >
                                            {
                                                let title = if issue.title.trim().is_empty() {
                                                    "（曲目记录已不存在）".to_string()
                                                } else {
                                                    issue.title.clone()
                                                };
                                                let meta = if issue.artist.trim().is_empty() {
                                                    issue.track_id.clone()
                                                } else {
                                                    format!("{} · {}", issue.artist, issue.track_id)
                                                };
                                                let reason = if issue.reason.trim().is_empty() {
                                                    "本次未检查".to_string()
                                                } else {
                                                    issue.reason.clone()
                                                };
                                                view! {
                                                    <div class="pl-health-unchecked-row">
                                                        <span>{title}</span>
                                                        <span class="dim small">{meta}</span>
                                                        <span class="dim small">{reason}</span>
                                                    </div>
                                                }
                                            }
                                        </For>
                                    </div>
                                </details>
                            </Show>
                        </Show>
                    </section>
                </Show>
                <Show
                    when=move || !tracks.get().is_empty()
                    fallback=|| view! { <Empty text="这个歌单还是空的" /> }
                >
                    <TrackTable
                        tracks=shown
                        playlist_id=id_pl.get_value()
                        removable=true
                        remove_label="移出"
                        health=Some(health_marks)
                    />
                    <Pager page=page total=total per=per />
                </Show>
            </Show>
        </div>
    }
}
