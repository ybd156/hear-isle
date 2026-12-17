//! 刮削视图：按字段补齐元数据（可预览）。

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use crate::api::{self, Album, Artist, ScrapeItem, ScrapeResp, Track};
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{Empty, ErrLine, PageHead, Spinner};

/// 与服务端白名单逐字一致（`tingyu-core/src/media/scrape.rs` 的 `FIELD_ORDER`，
/// 同 Go `tingyu/scrape.go` 的 `scrapeFieldOrder`）：多勾一项就会被 400
/// 「不支持的字段：xxx」挡下，所以这里只能列这 6 项。
const FIELDS: &[(&str, &str)] = &[
    ("cover", "封面"),
    ("album", "专辑"),
    ("artist", "艺术家"),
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
            text: with_detail("源里查不到这首歌：源搜索没有返回候选（可换源，或核对曲目名/艺术家）"),
        },
        "no-match" => RowNote {
            cls: "bad",
            label: "可改曲名",
            text: with_detail("有候选但都不像这首歌（可换源，或核对曲目名/艺术家）"),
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Tracks,
    Albums,
    Artists,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Tracks => "曲目",
            Kind::Albums => "专辑",
            Kind::Artists => "艺术家",
        }
    }
}

/// 列表一次拉多少条。与曲库页分页同量级，够一屏多选，又不至于把整库塞进 DOM。
const PAGE_LIMIT: usize = 500;

