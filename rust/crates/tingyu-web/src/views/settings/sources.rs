//! 设置 · 源：跨源策略 + LX 脚本管理。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, LxScripts};
use crate::components::icons::Icon;
use crate::logic::settings as settings_logic;
use crate::state::store;
use crate::views::settings::{patch, select_options};
use crate::views::{Empty, ErrLine, Spinner};

/// 试听音质（t161）：服务端 `previewQuality` 只收 `auto` / `320k` / `128k`。
/// 之前前端写的是 `128k` / `320k` / `flac`——既没有 `auto`（库里默认值，于是下拉空白），
/// 又有服务端不认的 `flac`（选了就 400「试听音质只能是 auto / 320k / 128k」）。
const PREVIEW_QUALITIES: &[(&str, &str)] = &[
    ("auto", "自动（按音源可用）"),
    ("320k", "320k"),
    ("128k", "128k"),
];

/// 歌词优先级（t161）：服务端 `lyricPrefer` 只收
/// `auto` / `netease` / `qq` / `kugou` / `kuwo` / `migu`。
/// 之前前端写的是 `local` / `online` / `auto`，前两个服务端不认（选了就 400）。
const LYRIC_PREFERS: &[(&str, &str)] = &[
    ("auto", "自动（本地歌词优先）"),
    ("netease", "网易云优先"),
    ("qq", "QQ 音乐优先"),
    ("kugou", "酷狗优先"),
    ("kuwo", "酷我优先"),
    ("migu", "咪咕优先"),
];

/// 优先源（t161）：单值枚举，空串 = 不限（服务端 `preferSource` 允许空串）。
/// 原来是个文本框（placeholder「例如 netease,qq」），而服务端只收单值，填了就 400。
const PREFER_SOURCES: &[(&str, &str)] = &[
    ("", "自动（不限）"),
    ("netease", "网易云音乐"),
    ("qq", "QQ 音乐"),
    ("kugou", "酷狗音乐"),
    ("kuwo", "酷我音乐"),
    ("migu", "咪咕音乐"),
];

/// 优先格式（t161）：单值枚举，空串 = 不限（服务端 `preferFormat` 允许空串）。
const PREFER_FORMATS: &[(&str, &str)] = &[
    ("", "自动（不限）"),
    ("flac", "FLAC 无损"),
    ("mp3-320", "MP3 320k"),
    ("mp3-128", "MP3 128k"),
    ("any", "任意（不挑格式）"),
];

/// 把「更新脚本」接口的返回折成一句人话（t170）。
///
/// 三个端点（单脚本 / 全部 / 加 URL）返回形状可能略有差异，这里按「能读到的
/// 就先用」的顺序拼：`message` 原话 → `changed` 布尔 → 计数（updated/upToDate/
/// failed）→ `state` 字符串；都读不到才退回「更新完成」。**不猜服务端字段**，
/// 读不到就少说一句，不编数字。
fn update_summary(v: &serde_json::Value) -> String {
    if let Some(m) = v.get("message").and_then(|x| x.as_str()) {
        let m = m.trim();
        if !m.is_empty() && m != "ok" {
            return m.to_string();
        }
    }
    if let Some(b) = v.get("changed").and_then(|x| x.as_bool()) {
        return if b { "已更新" } else { "已是最新" }.to_string();
    }
    let n = |k: &str| v.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
    let updated = n("updated").max(n("changed"));
    let latest = n("upToDate").max(n("unchanged")).max(n("latest"));
    let failed = n("failed");
    let mut parts: Vec<String> = Vec::new();
    if updated > 0 {
        parts.push(format!("{updated} 个已更新"));
    }
    if latest > 0 {
        parts.push(format!("{latest} 个已是最新"));
    }
    if failed > 0 {
        parts.push(format!("{failed} 个失败"));
    }
    if parts.is_empty() {
        match v.get("state").and_then(|x| x.as_str()).unwrap_or("") {
            "updated" => parts.push("已更新".into()),
            "latest" | "up-to-date" | "uptodate" => parts.push("已是最新".into()),
            "failed" | "error" => parts.push("更新失败".into()),
            _ => {}
        }
    }
    if parts.is_empty() {
        if let Some(arr) = v.get("items").and_then(|x| x.as_array()) {
            parts.push(format!("已处理 {} 个脚本", arr.len()));
        }
    }
    if parts.is_empty() {
        "更新完成".to_string()
    } else {
        parts.join("，")
    }
}

