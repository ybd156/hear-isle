//! 设置 · 源：跨源策略 + LX 脚本管理。

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;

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

/// 「各平台优先匹配顺序」固定展示五个平台；后端没返回的平台补空项（显示无启用脚本提示）。
const ROUTING_PLATFORMS: &[(&str, &str)] = &[
    ("wy", "网易云音乐"),
    ("tx", "QQ音乐"),
    ("kw", "酷我"),
    ("kg", "酷狗"),
    ("mg", "咪咕"),
];

fn platform_order(key: &str) -> usize {
    ROUTING_PLATFORMS
        .iter()
        .position(|(k, _)| *k == key)
        .unwrap_or(ROUTING_PLATFORMS.len())
}

fn platform_label(key: &str, platform: &str) -> String {
    let p = platform.trim();
    if !p.is_empty() {
        return p.to_string();
    }
    ROUTING_PLATFORMS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, l)| (*l).to_string())
        .unwrap_or_else(|| key.to_string())
}

/// `/api/lx/routing` 的 config 段（字段名严格按后端契约，不写死展示值）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
struct LxRoutingConfig {
    wave: u32,
    #[serde(rename = "cheapTop")]
    cheap_top: u32,
    #[serde(rename = "attemptTimeoutSecs")]
    attempt_timeout_secs: u32,
    #[serde(rename = "linkBudgetSecs")]
    link_budget_secs: u32,
    #[serde(rename = "memoTtlSecs")]
    memo_ttl_secs: u32,
    #[serde(rename = "lxFirst")]
    lx_first: bool,
    #[serde(rename = "lxFixedOrder")]
    lx_fixed_order: bool,
    #[serde(rename = "lxTopOnly")]
    lx_top_only: bool,
}

/// 某个平台下的脚本胶囊数据（尝试顺序已由后端按「平滑成功率降序 → rank 升序 → 加入时间早」排好，
/// 这里仍按 `order` 兜底排序）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
struct LxRoutingScript {
    #[allow(dead_code)]
    id: String,
    name: String,
    version: String,
    enabled: bool,
    #[allow(dead_code)]
    rank: i64,
    ok: i64,
    fail: i64,
    rate: f64,
    order: i64,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
struct LxRoutingSource {
    source: String,
    platform: String,
    native: bool,
    scripts: Vec<LxRoutingScript>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
struct LxRouting {
    config: LxRoutingConfig,
    sources: Vec<LxRoutingSource>,
}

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
    // 合并后的「添加脚本」卡片：一份输入（源码或地址）+ 可选名称 + 模式切换。
    let new_input = RwSignal::new(String::new());
    let new_name = RwSignal::new(String::new());
    // "auto" = 按内容自动识别（http(s):// → URL 添加，否则源码添加）；"url" / "code" 为手动指定。
    let add_mode = RwSignal::new("auto");
    let busy = RwSignal::new(false);
    // 实时匹配面板：GET /api/lx/routing（auth）。config 的数值全部来自接口，不在前端写死。
    let routing = RwSignal::new(Option::<LxRouting>::None);
    let routing_err = RwSignal::new(String::new());
    let routing_busy = RwSignal::new(false);
    // 宿主真值来自 `/api/online/setup` 的 host 段；`/api/lx/status` 负责计数。
    let setup = RwSignal::new(Option::<api::OnlineSetup>::None);
    let status = RwSignal::new(Option::<api::LxStatus>::None);
    let host_err = RwSignal::new(String::new());

    // 拉取匹配配置 + 各平台优先顺序（先试 `get_any`：轮询遇到 401 不触发登出，仍带 auth 头）。
    // 注意：`fetch_routing` 也会在 `Effect` 同步体里调用；这里必须 `get_untracked`，
    // 否则 effect 会订阅 routing_busy，而异步完成时 `set(false)` 又反过来触发
    // effect → loading 反复 true/false、Spinner 一直闪 + 无限重拉。
    let fetch_routing = move || {
        if routing_busy.get_untracked() {
            return;
        }
        routing_busy.set(true);
        spawn_local(async move {
            match api::get_any::<LxRouting>("/api/lx/routing").await {
                Ok(v) => {
                    // 数据没变就别 set：每次轮询都重建 DOM 会让面板闪一下。
                    if routing.get_untracked().as_ref() != Some(&v) {
                        routing.set(Some(v));
                    }
                    routing_err.set(String::new());
                }
                Err(e) => {
                    // 已有数据时保留旧面板，仅记录错误；无数据时才在面板里显示。
                    routing_err.set(e);
                }
            }
            routing_busy.set(false);
        });
    };

