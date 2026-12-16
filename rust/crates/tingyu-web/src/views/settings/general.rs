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

/// 自动扫描间隔（t158）：值必须是服务端 `valid_duration` 认的写法——关闭是 `0`
/// （不是 `off`，`off` 会被 400「扫描间隔格式不对」挡回来）。
const INTERVALS: &[(&str, &str)] = &[
    ("0", "关闭"),
    ("15m", "15 分钟"),
    ("30m", "30 分钟"),
    ("1h", "1 小时"),
    ("2h", "2 小时"),
    ("6h", "6 小时"),
    ("12h", "12 小时"),
    ("24h", "每天"),
];

/// 删除方式（t158）：服务端 `domain/ops.rs::update_settings` 只收 `ask` / `lib` / `file`。
/// 之前前端写的是 `trash` / `direct`，一选就 400「删除方式只能是 ask / lib / file」，
/// 而且库里是 `ask` 时下拉里没有这一项，于是默认也显示空白。
const DELETE_MODES: &[(&str, &str)] = &[
    ("ask", "每次询问（默认）"),
    ("lib", "只从曲库移除（磁盘文件保留）"),
    ("file", "同时删除磁盘文件（不可恢复）"),
];

/// 文件名解析规则（t158）：服务端只收 `auto` / `split` / `title`。
/// 原来是一个文本框（placeholder `{artist} - {title}`），填进去必 400。
const FILENAME_RULES: &[(&str, &str)] = &[
    ("auto", "自动（左侧像艺术家才拆成「艺术家 - 标题」）"),
    ("split", "总是按「艺术家 - 标题」拆分"),
    ("title", "整个文件名当作标题，不拆"),
];

/// 转码码率（t158）：服务端白名单含 `96k`，原来少了这一档。
const BITRATES: &[(&str, &str)] = &[
    ("96k", "96k"),
    ("128k", "128k"),
    ("192k", "192k"),
    ("256k", "256k"),
    ("320k", "320k"),
];

/// 转码格式（t158）：服务端只收 `mp3` / `aac`，原来的 `opus` 会被 400 挡回来。
const TRANSCODE_FORMATS: &[(&str, &str)] = &[("mp3", "MP3"), ("aac", "AAC")];

/// 生成一组 `<option>`，每项自带 `selected`（t158 修「下拉空白」）。
///
/// 旧写法只给 `<select>` 设 `prop:value`，选项是 `collect_view` 动态渲染的：
/// 值先设、选项后到，`<select>` 匹配不到就显示空白（`scanInterval=30m` 与
/// `deleteMode=ask` 都是这个原因）。这里把当前值也作为重建依赖，并在当前值
/// 不在候选表里时补一条「（当前值）」，避免库里有自定义值时又变空白。
fn select_options(cur: String, items: &[(&str, &str)]) -> AnyView {
    let mut list: Vec<(String, String)> = items
        .iter()
        .map(|(v, l)| (v.to_string(), l.to_string()))
        .collect();
    if !cur.is_empty() && !list.iter().any(|(v, _)| *v == cur) {
        list.push((cur.clone(), format!("{cur}（当前值）")));
    }
    list.into_iter()
        .map(|(v, label)| {
            let on = v == cur;
            let val = v.clone();
            view! { <option value=val selected=on>{label}</option> }.into_any()
        })
        .collect_view()
        .into_any()
}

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

    // t158：每个下拉的「当前值」都同时读 `settings_err`——保存被服务端拒绝时
    // 这个信号会变，`prop:value` 与选项列表随之重算，把 DOM 拉回服务端值，
    // 而不是停在用户刚选的那个非法选项上。
    let cur_scan = move || {
        let _ = s.settings_err.get();
        let v = resp
            .get()
            .map(|r| r.settings.scan_interval)
            .unwrap_or_default();
        let v = v.trim().to_string();
        if v.is_empty() {
            "0".to_string()
        } else {
            v
        }
    };
    let cur_del = move || {
        let _ = s.settings_err.get();
        let v = resp
            .get()
            .map(|r| r.settings.delete_mode)
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if v.is_empty() {
            "ask".to_string()
        } else {
            v
        }
    };
    let cur_rule = move || {
        let _ = s.settings_err.get();
        let v = resp
            .get()
            .map(|r| r.settings.filename_rule)
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if v.is_empty() {
            "auto".to_string()
        } else {
            v
        }
    };
    let cur_bitrate = move || {
        let _ = s.settings_err.get();
        let v = resp
            .get()
            .map(|r| r.settings.transcode_bitrate)
            .unwrap_or_default()
            .trim()
            .to_string();
        if v.is_empty() {
            "192k".to_string()
        } else {
            v
        }
    };
    let cur_fmt = move || {
        let _ = s.settings_err.get();
        let v = resp
            .get()
            .map(|r| r.settings.transcode_format)
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if v.is_empty() {
            "mp3".to_string()
        } else {
            v
        }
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
                        prop:value=move || cur_scan()
                        on:change=move |ev| set("scanInterval", serde_json::json!(event_target_value(&ev)))
                    >
                        {move || select_options(cur_scan(), INTERVALS)}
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
                    <select id="st-general-3"
                        class="ty-select"
                        prop:value=move || cur_rule()
                        on:change=move |ev| set("filenameRule", serde_json::json!(event_target_value(&ev)))
                    >
                        {move || select_options(cur_rule(), FILENAME_RULES)}
                    </select>
                </div>
            </section>

            <section class="ty-card">
                <h2>"转码"</h2>
                <div class="ty-field">
                    <label for="st-general-4">"转码码率"</label>
                    <select id="st-general-4"
                        class="ty-select"
                        prop:value=move || cur_bitrate()
                        on:change=move |ev| set("transcodeBitrate", serde_json::json!(event_target_value(&ev)))
                    >
                        {move || select_options(cur_bitrate(), BITRATES)}
                    </select>
                </div>
                <div class="ty-field">
                    <label for="st-general-5">"转码格式"</label>
                    <select id="st-general-5"
                        class="ty-select"
                        prop:value=move || cur_fmt()
                        on:change=move |ev| set("transcodeFormat", serde_json::json!(event_target_value(&ev)))
                    >
                        {move || select_options(cur_fmt(), TRANSCODE_FORMATS)}
                    </select>
                </div>
            </section>

            <section class="ty-card">
                <h2>"删除与回收站"</h2>
                <div class="ty-field">
                    <label for="st-general-6">"删除方式"</label>
                    <select id="st-general-6"
                        class="ty-select"
                        prop:value=move || cur_del()
                        on:change=move |ev| set("deleteMode", serde_json::json!(event_target_value(&ev)))
                    >
                        {move || select_options(cur_del(), DELETE_MODES)}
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