#[component]
pub fn Sources() -> impl IntoView {
    let s = store();
    let resp = RwSignal::new(Option::<api::SettingsResp>::None);
    let lx = RwSignal::new(Option::<LxScripts>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let new_name = RwSignal::new(String::new());
    let new_code = RwSignal::new(String::new());
    // t170：从 URL 添加脚本 + 单脚本/全部更新。
    let new_url = RwSignal::new(String::new());
    let new_url_name = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    // 宿主真值来自 `/api/online/setup` 的 host 段；`/api/lx/status` 负责计数。
    let setup = RwSignal::new(Option::<api::OnlineSetup>::None);
    let status = RwSignal::new(Option::<api::LxStatus>::None);
    let host_err = RwSignal::new(String::new());

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        host_err.set(String::new());
        // 设置 / 脚本 / 在线源状态 / LX 状态互不依赖，并发请求（原来串行 4 次）。
        let bar = crate::logic::par::Barrier::new(4, move || loading.set(false));
        let b = bar.clone();
        spawn_local(async move {
            match settings_logic::load().await {
                Ok(v) => resp.set(Some(v)),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        spawn_local(async move {
            match api::lx_scripts().await {
                Ok(v) => lx.set(Some(v)),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        spawn_local(async move {
            match api::online_setup().await {
                Ok(v) => setup.set(Some(v)),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        spawn_local(async move {
            // 状态接口是可选增强：服务端还没实现时保持默认值，不打扰主面板。
            if let Ok(v) = api::lx_status().await {
                status.set(Some(v));
            }
            b.finish();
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
                        let id_upd = StoredValue::new(sc.id.clone());
                        let sources: Vec<String> = sc.sources.keys().cloned().collect();
                        let mut flags: Vec<(String, bool)> = Vec::new();
                        for src in &sources {
                            flags.push((src.clone(), *sc.enabled.get(src).unwrap_or(&false)));
                        }
                        let name = sc.name.clone();
                        let version = sc.version.clone();
                        let author = sc.author.clone();
                        let ver = version.clone();
                        // t170：脚本来源地址。空 = 手工粘贴进来的脚本，没有可更新的源。
                        let url = sc.url.trim().to_string();
                        let has_url = !url.is_empty();
                        let url_sv = StoredValue::new(url.clone());
                        let hint = if has_url {
                            format!("来源：{url}")
                        } else {
                            String::new()
                        };
                        // 作者行空时整行不渲染 —— 否则空 div 会在「来源 chips」下面
                        // 撑出一段没内容的间隙。
                        let byline = if author.trim().is_empty() {
                            String::new()
                        } else {
                            format!("by {}", author.trim())
                        };
                        let has_by = !byline.is_empty();
                        view! {
                            // 注意：这里**不能**用 `.lx-line`。那个类属于歌词抽屉
                            // （app.css 的 `.lx-line{padding/cursor/color}`），套上来之后
                            // 卡片里的删除按钮会掉到下一行，标题右边空出一大片。
                            <div class="lx-script">
                                <div class="lx-main">
                                    <div class="lx-name">
                                        <span>{name.clone()}</span>
                                        <Show when=move || !ver.is_empty() fallback=|| ()>
                                            <em class="tag">{version.clone()}</em>
                                        </Show>
                                    </div>
                                    <Show when=move || has_url fallback=|| ()>
                                        <div class="lx-url" title=hint.clone()>
                                            <span>{url.clone()}</span>
                                            <button
                                                class="lx-mini"
                                                title="复制脚本地址"
                                                on:click=move |_| {
                                                    crate::util::copy_text(&url_sv.get_value())
                                                }
                                            >
                                                "复制"
                                            </button>
                                        </div>
                                    </Show>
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
                                                        title=src2.clone()
                                                        on:click=move |_| {
                                                            let src = src2.clone();
                                                            let id = id.clone();
                                                            spawn_local(async move {
                                                                let _ = api::lx_enable(&id, &src, !on).await;
                                                            });
                                                            s.reload.update(|n| *n += 1);
                                                        }
                                                    >
                                                        // 芯片显示中文源名，raw key 留在 title 里方便排查
                                                        {crate::source::label(&src)}
                                                    </button>
                                                }
                                            })
                                            .collect_view()}
                                    </div>
                                    <Show when=move || has_by fallback=|| ()>
                                        <div class="lx-by">{byline.clone()}</div>
                                    </Show>
                                </div>
                                <div class="lx-script-acts">
                                    <Show when=move || has_url fallback=|| ()>
                                        <button
                                            class="icon-btn"
                                            title="从来源地址更新这个脚本"
                                            disabled=move || busy.get()
                                            on:click=move |_| {
                                                if busy.get() {
                                                    return;
                                                }
                                                let id = id_upd.get_value();
                                                busy.set(true);
                                                spawn_local(async move {
                                                    match api::lx_update(&id).await {
                                                        Ok(v) => {
                                                            let msg = update_summary(&v);
                                                            crate::state::toast(&format!("脚本更新：{msg}"));
                                                            if let Ok(list) = api::lx_scripts().await {
                                                                lx.set(Some(list));
                                                            }
                                                        }
                                                        Err(e) => crate::state::toast_err(&e),
                                                    }
                                                    busy.set(false);
                                                });
                                            }
                                        >
                                            <Icon name="i-swap" />
                                        </button>
                                    </Show>
                                    <button
                                        class="icon-btn lx-script-del"
                                        title="删除脚本"
                                        on:click=move |_| {
                                            let id = id_del.clone();
                                            s.confirm(
                                                "删除脚本",
                                                "删除后该脚本提供的源将不可用。",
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
                            </div>
                        }
                    })
                    .collect_view()
            })
            .unwrap_or_default()
    };

    // 宿主真值以 setup.host 为准（路径/来源/node/是否在跑都在这里）。
    let host_info = move || setup.get().map(|v| v.host).unwrap_or_default();

    let host_state = move || {
        if setup.get().is_none() {
            return view! { <span class="dim">"读取中…"</span> }.into_any();
        }
        let h = host_info();
        if h.running {
            view! {
                <span class="tag ok">"运行中"</span>
                <span class="dim small">{h.base.clone()}</span>
            }
            .into_any()
        } else if h.can_start {
            view! { <span class="tag">"未启动"</span> }.into_any()
        } else {
            view! { <span class="tag">"不适用"</span> }.into_any()
        }
    };

    let host_actions = move || {
        let h = host_info();
        if !(h.can_start && h.installed && !h.running) {
            return view! { <span></span> }.into_any();
        }
        view! {
            <button
                class="ty-btn ghost"
                on:click=move |_| {
                    host_err.set(String::new());
                    spawn_local(async move {
                        match api::lx_host_start().await {
                            Ok(v) => {
                                let base = v
                                    .get("base")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                if base.is_empty() {
                                    crate::state::toast("宿主已启动");
                                } else {
                                    crate::state::toast(&format!("宿主已启动：{base}"));
                                }
                                // 成功后整页重读，setup 与 status 一起刷新。
                                s.reload.update(|n| *n += 1);
                            }
                            Err(e) => {
                                host_err.set(e.clone());
                                crate::state::toast_err(&e);
                            }
                        }
                    });
                }
            >
                <Icon name="i-play" />
                "启动宿主"
            </button>
        }
        .into_any()
    };

    let host_meta = move || {
        let h = host_info();
        let src = match h.source.as_str() {
            "embedded" => "内嵌（随程序）".to_string(),
            "data" => "数据目录".to_string(),
            "exe" => "程序目录".to_string(),
            "env" => "环境变量".to_string(),
            "" => "未知".to_string(),
            other => other.to_string(),
        };
        let node = h.node.clone().unwrap_or_else(|| "未检测到".to_string());
        // 空值不再显示「—」占位：整行不渲染，避免一排「—」占据版面。
        let backend = h.backend.clone();
        let path = h.path.clone();
        let has_backend = !backend.is_empty();
        let has_path = !path.is_empty();
        let note = h.note.clone().unwrap_or_default();
        let has_note = !note.is_empty();
        view! {
            <div class="ty-field">
                <label>"脚本来源"</label>
                <span>{src}</span>
            </div>
            <div class="ty-field">
                <label>"Node"</label>
                <span>{node}</span>
            </div>
            <Show when=move || has_backend fallback=|| ()>
                <div class="ty-field">
                    <label>"宿主后端"</label>
                    <span>{backend.clone()}</span>
                </div>
            </Show>
            <Show when=move || has_path fallback=|| ()>
                <div class="ty-field">
                    <label>"宿主脚本"</label>
                    <span class="dim small">{path.clone()}</span>
                </div>
            </Show>
            <Show when=move || has_note fallback=|| ()>
                <p class="dim small">{note.clone()}</p>
            </Show>
        }
    };

    // missing 分级：宿主脚本/Node 这类可自动解决的项不再是红色错误。
    let check_rows = move || {
        let (miss, hints) = match setup.get() {
            Some(v) => (v.missing, v.hints),
            None => (Vec::new(), Vec::new()),
        };
        let rows = miss
            .into_iter()
            .map(|m| {
                let soft = m.contains("宿主脚本") || m.starts_with("Node");
                let (tag, cls) = if soft {
                    ("可自动", "tag")
                } else {
                    ("待处理", "tag bad")
                };
                let text_cls = if soft { "dim small" } else { "small" };
                view! {
                    <div class="ty-row">
                        <span class=cls>{tag}</span>
                        <span class=text_cls>{m}</span>
                    </div>
                }
            })
            .collect_view();
        let hints_view = if hints.is_empty() {
            ().into_any()
        } else {
            let hint_items = hints
                .into_iter()
                .take(4)
                .map(|h| view! { <li>{h}</li> })
                .collect_view();
            view! { <ul class="ty-hints dim small">{hint_items}</ul> }.into_any()
        };
        view! {
            <div class="ty-list">{rows}</div>
            {hints_view}
        }
        .into_any()
    };

    let ready_tag = move || {
        let ready = setup.get().map(|v| v.ready).unwrap_or(false);
        if ready {
            view! { <span class="tag ok">"就绪"</span> }.into_any()
        } else {
            let n = setup.get().map(|v| v.missing.len()).unwrap_or(0);
            view! { <span class="tag">{format!("{n} 项待处理")}</span> }.into_any()
        }
    };

    // 脚本库计数来自 `/api/lx/status`；服务端未跟上时退回本地脚本列表。
    let lib_counts = move || {
        let st = status.get().unwrap_or_default();
        let total = if st.scripts > 0 {
            st.scripts
        } else {
            lx.get().map(|v| v.scripts.len() as i64).unwrap_or(0)
        };
        let mut text = format!(
            "{total} 个脚本 · 已启用 {} · 可用源 {}",
            st.enabled_scripts,
            st.sources.len()
        );
        let note = st.note.clone();
        let show_note = !note.is_empty()
            && (st.enabled || st.scripts > 0 || !st.sources.is_empty());
        if show_note {
            text.push_str(&format!(" · {note}"));
        }
        text
    };

    // t161：下拉的「当前值」读的是 `s.settings`（不是本页的 `resp`）——`save_keyed`
    // 保存成功后只刷新 `s.settings`、不 bump `s.reload`，读 `resp` 的话 `prop:value`
    // 会在保存后把下拉拨回旧值（服务端已经是新值，界面却显示旧的）。
    // 同时读一下 `settings_err`：保存被服务端拒绝时 `s.settings` 不变，靠这次重算
    // 把 `prop:value` 与选项重新求值，DOM 才会回落到服务端仍生效的值。
    let cur_prefer_source = move || {
        let _ = s.settings_err.get();
        s.settings.get().prefer_source
    };
    let cur_prefer_format = move || {
        let _ = s.settings_err.get();
        s.settings.get().prefer_format
    };
    let cur_preview_quality = move || {
        let _ = s.settings_err.get();
        s.settings.get().preview_quality
    };
    let cur_lyric_prefer = move || {
        let _ = s.settings_err.get();
        s.settings.get().lyric_prefer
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
                    <label for="st-sources-1">"启用跨源回退"</label>
                    <input id="st-sources-1"
                        type="checkbox"
                        prop:checked=move || !resp.get().map(|r| r.settings.cross_off).unwrap_or(true)
                        on:change=move |ev| set("crossOff", serde_json::json!(!event_target_checked(&ev)))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-sources-sourceTimeout">"单源超时（秒）"</label>
                    <input
                        id="st-sources-sourceTimeout"
                        type="number"
                        min="1"
                        aria-invalid=move || if crate::views::settings::bad(s, "sourceTimeout") { "true" } else { "false" }
                        prop:value=move || resp.get().map(|r| r.settings.source_timeout.to_string()).unwrap_or_default()
                        on:change=move |ev| {
                            let n: i64 = event_target_value(&ev).parse().unwrap_or(8);
                            set("sourceTimeout", serde_json::json!(n));
                        }
                    />
                    <crate::views::settings::FieldErr key="sourceTimeout" />
                </div>
                <div class="ty-field">
                    <label for="st-sources-sourceLimit">"单源结果上限"</label>
                    <input
                        id="st-sources-sourceLimit"
                        type="number"
                        min="1"
                        aria-invalid=move || if crate::views::settings::bad(s, "sourceLimit") { "true" } else { "false" }
                        prop:value=move || resp.get().map(|r| r.settings.source_limit.to_string()).unwrap_or_default()
                        on:change=move |ev| {
                            let n: i64 = event_target_value(&ev).parse().unwrap_or(20);
                            set("sourceLimit", serde_json::json!(n));
                        }
                    />
                    <crate::views::settings::FieldErr key="sourceLimit" />
                </div>
                <div class="ty-field">
                    <label for="st-sources-2">"优先源"</label>
                    <select id="st-sources-2"
                        class="ty-select"
                        prop:value=move || cur_prefer_source()
                        on:change=move |ev| set("preferSource", serde_json::json!(event_target_value(&ev)))
                    >
                        {move || select_options(cur_prefer_source(), PREFER_SOURCES)}
                    </select>
                    <crate::views::settings::FieldErr key="preferSource" />
                </div>
                <div class="ty-field">
                    <label for="st-sources-3">"优先格式"</label>
                    <select id="st-sources-3"
                        class="ty-select"
                        prop:value=move || cur_prefer_format()
                        on:change=move |ev| set("preferFormat", serde_json::json!(event_target_value(&ev)))
                    >
                        {move || select_options(cur_prefer_format(), PREFER_FORMATS)}
                    </select>
                    <crate::views::settings::FieldErr key="preferFormat" />
                </div>
                <div class="ty-field">
                    <label for="st-sources-4">"试听音质"</label>
                    <select id="st-sources-4"
                        class="ty-select"
                        prop:value=move || cur_preview_quality()
                        on:change=move |ev| set("previewQuality", serde_json::json!(event_target_value(&ev)))
                    >
                        {move || select_options(cur_preview_quality(), PREVIEW_QUALITIES)}
                    </select>
                    <crate::views::settings::FieldErr key="previewQuality" />
                </div>
                <div class="ty-field">
                    <label for="st-sources-5">"歌词优先级"</label>
                    <select id="st-sources-5"
                        class="ty-select"
                        prop:value=move || cur_lyric_prefer()
                        on:change=move |ev| set("lyricPrefer", serde_json::json!(event_target_value(&ev)))
                    >
                        {move || select_options(cur_lyric_prefer(), LYRIC_PREFERS)}
                    </select>
                    <crate::views::settings::FieldErr key="lyricPrefer" />
                </div>
                <div class="ty-field">
                    <label for="st-sources-6">"只用 LX 脚本源"</label>
                    <input id="st-sources-6"
                        type="checkbox"
                        prop:checked=move || resp.get().map(|r| r.settings.lx_only).unwrap_or(false)
                        on:change=move |ev| set("lxOnly", serde_json::json!(event_target_checked(&ev)))
                    />
                </div>
            </section>

            <section class="ty-card">
                <div class="ty-sec-head">
                    <h2>"脚本宿主"</h2>
                    <div class="ty-actions">
                        {host_state}
                        {host_actions}
                    </div>
                </div>
                <Show when=move || !host_err.get().is_empty() fallback=|| ()>
                    <p class="tag bad small">{move || host_err.get()}</p>
                </Show>
                {host_meta}
            </section>

            <section class="ty-card">
                <div class="ty-sec-head">
                    <h2>"自检"</h2>
                    <div class="ty-actions">{ready_tag}</div>
                </div>
                {check_rows}
            </section>

            <section class="ty-card">
                <div class="ty-sec-head">
                    <h2>"从 URL 添加脚本"</h2>
                    <span class="dim small">"填脚本地址（.js / raw 链接），服务端下载入库后可一键更新"</span>
                </div>
                <div class="ty-field">
                    <label for="st-sources-url">"脚本地址"</label>
                    <input id="st-sources-url"
                        type="url"
                        placeholder="https://example.com/lx-music-source.js"
                        prop:value=move || new_url.get()
                        on:input=move |ev| new_url.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-sources-url-name">"名称（可选）"</label>
                    <input id="st-sources-url-name"
                        type="text"
                        placeholder="留空则用脚本自带的名称"
                        prop:value=move || new_url_name.get()
                        on:input=move |ev| new_url_name.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        disabled=move || busy.get()
                        on:click=move |_| {
                            let url = new_url.get().trim().to_string();
                            let name = new_url_name.get().trim().to_string();
                            if url.is_empty() {
                                crate::state::toast_err("请填写脚本地址");
                                return;
                            }
                            if !(url.starts_with("http://") || url.starts_with("https://")) {
                                crate::state::toast_err("脚本地址必须以 http:// 或 https:// 开头");
                                return;
                            }
                            if busy.get() {
                                return;
                            }
                            busy.set(true);
                            spawn_local(async move {
                                match api::lx_add_url(&name, &url).await {
                                    Ok(v) => {
                                        let msg = update_summary(&v);
                                        crate::state::toast(&format!("已添加脚本（{msg}）"));
                                        new_url.set(String::new());
                                        new_url_name.set(String::new());
                                        if let Ok(list) = api::lx_scripts().await {
                                            lx.set(Some(list));
                                        }
                                    }
                                    Err(e) => crate::state::toast_err(&e),
                                }
                                busy.set(false);
                            });
                        }
                    >
                        <Icon name="i-plus" />
                        "从 URL 添加"
                    </button>
                </div>
                <p class="dim small">
                    "带地址的脚本会显示来源，并可「更新」或「全部更新」；开启自动更新后服务端会定期拉取新版。"
                </p>
            </section>

            <section class="ty-card">
                <div class="ty-sec-head">
                    <h2>"已安装脚本"</h2>
                    <div class="ty-actions">
                        <label class="ty-check" title="开启后服务端定期检查带 URL 的脚本并拉取新版">
                            <input
                                type="checkbox"
                                prop:checked=move || s.settings.get().lx_auto_update
                                on:change=move |ev| {
                                    let on = event_target_checked(&ev);
                                    settings_logic::save_keyed_msg(
                                        s,
                                        "lxAutoUpdate",
                                        serde_json::json!({ "lxAutoUpdate": on }),
                                        "已保存，即时生效",
                                    );
                                }
                            />
                            <span>"自动更新脚本源"</span>
                        </label>
                        <button
                            class="ty-btn ghost"
                            disabled=move || busy.get()
                            on:click=move |_| {
                                if busy.get() {
                                    return;
                                }
                                busy.set(true);
                                spawn_local(async move {
                                    match api::lx_update_all().await {
                                        Ok(v) => {
                                            let msg = update_summary(&v);
                                            crate::state::toast(&format!("脚本更新：{msg}"));
                                            if let Ok(list) = api::lx_scripts().await {
                                                lx.set(Some(list));
                                            }
                                        }
                                        Err(e) => crate::state::toast_err(&e),
                                    }
                                    busy.set(false);
                                });
                            }
                        >
                            <Icon name="i-swap" />
                            "全部更新"
                        </button>
                        <span class="dim small">{lib_counts}</span>
                    </div>
                </div>
                <Show
                    when=move || lx.get().map(|v| !v.scripts.is_empty()).unwrap_or(false)
                    fallback=|| view! { <Empty text="还没有安装源脚本" /> }
                >
                    <div class="lx-list">{script_rows}</div>
                </Show>
            </section>

            <section class="ty-card">
                <h2>"添加脚本"</h2>
                <div class="ty-field">
                    <label for="st-sources-7">"名称"</label>
                    <input id="st-sources-7"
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