/// 列表里的一行：勾选框 + 标题 + 次要信息。
fn pick_row(id: String, title: String, sub: String, sel: RwSignal<std::collections::HashSet<String>>) -> AnyView {
    let id2 = id.clone();
    let on = Signal::derive(move || sel.get().contains(&id2));
    view! {
        <label class="ty-row pick-row" class:on=on>
            <input
                type="checkbox"
                class="pick-cb"
                prop:checked=move || on.get()
                on:change=move |_| {
                    let mut set = sel.get();
                    if !set.remove(&id) {
                        set.insert(id.clone());
                    }
                    sel.set(set);
                }
            />
            <span class="name">{title}</span>
            <span class="dim small">{sub}</span>
        </label>
    }
    .into_any()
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

    // ── t151：三段 tab（曲目 / 专辑 / 艺术家）+ 列表多选 ──
    let tab = RwSignal::new(Kind::Tracks);
    let tracks_v = RwSignal::new(Vec::<Track>::new());
    let albums_v = RwSignal::new(Vec::<Album>::new());
    let artists_v = RwSignal::new(Vec::<Artist>::new());
    let list_loading = RwSignal::new(false);
    let list_err = RwSignal::new(String::new());
    let sel_t = RwSignal::new(std::collections::HashSet::<String>::new());
    let sel_a = RwSignal::new(std::collections::HashSet::<String>::new());
    let sel_r = RwSignal::new(std::collections::HashSet::<String>::new());
    let expanding = RwSignal::new(String::new());

    let cur_sel = move || match tab.get() {
        Kind::Tracks => sel_t,
        Kind::Albums => sel_a,
        Kind::Artists => sel_r,
    };
    let sel_n = Signal::derive(move || cur_sel().get().len());

    // 换 tab 时按需拉一次列表（切回已加载过的 tab 不再重复请求）。
    Effect::new(move |_| {
        let k = tab.get();
        let empty = match k {
            Kind::Tracks => tracks_v.get_untracked().is_empty(),
            Kind::Albums => albums_v.get_untracked().is_empty(),
            Kind::Artists => artists_v.get_untracked().is_empty(),
        };
        if !empty {
            return;
        }
        list_loading.set(true);
        list_err.set(String::new());
        spawn_local(async move {
            match k {
                Kind::Tracks => match api::tracks(&format!("?limit={PAGE_LIMIT}")).await {
                    Ok(l) => tracks_v.set(l.items),
                    Err(e) => list_err.set(e),
                },
                Kind::Albums => match api::albums("").await {
                    Ok(l) => albums_v.set(l.items),
                    Err(e) => list_err.set(e),
                },
                Kind::Artists => match api::artists().await {
                    Ok(l) => artists_v.set(l.items),
                    Err(e) => list_err.set(e),
                },
            }
            list_loading.set(false);
        });
    });

    let run = move || {
        let mut id_list: Vec<String> = ids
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
        let k = tab.get();
        let selected: Vec<String> = cur_sel().get_untracked().into_iter().collect();
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            let mut extra: Vec<String> = Vec::new();
            match k {
                Kind::Tracks => extra.extend(selected),
                Kind::Albums | Kind::Artists => {
                    // 展开放在前端做：服务端已有 `/api/tracks?albumId=|artistId=` 过滤，
                    // 不必为此新增接口；请求体仍保持 {ids,fields,overwrite,dryRun} 原契约。
                    // 代价是每个选中项一次列表请求，所以这里逐个展开并把进度显示出来。
                    let total = selected.len();
                    for (i, id) in selected.iter().enumerate() {
                        expanding.set(format!("正在展开 {}/{total}…", i + 1));
                        let q = match k {
                            Kind::Albums => {
                                format!("?albumId={}&limit={PAGE_LIMIT}", crate::util::enc(id))
                            }
                            _ => format!("?artistId={}&limit={PAGE_LIMIT}", crate::util::enc(id)),
                        };
                        match api::tracks(&q).await {
                            Ok(l) => extra.extend(l.items.into_iter().map(|t| t.id)),
                            Err(e) => {
                                err.set(e);
                                expanding.set(String::new());
                                loading.set(false);
                                return;
                            }
                        }
                    }
                    expanding.set(String::new());
                }
            }
            id_list.extend(extra);
            let mut seen = std::collections::HashSet::new();
            id_list.retain(|x| seen.insert(x.clone()));
            if id_list.is_empty() {
                err.set("至少选中一首曲目（或在文本框里粘贴曲目 ID）".into());
                loading.set(false);
                return;
            }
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

    let tab_btn = move |k: Kind| {
        let active = Signal::derive(move || tab.get() == k);
        view! {
            <button
                class="ty-tab"
                class:active=active
                role="tab"
                aria-selected=move || active.get().to_string()
                on:click=move |_| tab.set(k)
            >
                {k.label()}
            </button>
        }
    };

    let list_rows = move || {
        let sel = cur_sel();
        match tab.get() {
            Kind::Tracks => tracks_v
                .get()
                .into_iter()
                .map(|t| {
                    let title = if t.title.trim().is_empty() {
                        t.rel_path.clone()
                    } else {
                        t.title.clone()
                    };
                    let sub = writer_join(&t.artist, &t.album);
                    pick_row(t.id, title, sub, sel)
                })
                .collect_view()
                .into_any(),
            Kind::Albums => albums_v
                .get()
                .into_iter()
                .map(|a| {
                    let sub = format!(
                        "{} · {} 首",
                        if a.artist.is_empty() { "未知艺术家" } else { &a.artist },
                        a.track_count
                    );
                    pick_row(a.id, a.name, sub, sel)
                })
                .collect_view()
                .into_any(),
            Kind::Artists => artists_v
                .get()
                .into_iter()
                .map(|a| {
                    let sub = format!("{} 张专辑 · {} 首", a.album_count, a.track_count);
                    pick_row(a.id, a.name, sub, sel)
                })
                .collect_view()
                .into_any(),
        }
    };

    let sel_text = move || {
        let n = sel_n.get();
        match tab.get() {
            Kind::Tracks => format!("已选 {n} 首"),
            Kind::Albums => format!("已选 {n} 张专辑（开始时展开为其下曲目）"),
            Kind::Artists => format!("已选 {n} 位艺术家（开始时展开为其下曲目）"),
        }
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
                            format!("{} · 源 {}", writer_join(&title, &it.artist), candidate)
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
        <div class="ty-page ty-scrape wb-m-scrape">
            <PageHead title="刮削" sub="从在线源刮削曲目元数据" />

            <div class="wb-m-scrape-cols">
            <div class="wb-m-scrape-col">
            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"选择范围"</h2>
                    <span class="dim small">{sel_text}</span>
                </div>
                <div class="ty-tabs wb-m-scrape-tabs" role="tablist">
                    {tab_btn(Kind::Tracks)}
                    {tab_btn(Kind::Albums)}
                    {tab_btn(Kind::Artists)}
                </div>
                <div class="ty-actions wb-m-scrape-selact">
                    <button
                        class="ty-btn ghost"
                        on:click=move |_| {
                            let sig = cur_sel();
                            let ids: std::collections::HashSet<String> = match tab.get_untracked() {
                                Kind::Tracks => tracks_v.get_untracked().into_iter().map(|t| t.id).collect(),
                                Kind::Albums => albums_v.get_untracked().into_iter().map(|a| a.id).collect(),
                                Kind::Artists => artists_v.get_untracked().into_iter().map(|a| a.id).collect(),
                            };
                            sig.set(ids);
                        }
                    >
                        "全选本页"
                    </button>
                    <button
                        class="ty-btn ghost"
                        on:click=move |_| {
                            cur_sel().set(Default::default());
                        }
                    >
                        "清空选择"
                    </button>
                </div>
                <Show when=move || list_loading.get() fallback=|| ()>
                    <Spinner text="载入列表…" />
                </Show>
                <ErrLine err=list_err />
                <Show when=move || !list_loading.get() fallback=|| ()>
                    <div class="ty-list pick-list wb-m-scrape-picks">{list_rows}</div>
                </Show>
            </section>
            </div>

            <div class="wb-m-scrape-col wb-m-scrape-opts">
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
                <div class="ty-chips wb-m-scrape-chips">{field_chips}</div>
            </section>

            <section class="ty-sec">
                <div class="ty-sec-head">
                    <h2>"补充曲目 ID（可选）"</h2>
                </div>
                <Show when=move || prefilled_n != 0 fallback=|| ()>
                    <p class="hint dim">
                        {format!("已从曲库带入 {prefilled_n} 首（可继续编辑）")}
                    </p>
                </Show>
                <textarea
                    class="ty-textarea wb-m-scrape-ids"
                    rows="3"
                    placeholder="粘贴曲目 ID（逗号 / 空格 / 换行分隔）；与上面勾选的范围合并"
                    prop:value=move || ids.get()
                    on:input=move |ev| ids.set(event_target_value(&ev))
                ></textarea>
                <div class="ty-actions wb-m-scrape-run">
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
            </div>
            </div>

            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner text="刮削中…" />
                <Show when=move || !expanding.get().is_empty() fallback=|| ()>
                    <p class="dim small">{move || expanding.get()}</p>
                </Show>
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
                        <div class="ty-list wb-m-scrape-res">{result_rows}</div>
                    </Show>
                </section>
            </Show>

            <p class="dim small wb-m-scrape-foot">
                "刮削依赖在线源脚本，可在「设置 → 源」里管理。"
                <a class="link" href="#/settings/sources">"去设置"</a>
            </p>
            <input type="hidden" prop:value=move || s.admin.get().to_string() />
        </div>
    }
}
