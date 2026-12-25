//! 下载中心：队列概览 + 进行中任务 + 下载记录。
//!
//! 下载记录表重做（反馈第 11 项）：复用共享紧凑表的 `.tracks` + `.wb-h-table`
//! 表格风格（样式在 `assets/css/wb-tables.css` 的 `.wb-dl-table`），列扩展为
//! 歌曲 / 歌手 / 专辑 / 来源平台 / 大小 / 时间 / 状态 / 操作，
//! 带首屏骨架、统一空态、失败重试、复制路径与客户端分页。
//!
//! 数据口径：`DownloadRecord` 只有 id / name / singer / album / source / path /
//! bytes / at / ok / error，没有格式与码率字段——「格式」只能从保存路径扩展名
//! 识别，码率不展示（不编造）。

use leptos::prelude::*;
use leptos::task::spawn_local;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::api::{self, Download};
use crate::components::icons::Icon;
use crate::components::pager::Pager;
use crate::prefs;
use crate::state::{store, Store};
use crate::util::{fmt_size, fmt_when_iso, img_src};
use crate::views::{Empty, ErrLine, PageHead};

#[component]
pub fn Downloads() -> impl IntoView {
    let s = store();
    let items = RwSignal::new(Vec::<Download>::new());
    let total = RwSignal::new(0i64);
    let counts = RwSignal::new(api::DownloadCounts::default());
    let tasks = RwSignal::new(Vec::<serde_json::Value>::new());
    let pending = RwSignal::new(Vec::<api::PendingDownload>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let loaded = RwSignal::new(false);
    // t130：全局暂停开关（服务端顶层 `paused`）。
    let paused = RwSignal::new(false);
    let page = RwSignal::new(1usize);
    // 下载记录每页条数（客户端分页；接口一次最多取 5000 条）：默认 30，可在 10/30/50 切换。
    let rec_per = RwSignal::new(prefs::page_size().max(1));
    // 请求代次：只采纳最新一次请求的结果，避免慢响应把新列表盖回旧数据。
    let seq = RwSignal::new(0u64);

    let fetch = move || {
        let g = seq.get_untracked().wrapping_add(1);
        seq.set(g);
        // 只有首屏显示骨架；后台轮询 / 手动刷新不闪。
        if !loaded.get_untracked() {
            loading.set(true);
        }
        spawn_local(async move {
            let r = api::downloads(5000).await;
            if seq.get_untracked() != g {
                return;
            }
            match r {
                Ok(v) => {
                    // 接口的 `total` 是「本页条数」；全库记录数在 `counts.records`
                    // （一次最多取 5000 条，超出时计数仍按全库显示）。
                    total.set(v.counts.records.max(v.items.len() as i64));
                    counts.set(v.counts);
                    tasks.set(v.tasks);
                    pending.set(v.pending);
                    items.set(v.items);
                    paused.set(v.paused);
                    err.set(String::new());
                }
                Err(e) => err.set(e),
            }
            loaded.set(true);
            loading.set(false);
        });
    };

    // 停留本页期间的轻量轮询：有活动任务（含等待解析）2s 一拍，出错 8s 一拍。
    // 空闲时不轮询；之后每次全局刷新（新增等待下载 / 下载任务等）会重新拉取并
    // 在确实有活动任务时重新启动轮询。切走路由或组件卸载即退出。
    let stop = Arc::new(AtomicBool::new(false));
    on_cleanup({
        let stop = Arc::clone(&stop);
        move || stop.store(true, Ordering::Relaxed)
    });
    let polling = Arc::new(AtomicBool::new(false));
    let start_poll = {
        let polling = Arc::clone(&polling);
        let stop = Arc::clone(&stop);
        move || {
            if stop.load(Ordering::Relaxed) || polling.swap(true, Ordering::SeqCst) {
                return;
            }
            let polling = Arc::clone(&polling);
            let stop = Arc::clone(&stop);
            spawn_local(async move {
                loop {
                    let c = counts.get_untracked();
                    let pending_active = pending
                        .get_untracked()
                        .iter()
                        .any(|p| p.state == "waiting" || p.state == "resolving");
                    let active = c.pending + c.running + c.paused > 0 || pending_active;
                    // 没有活动任务且已首屏加载完成：结束本轮轮询；
                    // 之后新任务由全局 s.reload 触发重新拉取与重启。
                    if loaded.get_untracked() && err.get_untracked().is_empty() && !active {
                        polling.store(false, Ordering::Relaxed);
                        return;
                    }
                    let wait = if !loaded.get_untracked() {
                        500
                    } else if !err.get_untracked().is_empty() {
                        8_000
                    } else {
                        2_000
                    };
                    gloo_timers::future::TimeoutFuture::new(wait).await;
                    if stop.load(Ordering::Relaxed)
                        || !crate::util::current_hash().starts_with("#/downloads")
                    {
                        polling.store(false, Ordering::Relaxed);
                        return;
                    }
                    fetch();
                    // 等这一拍的数据落地后再决定下一拍节奏。
                    gloo_timers::future::TimeoutFuture::new(180).await;
                    if stop.load(Ordering::Relaxed) {
                        polling.store(false, Ordering::Relaxed);
                        return;
                    }
                }
            });
        }
    };

    // 首屏 + 任何 s.reload 变化（全局下载监听、歌单「全部下载」、删除 / 清空、设置保存）
    // 都立即重拉一次，并在有活动任务时确保轮询在跑。
    Effect::new(move |_| {
        let _ = s.reload.get();
        fetch();
        start_poll();
    });

    let pages = move || {
        let n = items.get().len();
        let per = rec_per.get().max(1);
        ((n + per - 1) / per).max(1)
    };
    // 记录被删 / 清空后页码越界 → 收回到最后一页。
    Effect::new(move |_| {
        let max = pages();
        if page.get_untracked() > max {
            page.set(max);
        }
    });

    let task_rows = move || {
        tasks
            .get()
            .into_iter()
            // 「进行中」只列真正还在跑的：队列内存里的历史任务（done/failed/cancelled）
            // 已经由下方「下载记录」展示，再列在这里会让人以为下载没结束。
            .filter(|t| {
                let st = t
                    .get("status")
                    .or_else(|| t.get("state"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                !matches!(st, "done" | "failed" | "cancelled")
            })
            .map(|t| {
                let name = t
                    .get("title")
                    .or_else(|| t.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let state = t
                    .get("status")
                    .or_else(|| t.get("state"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                // 服务端（collections_api::list_downloads）只给 size/sizeText/status，
                // 没有 percent；进度以 sizeText 展示，状态机是 queued/running/done/failed/cancelled。
                let size_text = t
                    .get("sizeText")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let artist = t
                    .get("artist")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let album = t
                    .get("album")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let sub = if artist.is_empty() && album.is_empty() {
                    String::new()
                } else {
                    format!("{artist} · {album}")
                };
                let id = t
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let id_sv = StoredValue::new(id.clone());
                // 服务端 `TaskSnapshot::percent()` 是 0..100 的整数；旧版本/飞牛 App 的
                // 0..1 小数也兼容一下。没有这个键 → None，退回 sizeText。
                let pct = t.get("percent").and_then(|v| v.as_f64()).map(|p| {
                    if p > 0.0 && p <= 1.0 { p * 100.0 } else { p }
                });
                let guid = t
                    .get("guid")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let src = t
                    .get("source")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let save = t
                    .get("savePath")
                    .or_else(|| t.get("path"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let can_retry = state == "failed" || state == "cancelled";
                // 服务端没有 retry 端点：重试用「同一 source+guid 再排一次队」（POST /api/online/download），
                // 队列里会生成新任务行，旧行由「删除记录」清掉。
                let retry_sv = StoredValue::new(Some((
                    src,
                    guid,
                    name.clone(),
                    artist.clone(),
                    album.clone(),
                    0i64,
                )));
                let save_sv = StoredValue::new(save);
                let can_cancel = state == "running"
                    || state == "queued"
                    || state == "pending"
                    || state == "paused";
                let state_label = match state.as_str() {
                    "queued" | "pending" => "排队中",
                    "running" => "下载中",
                    // t130：被全局暂停挂起的行，文字必须自解释（不能只靠颜色）。
                    "paused" => "已暂停（全局）",
                    "done" => "已完成",
                    "failed" => "失败",
                    "cancelled" => "已取消",
                    other => other,
                }
                .to_string();
                // 状态色：完成 = 成功绿，失败/取消 = 警示红，运行中 = 强调色，其余中性。
                let state_cls = match state.as_str() {
                    "done" => "ok",
                    "failed" | "cancelled" => "bad",
                    "running" => "run",
                    _ => "",
                };
                view! {
                    <div class="q-item wb-m-dl-task">
                        <div class="wb-m-dl-info">
                            <div class="q-title">{name}</div>
                            <div class="q-sub wb-m-dl-sub">
                                <span class=format!("tag {state_cls}")>{state_label}</span>
                                <span class="wb-m-dl-subtxt">{sub}</span>
                                <span class="dim">{size_text}</span>
                                {pct.map(|p| {
                                    view! {
                                        <span class="num wb-m-dl-pct">
                                            {format!("{:.0}%", p.clamp(0.0, 100.0))}
                                        </span>
                                    }
                                })}
                            </div>
                            <Show when=move || pct.is_some() fallback=|| ()>
                                <div class="ty-progress wb-m-dl-prog" aria-hidden="true">
                                    <i style=move || {
                                        format!(
                                            "width:{:.0}%",
                                            pct.unwrap_or(0.0).clamp(0.0, 100.0),
                                        )
                                    }></i>
                                </div>
                            </Show>
                        </div>
                        <div class="wb-m-dl-acts">
                            <Show when=move || can_cancel fallback=|| ()>
                                <button
                                    class="icon-btn"
                                    title="取消"
                                    aria-label="取消下载"
                                    on:click=move |_| {
                                        let id = id_sv.get_value();
                                        spawn_local(async move {
                                            let _ = api::download_cancel(&id).await;
                                        });
                                        fetch();
                                    }
                                >
                                    <Icon name="i-close" />
                                </button>
                            </Show>
                            <Show when=move || can_retry fallback=|| ()>
                                <button
                                    class="icon-btn"
                                    title="重试"
                                    aria-label="重试"
                                    on:click=move |_| {
                                        let Some((src, guid, name, singer, album, dur)) =
                                            retry_sv.get_value()
                                        else {
                                            return;
                                        };
                                        if src.is_empty() || guid.is_empty() {
                                            s.toast("这一行没有在线源信息，无法重试");
                                            return;
                                        }
                                        s.toast("正在重新解析并加入下载…");
                                        spawn_local(async move {
                                            match crate::api::download_retry(
                                                &src, &guid, &name, &singer, &album, dur,
                                            )
                                            .await
                                            {
                                                Ok(_) => {
                                                    s.toast("已重新加入下载队列");
                                                    fetch();
                                                }
                                                Err(e) => crate::state::toast_err(&format!("重试失败：{e}")),
                                            }
                                        });
                                    }
                                >
                                    <Icon name="i-swap" />
                                </button>
                            </Show>
                            <button
                                class="icon-btn"
                                title="复制保存路径"
                                aria-label="复制保存路径"
                                on:click=move |_| {
                                    let p = save_sv.get_value();
                                    if p.trim().is_empty() {
                                        s.toast("这一行还没有保存路径");
                                    } else {
                                        // util::copy_text 已经负责 toast「已复制」
                                        crate::util::copy_text(p.trim());
                                    }
                                }
                            >
                                <Icon name="i-folder" />
                            </button>
                        </div>
                    </div>
                }
            })
            .collect_view()
    };

    // 「等待下载」列表：批量下载先入这里、后台逐首取链。等待/解析中/失败都可移除，
    // 失败条目可以重试。
    let pending_rows = move || {
        pending
            .get()
            .into_iter()
            .map(|p| {
                let state_label = match p.state.as_str() {
                    "waiting" => "等待解析",
                    "resolving" => "解析中",
                    "failed" => "解析失败",
                    other => other,
                }
                .to_string();
                let state_cls = match p.state.as_str() {
                    "resolving" => "run",
                    "failed" => "bad",
                    _ => "",
                };
                let mut sub = String::new();
                if !p.singer.trim().is_empty() {
                    sub.push_str(p.singer.trim());
                }
                if !p.album.trim().is_empty() {
                    if !sub.is_empty() {
                        sub.push_str(" · ");
                    }
                    sub.push_str(p.album.trim());
                }
                let quality = p.quality.trim().to_string();
                let err = p.error.clone();
                let err_show = err.clone();
                let err_text = err.clone();
                let retryable = p.state == "failed";
                let id_sv = StoredValue::new(p.id.clone());
                view! {
                    <div class="q-item wb-m-dl-task">
                        <div class="wb-m-dl-info">
                            <div class="q-title">{p.name.clone()}</div>
                            <div class="q-sub wb-m-dl-sub">
                                <span class=format!("tag {state_cls}")>{state_label}</span>
                                <span class="wb-m-dl-subtxt">{sub}</span>
                                {if quality.is_empty() {
                                    None
                                } else {
                                    Some(view! { <span class="dim">{quality}</span> })
                                }}
                            </div>
                            <Show when=move || !err_show.is_empty() fallback=|| ()>
                                <div class="q-sub wb-m-dl-sub">
                                    <span class="wb-m-dl-subtxt">{err_text.clone()}</span>
                                </div>
                            </Show>
                        </div>
                        <div class="wb-m-dl-acts">
                            <Show when=move || retryable fallback=|| ()>
                                <button
                                    class="icon-btn"
                                    title="重试"
                                    aria-label="重试解析"
                                    on:click=move |_| {
                                        let id = id_sv.get_value();
                                        spawn_local(async move {
                                            match api::pending_download_retry(&id).await {
                                                Ok(_) => {
                                                    crate::state::toast("已重新加入等待解析");
                                                    s.reload.update(|n| *n += 1);
                                                }
                                                Err(e) => crate::state::toast_err(&format!(
                                                    "重试失败：{e}"
                                                )),
                                            }
                                        });
                                    }
                                >
                                    <Icon name="i-swap" />
                                </button>
                            </Show>
                            <button
                                class="icon-btn"
                                title="移出等待列表"
                                aria-label="移出等待列表"
                                on:click=move |_| {
                                    let id = id_sv.get_value();
                                    spawn_local(async move {
                                        let _ = api::pending_download_remove(&id).await;
                                        s.reload.update(|n| *n += 1);
                                    });
                                }
                            >
                                <Icon name="i-close" />
                            </button>
                        </div>
                    </div>
                }
            })
            .collect_view()
    };

    let rows = move || {
        let all = items.get();
        let per = rec_per.get().max(1);
        let start = page.get().saturating_sub(1) * per;
        all.into_iter()
            .skip(start)
            .take(per)
            .map(|d| download_row(d, s, fetch))
            .collect_view()
    };

    let records_body = move || {
        if items.get().is_empty() && loading.get() {
            return view! {
                <div class="sk-list wb-dl-sk-list" aria-busy="true" aria-live="polite">
                    {(0..6).map(|_| view! { <div class="sk wb-dl-sk"></div> }).collect_view()}
                </div>
            }
            .into_any();
        }
        if items.get().is_empty() {
            return view! {
                <div class="empty state-view wb-dl-empty">
                    <p class="hint">
                        "还没有下载记录。到在线搜索里点下载，或在在线歌单里点「全部下载」。"
                    </p>
                    <div class="ty-actions">
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| crate::util::navigate("#/online")
                        >
                            <Icon name="i-search" />
                            "去在线搜索"
                        </button>
                    </div>
                </div>
            }
            .into_any();
        }
        view! {
            <div class="tracks-wrap wb-dl-wrap">
                <table class="tracks wb-h-table wb-dl-table" aria-label="下载记录">
                    <thead>
                        <tr>
                            <th class="wb-h-c-title wb-dl-c-title">"歌曲"</th>
                            <th class="wb-dl-c-artist">"歌手"</th>
                            <th class="wb-dl-c-album">"专辑"</th>
                            <th class="wb-dl-c-src">"来源平台"</th>
                            <th class="wb-dl-c-size num">"大小"</th>
                            <th class="wb-dl-c-time">"时间"</th>
                            <th class="wb-dl-c-state">"状态"</th>
                            <th class="wb-dl-c-acts" aria-label="操作"></th>
                        </tr>
                    </thead>
                    <tbody>{rows}</tbody>
                </table>
            </div>
            <div class="wb-dl-foot" class:hidden=move || { pages() < 2 }>
                <Pager page=page total=Signal::derive(move || items.get().len()) per=rec_per />
            </div>
        }
        .into_any()
    };

    let count_label = move || {
        let n = items.get().len();
        let t = total.get();
        if t > n as i64 {
            format!("显示前 {n} 条 / 共 {t} 条")
        } else {
            format!("{n} 条")
        }
    };

    view! {
        <div class="ty-page wb-m-dl">
            <PageHead title="下载" sub="在线歌曲下载队列与历史记录" />

            <div class="wb-m-dl-bar">
                <div class="wb-m-dl-stats">
                    <div class="wb-m-dl-stat">
                        <span class="num">{move || counts.get().running}</span>
                        <span class="lbl">"进行中"</span>
                    </div>
                    <div class="wb-m-dl-stat">
                        <span class="num">{move || counts.get().pending}</span>
                        <span class="lbl">"排队"</span>
                    </div>
                    <div class="wb-m-dl-stat">
                        <span class="num">{move || pending.get().len()}</span>
                        <span class="lbl">"等待下载"</span>
                    </div>
                    <div class="wb-m-dl-stat">
                        <span class="num">{move || counts.get().done}</span>
                        <span class="lbl">"完成"</span>
                    </div>
                    <div class="wb-m-dl-stat">
                        <span class="num">{move || counts.get().failed}</span>
                        <span class="lbl">"失败"</span>
                    </div>
                    <div class="wb-m-dl-stat">
                        <span class="num">{move || counts.get().paused}</span>
                        <span class="lbl">"已暂停"</span>
                    </div>
                </div>
                <div class="wb-m-dl-ctl">
                    // t130：全局暂停 / 继续。按钮文案按当前状态给，不让人猜。
                    <button
                        class="ty-btn ghost"
                        aria-pressed=move || if paused.get() { "true" } else { "false" }
                        title=move || {
                            if paused.get() { "继续全部下载" } else { "暂停全部下载（在跑的任务会被挂起，可续传）" }
                        }
                        on:click=move |_| {
                            let now = !paused.get_untracked();
                            spawn_local(async move {
                                let r = if now {
                                    api::downloads_pause().await
                                } else {
                                    api::downloads_resume().await
                                };
                                match r {
                                    Ok(_) => s.toast(if now {
                                        "已暂停全部下载"
                                    } else {
                                        "已继续全部下载"
                                    }),
                                    Err(e) => s.toast(e),
                                }
                                fetch();
                            });
                        }
                    >
                        <span class:hidden=move || paused.get()>
                            <Icon name="i-pause" />
                        </span>
                        <span class:hidden=move || !paused.get()>
                            <Icon name="i-play" />
                        </span>
                        {move || if paused.get() { "全部继续" } else { "全部暂停" }}
                    </button>
                    <label class="dl-opt">
                        <span class="dim small">"并发"</span>
                        <select
                            class="ty-select"
                            title="同时下载的任务数（1–8）"
                            on:change=move |ev| {
                                let v: i64 = event_target_value(&ev).parse().unwrap_or(3).clamp(1, 8);
                                crate::logic::settings::save(
                                    s,
                                    serde_json::json!({ "downloadConcurrency": v }),
                                );
                            }
                        >
                            {(1..=8)
                                .map(|n| {
                                    view! {
                                        <option
                                            value=n.to_string()
                                            selected=move || s.settings.get().download_concurrency == n
                                        >
                                            {n.to_string()}
                                        </option>
                                    }
                                })
                                .collect_view()}
                        </select>
                    </label>
                    <label class="dl-opt">
                        <span class="dim small">"限速 KB/s"</span>
                        <input
                            class="ty-input num"
                            type="number"
                            min="0"
                            max="1048576"
                            step="64"
                            title="0 = 不限速"
                            prop:value=move || s.settings.get().download_rate_kbps.to_string()
                            on:change=move |ev| {
                                let raw = event_target_value(&ev);
                                match raw.trim().parse::<i64>() {
                                    Ok(v) if (0..=1_048_576).contains(&v) => crate::logic::settings::save(
                                        s,
                                        serde_json::json!({ "downloadRateKbps": v }),
                                    ),
                                    _ => s.toast("限速只能是 0–1048576 KB/s（0 = 不限）"),
                                }
                            }
                        />
                    </label>
                    <button class="ty-btn ghost" title="刷新下载队列与记录" on:click=move |_| fetch()>
                        <Icon name="i-swap" />
                        "刷新"
                    </button>
                    <button
                        class="ty-btn ghost"
                        title="清空下载记录"
                        on:click=move |_| {
                            let mode = s.settings.get().delete_mode.trim().to_ascii_lowercase();
                            let with_file = mode == "file" || mode == "purge";
                            let msg = if with_file {
                                "将清空全部下载记录，并按当前删除方式同时删除磁盘上的已下载文件（不可恢复）。"
                            } else {
                                "将清空全部下载记录（保留磁盘文件）。"
                            };
                            s.confirm(
                                "清空下载记录",
                                msg,
                                "清空",
                                true,
                                move || {
                                    clear_download_records(with_file, fetch);
                                },
                            );
                        }
                    >
                        <Icon name="i-trash" />
                        "清空记录"
                    </button>
                </div>
            </div>

            <ErrLine err=err />

            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"等待下载"</h2>
                    <span class="dim">
                        {move || {
                            let n = pending.get().len();
                            if n == 0 {
                                String::new()
                            } else {
                                format!("{n} 首")
                            }
                        }}
                    </span>
                </div>
                <Show
                    when=move || !pending.get().is_empty()
                    fallback=|| view! { <Empty text="没有等待下载的歌曲" /> }
                >
                    <div class="q-list wb-m-dl-tasks">{pending_rows}</div>
                </Show>
            </section>

            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"进行中"</h2>
                    <Show when=move || paused.get() fallback=|| ()>
                        <span class="tag run">"已全局暂停"</span>
                    </Show>
                </div>
                <Show
                    when=move || !tasks.get().is_empty()
                    fallback=|| view! { <Empty text="没有进行中的任务" /> }
                >
                    <div class="q-list wb-m-dl-tasks">{task_rows}</div>
                </Show>
            </section>

            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"下载记录"</h2>
                    <span class="dim">{count_label}</span>
                </div>
                {records_body}
            </section>
        </div>
    }
}

/// 单条下载记录行。
fn download_row<F: Fn() + Copy + Send + Sync + 'static>(
    d: Download,
    s: Store,
    reload: F,
) -> impl IntoView {
    let id_sv = StoredValue::new(d.id.clone());
    let path_sv = StoredValue::new(d.path.clone());
    let ok = d.ok;

    let title = title_of(&d);
    let singer = d.singer.trim().to_string();
    let album = d.album.trim().to_string();
    let artist_disp = if singer.is_empty() {
        "—".to_string()
    } else {
        singer.clone()
    };
    let album_disp = if album.is_empty() {
        "—".to_string()
    } else {
        album.clone()
    };
    let src_label = crate::source::label(&d.source);
    let src_tip = format!("来源平台：{}（{}）", src_label, d.source);
    let fmt = fmt_of_path(&d.path);
    let size = fmt_size(d.bytes as f64);
    let when = fmt_when_iso(&d.at.to_string());
    let error = d.error.trim().to_string();
    let file_name = file_name_of(&d.path);
    let full_title = if file_name.is_empty() {
        title.clone()
    } else {
        format!("{title}\n{file_name}")
    };
    let can_retry = !ok && !d.source.trim().is_empty() && !d.id.trim().is_empty();
    let can_copy = ok && !d.path.trim().is_empty();
    let raw_cover = d.cover.trim();
    let cover = if raw_cover.is_empty() {
        String::new()
    } else {
        img_src(raw_cover)
    };
    let retry_sv = StoredValue::new((
        d.source.clone(),
        d.id.clone(),
        title.clone(),
        singer.clone(),
        album.clone(),
    ));

    view! {
        <tr class:bad=move || !ok>
            <td class="wb-h-c-title wb-dl-c-title">
                <div class="tt">
                    <span class="row-cover wb-dl-cover" aria-hidden="true">
                        {if cover.is_empty() {
                            view! { <Icon name="i-music" /> }.into_any()
                        } else {
                            view! {
                                <img
                                    src=cover.clone()
                                    alt=""
                                    loading="lazy"
                                    decoding="async"
                                />
                            }
                            .into_any()
                        }}
                    </span>
                    <span class="tt-txt">
                        <span class="tt-name" title=full_title.clone()>
                            {title.clone()}
                        </span>
                        <span class="wb-h-meta">
                            {(!fmt.is_empty()).then(|| view! {
                                <span class="wb-h-chip fmt" title="格式（按保存文件扩展名识别）">
                                    {fmt.clone()}
                                </span>
                            })}
                            // 下载成功 = 文件已落盘，统一加「本地歌曲」徽标（与曲库/队列一致）。
                            {ok.then(|| view! {
                                <span class="wb-h-chip local wb-dl-meta-local" title="已保存到本地磁盘（本地歌曲）">
                                    {crate::util::LOCAL_BADGE}
                                </span>
                            })}
                            <span class="wb-h-chip src wb-dl-meta-src" title=src_tip.clone()>
                                {src_label.clone()}
                            </span>
                            {(!ok && !error.is_empty()).then(|| view! {
                                <span class="wb-dl-err" title=error.clone()>{error.clone()}</span>
                            })}
                        </span>
                    </span>
                </div>
            </td>
            <td class="wb-dl-c-artist" title=artist_disp.clone()>{artist_disp.clone()}</td>
            <td class="wb-dl-c-album" title=album_disp.clone()>{album_disp.clone()}</td>
            <td class="wb-dl-c-src">
                <span class="wb-h-chip src" title=src_tip.clone()>{src_label.clone()}</span>
            </td>
            <td class="wb-dl-c-size num">{size}</td>
            <td class="wb-dl-c-time">{when}</td>
            <td class="wb-dl-c-state">
                {if ok {
                    view! { <span class="tag ok">"完成"</span> }.into_any()
                } else {
                    view! {
                        <span class="tag bad" title=error.clone()>"失败"</span>
                    }.into_any()
                }}
            </td>
            <td class="act wb-dl-c-acts">
                {can_retry.then(|| view! {
                    <button
                        class="icon-btn"
                        title="重试下载"
                        aria-label="重试下载"
                        on:click=move |_| {
                            let (src, guid, name, singer, album) = retry_sv.get_value();
                            if src.trim().is_empty() || guid.trim().is_empty() {
                                s.toast("这一条缺少在线源信息，无法重试");
                                return;
                            }
                            s.toast("正在重新解析并加入下载…");
                            spawn_local(async move {
                                match api::download_retry(&src, &guid, &name, &singer, &album, 0)
                                    .await
                                {
                                    Ok(_) => {
                                        s.toast("已重新加入下载队列");
                                        reload();
                                    }
                                    Err(e) => crate::state::toast_err(&format!("重试失败：{e}")),
                                }
                            });
                        }
                    >
                        <Icon name="i-swap" />
                    </button>
                })}
                {can_copy.then(|| view! {
                    <button
                        class="icon-btn"
                        title="复制保存路径"
                        aria-label="复制保存路径"
                        on:click=move |_| {
                            let p = path_sv.get_value();
                            let p = p.trim().to_string();
                            if p.is_empty() {
                                s.toast("这一行还没有保存路径");
                            } else {
                                crate::util::copy_text(&p);
                            }
                        }
                    >
                        <Icon name="i-folder" />
                    </button>
                })}
                <button
                    class="icon-btn"
                    title="删除这条下载记录"
                    aria-label="删除这条下载记录"
                    on:click=move |_| {
                        let id = id_sv.get_value();
                        let mode = s.settings.get().delete_mode.trim().to_ascii_lowercase();
                        if mode == "ask" {
                            let id = id.clone();
                            s.confirm(
                                "删除下载记录",
                                "同时删除已下载到磁盘的文件？",
                                "删除记录和文件",
                                true,
                                move || delete_download_record(id.clone(), true, reload),
                            );
                        } else {
                            delete_download_record(
                                id,
                                mode == "file" || mode == "purge",
                                reload,
                            );
                        }
                    }
                >
                    <Icon name="i-trash" />
                </button>
            </td>
        </tr>
    }
}

/// 从保存路径的扩展名推断格式（DownloadRecord 没有 format 字段）。
fn fmt_of_path(path: &str) -> String {
    let name = file_name_of(path);
    match name.rsplit_once('.') {
        Some((_, ext))
            if !ext.is_empty()
                && ext.len() <= 5
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            ext.to_ascii_lowercase()
        }
        _ => String::new(),
    }
}

/// 保存路径里的文件名（含扩展名）。
fn file_name_of(path: &str) -> String {
    let p = path.trim();
    if p.is_empty() {
        return String::new();
    }
    p.rsplit(['/', '\\']).next().unwrap_or("").to_string()
}

/// 记录标题；name 为空时退回文件名（去扩展名），再不行给占位。
fn title_of(d: &Download) -> String {
    let n = d.name.trim();
    if !n.is_empty() {
        return n.to_string();
    }
    let f = file_name_of(&d.path);
    match f.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ if !f.is_empty() => f,
        _ => "(未命名)".to_string(),
    }
}

/// 删除一条下载记录：必等接口返回后再刷新列表（旧实现先刷新后请求，
/// 第一次点看起来没反应、要点两次），并按全局「删除方式」决定是否连带删文件。
fn delete_download_record<F: Fn() + Copy + Send + Sync + 'static>(
    id: String,
    with_file: bool,
    reload: F,
) {
    spawn_local(async move {
        match api::download_delete(&id, with_file).await {
            Ok(v) => {
                let failed = v.get("filesFailed").and_then(|x| x.as_i64()).unwrap_or(0);
                if failed > 0 {
                    crate::state::toast_err(&format!("记录已删除，但有 {failed} 个文件没删掉"));
                } else if with_file {
                    crate::state::toast("已删除下载记录和文件");
                } else {
                    crate::state::toast("已删除下载记录");
                }
            }
            Err(e) => crate::state::toast_err(&format!("删除失败：{e}")),
        }
        reload();
    });
}

fn clear_download_records<F: Fn() + Copy + Send + Sync + 'static>(with_file: bool, reload: F) {
    spawn_local(async move {
        match api::downloads_clear(with_file).await {
            Ok(v) => {
                let removed = v.get("removed").and_then(|x| x.as_i64()).unwrap_or(0);
                let failed = v.get("filesFailed").and_then(|x| x.as_i64()).unwrap_or(0);
                if failed > 0 {
                    crate::state::toast_err(&format!(
                        "已清空 {removed} 条记录，但有 {failed} 个文件没删掉"
                    ));
                } else {
                    crate::state::toast(&format!("已清空 {removed} 条下载记录"));
                }
            }
            Err(e) => crate::state::toast_err(&format!("清空失败：{e}")),
        }
        reload();
    });
}
