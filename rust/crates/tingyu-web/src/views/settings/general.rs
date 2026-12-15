//! 设置 · 通用：扫描、转码、删除策略、补全、密码。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::SettingsResp;
use crate::components::icons::Icon;
use crate::logic::account;
use crate::logic::settings as settings_logic;
use crate::state::store;
use crate::views::settings::patch;
use crate::views::{ErrLine, Spinner};

const INTERVALS: &[(&str, &str)] = &[
    ("off", "关闭"),
    ("15m", "15 分钟"),
    ("1h", "1 小时"),
    ("6h", "6 小时"),
    ("12h", "12 小时"),
    ("24h", "每天"),
];

#[component]
pub fn General() -> impl IntoView {
    let s = store();
    let resp = RwSignal::new(Option::<SettingsResp>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let old_pw = RwSignal::new(String::new());
    let new_pw = RwSignal::new(String::new());

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        spawn_local(async move {
            match settings_logic::load().await {
                Ok(v) => resp.set(Some(v)),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    });

    let set = move |key: &'static str, val: serde_json::Value| {
        patch(s, key, val);
    };

    view! {
        <div class="ty-settings">
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>

            <section class="ty-card">
                <h2>"曲库扫描"</h2>
                <div class="ty-field">
                    <label for="st-general-1">"自动扫描间隔"</label>
                    <select id="st-general-1"
                        class="ty-select"
                        prop:value=move || resp.get().map(|r| r.settings.scan_interval).unwrap_or_default()
                        on:change=move |ev| set("scanInterval", serde_json::json!(event_target_value(&ev)))
                    >
                        {INTERVALS
                            .iter()
                            .map(|(v, label)| {
                                view! { <option value=*v>{*label}</option> }
                            })
                            .collect_view()}
                    </select>
                </div>
                <div class="ty-field">
                    <label for="st-general-2">"扫描时去重（同路径多份只留一份）"</label>
                    <input id="st-general-2"
                        type="checkbox"
                        prop:checked=move || resp.get().map(|r| r.settings.dedupe).unwrap_or(false)
                        on:change=move |ev| set("dedupe", serde_json::json!(event_target_checked(&ev)))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-general-3">"文件名规则"</label>
                    <input id="st-general-3"
                        type="text"
                        placeholder="{artist} - {title}"
                        prop:value=move || resp.get().map(|r| r.settings.filename_rule).unwrap_or_default()
                        on:change=move |ev| set("filenameRule", serde_json::json!(event_target_value(&ev)))
                    />
                </div>
            </section>

            <section class="ty-card">
                <h2>"转码"</h2>
                <div class="ty-field">
                    <label for="st-general-4">"转码码率"</label>
                    <select id="st-general-4"
                        class="ty-select"
                        prop:value=move || resp.get().map(|r| r.settings.transcode_bitrate).unwrap_or_default()
                        on:change=move |ev| set("transcodeBitrate", serde_json::json!(event_target_value(&ev)))
                    >
                        <option value="128k">"128k"</option>
                        <option value="192k">"192k"</option>
                        <option value="256k">"256k"</option>
                        <option value="320k">"320k"</option>
                    </select>
                </div>
                <div class="ty-field">
                    <label for="st-general-5">"转码格式"</label>
                    <select id="st-general-5"
                        class="ty-select"
                        prop:value=move || resp.get().map(|r| r.settings.transcode_format).unwrap_or_default()
                        on:change=move |ev| set("transcodeFormat", serde_json::json!(event_target_value(&ev)))
                    >
                        <option value="mp3">"MP3"</option>
                        <option value="aac">"AAC"</option>
                        <option value="opus">"Opus"</option>
                    </select>
                </div>
            </section>

            <section class="ty-card">
                <h2>"删除与回收站"</h2>
                <div class="ty-field">
                    <label for="st-general-6">"删除方式"</label>
                    <select id="st-general-6"
                        class="ty-select"
                        prop:value=move || resp.get().map(|r| r.settings.delete_mode).unwrap_or_default()
                        on:change=move |ev| set("deleteMode", serde_json::json!(event_target_value(&ev)))
                    >
                        <option value="trash">"移入回收站"</option>
                        <option value="direct">"直接删除"</option>
                    </select>
                </div>
                <div class="ty-field">
                    <label for="st-general-7">"关闭回收站"</label>
                    <input id="st-general-7"
                        type="checkbox"
                        prop:checked=move || resp.get().map(|r| r.settings.trash_off).unwrap_or(false)
                        on:change=move |ev| set("trashOff", serde_json::json!(event_target_checked(&ev)))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-general-trashDays">"回收站保留天数"</label>
                    <input
                        id="st-general-trashDays"
                        type="number"
                        min="1"
                        aria-invalid=move || if crate::views::settings::bad(s, "trashDays") { "true" } else { "false" }
                        prop:value=move || resp.get().map(|r| r.settings.trash_days.to_string()).unwrap_or_default()
                        on:change=move |ev| {
                            let n: i64 = event_target_value(&ev).parse().unwrap_or(30);
                            set("trashDays", serde_json::json!(n));
                        }
                    />
                    <crate::views::settings::FieldErr key="trashDays" />
                </div>
            </section>

            <section class="ty-card">
                <h2>"自动补全"</h2>
                <div class="ty-field">
                    <label for="st-general-8">"自动补全封面"</label>
                    <input id="st-general-8"
                        type="checkbox"
                        prop:checked=move || !resp.get().map(|r| r.settings.cover_enrich_off).unwrap_or(true)
                        on:change=move |ev| set("coverEnrichOff", serde_json::json!(!event_target_checked(&ev)))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-general-9">"自动补全歌词"</label>
                    <input id="st-general-9"
                        type="checkbox"
                        prop:checked=move || !resp.get().map(|r| r.settings.lyric_enrich_off).unwrap_or(true)
                        on:change=move |ev| set("lyricEnrichOff", serde_json::json!(!event_target_checked(&ev)))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-general-10">"预览时自动保存"</label>
                    <input id="st-general-10"
                        type="checkbox"
                        prop:checked=move || resp.get().map(|r| r.settings.autosave_preview).unwrap_or(false)
                        on:change=move |ev| set("autosavePreview", serde_json::json!(event_target_checked(&ev)))
                    />
                </div>
            </section>

            <section class="ty-card">
                <h2>"账号"</h2>
                <Show
                    when=move || resp.get().map(|r| r.weak_password).unwrap_or(false)
                    fallback=|| ()
                >
                    <p class="ty-warn">"当前仍是弱密码，建议立即修改。"</p>
                </Show>
                <div class="ty-field">
                    <label for="st-general-11">"当前密码"</label>
                    <input id="st-general-11"
                        type="password"
                        autocomplete="current-password"
                        prop:value=move || old_pw.get()
                        on:input=move |ev| old_pw.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-general-12">"新密码"</label>
                    <input id="st-general-12"
                        type="password"
                        autocomplete="new-password"
                        prop:value=move || new_pw.get()
                        on:input=move |ev| new_pw.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            account::change_pw(s, old_pw.get(), new_pw.get());
                            old_pw.set(String::new());
                            new_pw.set(String::new());
                        }
                    >
                        <Icon name="i-check" />
                        "修改密码"
                    </button>
                </div>
            </section>
        </div>
    }
}