    // 页面可见时每 10 秒刷新一次（成功率/顺序实时变化）；离开页面由 on_cleanup 清掉定时器。
    Effect::new(move |_| {
        let handle = leptos::leptos_dom::helpers::set_interval_with_handle(
            move || {
                if !crate::util::doc().hidden() {
                    fetch_routing();
                }
            },
            std::time::Duration::from_secs(10),
        );
        on_cleanup(move || {
            if let Ok(h) = handle {
                h.clear();
            }
        });
    });

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        host_err.set(String::new());
        fetch_routing();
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

    // ---- 合并「添加脚本」卡片：实时识别提示 + 统一提交 ----
    let looks_like_url = |v: &str| {
        let t = v.trim();
        t.starts_with("http://") || t.starts_with("https://")
    };
    let add_hint = move || {
        let v = new_input.get();
        let t = v.trim();
        match add_mode.get() {
            "url" => "当前模式：脚本地址（走 URL 添加，服务端下载入库后可一键更新）".to_string(),
            "code" => "当前模式：粘贴源码（直接按脚本内容入库）".to_string(),
            _ => {
                if t.is_empty() {
                    "自动识别：以 http:// 或 https:// 开头按「脚本地址」添加，否则按「脚本源码」添加；也可手动切换模式。"
                        .to_string()
                } else if looks_like_url(t) {
                    "已识别为脚本地址 → 将走 URL 添加".to_string()
                } else {
                    "已识别为脚本源码 → 将按源码添加".to_string()
                }
            }
        }
    };

    // ---- 匹配机制说明（数值与开关取自 /api/lx/routing 的 config，开关改变时文案跟着变） ----
    let mech_view = move || match routing.get() {
        None => view! {
            <p class="dim small">"正在读取后端匹配配置（/api/lx/routing）…"</p>
        }
        .into_any(),
        Some(r) => {
            let c = r.config;
            let ttl = if c.memo_ttl_secs > 0 && c.memo_ttl_secs % 60 == 0 {
                format!("{} 分钟", c.memo_ttl_secs / 60)
            } else {
                format!("{} 秒", c.memo_ttl_secs)
            };
            let (k1, v1) = if c.lx_first {
                (
                    "自定义脚本优先",
                    "先试 LX 自定义脚本，全部取不到才回退内置原生解析。".to_string(),
                )
            } else {
                (
                    "原生优先",
                    "先用内置原生解析器；原生失败或超时后才走 LX 自定义源。".to_string(),
                )
            };
            let (k2, v2) = if c.lx_fixed_order {
                (
                    "固定顺序",
                    "忽略成功率统计，只按你手动保存的脚本排序（rank 升序）依次尝试。".to_string(),
                )
            } else {
                (
                    "同平台排序",
                    "同一平台下的启用脚本按「平滑成功率降序 → 手动排序 rank 升序 → 加入时间早者优先」依次尝试。"
                        .to_string(),
                )
            };
            let (k3, v3) = if c.lx_top_only {
                (
                    "只用首选脚本",
                    "每个平台只尝试排序第 1 的脚本；它失败或冷却中就直接报错，不换后面的脚本。"
                        .to_string(),
                )
            } else {
                (
                    "并发分波",
                    format!(
                        "整链并发分波（每波最多 {} 个），每个脚本超时 {}s、整链总预算 {}s；按上述顺序最早成功的脚本胜出。",
                        c.wave, c.attempt_timeout_secs, c.link_budget_secs
                    ),
                )
            };
            let rate_txt = if c.lx_fixed_order {
                "已开启「固定顺序」：成功 / 失败仍会记录，但不再改变尝试顺序。".to_string()
            } else {
                "每次成功 / 失败都会实时记入对应脚本的平滑成功率；本面板每 10 秒自动刷新，排序随之变化。"
                    .to_string()
            };
            let cheap_txt = if c.lx_top_only {
                "已开启「只用首选脚本」：快速查询与完整取链都只试第 1 个，不再分批放宽。".to_string()
            } else {
                format!(
                    "搜索类快速查询只尝试排序最前的 {} 个脚本（cheap_top）。",
                    c.cheap_top
                )
            };
            view! {
                <ul class="lxr-rules">
                    <li>
                        <b>{k1}</b>
                        <span>{v1}</span>
                    </li>
                    <li>
                        <b>{k2}</b>
                        <span>{v2}</span>
                    </li>
                    <li>
                        <b>{k3}</b>
                        <span>{v3}</span>
                    </li>
                    <li>
                        <b>"实时成功率"</b>
                        <span>{rate_txt}</span>
                    </li>
                    <li>
                        <b>"直链缓存"</b>
                        <span>{format!(
                            "命中的直链缓存 {}（{} 秒，memoTtlSecs），重复播放同一首歌可直接秒开。",
                            ttl, c.memo_ttl_secs
                        )}</span>
                    </li>
                    <li>
                        <b>"快速查询"</b>
                        <span>{cheap_txt}</span>
                    </li>
                </ul>
            }
            .into_any()
        }
    };

