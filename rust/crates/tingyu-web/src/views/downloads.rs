//! 下载中心：任务进度 + 下载记录。

use leptos::prelude::*;
use leptos::task::spawn_local;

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
