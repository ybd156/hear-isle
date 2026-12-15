//! 下载中心：任务进度 + 下载记录。

use leptos::prelude::*;
use leptos::task::spawn_local;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::api::{self, Download};
use crate::components::icons::Icon;
use crate::state::store;
use crate::util::{fmt_size, fmt_when_iso};
use crate::views::{Empty, ErrLine, PageHead, Spinner};

#[component]
pub fn Downloads() -> impl IntoView {
    let s = store();
    let items = RwSignal::new(Vec::<Download>::new());
    let counts = RwSignal::new(api::DownloadCounts {
        pending: 0,
        running: 0,
        done: 0,
        failed: 0,
        records: 0,
        tasks: 0,
    });
    let tasks = RwSignal::new(Vec::<serde_json::Value>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    let reload = move || {
        loading.set(true);
        spawn_local(async move {
            match api::downloads(200).await {
                Ok(v) => {
                    counts.set(v.counts);
                    tasks.set(v.tasks);
                    items.set(v.items);
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    };

    Effect::new(move |_| {
        let _ = s.reload.get();
        reload();
    });

    // t112：有「下载中/排队」任务时每 2s 自动拉一次，全部进入终态就停。
    // 三条硬约束：①切走路由必须停（on_cleanup 置位）；②终态后不留永久定时器；
    // ③连续失败退避 2s → 4s → 10s（网络断了别继续每 2s 打一次）。
    let stop = Arc::new(AtomicBool::new(false));
    leptos::prelude::on_cleanup({
        let stop = Arc::clone(&stop);
        move || stop.store(true, Ordering::Relaxed)
    });
    spawn_local({
        let stop = Arc::clone(&stop);
        async move {
            let running = |c: &api::DownloadCounts| c.pending + c.running;
            let mut fails: u32 = 0;
            // 首屏那次 reload 是异步的，先等它落地再判断「有没有活动任务」，
            // 否则读到全 0 就退出，等于永远不轮询。
            gloo_timers::future::TimeoutFuture::new(600).await;
            if stop.load(Ordering::Relaxed) {
                return;
            }
            // 初次加载失败时队列状态未知（可能正有任务在跑），按退避重试几次再收手；
            // 加载成功且没有活动任务才算「真的没事」，直接退出，不留定时器。
            if running(&counts.get_untracked()) == 0 && err.get_untracked().is_empty() {
                return;
            }
            loop {
                let wait = match fails {
                    0 => 2_000,
                    1 => 4_000,
                    _ => 10_000,
                };
                gloo_timers::future::TimeoutFuture::new(wait).await;
                if stop.load(Ordering::Relaxed)
                    || !crate::util::current_hash().starts_with("#/downloads")
                {
                    return;
                }
                match api::downloads(200).await {
                    Ok(v) => {
                        fails = 0;
                        let still = running(&v.counts);
                        counts.set(v.counts);
                        tasks.set(v.tasks);
                        items.set(v.items);
                        if still == 0 {
                            return; // 全部终态：停轮询
                        }
                    }
                    // 轮询失败不打扰用户（首屏已有 ErrLine），只记退避档位；
                    // 连败 3 次（2s + 4s + 10s）就收手，别一直打。
                    Err(_) => {
                        fails = fails.saturating_add(1);
                        if fails >= 3 {
                            return;
                        }
                    }
                }
            }
        }
    });

    let task_rows = move || {
        tasks
            .get()
            .into_iter()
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
                // t110：t6 在任务行上加了 percent（0..1）；老服务端没有这个键 → None，退回 sizeText。
                let pct = t.get("percent").and_then(|v| v.as_f64());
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
                let can_cancel = state == "running" || state == "queued" || state == "pending";
                let state_label = match state.as_str() {
                    "queued" | "pending" => "排队中",
                    "running" => "下载中",
                    "done" => "已完成",
                    "failed" => "失败",
                    "cancelled" => "已取消",
                    other => other,
                }
                .to_string();
                view! {
                    <div class="q-item">
                        <div class="q-main">
                            <div class="q-title">{name}</div>
                            <div class="q-sub">
                                <span class="tag">{state_label}</span>
                                <span>{sub}</span>
                                <span class="dim">{size_text}</span>
                                {pct.map(|p| {
                                    view! {
                                        <span class="num">
                                            {format!("{:.0}%", (p * 100.0).clamp(0.0, 100.0))}
                                        </span>
                                    }
                                })}
                            </div>
                        </div>
                        <div class="q-acts">
                            <Show when=move || can_cancel fallback=|| ()>
                                <button
                                    class="icon-btn"
                                    title="取消"
                                    on:click=move |_| {
                                        let id = id_sv.get_value();
                                        spawn_local(async move {
                                            let _ = api::download_cancel(&id).await;
                                        });
                                        reload();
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
                                        spawn_local(async move {
                                            match crate::api::download_retry(
                                                &src, &guid, &name, &singer, &album, dur,
                                            )
                                            .await
                                            {
                                                Ok(_) => s.toast("已重新加入下载队列"),
                                                Err(e) => s.toast(e),
                                            }
                                        });
                                        reload();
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
                                    if p.is_empty() {
                                        s.toast("这一行还没有保存路径");
                                    } else {
                                        // util::copy_text 已经负责 toast「已复制」
                                        crate::util::copy_text(&p);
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

    let rows = move || {
        items
            .get()
            .into_iter()
            .map(|d| {
                let id_sv = StoredValue::new(d.id.clone());
                let ok = d.ok;
                view! {
                    <tr class:bad=move || !ok>
                        <td class="col-name">
                            <div class="t-title">{d.name.clone()}</div>
                            <div class="t-sub">
                                {format!("{} · {}", d.singer, d.album)}
                            </div>
                        </td>
                        <td>{d.source.clone()}</td>
                        <td>{fmt_size(d.bytes as f64)}</td>
                        <td>{fmt_when_iso(&d.at.to_string())}</td>
                        <td>
                            <Show when=move || !ok fallback=|| view! { <span class="tag ok">"完成"</span> }>
                                <span class="tag bad" title=d.error.clone()>"失败"</span>
                            </Show>
                        </td>
                        <td class="col-acts">
                            <button
                                class="icon-btn"
                                title="删除记录（保留文件）"
                                on:click=move |_| {
                                    let id = id_sv.get_value();
                                    spawn_local(async move {
                                        let _ = api::download_delete(&id, false).await;
                                    });
                                    reload();
                                }
                            >
                                <Icon name="i-trash" />
                            </button>
                        </td>
                    </tr>
                }
            })
            .collect_view()
    };

    view! {
        <div class="ty-page">
            <PageHead title="下载" sub="在线曲目下载队列与历史" />
            <Show
                when=move || {
                    let c = counts.get();
                    c.running + c.pending + c.done + c.failed == 0 && tasks.get().is_empty()
                        && items.get().is_empty()
                }
                fallback=|| ()
            >
                <p class="hint">
                    "还没有下载任务。到 " <a class="link" href="#/online">"在线搜索"</a>
                    " 里点下载，或在曲目行点下载图标。"
                </p>
            </Show>
            <div class="ty-stat-row">
                <div class="ty-stat">
                    <span class="num">{move || counts.get().running}</span>
                    <span class="lbl">"进行中"</span>
                </div>
                <div class="ty-stat">
                    <span class="num">{move || counts.get().pending}</span>
                    <span class="lbl">"排队"</span>
                </div>
                <div class="ty-stat">
                    <span class="num">{move || counts.get().done}</span>
                    <span class="lbl">"完成"</span>
                </div>
                <div class="ty-stat">
                    <span class="num">{move || counts.get().failed}</span>
                    <span class="lbl">"失败"</span>
                </div>
                <div class="ty-actions">
                    <button class="ty-btn ghost" on:click=move |_| reload()>
                        <Icon name="i-swap" />
                        "刷新"
                    </button>
                    <button
                        class="ty-btn ghost"
                        on:click=move |_| {
                            s.confirm(
                                "清空记录",
                                "将清空全部下载记录（文件保留）。",
                                "清空",
                                true,
                                move || {
                                    spawn_local(async move {
                                        let _ = api::downloads_clear(false).await;
                                    });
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
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>

            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"进行中"</h2>
                </div>
                <Show
                    when=move || !tasks.get().is_empty()
                    fallback=|| view! { <Empty text="没有进行中的任务" /> }
                >
                    <div class="q-list">{task_rows}</div>
                </Show>
            </section>

            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"下载记录"</h2>
                    <span class="dim">{move || format!("{} 条", items.get().len())}</span>
                </div>
                <Show
                    when=move || !items.get().is_empty()
                    fallback=|| view! { <Empty text="还没有下载记录" /> }
                >
                    <table class="tracks">
                        <thead>
                            <tr>
                                <th>"曲目"</th>
                                <th>"来源"</th>
                                <th>"大小"</th>
                                <th>"时间"</th>
                                <th>"状态"</th>
                                <th></th>
                            </tr>
                        </thead>
                        <tbody>{rows}</tbody>
                    </table>
                </Show>
            </section>
        </div>
    }
}