    // ---- 各平台优先匹配顺序实时面板 ----
    let routing_view = move || match routing.get() {
        None => {
            let e = routing_err.get();
            if e.is_empty() {
                view! { <p class="dim small">"读取中…"</p> }.into_any()
            } else {
                view! { <p class="tag bad small">{e}</p> }.into_any()
            }
        }
        Some(r) => {
            let mut list = r.sources;
            // 契约里的五个平台固定全部展示；后端没返回的补空项。
            for (key, label) in ROUTING_PLATFORMS {
                if !list.iter().any(|s| s.source == *key) {
                    list.push(LxRoutingSource {
                        source: (*key).to_string(),
                        platform: (*label).to_string(),
                        native: false,
                        scripts: Vec::new(),
                    });
                }
            }
            list.sort_by_key(|s| platform_order(&s.source));

            let rows = list
                .into_iter()
                .map(|src| {
                    let label = platform_label(&src.source, &src.platform);
                    let key = src.source.clone();
                    let native = src.native;

                    // 启用脚本按尝试顺序（order）在前，未启用的灰显在后。
                    let mut scripts = src.scripts;
                    scripts.sort_by(|a, b| {
                        let ka = (if a.enabled { 0u8 } else { 1u8 }, a.order);
                        let kb = (if b.enabled { 0u8 } else { 1u8 }, b.order);
                        ka.cmp(&kb).then_with(|| a.name.cmp(&b.name))
                    });
                    let total = scripts.len();
                    let enabled_n = scripts.iter().filter(|s| s.enabled).count();

                    let pills = scripts
                        .into_iter()
                        .enumerate()
                        .map(|(i, sc)| {
                            let enabled = sc.enabled;
                            let seq = if sc.order > 0 { sc.order } else { (i + 1) as i64 };
                            let tries = sc.ok + sc.fail;
                            let is_new = tries <= 0;
                            let rate_txt = if is_new {
                                "新".to_string()
                            } else {
                                format!("{:.0}%", (sc.rate * 100.0).clamp(0.0, 100.0))
                            };
                            let stats = format!("ok {} · fail {}", sc.ok, sc.fail);
                            let version = sc.version.trim().to_string();
                            let has_ver = !version.is_empty();
                            let tip = format!(
                                "{}｜排序序号 {}｜rank {}｜成功率 {}{}｜{}",
                                sc.name,
                                seq,
                                sc.rank,
                                if is_new {
                                    "新（暂无样本）".to_string()
                                } else {
                                    format!("{:.1}%", sc.rate * 100.0)
                                },
                                if has_ver {
                                    format!("｜版本 {version}")
                                } else {
                                    String::new()
                                },
                                stats
                            );
                            view! {
                                <div
                                    class="lxr-pill"
                                    class:lxr-pill-off=!enabled
                                    title=tip
                                >
                                    <span class="lxr-seq">{seq}</span>
                                    <span class="lxr-name">{sc.name}</span>
                                    <Show when=move || has_ver fallback=|| ()>
                                        <span class="lxr-ver">{version.clone()}</span>
                                    </Show>
                                    <span class="lxr-rate" class:lxr-rate-new=is_new>
                                        {rate_txt}
                                    </span>
                                    <span class="lxr-stats">{stats}</span>
                                    <Show when=move || !enabled fallback=|| ()>
                                        <span class="lxr-off">"未启用"</span>
                                    </Show>
                                </div>
                            }
                        })
                        .collect_view();

                    let empty_warn = enabled_n == 0;
                    view! {
                        <div class="lxr-plat" class:lxr-plat-empty=empty_warn>
                            <div class="lxr-plat-head">
                                <span class="lxr-plat-name">{label}</span>
                                <span class="lxr-plat-key">{key}</span>
                                <Show when=move || native fallback=|| ()>
                                    <span class="lxr-native">"原生可用"</span>
                                </Show>
                                <span class="lxr-count">
                                    {format!("启用 {enabled_n} / 共 {total} 个脚本")}
                                </span>
                            </div>
                            <Show when=move || empty_warn fallback=|| ()>
                                <div class="lxr-warn">
                                    "当前没有启用脚本，该平台只能靠原生解析"
                                </div>
                            </Show>
                            <div class="lxr-pills">{pills}</div>
                        </div>
                    }
                })
                .collect_view();

            view! { <div class="lxr-plats">{rows}</div> }.into_any()
        }
    };

