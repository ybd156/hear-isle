//! 刮削视图：按字段补齐元数据（可预览）。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, ScrapeResp};
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{Empty, ErrLine, PageHead, Spinner};

const FIELDS: &[(&str, &str)] = &[
    ("title", "标题"),
    ("artist", "艺术家"),
    ("album", "专辑"),
    ("album_artist", "专辑艺术家"),
    ("genre", "风格"),
    ("year", "年份"),
    ("track_no", "音轨号"),
    ("disc_no", "碟号"),
    ("cover", "封面"),
    ("lyric", "歌词"),
];

#[component]
pub fn Scrape() -> impl IntoView {
    let s = store();
    let ids = RwSignal::new(String::new());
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
                r.items
                    .into_iter()
                    .map(|v| {
                        let name = v
                            .get("title")
                            .or_else(|| v.get("name"))
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        let changed = v
                            .get("changed")
                            .and_then(|x| x.as_i64())
                            .unwrap_or(0);
                        let note = v
                            .get("error")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        view! {
                            <div class="ty-row">
                                <span class="name">{name}</span>
                                <span class="dim">
                                    {if note.is_empty() {
                                        format!("更新 {changed} 项")
                                    } else {
                                        note
                                    }}
                                </span>
                            </div>
                        }
                    })
                    .collect_view()
            })
            .unwrap_or_default()
    };

    view! {
        <div class="ty-page">
            <PageHead title="刮削" sub="从在线音源补齐曲目元数据" />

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
                <textarea
                    class="ty-textarea"
                    rows="4"
                    placeholder="留空 = 全库；也可粘贴曲目 ID（逗号或换行分隔）"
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
                        <h2>"结果"</h2>
                        <span class="dim">
                            {move || {
                                resp.get()
                                    .map(|r| format!("变更 {} 项", r.changed))
                                    .unwrap_or_default()
                            }}
                        </span>
                    </div>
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
