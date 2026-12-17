//! 设置 · 在线源：取链调度台。
//!
//! 这一页讲清楚一件事：一首在线歌曲的播放地址**先问谁、后问谁、怎么换人**。
//!
//! 信息层级（heige-ui 编年体）：
//! 冷开场（调度总览：策略读谱 + 四格计数）→ 01 取链策略 → 02 取链跑道 →
//! 03 匹配机制 → 04 已安装脚本 → 05 添加脚本 → 06 搜索与来源偏好 → 07 运行环境。
//!
//! 逻辑与接口调用沿用旧版（`/api/lx/routing` 每 10 秒刷新、`lx_order` 调序、
//! `lx_enable` 启用、设置键走 `patch` / `save_keyed`），这里只重写视图与样式。
//! 样式全部在 `assets/css/lx-sources.css` 的 `lxs-*` 命名空间下（只有本文件用）。

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;

use crate::api::{self, LxScripts};
use crate::components::icons::Icon;
use crate::logic::settings as settings_logic;
use crate::state::store;
use crate::views::settings::{patch, select_options};
use crate::views::{ErrLine, Spinner};

/// 试听音质（t161）：服务端 `previewQuality` 只收 `auto` / `320k` / `128k`。
const PREVIEW_QUALITIES: &[(&str, &str)] = &[
    ("auto", "自动（按音源可用）"),
    ("320k", "320k"),
    ("128k", "128k"),
];

/// 歌词优先级（t161）：服务端 `lyricPrefer` 只收
/// `auto` / `netease` / `qq` / `kugou` / `kuwo` / `migu`。
const LYRIC_PREFERS: &[(&str, &str)] = &[
    ("auto", "自动（本地歌词优先）"),
    ("netease", "网易云优先"),
    ("qq", "QQ 音乐优先"),
    ("kugou", "酷狗优先"),
    ("kuwo", "酷我优先"),
    ("migu", "咪咕优先"),
];

/// 优先源（t161）：单值枚举，空串 = 不限（服务端 `preferSource` 允许空串）。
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

/// 「取链跑道」固定展示五个平台；后端没返回的平台补空项（显示无启用脚本提示）。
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

/// 某个平台下的一个脚本（尝试顺序已由后端排好，这里按 `order` 兜底排序）。
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
struct LxRoutingScript {
    id: String,
    name: String,
    version: String,
    enabled: bool,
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

    // 保存一个布尔开关：写服务端 → 同步本页设置 → 重新拉 /api/lx/routing 刷新说明与顺序。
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

    // ---- 调度总览（hero）用的读数：全部来自 routing / status / setup ----
    let lx_only = move || resp.get().map(|r| r.settings.lx_only).unwrap_or(false);
    let lx_first = move || resp.get().map(|r| r.settings.lx_first).unwrap_or(false);

    let total_scripts = move || {
        let st = status.get().unwrap_or_default();
        if st.scripts > 0 {
            st.scripts
        } else {
            lx.get().map(|v| v.scripts.len() as i64).unwrap_or(0)
        }
    };
    let enabled_total = move || {
        let st = status.get().unwrap_or_default();
        if st.scripts > 0 || st.enabled_scripts > 0 {
            st.enabled_scripts
        } else {
            lx.get()
                .map(|v| {
                    v.scripts
                        .iter()
                        .filter(|sc| sc.enabled.values().any(|b| *b))
                        .count() as i64
                })
                .unwrap_or(0)
        }
    };
    // 覆盖平台：至少有一个启用脚本的平台数（来自跑道数据）。
    let platform_total = move || {
        routing
            .get()
            .map(|r| {
                r.sources
                    .iter()
                    .filter(|src| src.scripts.iter().any(|x| x.enabled))
                    .count()
            })
            .unwrap_or(0)
    };

    // 宿主真值以 setup.host 为准（路径/来源/node/是否在跑都在这里）。
    let host_info = move || setup.get().map(|v| v.host).unwrap_or_default();

    let host_text = move || {
        if setup.get().is_none() {
            return "读取中".to_string();
        }
        let h = host_info();
        if h.running {
            "运行中".to_string()
        } else if h.can_start {
            "未启动".to_string()
        } else {
            "不适用".to_string()
        }
    };

    // ---- 01 取链策略：四张模式卡（原生 checkbox 隐藏，标签承载点击与焦点环） ----
    let policy_card = move |id: &'static str,
                            key: &'static str,
                            title: &'static str,
                            desc: &'static str,
                            cur: fn(&api::Settings) -> bool|
          -> AnyView {
        let on = move || resp.get().map(|r| cur(&r.settings)).unwrap_or(false);
        view! {
            <label class="lxs-policy">
                <input
                    id=id
                    class="lxs-policy-input"
                    type="checkbox"
                    prop:checked=move || on()
                    on:change=move |ev| save_flag(key, event_target_checked(&ev))
                />
                <span class="lxs-policy-head">
                    <b>{title}</b>
                    <span class="lxs-policy-state">
                        {move || if on() { "已开启" } else { "关闭" }}
                    </span>
                </span>
                <span class="lxs-policy-desc">{desc}</span>
                <span class="lxs-policy-key">{key}</span>
            </label>
        }
        .into_any()
    };