    view! {
        <div class="ty-settings ty-sources">
            <ErrLine err=err />
            // 只在首次还没有数据时显示整页 Spinner；后台刷新（切歌写历史会 bump
            // s.reload）不清空内容、不闪。
            <Show when=move || loading.get() && resp.get().is_none() fallback=|| ()>
                <Spinner />
            </Show>

            // ---- 取链策略（四个开关，即时生效；保存后立即刷新下方「匹配机制」「优先顺序」） ----
            <section class="ty-card lxr-policy-card">
                <div class="ty-sec-head">
                    <h2>"在线取链策略"</h2>
                    <span class="dim small">"决定一首在线歌曲先去哪里取播放地址；改动即时生效，下一首就按新策略取链"</span>
                </div>
                // 保存一个布尔开关：写服务端 → 同步本页设置 → 重新拉 /api/lx/routing 刷新下方说明与顺序。
                {
                    let save_flag = move |key: &'static str, on: bool| {
                        let mut m = serde_json::Map::new();
                        m.insert(key.to_string(), serde_json::json!(on));
                        spawn_local(async move {
                            match api::update_settings(serde_json::Value::Object(m)).await {
                                Ok(_) => {
                                    crate::state::toast("已保存，即时生效");
                                    if let Ok(v) = settings_logic::load().await {
                                        s.settings.set(v.settings.clone());
                                        resp.set(Some(v));
                                    }
                                    fetch_routing();
                                }
                                Err(e) => crate::state::toast_err(&e),
                            }
                        });
                    };
                    view! {
                        <div class="lxr-toggles">
                            <label class="lxr-toggle" for="st-sources-lxOnly">
                                <input id="st-sources-lxOnly"
                                    type="checkbox"
                                    prop:checked=move || resp.get().map(|r| r.settings.lx_only).unwrap_or(false)
                                    on:change=move |ev| save_flag("lxOnly", event_target_checked(&ev))
                                />
                                <span class="lxr-toggle-text">
                                    <b>"只用 LX 脚本源"</b>
                                    <span>"完全不使用内置原生解析，所有在线歌曲只从自定义脚本取链。脚本全失败时直接报错。"</span>
                                </span>
                            </label>
                            <label class="lxr-toggle" for="st-sources-lxFirst">
                                <input id="st-sources-lxFirst"
                                    type="checkbox"
                                    prop:checked=move || resp.get().map(|r| r.settings.lx_first).unwrap_or(false)
                                    on:change=move |ev| save_flag("lxFirst", event_target_checked(&ev))
                                />
                                <span class="lxr-toggle-text">
                                    <b>"优先自定义脚本"</b>
                                    <span>"先试 LX 自定义脚本，全部取不到才回退内置原生解析。关闭时相反：先原生，失败或超时才走脚本。"</span>
                                </span>
                            </label>
                            <label class="lxr-toggle" for="st-sources-lxFixedOrder">
                                <input id="st-sources-lxFixedOrder"
                                    type="checkbox"
                                    prop:checked=move || resp.get().map(|r| r.settings.lx_fixed_order).unwrap_or(false)
                                    on:change=move |ev| save_flag("lxFixedOrder", event_target_checked(&ev))
                                />
                                <span class="lxr-toggle-text">
                                    <b>"固定脚本顺序"</b>
                                    <span>"按你手动排好的先后尝试，不再被成功率统计实时重排。关闭时成功率高的脚本会自动排到前面，所以顺序会变。"</span>
                                </span>
                            </label>
                            <label class="lxr-toggle" for="st-sources-lxTopOnly">
                                <input id="st-sources-lxTopOnly"
                                    type="checkbox"
                                    prop:checked=move || resp.get().map(|r| r.settings.lx_top_only).unwrap_or(false)
                                    on:change=move |ev| save_flag("lxTopOnly", event_target_checked(&ev))
                                />
                                <span class="lxr-toggle-text">
                                    <b>"只用排最前的脚本"</b>
                                    <span>"每个平台只尝试排序第 1 的脚本，它失败就报错、不换后面的。想换脚本就点脚本上的「置顶」或停用当前首选。"</span>
                                </span>
                            </label>
                        </div>
                    }
                }
                <p class="dim small lxr-policy-note">
                    "「只用 LX 脚本源」与「优先自定义脚本」互不冲突：前者开时后者无效（本来就不走原生）。"
                </p>
            </section>

