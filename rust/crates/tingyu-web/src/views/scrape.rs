//! 刮削视图：按字段补齐元数据（可预览）。

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use crate::api::{self, ScrapeItem, ScrapeResp};
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{Empty, ErrLine, PageHead, Spinner};

/// 与服务端白名单逐字一致（`tingyu-core/src/media/scrape.rs` 的 `FIELD_ORDER`，
/// 同 Go `tingyu/scrape.go` 的 `scrapeFieldOrder`）：多勾一项就会被 400
/// 「不支持的字段：xxx」挡下，所以这里只能列这 6 项。
const FIELDS: &[(&str, &str)] = &[
    ("cover", "封面"),
    ("album", "专辑"),
    ("artist", "歌手"),
    ("year", "年份"),
    ("genre", "曲风"),
    ("lyric", "歌词"),
];

/// 「歌名 - 歌手」，任一侧为空就只显示另一侧。
fn writer_join(name: &str, artist: &str) -> String {
    match (name.is_empty(), artist.is_empty()) {
        (false, false) => format!("{name} - {artist}"),
        (false, true) => name.to_string(),
        (true, false) => artist.to_string(),
        (true, true) => String::new(),
    }
}

/// `[[字段, 原因], …]`（applied/skipped）与 `["原因", …]`（errors）统一成
/// 「字段：原因；…」，两种形状都吃，缺键返回空串。
fn pairs_text(pairs: &[Value]) -> String {
    pairs
        .iter()
        .filter_map(|e| match e {
            Value::String(s) => Some(s.clone()),
            Value::Array(t) => {
                let field = t.first().and_then(|x| x.as_str()).unwrap_or("");
                let why = t.get(1).and_then(|x| x.as_str()).unwrap_or("");
                Some(if field.is_empty() {
                    why.to_string()
                } else {
                    format!("{field}：{why}")
                })
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("；")
}

/// 一条结果行的右侧呈现：标签（颜色类 + 文字）+ 一句话文案。
struct RowNote {
    /// 追加到 `.tag` 上的颜色类：`ok` / `bad` / 空串（中性）。
    cls: &'static str,
    /// 标签文字，直接告诉用户下一步做什么；空串表示不显示标签（旧服务端降级路径）。
    label: &'static str,
    text: String,
}

/// 按 t61 的 `state` 分派文案。
///
/// 四种「没更新」必须互不相同，因为用户动作完全不同：
/// - `no-candidate`：源里根本没有这首歌 → 换源 / 核对曲名；
/// - `no-match`：有候选但都不像 → 改曲名 / 换源；
/// - `search-failed`：源搜索本身失败 → 稍后重试；
/// - `up-to-date`：本来就没事 → 什么都不用做。
///
/// `reasonDetail` 是服务端写好的中文，非空时优先直接展示，不再自己拼。
fn row_note(it: &ScrapeItem) -> RowNote {
    let n = it.applied_n();
    let detail = it.reason_detail.trim();
    // 改造前的文案逻辑（只在服务端没给 `state`、或 `state` 是未知值时使用）。
    let legacy = || {
        let err = if it.error.trim().is_empty() {
            it.errors.join("；")
        } else {
            it.error.trim().to_string()
        };
        if !err.is_empty() {
            return err;
        }
        let skipped = pairs_text(&it.skipped);
        if !skipped.is_empty() {
            format!("跳过：{skipped}")
        } else if n > 0 {
            format!("更新 {n} 项")
        } else {
            "无变化".to_string()
        }
    };
    let with_detail = |fallback: &str| {
        if detail.is_empty() {
            fallback.to_string()
        } else {
            detail.to_string()
        }
    };
    match it.state.as_str() {
        "applied" => RowNote {
            cls: "ok",
            label: "已更新",
            text: if detail.is_empty() {
                format!("更新 {n} 项")
            } else {
                detail.to_string()
            },
        },
        "partial" => RowNote {
            cls: "",
            label: "部分更新",
            text: with_detail(&format!("更新 {n} 项，其余字段失败")),
        },
        "up-to-date" => RowNote {
            cls: "",
            label: "已最新",
            text: with_detail("已经是最新的，无需改动"),
        },
        "no-candidate" => RowNote {
            cls: "bad",
            label: "可换源",
            text: with_detail("源里查不到这首歌：源搜索没有返回候选（可换源，或核对曲目名/歌手）"),
        },
        "no-match" => RowNote {
            cls: "bad",
            label: "可改曲名",
            text: with_detail("有候选但都不像这首歌（可换源，或核对曲目名/歌手）"),
        },
        "search-failed" => RowNote {
            cls: "",
            label: "可重试",
            text: with_detail("源搜索失败（超时/上游报错），可稍后重试"),
        },
        "stopped" => RowNote {
            cls: "",
            label: "未处理",
            text: with_detail("总预算用完，未处理"),
        },
        "error" => RowNote {
            cls: "bad",
            label: "失败",
            text: with_detail(&legacy()),
        },
        // 旧服务端（没有 `state`）或将来新增的未知状态：原样退回改造前文案。
        _ => RowNote {
            cls: "",
            label: "",
            text: legacy(),
        },
    }
}

#[component]
pub fn Scrape() -> impl IntoView {
    let s = store();
    // t110：曲库多选后跳过来是 `#/scrape?ids=a,b,c`。预填走 hash query（只读一次初值），
    // 之后文本框仍可自由编辑；没有预填时保持原来的手动粘贴路径。
    let prefill = crate::util::current_hash()
        .split_once("?ids=")
        .map(|(_, v)| v.replace(',', " "))
        .map(|v| {
            v.split_whitespace()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let prefilled_n = prefill.split_whitespace().count();
    let ids = RwSignal::new(prefill);
    let picked = RwSignal::new(
        FIELDS
            .iter()
            .map(|(k, _)| k.to_string())
            .collect::<std::collections::HashSet<String>>(),
    );
    let overwrite = RwSignal::new(false);
    let dry = RwSignal::new(true);
    let resp = RwSignal::new(Option::<ScrapeResp>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(false);

    let run = move || {
        let id_list: Vec<String> = ids
            .get()
            .split(|c: char| c == ',' || c == '\n' || c == ' ')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let fields: Vec<String> = FIELDS
            .iter()
            .map(|(k, _)| k.to_string())
            .filter(|k| picked.get().contains(k))
            .collect();
        if fields.is_empty() {
            err.set("至少选择一个字段".into());
            return;
        }
        let ow = overwrite.get();
        let dr = dry.get();
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            match api::scrape(&id_list, &fields, ow, dr).await {
                Ok(v) => resp.set(Some(v)),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    };

    let field_chips = move || {
        FIELDS
            .iter()
            .map(|(k, label)| {
                let key = k.to_string();
                let key2 = key.clone();
                let on = move || picked.get().contains(&key2);
                view! {
                    <button
                        class="ty-chip"
                        class:active=on
                        on:click=move |_| {
                            let mut set = picked.get();
                            if !set.remove(&key) {
                                set.insert(key.clone());
                            }
                            picked.set(set);
                        }
                    >
                        {*label}
                    </button>
                }
            })
            .collect_view()
    };

    let result_rows = move || {
        resp.get()
            .map(|r| {
                // 服务端（`core_backend::scrape`）主导字段是 `items`；`results` 只在
                // 早期 Go 形状里出现，会落进 `rest`，留作兜底。
                let mut rows: Vec<Value> = r.items.clone();
                if rows.is_empty() {
                    if let Some(v) = r.rest.get("results") {
                        rows = v.as_array().cloned().unwrap_or_default();
                    }
                }
                rows
                    .iter()
                    .map(|v| {
                        // 逐条宽松解析：某条字段类型漂移只影响这一行，不会连带整页。
                        let it = ScrapeItem::from_value(v);
                        let note = row_note(&it);
                        let title = it.display_title().to_string();
                        let candidate = it.candidate.clone();
                        let sub = if candidate.is_empty() {
                            writer_join(&title, &it.artist)
                        } else {
                            format!("{} · 音源 {}", writer_join(&title, &it.artist), candidate)
                        };
                        let right = if note.label.is_empty() {
                            view! { <span class="dim">{note.text}</span> }.into_any()
                        } else {
                            view! {
                                <span class="dim">
                                    <span class=format!("tag {}", note.cls)>{note.label}</span>
                                    " "
                                    {note.text}
                                </span>
                            }
                            .into_any()
                        };
                        view! {
                            <div class="ty-row">
                                <span class="name">{sub}</span>
                                {right}
                            </div>
                        }
                    })
                    .collect_view()
            })
            .unwrap_or_default()
    };

    // 汇总一句话：t61 的 `note`（服务端已经写好人话），为空时不占位。
    let note_line = move || resp.get().map(|r| r.note).unwrap_or_default();

    // 汇总计数一行摘要。`noCandidate` / `noMatch` / `searchFailed` 三者动作不同
    // （换源 / 改曲名 / 重试），文案必须分开写，不能合并成「失败」。
    let counts_line = move || {
        let Some(r) = resp.get() else {
            return String::new();
        };
        let c = r.counts;
        let mut parts: Vec<String> = Vec::new();
        if c.applied > 0 {
            parts.push(format!("更新 {}", c.applied));
        }
        if c.up_to_date > 0 {
            parts.push(format!("已最新 {}", c.up_to_date));
        }
        if c.no_candidate > 0 {
            parts.push(format!("查不到 {}（可换源）", c.no_candidate));
        }
        if c.no_match > 0 {
            parts.push(format!("不像 {}（可改曲名）", c.no_match));
        }
        if c.search_failed > 0 {
            parts.push(format!("搜索失败 {}（可重试）", c.search_failed));
        }
        if c.failed > 0 {
            parts.push(format!("失败 {}", c.failed));
        }
        if c.stopped > 0 {
            parts.push(format!("未处理 {}", c.stopped));
        }
        parts.join(" · ")
    };

    view! {
        <div class="ty-page">
            <PageHead title="刮削" sub="从在线音源补齐曲目元数据" />

            // 空态引导：说明「范围」怎么来（留空 = 全库 / 粘贴曲目 ID），
            // 跑过一次后不再显示。
            <Show
                when=move || ids.get().trim().is_empty() && resp.get().is_none() && !loading.get()
                fallback=|| ()
            >
                <section class="ty-sec">
                    <div class="empty">
                        <p class="hint">
                            "还没指定范围：服务端要求至少一个曲目 ID（空列表会返回「没有选中曲目」）。到「曲目」「专辑」页选中条目后，把曲目 ID 粘到下面的文本框。"
                        </p>
                    </div>
                </section>
            </Show>

            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"刮削字段"</h2>
                    <button
                        class="link"
                        on:click=move |_| {
                            let all: std::collections::HashSet<String> =
                                FIELDS.iter().map(|(k, _)| k.to_string()).collect();
                            if picked.get().len() == FIELDS.len() {
                                picked.set(Default::default());
                            } else {
                                picked.set(all);
                            }
                        }
                    >
                        "全选 / 反选"
                    </button>
                </div>
                <div class="ty-chips">{field_chips}</div>
            </section>

            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"范围"</h2>
                </div>
                <Show when=move || prefilled_n != 0 fallback=|| ()>
                    <p class="hint dim">
                        {format!("已从曲库带入 {prefilled_n} 首（可继续编辑）")}
                    </p>
                </Show>
                <textarea
                    class="ty-textarea"
                    rows="4"
                    placeholder="必填：粘贴曲目 ID（逗号 / 空格 / 换行分隔）"
                    prop:value=move || ids.get()
                    on:input=move |ev| ids.set(event_target_value(&ev))
                ></textarea>
                <div class="ty-actions">
                    <label class="ty-check">
                        <input
                            type="checkbox"
                            prop:checked=move || overwrite.get()
                            on:change=move |ev| overwrite.set(event_target_checked(&ev))
                        />
                        <span>"覆盖已有值"</span>
                    </label>
                    <label class="ty-check">
                        <input
                            type="checkbox"
                            prop:checked=move || dry.get()
                            on:change=move |ev| dry.set(event_target_checked(&ev))
                        />
                        <span>"仅预览（不写库）"</span>
                    </label>
                    <button class="ty-btn" on:click=move |_| run() disabled=move || loading.get()>
                        <Icon name="i-sparkle" />
                        {move || if dry.get() { "预览" } else { "开始刮削" }}
                    </button>
                </div>
            </section>

            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner text="刮削中…" />
            </Show>

            <Show when=move || resp.get().is_some() fallback=|| ()>
                <section class="ty-sec">
                    <div class="ty-sec-head">
                        <h2>
                            {move || {
                                if resp.get().map(|r| r.dry_run).unwrap_or(false) {
                                    "结果 · 预览（未写库）"
                                } else {
                                    "结果"
                                }
                            }}
                        </h2>
                        <span class="dim">
                            {move || {
                                resp.get()
                                    .map(|r| {
                                        // 顶部汇总用服务端真实字段 `changed`；
                                        // dryRun 时明确「没写库、只是预计」。
                                        if r.dry_run {
                                            format!("预览 · 将变更 {} 项", r.changed)
                                        } else {
                                            format!("变更 {} 项", r.changed)
                                        }
                                    })
                                    .unwrap_or_default()
                            }}
                        </span>
                    </div>
                    <Show when=move || !counts_line().is_empty() fallback=|| ()>
                        <p class="dim small">{counts_line}</p>
                    </Show>
                    <Show when=move || !note_line().trim().is_empty() fallback=|| ()>
                        <p class="dim small">{note_line}</p>
                    </Show>
                    <Show
                        when=move || !result_rows().is_empty()
                        fallback=|| view! { <Empty text="没有可刮削的曲目" /> }
                    >
                        <div class="ty-list">{result_rows}</div>
                    </Show>
                </section>
            </Show>

            <p class="dim small">
                "刮削依赖在线音源脚本，可在「设置 → 音源」里管理。"
                <a class="link" href="#/settings/sources">"去设置"</a>
            </p>
            <input type="hidden" prop:value=move || s.admin.get().to_string() />
        </div>
    }
}