    // ---- 04 已安装脚本：每行含平台开关（点一下启用/停用该源）、更新、删除 ----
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
                        let by = byline.clone();
                        view! {
                            <article class="lxs-script">
                                <div class="lxs-script-main">
                                    <div class="lxs-script-title">
                                        <b class="lxs-script-name">{name}</b>
                                        <Show when=move || !ver.is_empty() fallback=|| ()>
                                            <span class="lxs-script-ver">{version.clone()}</span>
                                        </Show>
                                        <Show when=move || has_by fallback=|| ()>
                                            <span class="lxs-script-by">{by.clone()}</span>
                                        </Show>
                                    </div>
                                    <Show when=move || has_url fallback=|| ()>
                                        <div class="lxs-script-url" title=hint.clone()>
                                            <span class="lxs-mono">{url.clone()}</span>
                                            <button
                                                type="button"
                                                class="lxs-link"
                                                on:click=move |_| {
                                                    crate::util::copy_text(&url_sv.get_value())
                                                }
                                            >
                                                "复制"
                                            </button>
                                        </div>
                                    </Show>
                                    <div class="lxs-script-srcs">
                                        {flags
                                            .into_iter()
                                            .map(|(src, on)| {
                                                let src2 = src.clone();
                                                let id = id_sv.get_value();
                                                view! {
                                                    <button
                                                        type="button"
                                                        class="lxs-chip"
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
                                                        {crate::source::label(&src)}
                                                    </button>
                                                }
                                            })
                                            .collect_view()}
                                    </div>
                                </div>
                                <div class="lxs-script-ops">
                                    <Show when=move || has_url fallback=|| ()>
                                        <button
                                            type="button"
                                            class="lxs-icon"
                                            title="从来源地址更新这个脚本"
                                            aria-label="更新脚本"
                                            disabled=move || busy.get()
                                            on:click=move |_| {
                                                if !busy.get() {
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
                                            }
                                        >
                                            <Icon name="i-swap" />
                                        </button>
                                    </Show>
                                    <button
                                        type="button"
                                        class="lxs-icon lxs-icon--danger"
                                        title="删除脚本"
                                        aria-label="删除脚本"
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
                            </article>
                        }
                    })
                    .collect_view()
            })
            .unwrap_or_default()
    };

    let host_state = move || {
        if setup.get().is_none() {
            return view! { <span class="lxs-badge">"读取中"</span> }.into_any();
        }
        let h = host_info();
        if h.running {
            view! {
                <span class="lxs-badge lxs-badge--ok">"运行中"</span>
                <span class="lxs-dim lxs-mono">{h.base.clone()}</span>
            }
            .into_any()
        } else if h.can_start {
            view! { <span class="lxs-badge lxs-badge--warn">"未启动"</span> }.into_any()
        } else {
            view! { <span class="lxs-badge">"不适用"</span> }.into_any()
        }
    };

    let host_actions = move || {
        let h = host_info();
        if !(h.can_start && h.installed && !h.running) {
            return view! { <span></span> }.into_any();
        }
        view! {
            <button
                type="button"
                class="lxs-btn"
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
        let node = h
            .node
            .clone()
            .unwrap_or_else(|| "未检测到".to_string());
        // 空值不显示占位：整行不渲染，避免一排「—」占据版面。
        let backend = h.backend.clone();
        let path = h.path.clone();
        let has_backend = !backend.is_empty();
        let has_path = !path.is_empty();
        let note = h.note.clone().unwrap_or_default();
        let has_note = !note.is_empty();
        view! {
            <dl class="lxs-kv">
                <div class="lxs-kv-row">
                    <dt>"脚本来源"</dt>
                    <dd>{src}</dd>
                </div>
                <div class="lxs-kv-row">
                    <dt>"Node"</dt>
                    <dd>{node}</dd>
                </div>
                <Show when=move || has_backend fallback=|| ()>
                    <div class="lxs-kv-row">
                        <dt>"宿主后端"</dt>
                        <dd>{backend.clone()}</dd>
                    </div>
                </Show>
                <Show when=move || has_path fallback=|| ()>
                    <div class="lxs-kv-row">
                        <dt>"宿主脚本"</dt>
                        <dd class="lxs-mono">{path.clone()}</dd>
                    </div>
                </Show>
            </dl>
            <Show when=move || has_note fallback=|| ()>
                <p class="lxs-note">{note.clone()}</p>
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
                    ("可自动", "lxs-badge")
                } else {
                    ("待处理", "lxs-badge lxs-badge--bad")
                };
                let text_cls = if soft { "lxs-dim" } else { "" };
                view! {
                    <div class="lxs-check-row">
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
            view! { <ul class="lxs-hints">{hint_items}</ul> }.into_any()
        };
        view! {
            <div class="lxs-checklist">{rows}</div>
            {hints_view}
        }
        .into_any()
    };

    let ready_tag = move || {
        let ready = setup.get().map(|v| v.ready).unwrap_or(false);
        if ready {
            view! { <span class="lxs-badge lxs-badge--ok">"就绪"</span> }.into_any()
        } else {
            let n = setup.get().map(|v| v.missing.len()).unwrap_or(0);
            view! { <span class="lxs-badge lxs-badge--warn">{format!("{n} 项待处理")}</span> }.into_any()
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
        let show_note =
            !note.is_empty() && (st.enabled || st.scripts > 0 || !st.sources.is_empty());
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
            "url" => "按脚本地址添加（服务端下载入库，之后可一键更新）".to_string(),
            "code" => "按脚本源码添加（直接按内容入库）".to_string(),
            _ => {
                if t.is_empty() {
                    "自动识别：http(s):// 开头按地址处理，其余按源码处理；也可以手动指定。"
                        .to_string()
                } else if looks_like_url(t) {
                    "识别为脚本地址 → 将按 URL 添加".to_string()
                } else {
                    "识别为脚本源码 → 将按源码添加".to_string()
                }
            }
        }
    };

    // ---- 03 匹配机制：数值与开关取自 /api/lx/routing 的 config，开关改变时文案跟着变 ----
    let mech_view = move || match routing.get() {
        None => view! {
            <p class="lxs-dim lxs-small">"正在读取后端匹配配置（/api/lx/routing）…"</p>
        }
        .into_any(),
        Some(r) => {
            let c = r.config;
            let (ttl_num, ttl_unit) = if c.memo_ttl_secs > 0 && c.memo_ttl_secs % 60 == 0 {
                (c.memo_ttl_secs / 60, "分钟")
            } else {
                (c.memo_ttl_secs, "秒")
            };
            let (k1, v1) = if c.lx_first {
                (
                    "脚本优先",
                    "先试 LX 自定义脚本，全部取不到才回退内置原生解析。",
                )
            } else {
                (
                    "原生优先",
                    "先用内置原生解析器；原生失败或超时后才走 LX 自定义源。",
                )
            };
            let (k2, v2) = if c.lx_fixed_order {
                (
                    "固定顺序",
                    "忽略成功率统计，只按你手动保存的顺序（rank 升序）依次尝试。",
                )
            } else {
                (
                    "自动排序",
                    "同一平台下的启用脚本按「平滑成功率降序 → 手动排序 rank 升序 → 加入时间早者优先」依次尝试。",
                )
            };
            let (k3, v3) = if c.lx_top_only {
                (
                    "只用首选",
                    "每个平台只尝试排序第 1 的脚本；它失败或冷却中就直接报错，不换后面的脚本。",
                )
            } else {
                (
                    "并发分波",
                    "整链并发分波：同一波内按排序同时尝试，按顺序最早成功的脚本胜出。",
                )
            };
            let rate_txt = if c.lx_fixed_order {
                "已开启「固定顺序」：成功 / 失败仍会记录，但不再改变尝试顺序。"
            } else {
                "每次成功 / 失败都会实时记入对应脚本的平滑成功率；跑道每 10 秒自动刷新，顺序随之变化。"
            };
            let cheap_txt = if c.lx_top_only {
                format!(
                    "已开启「只用排最前的脚本」：快速查询与完整取链都只试第 1 个，不再分批放宽。"
                )
            } else {
                format!(
                    "搜索类快速查询只尝试排序最前的 {} 个脚本（cheapTop = {}）。",
                    c.cheap_top, c.cheap_top
                )
            };
            let wave_txt = format!(
                "整链并发分波（每波最多 {} 个），每个脚本超时 {}s、整链总预算 {}s。",
                c.wave, c.attempt_timeout_secs, c.link_budget_secs
            );
            view! {
                <dl class="lxs-gauges">
                    <div class="lxs-gauge">
                        <dt>"并发波次"</dt>
                        <dd>{c.wave}<small>"个/波"</small></dd>
                    </div>
                    <div class="lxs-gauge">
                        <dt>"单脚本超时"</dt>
                        <dd>{c.attempt_timeout_secs}<small>"秒"</small></dd>
                    </div>
                    <div class="lxs-gauge">
                        <dt>"整链预算"</dt>
                        <dd>{c.link_budget_secs}<small>"秒"</small></dd>
                    </div>
                    <div class="lxs-gauge">
                        <dt>"直链缓存"</dt>
                        <dd>{ttl_num}<small>{ttl_unit}</small></dd>
                    </div>
                    <div class="lxs-gauge">
                        <dt>"快速查询"</dt>
                        <dd>{c.cheap_top}<small>"个脚本"</small></dd>
                    </div>
                </dl>
                <ul class="lxs-rules">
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
                        <span>{if c.lx_top_only { v3.to_string() } else { format!("{wave_txt}{v3}") }}</span>
                    </li>
                    <li>
                        <b>"实时成功率"</b>
                        <span>{rate_txt}</span>
                    </li>
                    <li>
                        <b>"直链缓存"</b>
                        <span>{format!(
                            "命中的直链缓存 {}（{} 秒），重复播放同一首歌可直接秒开。",
                            if ttl_unit == "秒" {
                                format!("{ttl_num} 秒")
                            } else {
                                format!("{ttl_num} {ttl_unit}")
                            },
                            c.memo_ttl_secs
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

    // ---- 02 取链跑道：每个平台一条跑道，序号 + 成功率条 + ↑↓ 调序 ----
    let routing_view = move || match routing.get() {
        None => {
            let e = routing_err.get();
            if e.is_empty() {
                view! { <p class="lxs-dim lxs-small">"正在读取各平台顺序…"</p> }.into_any()
            } else {
                view! { <p class="lxs-bad" role="alert">{e}</p> }.into_any()
            }
        }
        Some(r) => {
            let top_only = r.config.lx_top_only;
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

            let lanes = list
                .into_iter()
                .map(move |src| {
                    let label = platform_label(&src.source, &src.platform);
                    let key = src.source.clone();
                    let native = src.native;

                    // 启用与未启用拆开：启用按 order 排（跑道），未启用按名字排（待命区）。
                    let (mut on, mut off): (Vec<LxRoutingScript>, Vec<LxRoutingScript>) =
                        src.scripts.into_iter().partition(|s| s.enabled);
                    on.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
                    off.sort_by(|a, b| a.name.cmp(&b.name));
                    let total = on.len() + off.len();
                    let enabled_n = on.len();
                    let empty_warn = enabled_n == 0;
                    let has_idle = !off.is_empty();

                    // 调序用：当前启用脚本的完整 id 序列（StoredValue 可 Copy 进每个按钮）。
                    let ids_sv =
                        StoredValue::new(on.iter().map(|s| s.id.clone()).collect::<Vec<_>>());
                    let key_sv = StoredValue::new(key.clone());
                    let key_en = StoredValue::new(key.clone());
                    let run_len = on.len();

                    let runners = on
                        .into_iter()
                        .enumerate()
                        .map(move |(i, sc)| {
                            let seq = if sc.order > 0 { sc.order } else { (i + 1) as i64 };
                            let tries = sc.ok + sc.fail;
                            let is_new = tries <= 0;
                            let rate_pct = (sc.rate * 100.0).clamp(0.0, 100.0);
                            let rate_txt = if is_new {
                                "新脚本 · 暂无样本".to_string()
                            } else {
                                format!("{rate_pct:.0}%")
                            };
                            let width = if is_new {
                                String::from("0%")
                            } else {
                                format!("{rate_pct:.1}%")
                            };
                            let version = sc.version.trim().to_string();
                            let has_ver = !version.is_empty();
                            let name = sc.name.clone();
                            let is_lead = seq == 1;
                            let muted = top_only && seq > 1;
                            let tip = format!(
                                "{}｜序号 {}｜rank {}｜成功率 {}｜ok {} · fail {}",
                                name,
                                seq,
                                sc.rank,
                                if is_new {
                                    "新（暂无样本）".to_string()
                                } else {
                                    format!("{:.1}%", rate_pct)
                                },
                                sc.ok,
                                sc.fail
                            );
                            let name_up = format!("{name} 上移");
                            let name_down = format!("{name} 下移");
                            view! {
                                <li
                                    class="lxs-runner"
                                    class:lxs-runner--lead=is_lead
                                    class:lxs-runner--muted=muted
                                    title=tip
                                >
                                    <span class="lxs-runner-no">{format!("{seq:02}")}</span>
                                    <div class="lxs-runner-body">
                                        <div class="lxs-runner-name">
                                            <b>{name.clone()}</b>
                                            <Show when=move || has_ver fallback=|| ()>
                                                <span class="lxs-runner-ver">{version.clone()}</span>
                                            </Show>
                                            <Show when=move || muted fallback=|| ()>
                                                <span class="lxs-runner-skip">"不参与"</span>
                                            </Show>
                                        </div>
                                        <div class="lxs-meter" aria-hidden="true">
                                            <span style:width=width.clone()></span>
                                        </div>
                                        <div class="lxs-runner-meta">
                                            <span
                                                class="lxs-runner-rate"
                                                class:lxs-runner-rate--new=is_new
                                            >
                                                {rate_txt.clone()}
                                            </span>
                                            <span class="lxs-runner-count">
                                                {format!("ok {} · fail {}", sc.ok, sc.fail)}
                                            </span>
                                        </div>
                                    </div>
                                    <div class="lxs-runner-ops">
                                        <button
                                            type="button"
                                            class="lxs-move"
                                            title="上移（更优先尝试）"
                                            aria-label=name_up
                                            disabled=move || i == 0
                                            on:click=move |_| {
                                                if i > 0 {
                                                    let mut v = ids_sv.get_value();
                                                    v.swap(i - 1, i);
                                                    let k = key_sv.get_value();
                                                    spawn_local(async move {
                                                        match api::lx_order(&k, &v).await {
                                                            Ok(_) => {
                                                                crate::state::toast(
                                                                    "顺序已保存（该源的成功率统计已清零）",
                                                                );
                                                                fetch_routing();
                                                            }
                                                            Err(e) => crate::state::toast_err(&e),
                                                        }
                                                    });
                                                }
                                            }
                                        >
                                            <span aria-hidden="true">"↑"</span>
                                        </button>
                                        <button
                                            type="button"
                                            class="lxs-move"
                                            title="下移（更晚尝试）"
                                            aria-label=name_down
                                            disabled=move || i + 1 >= run_len
                                            on:click=move |_| {
                                                if i + 1 < run_len {
                                                    let mut v = ids_sv.get_value();
                                                    v.swap(i, i + 1);
                                                    let k = key_sv.get_value();
                                                    spawn_local(async move {
                                                        match api::lx_order(&k, &v).await {
                                                            Ok(_) => {
                                                                crate::state::toast(
                                                                    "顺序已保存（该源的成功率统计已清零）",
                                                                );
                                                                fetch_routing();
                                                            }
                                                            Err(e) => crate::state::toast_err(&e),
                                                        }
                                                    });
                                                }
                                            }
                                        >
                                            <span aria-hidden="true">"↓"</span>
                                        </button>
                                    </div>
                                </li>
                            }
                        })
                        .collect_view();

                    // 未启用脚本放进 StoredValue：`idle` 是闭包，每次渲染现场构造 view
                    // （直接持有 `collect_view()` 的结果会在 <Show> 的子闭包里变成 FnOnce）。
                    let off_sv = StoredValue::new(off);
                    let idle = move || {
                        off_sv.with_value(|items| {
                            items
                                .iter()
                                .map(|sc| {
                                    let name = sc.name.clone();
                                    let id_sv = StoredValue::new(sc.id.clone());
                                    let k = key_en.get_value();
                                    let tip = format!("启用 {name}");
                                    view! {
                                        <button
                                            type="button"
                                            class="lxs-idle-chip"
                                            title=tip
                                            on:click=move |_| {
                                                let id = id_sv.get_value();
                                                let src = k.clone();
                                                spawn_local(async move {
                                                    match api::lx_enable(&id, &src, true).await {
                                                        Ok(_) => {
                                                            s.reload.update(|n| *n += 1);
                                                        }
                                                        Err(e) => crate::state::toast_err(&e),
                                                    }
                                                });
                                            }
                                        >
                                            {name.clone()}
                                        </button>
                                    }
                                })
                                .collect_view()
                        })
                    };

                    view! {
                        <article class="lxs-lane" class:lxs-lane--empty=empty_warn>
                            <header class="lxs-lane-head">
                                <div class="lxs-lane-plat">
                                    <span class="lxs-lane-key">{key.to_uppercase()}</span>
                                    <h3>{label}</h3>
                                </div>
                                <div class="lxs-lane-badges">
                                    <Show when=move || native fallback=|| ()>
                                        <span class="lxs-badge lxs-badge--ok">"原生可用"</span>
                                    </Show>
                                    <span class="lxs-badge lxs-badge--count">
                                        {format!("启用 {enabled_n} / {total}")}
                                    </span>
                                </div>
                            </header>
                            <Show when=move || empty_warn fallback=|| ()>
                                <p class="lxs-lane-warn">
                                    "这个平台没有启用任何脚本 —— 只能靠原生解析。"
                                </p>
                            </Show>
                            <ol class="lxs-runlist">{runners}</ol>
                            <Show when=move || has_idle fallback=|| ()>
                                <div class="lxs-idle">
                                    <span class="lxs-idle-k">"未启用"</span>
                                    <div class="lxs-idle-chips">{idle}</div>
                                </div>
                            </Show>
                        </article>
                    }
                })
                .collect_view();

            view! { <div class="lxs-runway">{lanes}</div> }.into_any()
        }
    };

    view! {
        <div class="lxs">
            <ErrLine err=err />
            // 只在首次还没有数据时显示整页 Spinner；后台刷新不清空内容、不闪。
            <Show when=move || loading.get() && resp.get().is_none() fallback=|| ()>
                <Spinner />
            </Show>

            // ============ 冷开场：调度总览 ============
            <header class="lxs-hero">
                <div class="lxs-hero-top">
                    <span class="lxs-kicker">"SOURCE ROUTER · 在线源"</span>
                    <span class="lxs-live">
                        <i class="lxs-live-dot"></i>
                        "实时"
                    </span>
                </div>
                <h1 class="lxs-title">"取链调度台"</h1>
                <p class="lxs-lede">
                    "一首在线歌曲能不能播，取决于播放地址从谁那里来。先问谁、失败了怎么换人，都在这一页。"
                </p>

                // 签名时刻：策略读谱 —— 原生解析与 LX 脚本谁站前面，一眼可见。
                <div class="lxs-score" class:lxs-score--flip=move || lx_first() && !lx_only()>
                    <div
                        class="lxs-station"
                        class:lxs-station--off=move || lx_only()
                        class:lxs-station--on=move || !lx_only()
                    >
                        <span class="lxs-station-tag">
                            {move || if lx_only() {
                                "停用"
                            } else if lx_first() {
                                "回退"
                            } else {
                                "先试"
                            }}
                        </span>
                        <b>"内置原生解析"</b>
                        <span class="lxs-station-desc">
                            "网易云 · QQ · 酷我 · 酷狗 · 咪咕 直连接口"
                        </span>
                    </div>
                    <span class="lxs-arrow" aria-hidden="true"></span>
                    <div
                        class="lxs-station"
                        class:lxs-station--on=move || lx_first() || lx_only()
                    >
                        <span class="lxs-station-tag">
                            {move || if lx_only() {
                                "唯一"
                            } else if lx_first() {
                                "先试"
                            } else {
                                "回退"
                            }}
                        </span>
                        <b>"LX 自定义脚本"</b>
                        <span class="lxs-station-desc">
                            {move || format!(
                                "已装 {} 个 · 启用 {} 个",
                                total_scripts(),
                                enabled_total()
                            )}
                        </span>
                    </div>
                </div>

                <dl class="lxs-kpis">
                    <div class="lxs-kpi">
                        <dt>"已装脚本"</dt>
                        <dd>{move || total_scripts().to_string()}</dd>
                    </div>
                    <div class="lxs-kpi">
                        <dt>"已启用"</dt>
                        <dd>{move || enabled_total().to_string()}</dd>
                    </div>
                    <div class="lxs-kpi">
                        <dt>"覆盖平台"</dt>
                        <dd>{move || platform_total().to_string()}</dd>
                    </div>
                    <div class="lxs-kpi">
                        <dt>"脚本宿主"</dt>
                        <dd class="lxs-kpi-text">{move || host_text()}</dd>
                    </div>
                </dl>
            </header>

            // ============ 01 取链策略 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-policy">
                <header class="lxs-sec-head">
                    <span class="lxs-no" aria-hidden="true">"01"</span>
                    <div class="lxs-sec-tt">
                        <h2 id="lxs-h-policy">"取链策略"</h2>
                        <p>"决定先问谁。四个开关改完立即生效，下一首歌就按新规则取链。"</p>
                    </div>
                </header>
                <div class="lxs-policy-grid">
                    {policy_card(
                        "st-sources-lxOnly",
                        "lxOnly",
                        "只用 LX 脚本源",
                        "完全不使用内置原生解析，所有在线歌曲只从自定义脚本取链；脚本全失败时直接报错。",
                        |st| st.lx_only,
                    )}
                    {policy_card(
                        "st-sources-lxFirst",
                        "lxFirst",
                        "优先自定义脚本",
                        "先试 LX 自定义脚本，全部取不到才回退内置原生解析。关闭时相反：先原生，失败或超时才走脚本。",
                        |st| st.lx_first,
                    )}
                    {policy_card(
                        "st-sources-lxFixedOrder",
                        "lxFixedOrder",
                        "固定脚本顺序",
                        "按你排好的先后尝试，不再被成功率统计实时重排。关闭时成功率高的脚本会自动排到前面，所以顺序会变。",
                        |st| st.lx_fixed_order,
                    )}
                    {policy_card(
                        "st-sources-lxTopOnly",
                        "lxTopOnly",
                        "只用排最前的脚本",
                        "每个平台只尝试序号 01 的脚本；它失败或冷却中就直接报错，不换后面的。想换就把别的脚本挪到 01。",
                        |st| st.lx_top_only,
                    )}
                </div>
                <p class="lxs-note">
                    "「只用 LX 脚本源」开启时「优先自定义脚本」自动失效 —— 本来就不走原生。"
                </p>
            </section>

            // ============ 02 取链跑道 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-lanes">
                <header class="lxs-sec-head">
                    <span class="lxs-no" aria-hidden="true">"02"</span>
                    <div class="lxs-sec-tt">
                        <h2 id="lxs-h-lanes">"取链跑道"</h2>
                        <p>
                            "每个平台一条跑道：序号 01、02、03… 是实际尝试顺序，成功率条越满越靠前。用 ↑ ↓ 调序会立刻保存，该源的成功率统计也会清零。"
                        </p>
                    </div>
                    <div class="lxs-sec-aside">
                        <span class="lxs-dim lxs-small">"每 10 秒自动刷新"</span>
                        <button
                            type="button"
                            class="lxs-btn"
                            disabled=move || routing_busy.get()
                            on:click=move |_| fetch_routing()
                        >
                            <Icon name="i-swap" />
                            "刷新"
                        </button>
                    </div>
                </header>
                <p class="lxs-hint">
                    {move || match routing.get() {
                        Some(r) if r.config.lx_top_only =>
                            "「只用排最前的脚本」已开启：每个平台只尝试 01，02 起标「不参与」；虚线框里是未启用的脚本，点一下可启用。"
                                .to_string(),
                        Some(r) if r.config.lx_fixed_order =>
                            "「固定顺序」已开启：序号只由你手动排的先后决定，成功 / 失败不再改变它；虚线框里是未启用的脚本，点一下可启用。"
                                .to_string(),
                        _ => "顺序由成功率实时决定：成功多、失败少的脚本自动往前站，所以序号会自己变 —— 想钉死请打开 01 里的「固定脚本顺序」，或直接用 ↑ ↓ 手动排。虚线框里是未启用的脚本，点一下可启用。"
                                .to_string(),
                    }}
                </p>
                <Show
                    when=move || routing.get().is_some() && !routing_err.get().is_empty()
                    fallback=|| ()
                >
                    <p class="lxs-bad" role="status">
                        {move || format!("最近一次刷新失败：{}（保留上次数据）", routing_err.get())}
                    </p>
                </Show>
                {routing_view}
            </section>

            // ============ 03 匹配机制 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-mech">
                <header class="lxs-sec-head">
                    <span class="lxs-no" aria-hidden="true">"03"</span>
                    <div class="lxs-sec-tt">
                        <h2 id="lxs-h-mech">"匹配机制"</h2>
                        <p>
                            {move || match routing.get() {
                                Some(r) if r.config.lx_first =>
                                    "当前：自定义脚本优先，取不到再回退原生；数值取自后端实时配置。",
                                _ => "当前：原生解析优先，失败 / 超时再走 LX 自定义源；数值取自后端实时配置。",
                            }}
                        </p>
                    </div>
                </header>
                <div class="lxs-mech">{mech_view}</div>
            </section>

            // ============ 04 已安装脚本 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-scripts">
                <header class="lxs-sec-head">
                    <span class="lxs-no" aria-hidden="true">"04"</span>
                    <div class="lxs-sec-tt">
                        <h2 id="lxs-h-scripts">"已安装脚本"</h2>
                        <p>{lib_counts}</p>
                    </div>
                    <div class="lxs-sec-aside">
                        <label
                            class="lxs-check"
                            title="开启后服务端定期检查带 URL 的脚本并拉取新版"
                        >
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
                            type="button"
                            class="lxs-btn"
                            disabled=move || busy.get()
                            on:click=move |_| {
                                if !busy.get() {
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
                            }
                        >
                            <Icon name="i-swap" />
                            "全部更新"
                        </button>
                    </div>
                </header>
                <Show
                    when=move || lx.get().map(|v| !v.scripts.is_empty()).unwrap_or(false)
                    fallback=|| view! {
                        <p class="lxs-empty">
                            "还没有安装任何脚本 —— 把脚本地址或源码贴到下面「添加脚本」里就行。"
                        </p>
                    }
                >
                    <div class="lxs-scripts">{script_rows}</div>
                </Show>
            </section>

            // ============ 05 添加脚本 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-add">
                <header class="lxs-sec-head">
                    <span class="lxs-no" aria-hidden="true">"05"</span>
                    <div class="lxs-sec-tt">
                        <h2 id="lxs-h-add">"添加脚本"</h2>
                        <p>"粘贴脚本源码，或填脚本地址（.js / raw 链接）—— 以 http(s):// 开头就按地址处理，不用切模式。"</p>
                    </div>
                </header>
                <div class="lxs-add">
                    <div class="lxs-add-top">
                        <div class="lxs-seg" role="group" aria-label="添加方式">
                            <button
                                type="button"
                                class="lxs-seg-btn"
                                class:active=move || add_mode.get() == "auto"
                                aria-pressed=move || add_mode.get() == "auto"
                                on:click=move |_| add_mode.set("auto")
                            >
                                "自动识别"
                            </button>
                            <button
                                type="button"
                                class="lxs-seg-btn"
                                class:active=move || add_mode.get() == "url"
                                aria-pressed=move || add_mode.get() == "url"
                                on:click=move |_| add_mode.set("url")
                            >
                                "URL"
                            </button>
                            <button
                                type="button"
                                class="lxs-seg-btn"
                                class:active=move || add_mode.get() == "code"
                                aria-pressed=move || add_mode.get() == "code"
                                on:click=move |_| add_mode.set("code")
                            >
                                "粘贴源码"
                            </button>
                        </div>
                        <span class="lxs-add-hint" aria-live="polite">
                            {add_hint}
                        </span>
                    </div>
                    <textarea
                        id="st-sources-add"
                        class="lxs-textarea"
                        rows="6"
                        aria-label="脚本源码或地址"
                        placeholder="粘贴 LX 脚本源码，或填 https://example.com/lx-music-source.js（自动识别）"
                        prop:value=move || new_input.get()
                        on:input=move |ev| new_input.set(event_target_value(&ev))
                    ></textarea>
                    <div class="lxs-add-foot">
                        <input
                            id="st-sources-add-name"
                            class="lxs-input"
                            type="text"
                            aria-label="名称（可选）"
                            placeholder="名称（可选）—— 留空沿用脚本自带的名称"
                            prop:value=move || new_name.get()
                            on:input=move |ev| new_name.set(event_target_value(&ev))
                        />
                        <button
                            type="button"
                            class="lxs-btn lxs-btn--primary"
                            disabled=move || busy.get()
                            on:click=move |_| {
                                let raw = new_input.get().trim().to_string();
                                let name = new_name.get().trim().to_string();
                                let mode = add_mode.get();
                                // URL 模式保留原有校验与语义；源码模式保持原「脚本内容为空」提示；
                                // 自动模式按内容识别：http(s):// 开头走 URL 添加，否则走源码添加。
                                // 校验通过得到 Some(是否 URL)；校验失败已提示，得到 None。
                                let planned: Option<bool> = match mode {
                                    "url" => {
                                        if raw.is_empty() {
                                            crate::state::toast_err("请填写脚本地址");
                                            None
                                        } else if !looks_like_url(&raw) {
                                            crate::state::toast_err(
                                                "脚本地址必须以 http:// 或 https:// 开头",
                                            );
                                            None
                                        } else {
                                            Some(true)
                                        }
                                    }
                                    "code" => {
                                        if raw.is_empty() {
                                            crate::state::toast_err("脚本内容为空");
                                            None
                                        } else {
                                            Some(false)
                                        }
                                    }
                                    _ => {
                                        if raw.is_empty() {
                                            crate::state::toast_err(
                                                "请填写脚本地址或粘贴脚本源码",
                                            );
                                            None
                                        } else {
                                            Some(looks_like_url(&raw))
                                        }
                                    }
                                };
                                if let Some(is_url) = planned {
                                    if busy.get() {
                                        // 正在提交：忽略重复点击。
                                    } else {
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
                                }
                            }
                        >
                            <Icon name="i-plus" />
                            "添加脚本"
                        </button>
                    </div>
                </div>
                <p class="lxs-note">
                    "带地址的脚本会显示来源，可单独「更新」或「全部更新」；开启自动更新后由服务端定期拉取新版。"
                </p>
            </section>

            // ============ 06 搜索与来源偏好 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-prefs">
                <header class="lxs-sec-head">
                    <span class="lxs-no" aria-hidden="true">"06"</span>
                    <div class="lxs-sec-tt">
                        <h2 id="lxs-h-prefs">"搜索与来源偏好"</h2>
                        <p>"搜索时查哪些源、单个源等多久、优先哪个平台与格式。改动即时保存。"</p>
                    </div>
                </header>
                <div class="lxs-form">
                    <label class="lxs-form-wide lxs-check">
                        <input
                            id="st-sources-1"
                            type="checkbox"
                            prop:checked=move || !resp.get().map(|r| r.settings.cross_off).unwrap_or(true)
                            on:change=move |ev| set(
                                "crossOff",
                                serde_json::json!(!event_target_checked(&ev)),
                            )
                        />
                        <span>"启用跨源回退"</span>
                        <em>"一个源取不到时换下一个源"</em>
                    </label>
                    <div class="lxs-field">
                        <label for="st-sources-sourceTimeout">"单源超时（秒）"</label>
                        <input
                            id="st-sources-sourceTimeout"
                            class="lxs-input"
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
                    <div class="lxs-field">
                        <label for="st-sources-sourceLimit">"单源结果上限"</label>
                        <input
                            id="st-sources-sourceLimit"
                            class="lxs-input"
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
                    <div class="lxs-field">
                        <label for="st-sources-2">"优先源"</label>
                        <select
                            id="st-sources-2"
                            class="lxs-select"
                            prop:value=move || cur_prefer_source()
                            on:change=move |ev| set("preferSource", serde_json::json!(event_target_value(&ev)))
                        >
                            {move || select_options(cur_prefer_source(), PREFER_SOURCES)}
                        </select>
                        <crate::views::settings::FieldErr key="preferSource" />
                    </div>
                    <div class="lxs-field">
                        <label for="st-sources-3">"优先格式"</label>
                        <select
                            id="st-sources-3"
                            class="lxs-select"
                            prop:value=move || cur_prefer_format()
                            on:change=move |ev| set("preferFormat", serde_json::json!(event_target_value(&ev)))
                        >
                            {move || select_options(cur_prefer_format(), PREFER_FORMATS)}
                        </select>
                        <crate::views::settings::FieldErr key="preferFormat" />
                    </div>
                    <div class="lxs-field">
                        <label for="st-sources-4">"试听音质"</label>
                        <select
                            id="st-sources-4"
                            class="lxs-select"
                            prop:value=move || cur_preview_quality()
                            on:change=move |ev| set("previewQuality", serde_json::json!(event_target_value(&ev)))
                        >
                            {move || select_options(cur_preview_quality(), PREVIEW_QUALITIES)}
                        </select>
                        <crate::views::settings::FieldErr key="previewQuality" />
                    </div>
                    <div class="lxs-field">
                        <label for="st-sources-5">"歌词优先级"</label>
                        <select
                            id="st-sources-5"
                            class="lxs-select"
                            prop:value=move || cur_lyric_prefer()
                            on:change=move |ev| set("lyricPrefer", serde_json::json!(event_target_value(&ev)))
                        >
                            {move || select_options(cur_lyric_prefer(), LYRIC_PREFERS)}
                        </select>
                        <crate::views::settings::FieldErr key="lyricPrefer" />
                    </div>
                </div>
            </section>

            // ============ 07 运行环境 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-env">
                <header class="lxs-sec-head">
                    <span class="lxs-no" aria-hidden="true">"07"</span>
                    <div class="lxs-sec-tt">
                        <h2 id="lxs-h-env">"运行环境"</h2>
                        <p>"脚本宿主跑在哪里、能不能启动，以及自检还缺什么。"</p>
                    </div>
                </header>
                <div class="lxs-env">
                    <article class="lxs-env-card">
                        <header class="lxs-env-head">
                            <h3>"脚本宿主"</h3>
                            <div class="lxs-env-acts">
                                {host_state}
                                {host_actions}
                            </div>
                        </header>
                        <Show when=move || !host_err.get().is_empty() fallback=|| ()>
                            <p class="lxs-bad" role="alert">
                                {move || host_err.get()}
                            </p>
                        </Show>
                        {host_meta}
                    </article>
                    <article class="lxs-env-card">
                        <header class="lxs-env-head">
                            <h3>"自检"</h3>
                            <div class="lxs-env-acts">{ready_tag}</div>
                        </header>
                        {check_rows}
                    </article>
                </div>
            </section>
        </div>
    }
}