            <section class="ty-card">
                <div class="ty-sec-head">
                    <h2>"搜索与来源偏好"</h2>
                    <span class="dim small">"搜索时查哪些源、单个源等多久、优先哪个平台与格式"</span>
                </div>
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

            <section class="ty-card lxr-add-card">
                <div class="ty-sec-head">
                    <h2>"添加脚本"</h2>
                    <span class="dim small">"粘贴脚本源码，或直接填脚本地址（.js / raw 链接），自动识别；服务端下载/入库后可一键更新"</span>
                </div>
                <div class="lxr-mode" role="group" aria-label="添加方式">
                    <button
                        type="button"
                        class="lxr-mode-btn"
                        class:active=move || add_mode.get() == "auto"
                        aria-pressed=move || add_mode.get() == "auto"
                        on:click=move |_| add_mode.set("auto")
                    >
                        "自动识别"
                    </button>
                    <button
                        type="button"
                        class="lxr-mode-btn"
                        class:active=move || add_mode.get() == "url"
                        aria-pressed=move || add_mode.get() == "url"
                        on:click=move |_| add_mode.set("url")
                    >
                        "URL"
                    </button>
                    <button
                        type="button"
                        class="lxr-mode-btn"
                        class:active=move || add_mode.get() == "code"
                        aria-pressed=move || add_mode.get() == "code"
                        on:click=move |_| add_mode.set("code")
                    >
                        "粘贴源码"
                    </button>
                </div>
                <div class="ty-field">
                    <label for="st-sources-add">"脚本源码或地址"</label>
                    <textarea
                        id="st-sources-add"
                        class="ty-textarea lxr-add-input"
                        rows="6"
                        placeholder="粘贴 LX 脚本源码，或填 https://example.com/lx-music-source.js（自动识别）"
                        prop:value=move || new_input.get()
                        on:input=move |ev| new_input.set(event_target_value(&ev))
                    ></textarea>
                    <p class="dim small lxr-add-hint" aria-live="polite">{add_hint}</p>
                </div>
                <div class="ty-field">
                    <label for="st-sources-add-name">"名称（可选）"</label>
                    <input id="st-sources-add-name"
                        type="text"
                        placeholder="留空则用脚本自带的名称"
                        prop:value=move || new_name.get()
                        on:input=move |ev| new_name.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        disabled=move || busy.get()
                        on:click=move |_| {
                            let raw = new_input.get().trim().to_string();
                            let name = new_name.get().trim().to_string();
                            let mode = add_mode.get();
                            // URL 模式保留原有校验与语义；源码模式保持原「脚本内容为空」提示；
                            // 自动模式按内容识别：http(s):// 开头走 URL 添加，否则走源码添加。
                            let is_url = match mode {
                                "url" => {
                                    if raw.is_empty() {
                                        crate::state::toast_err("请填写脚本地址");
                                        return;
                                    }
                                    if !looks_like_url(&raw) {
                                        crate::state::toast_err("脚本地址必须以 http:// 或 https:// 开头");
                                        return;
                                    }
                                    true
                                }
                                "code" => {
                                    if raw.is_empty() {
                                        crate::state::toast_err("脚本内容为空");
                                        return;
                                    }
                                    false
                                }
                                _ => {
                                    if raw.is_empty() {
                                        crate::state::toast_err("请填写脚本地址或粘贴脚本源码");
                                        return;
                                    }
                                    looks_like_url(&raw)
                                }
                            };
                            if busy.get() {
                                return;
                            }
                            busy.set(true);
                            spawn_local(async move {
                                if is_url {
                                    match api::lx_add_url(&name, &raw).await {
                                        Ok(v) => {
                                            let msg = update_summary(&v);
                                            crate::state::toast(&format!("已添加脚本（{msg}）"));
                                            new_input.set(String::new());
                                            new_name.set(String::new());
                                            if let Ok(list) = api::lx_scripts().await {
                                                lx.set(Some(list));
                                            }
                                            fetch_routing();
                                        }
                                        Err(e) => crate::state::toast_err(&e),
                                    }
                                } else {
                                    match api::lx_add(&name, &raw).await {
                                        Ok(_) => {
                                            crate::state::toast("已添加脚本");
                                            new_input.set(String::new());
                                            new_name.set(String::new());
                                            if let Ok(list) = api::lx_scripts().await {
                                                lx.set(Some(list));
                                            }
                                            fetch_routing();
                                            // 与原来一致：新增源码脚本后刷新设置/状态/脚本库计数。
                                            s.reload.update(|n| *n += 1);
                                        }
                                        Err(e) => crate::state::toast_err(&e),
                                    }
                                }
                                busy.set(false);
                            });
                        }
                    >
                        <Icon name="i-plus" />
                        "添加"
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

