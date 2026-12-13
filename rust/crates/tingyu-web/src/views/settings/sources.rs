//! 设置 · 音源：跨源策略 + LX 脚本管理。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, LxScripts};
use crate::components::icons::Icon;
use crate::logic::settings as settings_logic;
use crate::state::store;
use crate::views::settings::patch;
use crate::views::{Empty, ErrLine, Spinner};

#[component]
pub fn Sources() -> impl IntoView {
    let s = store();
    let resp = RwSignal::new(Option::<api::SettingsResp>::None);
    let lx = RwSignal::new(Option::<LxScripts>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let new_name = RwSignal::new(String::new());
    let new_code = RwSignal::new(String::new());

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        spawn_local(async move {
            match settings_logic::load().await {
                Ok(v) => resp.set(Some(v)),
                Err(e) => err.set(e),
            }
            match api::lx_scripts().await {
                Ok(v) => lx.set(Some(v)),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let set = move |key: &'static str, val: serde_json::Value| patch(s, key, val);

    let script_rows = move || {
        lx.get()
            .map(|v| {
                v.scripts
                    .into_iter()
                    .map(|sc| {
                        let id_sv = StoredValue::new(sc.id.clone());
                        let id_del = sc.id.clone();
                        let sources: Vec<String> = sc.sources.keys().cloned().collect();
                        let mut flags: Vec<(String, bool)> = Vec::new();
                        for src in &sources {
                            flags.push((src.clone(), *sc.enabled.get(src).unwrap_or(&false)));
                        }
                        let name = sc.name.clone();
                        let version = sc.version.clone();
                        let author = sc.author.clone();
                        let ver = version.clone();
                        view! {
                            <div class="lx-line">
                                <div class="lx-main">
                                    <div class="lx-name">
                                        <span>{name.clone()}</span>
                                        <Show when=move || !ver.is_empty() fallback=|| ()>
                                            <em class="tag">{version.clone()}</em>
                                        </Show>
                                    </div>
                                    <div class="lx-srcs">
                                        {flags
                                            .into_iter()
                                            .map(|(src, on)| {
                                                let src2 = src.clone();
                                                let id = id_sv.get_value();
                                                view! {
                                                    <button
                                                        class="ty-chip"
                                                        class:active=on
                                                        on:click=move |_| {
                                                            let src = src2.clone();
                                                            let id = id.clone();
                                                            spawn_local(async move {
                                                                let _ = api::lx_enable(&id, &src, !on).await;
                                                            });
                                                            s.reload.update(|n| *n += 1);
                                                        }
                                                    >
                                                        {src}
                                                    </button>
                                                }
                                            })
                                            .collect_view()}
                                    </div>
                                    <div class="dim small">
                                        {if author.is_empty() { String::new() } else { format!("by {author}") }}
                                    </div>
                                </div>
                                <button
                                    class="icon-btn"
                                    title="删除脚本"
                                    on:click=move |_| {
                                        let id = id_del.clone();
                                        s.confirm(
                                            "删除脚本",
                                            "删除后该脚本提供的音源将不可用。",
                                            "删除",
                                            true,
                                            move || {
                                                let id = id.clone();
                                                spawn_local(async move {
                                                    let _ = api::lx_delete(&id).await;
                                                });
                                                s.reload.update(|n| *n += 1);
                                            },
                                        );
                                    }
                                >
                                    <Icon name="i-trash" />
                                </button>
                            </div>
                        }
                    })
                    .collect_view()
            })
            .unwrap_or_default()
    };

    let host_line = move || {
        lx.get()
            .map(|v| {
                let h = v.host;
                if h.running {
                    view! {
                        <span class="tag ok">"已运行"</span>
                        <span class="dim">{h.base.clone()}</span>
                    }
                    .into_any()
                } else if h.can_start {
                    view! {
                        <span class="tag">"未运行"</span>
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                spawn_local(async move {
                                    match api::lx_host_start().await {
                                        Ok(_) => crate::state::toast("正在启动脚本宿主…"),
                                        Err(e) => crate::state::toast_err(&e),
                                    }
                                });
                            }
                        >
                            <Icon name="i-play" />
                            "启动宿主"
                        </button>
                    }
                    .into_any()
                } else {
                    view! {
                        <span class="tag bad">"不可用"</span>
                        <span class="dim">{h.reason}</span>
                    }
                    .into_any()
                }
            })
            .unwrap_or_else(|| view! { <span class="dim">"读取中…"</span> }.into_any())
    };

    view! {
        <div class="ty-settings">
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>

            <section class="ty-card">
                <h2>"跨源策略"</h2>
                <div class="ty-field">
                    <label>"启用跨源回退"</label>
                    <input
                        type="checkbox"
                        prop:checked=move || !resp.get().map(|r| r.settings.cross_off).unwrap_or(true)
                        on:change=move |ev| set("crossOff", serde_json::json!(!event_target_checked(&ev)))
                    />
                </div>
                <div class="ty-field">
                    <label>"单源超时（秒）"</label>
                    <input
                        type="number"
                        min="1"
                        prop:value=move || resp.get().map(|r| r.settings.source_timeout.to_string()).unwrap_or_default()
                        on:change=move |ev| {
                            let n: i64 = event_target_value(&ev).parse().unwrap_or(8);
                            set("sourceTimeout", serde_json::json!(n));
                        }
                    />
                </div>
                <div class="ty-field">
                    <label>"单源结果上限"</label>
                    <input
                        type="number"
                        min="1"
                        prop:value=move || resp.get().map(|r| r.settings.source_limit.to_string()).unwrap_or_default()
                        on:change=move |ev| {
                            let n: i64 = event_target_value(&ev).parse().unwrap_or(20);
                            set("sourceLimit", serde_json::json!(n));
                        }
                    />
                </div>
                <div class="ty-field">
                    <label>"优先音源"</label>
                    <input
                        type="text"
                        placeholder="例如 netease,qq"
                        prop:value=move || resp.get().map(|r| r.settings.prefer_source).unwrap_or_default()
                        on:change=move |ev| set("preferSource", serde_json::json!(event_target_value(&ev)))
                    />
                </div>
                <div class="ty-field">
                    <label>"优先格式"</label>
                    <input
                        type="text"
                        placeholder="例如 flac,mp3"
                        prop:value=move || resp.get().map(|r| r.settings.prefer_format).unwrap_or_default()
                        on:change=move |ev| set("preferFormat", serde_json::json!(event_target_value(&ev)))
                    />
                </div>
                <div class="ty-field">
                    <label>"试听音质"</label>
                    <select
                        class="ty-select"
                        prop:value=move || resp.get().map(|r| r.settings.preview_quality).unwrap_or_default()
                        on:change=move |ev| set("previewQuality", serde_json::json!(event_target_value(&ev)))
                    >
                        <option value="128k">"128k"</option>
                        <option value="320k">"320k"</option>
                        <option value="flac">"无损"</option>
                    </select>
                </div>
                <div class="ty-field">
                    <label>"歌词优先级"</label>
                    <select
                        class="ty-select"
                        prop:value=move || resp.get().map(|r| r.settings.lyric_prefer).unwrap_or_default()
                        on:change=move |ev| set("lyricPrefer", serde_json::json!(event_target_value(&ev)))
                    >
                        <option value="local">"本地优先"</option>
                        <option value="online">"在线优先"</option>
                        <option value="auto">"自动"</option>
                    </select>
                </div>
                <div class="ty-field">
                    <label>"只用 LX 脚本音源"</label>
                    <input
                        type="checkbox"
                        prop:checked=move || resp.get().map(|r| r.settings.lx_only).unwrap_or(false)
                        on:change=move |ev| set("lxOnly", serde_json::json!(event_target_checked(&ev)))
                    />
                </div>
            </section>

            <section class="ty-card">
                <div class="ty-sec-head">
                    <h2>"脚本宿主"</h2>
                    <div class="ty-actions">{host_line}</div>
                </div>
                <div class="ty-sec-head">
                    <h2>"已安装脚本"</h2>
                    <span class="dim">
                        {move || format!("{} 个", lx.get().map(|v| v.scripts.len()).unwrap_or(0))}
                    </span>
                </div>
                <Show
                    when=move || lx.get().map(|v| !v.scripts.is_empty()).unwrap_or(false)
                    fallback=|| view! { <Empty text="还没有安装音源脚本" /> }
                >
                    <div class="lx-list">{script_rows}</div>
                </Show>
            </section>

            <section class="ty-card">
                <h2>"添加脚本"</h2>
                <div class="ty-field">
                    <label>"名称"</label>
                    <input
                        type="text"
                        placeholder="脚本名称"
                        prop:value=move || new_name.get()
                        on:input=move |ev| new_name.set(event_target_value(&ev))
                    />
                </div>
                <textarea
                    class="ty-textarea"
                    rows="8"
                    placeholder="粘贴 LX 脚本源码…"
                    prop:value=move || new_code.get()
                    on:input=move |ev| new_code.set(event_target_value(&ev))
                ></textarea>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            let name = new_name.get();
                            let code = new_code.get();
                            if code.trim().is_empty() {
                                crate::state::toast_err("脚本内容为空");
                                return;
                            }
                            spawn_local(async move {
                                match api::lx_add(&name, &code).await {
                                    Ok(_) => {
                                        crate::state::toast("已添加脚本");
                                        new_name.set(String::new());
                                        new_code.set(String::new());
                                    }
                                    Err(e) => crate::state::toast_err(&e),
                                }
                            });
                            s.reload.update(|n| *n += 1);
                        }
                    >
                        <Icon name="i-plus" />
                        "添加"
                    </button>
                </div>
            </section>
        </div>
    }
}
