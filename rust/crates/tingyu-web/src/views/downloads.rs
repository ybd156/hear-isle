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
        paused: 0,
    });
    let tasks = RwSignal::new(Vec::<serde_json::Value>::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    // t130：全局暂停开关（服务端顶层 `paused`）。
    let paused = RwSignal::new(false);

    let reload = move || {
        loading.set(true);
        spawn_local(async move {
            match api::downloads(200).await {
                Ok(v) => {
                    counts.set(v.counts);
                    tasks.set(v.tasks);
                    items.set(v.items);
                    paused.set(v.paused);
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
            // 「还有活」= 排队 + 下载中 + 被全局暂停挂起的。只有三类都归零才停轮询，
            // 否则暂停期间界面会停在旧数字上（t130 的 paused 也算活动）。
            let running = |c: &api::DownloadCounts| c.pending + c.running + c.paused;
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
                // 全局暂停时队列几乎不动，用 5s 慢轮询代替 2s，避免空转。
                let wait = if paused.get_untracked() {
                    5_000
                } else {
                    match fails {
                        0 => 2_000,
                        1 => 4_000,
                        _ => 10_000,
                    }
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
                        paused.set(v.paused);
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
                                        s.toast("正在重新解析并加入下载…");
                                        spawn_local(async move {
                                            match crate::api::download_retry(
                                                &src, &guid, &name, &singer, &album, dur,
                                            )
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
                let singer = d.singer.trim();
                let album = d.album.trim();
                let sub = match (singer.is_empty(), album.is_empty()) {
                    (true, true) => String::new(),
                    (false, true) => singer.to_string(),
                    (true, false) => album.to_string(),
                    (false, false) => format!("{singer} · {album}"),
                };
                let full_title = if sub.is_empty() {
                    d.name.clone()
                } else {
                    format!("{} · {}", d.name, sub)
                };
                view! {
                    <tr class:bad=move || !ok>
                        <td class="col-name wb-m-dl-name" title=full_title>
                            <div class="t-title">{d.name.clone()}</div>
                            {(!sub.is_empty())
                                .then(|| view! { <div class="t-sub">{sub.clone()}</div> })}
                        </td>
                        // 源名统一走 source::label()：后端给的是 key（`wy`/`kw`…），
                        // 直出 key 用户看不懂。
                        <td class="col-src">{crate::source::label(&d.source)}</td>
                        <td class="col-size num">{fmt_size(d.bytes as f64)}</td>
                        <td class="col-time">{fmt_when_iso(&d.at.to_string())}</td>
                        <td>
                            <Show when=move || !ok fallback=|| view! { <span class="tag ok">"完成"</span> }>
                                <span class="tag bad" title=d.error.clone()>"失败"</span>
                            </Show>
                        </td>
                        <td class="col-acts">
                            <button
                                class="icon-btn"
                                title="删除这条下载记录"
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
            })
            .collect_view()
    };

    view! {
        <div class="ty-page wb-m-dl">
            <PageHead title="下载" sub="在线歌曲下载队列与历史" />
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
                    " 里点下载，或在歌曲行点下载图标。"
                </p>
            </Show>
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
                                reload();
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
                    <button class="ty-btn ghost" on:click=move |_| reload()>
                        <Icon name="i-swap" />
                        "刷新"
                    </button>
                    <button
                        class="ty-btn ghost"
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
                                    clear_download_records(with_file, reload);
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
                    <div class="q-list wb-m-dl-tasks">{task_rows}</div>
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
                    <div class="tracks-wrap wb-m-dl-wrap">
                    <table class="tracks wb-m-dl-table">
                        <thead>
                            <tr>
                                <th class="col-name">"歌曲"</th>
                                <th class="col-src">"来源"</th>
                                <th class="col-size num">"大小"</th>
                                <th class="col-time">"时间"</th>
                                <th class="col-state">"状态"</th>
                                <th></th>
                            </tr>
                        </thead>
                        <tbody>{rows}</tbody>
                    </table>
                    </div>
                </Show>
            </section>
        </div>
    }
}

/// 删除一条下载记录：必等接口返回后再刷新列表（旧实现先刷新后请求，
/// 第一次点看起来没反应、要点两次），并按全局「删除方式」决定是否连带删文件。
fn delete_download_record<F: Fn() + Copy + 'static>(id: String, with_file: bool, reload: F) {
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

fn clear_download_records<F: Fn() + Copy + 'static>(with_file: bool, reload: F) {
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