            <section class="ty-card lxr-mech-card">
                <div class="ty-sec-head">
                    <h2>"匹配机制说明"</h2>
                    <span class="dim small">{move || match routing.get() {
                        Some(r) if r.config.lx_first =>
                            "当前：自定义脚本优先，取不到再回退原生；数值取自后端实时配置",
                        _ => "当前：原生解析优先，失败/超时再走 LX 自定义源；数值取自后端实时配置",
                    }}</span>
                </div>
                {mech_view}
            </section>

            <section class="ty-card lxr-routing-card">
                <div class="ty-sec-head">
                    <h2>"各平台优先匹配顺序"</h2>
                    <div class="ty-actions">
                        <span class="dim small">"每 10 秒自动刷新"</span>
                        <button
                            class="ty-btn ghost"
                            disabled=move || routing_busy.get()
                            on:click=move |_| fetch_routing()
                        >
                            <Icon name="i-swap" />
                            "刷新"
                        </button>
                    </div>
                </div>
                <Show when=move || {
                    routing.get().is_some() && !routing_err.get().is_empty()
                } fallback=|| ()>
                    <p class="dim small lxr-err">
                        {move || format!("最近一次刷新失败：{}（保留上次数据）", routing_err.get())}
                    </p>
                </Show>
                <p class="dim small lxr-hint">
                    {move || match routing.get() {
                        Some(r) if r.config.lx_top_only =>
                            "当前已开启「只用排最前的脚本」：每个平台只尝试序号 1 的脚本，2、3… 排在后面但不参与；灰色的是未启用脚本。"
                                .to_string(),
                        Some(r) if r.config.lx_fixed_order =>
                            "当前已开启「固定顺序」：序号 1、2、3… 只按你手动保存的排序决定（越小越先试），成功/失败不再改变顺序；灰色的是未启用脚本。"
                                .to_string(),
                        _ => "序号 1、2、3… 是取直链时实际尝试的先后顺序（越小越先试）：同一平台下脚本按平滑成功率从高到低排，所以播放取链的成功/失败会实时改变顺序——它本来就会动，不是固定清单；灰色的是未启用、不参与尝试的脚本。"
                                .to_string(),
                    }}
                </p>
                {routing_view}
            </section>
        </div>
    }
}
