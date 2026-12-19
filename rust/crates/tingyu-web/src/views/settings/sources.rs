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
use std::collections::HashSet;

use crate::api::{self, LxScripts};
use crate::components::icons::Icon;
use crate::logic::settings as settings_logic;
use crate::state::store;
use crate::views::settings::{patch, select_options};
use crate::views::{ErrLine, PageHead, Spinner};

/// 试听音质（t161）：服务端 `previewQuality` 只收 `auto` / `320k` / `128k`。
const PREVIEW_QUALITIES: &[(&str, &str)] = &[
    ("auto", "自动（按音源可用）"),
    ("flac24bit", "Hi-Res 24bit（如有）"),
    ("flac", "无损 FLAC（如有）"),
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

/// 每条跑道默认只展示前 3 个启用脚本，其余折叠。
const LANE_FOLD_LIMIT: usize = 3;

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

/// 拉取 `/api/lx/routing`。只在数据与上次不同时才写信号 / 平台信号，
/// 无变化时整个页面（跑道、机制量表、当前策略）完全不动，不重建 DOM。
fn fetch_routing_now(
    routing: RwSignal<Option<LxRouting>>,
    routing_busy: RwSignal<bool>,
    routing_err: RwSignal<String>,
    lane_sigs: StoredValue<Vec<(String, RwSignal<Option<LxRoutingSource>>)>>,
) {
    if routing_busy.get_untracked() {
        return;
    }
    routing_busy.set(true);
    spawn_local(async move {
        match api::get_any::<LxRouting>("/api/lx/routing").await {
            Ok(v) => {
                // 数据没变就别 set：每次轮询都重建 DOM 会让面板闪一下。
                if routing.get_untracked().as_ref() != Some(&v) {
                    // 按平台把各自的数据写进独立信号（只写变化了的平台），
                    // 跑道内按平台粒度更新，与整页数据解耦。
                    lane_sigs.with_value(|sigs| {
                        for (k, sig) in sigs {
                            let found = v
                                .sources
                                .iter()
                                .find(|s| s.source == *k)
                                .cloned()
                                .unwrap_or_else(|| LxRoutingSource {
                                    source: k.clone(),
                                    platform: platform_label(k, ""),
                                    ..Default::default()
                                });
                            if sig.get_untracked().as_ref() != Some(&found) {
                                sig.set(Some(found));
                            }
                        }
                    });
                    routing.set(Some(v));
                }
                if !routing_err.get_untracked().is_empty() {
                    routing_err.set(String::new());
                }
            }
            Err(e) => {
                // 已有数据时保留旧面板，仅记录错误；无数据时才在面板里显示。
                if routing_err.get_untracked() != e {
                    routing_err.set(e);
                }
            }
        }
        routing_busy.set(false);
    });
}

/// 单平台取链跑道。
///
/// - 默认只显示前 [`LANE_FOLD_LIMIT`] 个启用脚本，其余行折叠（CSS 隐藏），
///   点「展开其余 N 个」后再显示；折叠状态按平台 key 存在 `expanded` 里，
///   10 秒轮询刷新数据时不会丢。
/// - 脚本行用 keyed `<For>` + 响应式闭包：轮询只更新变化了的文本 / 类名，
///   不重建整条跑道，列表不闪动、按钮焦点不丢、成功率条平滑过渡。
/// - 调序真正保存成功时只 toast 一次；保存期间忽略连点。
#[component]
fn RoutingLane(
    lane_key: String,
    lane: RwSignal<Option<LxRoutingSource>>,
    top_only: Signal<bool>,
    expanded: RwSignal<HashSet<String>>,
    on_refresh: Callback<()>,
    on_reload: Callback<()>,
) -> impl IntoView {
    let key_sv = StoredValue::new(lane_key.clone());
    let key_upper = lane_key.to_uppercase();

    // 启用脚本：按 order 升序（同 order 按名字）；未启用：按名字排（待命区）。
    let ordered = Memo::new(move |_| {
        let Some(src) = lane.get() else {
            return Vec::<LxRoutingScript>::new();
        };
        let mut on: Vec<LxRoutingScript> = src.scripts.into_iter().filter(|s| s.enabled).collect();
        on.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
        on
    });
    let idle = Memo::new(move |_| {
        let Some(src) = lane.get() else {
            return Vec::<LxRoutingScript>::new();
        };
        let mut off: Vec<LxRoutingScript> =
            src.scripts.into_iter().filter(|s| !s.enabled).collect();
        off.sort_by(|a, b| a.name.cmp(&b.name));
        off
    });

    let label = move || {
        let k = key_sv.get_value();
        lane.get()
            .map(|s| platform_label(&k, &s.platform))
            .unwrap_or_else(|| platform_label(&k, ""))
    };
    let native = move || lane.get().map(|s| s.native).unwrap_or(false);
    let enabled_n = move || ordered.get().len();
    let total_n = move || enabled_n() + idle.get().len();
    let empty_warn = move || lane.get().is_some() && enabled_n() == 0;
    let has_idle = move || !idle.get().is_empty();
    let expanded_now = move || {
        let k = key_sv.get_value();
        expanded.get().contains(&k)
    };
    let has_tail = move || enabled_n() > LANE_FOLD_LIMIT;
    let fold_n = move || enabled_n().saturating_sub(LANE_FOLD_LIMIT);
    // 一次调序请求只允许一个在飞：连点不会造成重复保存 / 重复 toast。
    let saving = RwSignal::new(false);

    // 启用脚本 id 序列：调序 / 展开只依赖这个列表。
    let ordered_ids = move || -> Vec<String> { ordered.get().into_iter().map(|s| s.id).collect() };
    let idle_items = move || -> Vec<LxRoutingScript> { idle.get() };

    // 单个启用脚本的跑道行：数值全部走响应式闭包，轮询回来只改变化的文本 / 类名。
    let render_row = move |id: String| {
        let id_sv = StoredValue::new(id);
        let script = move || {
            let id = id_sv.get_value();
            ordered
                .get()
                .into_iter()
                .find(|s| s.id == id)
                .unwrap_or_default()
        };
        let idx = move || {
            let id = id_sv.get_value();
            ordered.get().iter().position(|s| s.id == id).unwrap_or(0)
        };
        let seq = move || {
            let sc = script();
            if sc.order > 0 {
                sc.order
            } else {
                (idx() + 1) as i64
            }
        };
        let is_lead = move || seq() == 1;
        let muted = move || top_only.get() && seq() > 1;
        let is_new = move || {
            let sc = script();
            sc.ok + sc.fail <= 0
        };
        let rate_pct = move || {
            let sc = script();
            (sc.rate * 100.0).clamp(0.0, 100.0)
        };
        let rate_txt = move || {
            if is_new() {
                "新脚本 · 暂无样本".to_string()
            } else {
                format!("{:.0}%", rate_pct())
            }
        };
        let width = move || {
            if is_new() {
                "0%".to_string()
            } else {
                format!("{:.1}%", rate_pct())
            }
        };
        let name = move || script().name;
        let version = move || script().version.trim().to_string();
        let has_ver = move || !version().is_empty();
        let ok_fail = move || {
            let sc = script();
            format!("ok {} · fail {}", sc.ok, sc.fail)
        };
        let tip = move || {
            let sc = script();
            let sq = seq();
            let rate = if is_new() {
                "新（暂无样本）".to_string()
            } else {
                format!("{:.1}%", rate_pct())
            };
            format!(
                "{}｜序号 {}｜rank {}｜成功率 {}｜ok {} · fail {}",
                sc.name, sq, sc.rank, rate, sc.ok, sc.fail
            )
        };
        let name_up = move || format!("{} 上移", name());
        let name_down = move || format!("{} 下移", name());
        let name_off = move || format!("停用 {}", name());
        let is_first = move || idx() == 0;
        // 注意：比较运算都放在 view! 之外的闭包里 —— 属性里直接写 `>=` 会被视图宏
        // 误当标签结束符，把剩余代码当文本节点渲染到按钮里。
        let is_last = move || {
            let i = idx();
            i + 1 >= ordered.get().len()
        };
        let folded = move || idx() >= LANE_FOLD_LIMIT && !expanded_now();
        view! {
            <li
                class="lxs-runner"
                class:lxs-runner--lead=move || is_lead()
                class:lxs-runner--muted=move || muted()
                class:lxs-runner--folded=move || folded()
                title=move || tip()
            >
                <span class="lxs-runner-no">{move || format!("{:02}", seq())}</span>
                <div class="lxs-runner-body">
                    <div class="lxs-runner-name">
                        <b>{move || name()}</b>
                        <Show when=move || has_ver() fallback=|| ()>
                            <span class="lxs-runner-ver">{move || version()}</span>
                        </Show>
                        <Show when=move || muted() fallback=|| ()>
                            <span class="lxs-runner-skip">"不参与"</span>
                        </Show>
                    </div>
                    <div class="lxs-meter" aria-hidden="true">
                        <span style:width=move || width()></span>
                    </div>
                    <div class="lxs-runner-meta">
                        <span
                            class="lxs-runner-rate"
                            class:lxs-runner-rate--new=move || is_new()
                        >
                            {move || rate_txt()}
                        </span>
                        <span class="lxs-runner-count">{move || ok_fail()}</span>
                    </div>
                </div>
                <div class="lxs-runner-ops">
                    <button
                        type="button"
                        class="lxs-move"
                        title="上移（更优先尝试）"
                        aria-label=move || name_up()
                        disabled=move || is_first()
                        on:click=move |_| {
                            if saving.get_untracked() {
                                return;
                            }
                            let id = id_sv.get_value();
                            let mut v: Vec<String> = ordered
                                .get_untracked()
                                .into_iter()
                                .map(|s| s.id)
                                .collect();
                            let Some(pos) = v.iter().position(|x| *x == id) else {
                                return;
                            };
                            if pos == 0 {
                                return;
                            }
                            v.swap(pos - 1, pos);
                            saving.set(true);
                            let k = key_sv.get_value();
                            spawn_local(async move {
                                match api::lx_order(&k, &v).await {
                                    Ok(_) => {
                                        crate::state::toast(
                                            "顺序已保存（该源的成功率统计已清零）",
                                        );
                                        on_refresh.run(());
                                    }
                                    Err(e) => crate::state::toast_err(&e),
                                }
                                saving.set(false);
                            });
                        }
                    >
                        <span aria-hidden="true">"↑"</span>
                    </button>
                    <button
                        type="button"
                        class="lxs-move"
                        title="下移（更晚尝试）"
                        aria-label=move || name_down()
                        disabled=move || is_last()
                        on:click=move |_| {
                            if saving.get_untracked() {
                                return;
                            }
                            let id = id_sv.get_value();
                            let mut v: Vec<String> = ordered
                                .get_untracked()
                                .into_iter()
                                .map(|s| s.id)
                                .collect();
                            let Some(pos) = v.iter().position(|x| *x == id) else {
                                return;
                            };
                            if pos + 1 >= v.len() {
                                return;
                            }
                            v.swap(pos, pos + 1);
                            saving.set(true);
                            let k = key_sv.get_value();
                            spawn_local(async move {
                                match api::lx_order(&k, &v).await {
                                    Ok(_) => {
                                        crate::state::toast(
                                            "顺序已保存（该源的成功率统计已清零）",
                                        );
                                        on_refresh.run(());
                                    }
                                    Err(e) => crate::state::toast_err(&e),
                                }
                                saving.set(false);
                            });
                        }
                    >
                        <span aria-hidden="true">"↓"</span>
                    </button>
                    <button
                        type="button"
                        class="lxs-move lxs-move--off"
                        title="停用（移出跑道，可在下方重新启用）"
                        aria-label=move || name_off()
                        on:click=move |_| {
                            let id = id_sv.get_value();
                            let k = key_sv.get_value();
                            spawn_local(async move {
                                match api::lx_enable(&id, &k, false).await {
                                    Ok(_) => on_reload.run(()),
                                    Err(e) => crate::state::toast_err(&e),
                                }
                            });
                        }
                    >
                        "停用"
                    </button>
                </div>
            </li>
        }
    };

    // 未启用脚本的待命 chip。
    let render_idle = move |sc: LxRoutingScript| {
        let name = sc.name.clone();
        let id = sc.id.clone();
        let tip = format!("启用 {name}");
        view! {
            <button
                type="button"
                class="ty-chip lxs-idle-chip"
                title=tip
                on:click=move |_| {
                    let id = id.clone();
                    let src = key_sv.get_value();
                    spawn_local(async move {
                        match api::lx_enable(&id, &src, true).await {
                            Ok(_) => on_reload.run(()),
                            Err(e) => crate::state::toast_err(&e),
                        }
                    });
                }
            >
                {name.clone()}
            </button>
        }
    };

    view! {
        <article class="lxs-lane" class:lxs-lane--empty=move || empty_warn()>
            <header class="lxs-lane-head">
                <div class="lxs-lane-plat">
                    <span class="lxs-lane-key">{key_upper}</span>
                    <h3>{move || label()}</h3>
                </div>
                <div class="lxs-lane-badges">
                    <Show when=move || native() fallback=|| ()>
                        <span class="lxs-badge lxs-badge--ok">"原生可用"</span>
                    </Show>
                    <span class="lxs-badge lxs-badge--count">
                        {move || format!("启用 {} / {}", enabled_n(), total_n())}
                    </span>
                </div>
            </header>
            <Show when=move || empty_warn() fallback=|| ()>
                <p class="lxs-lane-warn">
                    "这个平台没有启用任何脚本 —— 只能靠原生解析。"
                </p>
            </Show>
            <ol class="lxs-runlist">
                <For each=ordered_ids key=|id: &String| id.clone() children=render_row />
            </ol>
            <Show when=move || has_tail() fallback=|| ()>
                <div class="lxs-fold">
                    <button
                        type="button"
                        class="lxs-fold-btn"
                        aria-expanded=move || if expanded_now() { "true" } else { "false" }
                        on:click=move |_| {
                            let k = key_sv.get_value();
                            expanded.update(|set| {
                                if set.contains(&k) {
                                    set.remove(&k);
                                } else {
                                    set.insert(k);
                                }
                            });
                        }
                    >
                        <span class="lxs-fold-caret" aria-hidden="true">
                            {move || if expanded_now() { "▾" } else { "▸" }}
                        </span>
                        <span>
                            {move || {
                                if expanded_now() {
                                    format!(
                                        "收起，只显示前 {LANE_FOLD_LIMIT} 个（已隐藏 {} 个）",
                                        fold_n()
                                    )
                                } else {
                                    format!(
                                        "展开其余 {} 个（共 {} 个启用）",
                                        fold_n(),
                                        enabled_n()
                                    )
                                }
                            }}
                        </span>
                    </button>
                </div>
            </Show>
            <Show when=move || has_idle() fallback=|| ()>
                <div class="lxs-idle">
                    <span class="lxs-idle-k">"未启用"</span>
                    <div class="lxs-idle-chips">
                        <For
                            each=idle_items
                            key=|sc: &LxRoutingScript| sc.id.clone()
                            children=render_idle
                        />
                    </div>
                </div>
            </Show>
        </article>
    }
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
    // 脚本包导入用的隐藏文件选择框（导出走 util::download_text_file）。
    let import_input = NodeRef::<leptos::html::Input>::new();
    // 实时匹配面板：GET /api/lx/routing（auth）。config 的数值全部来自接口，不在前端写死。
    let routing = RwSignal::new(Option::<LxRouting>::None);
    let routing_err = RwSignal::new(String::new());
    let routing_busy = RwSignal::new(false);
    // 宿主真值来自 `/api/online/setup` 的 host 段；`/api/lx/status` 负责计数。
    let setup = RwSignal::new(Option::<api::OnlineSetup>::None);
    let status = RwSignal::new(Option::<api::LxStatus>::None);
    let host_err = RwSignal::new(String::new());

    // 跑道折叠状态（按平台 key）与五个固定平台各自的数据信号：
    // 组件存活期间一直在，10 秒轮询刷新数据不会把折叠状态冲掉；
    // 跑道按平台粒度更新，不会因为一次统计变化重建整个列表。
    let expanded_lanes = RwSignal::new(HashSet::<String>::new());
    let lane_sigs: Vec<(String, RwSignal<Option<LxRoutingSource>>)> = ROUTING_PLATFORMS
        .iter()
        .map(|(k, _)| ((*k).to_string(), RwSignal::new(None)))
        .collect();
    let lane_sigs_sv = StoredValue::new(lane_sigs);

    // 拉取匹配配置 + 各平台优先顺序（先试 `get_any`：轮询遇到 401 不触发登出，仍带 auth 头）。
    // 注意：`fetch_routing` 也会在 `Effect` 同步体里调用；内部只用 get_untracked，
    // 否则 effect 会订阅 routing_busy，异步完成时 set(false) 又触发 effect → 无限重拉。
    let fetch_routing = move || fetch_routing_now(routing, routing_busy, routing_err, lane_sigs_sv);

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

    // 一键启用/停用：把「声明了某平台」的所有脚本在该平台上的开关统一设成 on。
    // `platform = None` 表示一次性处理所有平台；只对状态确实不同的（脚本, 平台）发请求。
    let apply_all = move |platform: Option<&'static str>, on: bool| {
        if busy.get_untracked() {
            return;
        }
        let Some(list) = lx.get_untracked() else {
            return;
        };
        let mut jobs: Vec<(String, String)> = Vec::new();
        for sc in &list.scripts {
            for src in sc.sources.keys() {
                if let Some(p) = platform {
                    if src != p {
                        continue;
                    }
                }
                let cur = sc.enabled.get(src).copied().unwrap_or(false);
                if cur != on {
                    jobs.push((sc.id.clone(), src.clone()));
                }
            }
        }
        if jobs.is_empty() {
            crate::state::toast(if on {
                "没有需要启用的：这些平台已经全部启用"
            } else {
                "没有需要停用的：这些平台已经全部停用"
            });
            return;
        }
        let scope = match platform {
            Some(p) => crate::source::label(p),
            None => "全部平台".to_string(),
        };
        busy.set(true);
        spawn_local(async move {
            let total = jobs.len();
            let mut ok = 0usize;
            let mut fail = 0usize;
            for (id, src) in jobs {
                match api::lx_enable(&id, &src, on).await {
                    Ok(_) => ok += 1,
                    Err(_) => fail += 1,
                }
            }
            if fail == 0 {
                crate::state::toast(&format!(
                    "{scope}：已{} {ok} 个平台开关",
                    if on { "启用" } else { "停用" }
                ));
            } else {
                crate::state::toast_err(&format!(
                    "{scope}：{total} 个开关中成功 {ok}、失败 {fail}"
                ));
            }
            if let Ok(list) = api::lx_scripts().await {
                lx.set(Some(list));
            }
            fetch_routing();
            s.reload.update(|n| *n += 1);
            busy.set(false);
        });
    };

    // ---- 调度总览（hero）用的读数：全部来自 routing / status / setup ----
    // 四个开关（lxOnly / lxFirst / lxFixedOrder / lxTopOnly）当前对应的实际生效规则，
    // 供「当前生效策略」摘要一眼看清。来源优先读设置，顺序/范围读后端实时 config。
    let policy_summary = move || {
        let (only, first) = resp
            .get()
            .map(|r| (r.settings.lx_only, r.settings.lx_first))
            .unwrap_or((false, false));
        let cfg = routing.get().map(|r| r.config).unwrap_or_default();
        let source = if only {
            "只用 LX 脚本源（完全不用内置原生解析，脚本全失败直接报错）"
        } else if first {
            "自定义脚本优先，全部取不到再回退内置原生解析"
        } else {
            "内置原生解析优先，失败或超时才走 LX 自定义脚本"
        };
        let order = if cfg.lx_fixed_order {
            "固定顺序（按你手动排的序号尝试，成功率不再重排）"
        } else {
            "自动排序（按平滑成功率降序 → 手动序号，成功率变化会实时重排）"
        };
        let scope = if cfg.lx_top_only {
            "只用每个平台序号 01（它失败就直接报错，不换后面的脚本）".to_string()
        } else if routing.get().is_some() {
            format!(
                "整链并发分波（每波最多 {} 个，单脚本超时 {}s、整链预算 {}s；快速查询只试前 {} 个）",
                cfg.wave, cfg.attempt_timeout_secs, cfg.link_budget_secs, cfg.cheap_top
            )
        } else {
            "正在读取后端配置…".to_string()
        };
        format!("来源：{source}。顺序：{order}。范围：{scope}。")
    };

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
                    <span class="lxs-switch" aria-hidden="true"><i></i></span>
                </span>
                <span class="lxs-policy-desc">{desc}</span>
                <span class="lxs-policy-foot">
                    <span class="lxs-policy-state">
                        {move || if on() { "已开启" } else { "关闭" }}
                    </span>
                    <code class="lxs-policy-key">{key}</code>
                </span>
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
                                                class="ty-link-btn lxs-link"
                                                on:click=move |_| {
                                                    crate::util::copy_text(&url_sv.get_value())
                                                }
                                            >
                                                "复制"
                                            </button>
                                        </div>
                                    </Show>
                                </div>
                                <div class="lxs-script-srcs">
                                    {flags
                                        .into_iter()
                                        .map(|(src, on)| {
                                            let src2 = src.clone();
                                            let id = id_sv.get_value();
                                            view! {
                                                <button
                                                    type="button"
                                                    class="ty-chip lxs-chip"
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
                                <div class="lxs-script-ops">
                                    <Show when=move || has_url fallback=|| ()>
                                        <button
                                            type="button"
                                            class="ty-icon-btn lxs-icon"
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
                                        class="ty-icon-btn lxs-icon lxs-icon--danger"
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

    // ---- 02 取链跑道：每个平台一条可折叠跑道，按平台粒度响应式更新 ----
    // 当前生效的「只用首选」开关；跑道组件直接订阅它，开关变化时行内「不参与」立即更新。
    let top_only_sig = Signal::derive(move || {
        routing
            .get()
            .map(|r| r.config.lx_top_only)
            .unwrap_or(false)
    });
    let on_refresh = Callback::new(move |_: ()| fetch_routing());
    let on_reload = Callback::new(move |_: ()| s.reload.update(|n| *n += 1));
    // 跑道视图只创建一次（五个平台各挂一个常驻 RoutingLane）：
    // 后续轮询只更新各平台信号里的数据，不重建跑道容器、不丢折叠状态、列表不闪。
    let runway_view = move || {
        let lanes = lane_sigs_sv.with_value(|sigs| {
            sigs.iter()
                .map(|(k, sig)| {
                    view! {
                        <RoutingLane
                            lane_key=k.clone()
                            lane=*sig
                            top_only=top_only_sig
                            expanded=expanded_lanes
                            on_refresh=on_refresh
                            on_reload=on_reload
                        />
                    }
                })
                .collect_view()
        });
        view! { <div class="lxs-runway">{lanes}</div> }.into_any()
    };

    view! {
        <div class="ty-page lxs">
            <PageHead
                title="在线源与取链策略"
                sub="内置原生解析与 LX 自定义脚本谁先谁后、失败了怎么换人；改动即时保存并生效。"
            />
            <ErrLine err=err />
            // 只在首次还没有数据时显示整页 Spinner；后台刷新不清空内容、不闪。
            <Show when=move || loading.get() && resp.get().is_none() fallback=|| ()>
                <Spinner />
            </Show>

            // 读数条：四格统计（沿用 .ty-stat-row）
            <div class="ty-stat-row lxs-stats">
                <div class="ty-stat">
                    <b class="num">{move || total_scripts().to_string()}</b>
                    <span class="lbl">"已装脚本"</span>
                </div>
                <div class="ty-stat">
                    <b class="num">{move || enabled_total().to_string()}</b>
                    <span class="lbl">"已启用"</span>
                </div>
                <div class="ty-stat">
                    <b class="num">{move || platform_total().to_string()}</b>
                    <span class="lbl">"覆盖平台"</span>
                </div>
                <div class="ty-stat lxs-stat--wide">
                    <b class="num lxs-stat-text">{move || host_text()}</b>
                    <span class="lbl">"脚本宿主"</span>
                </div>
            </div>

            // ============ 01 取链策略 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-policy">
                <header class="ty-sec-head lxs-sec-head">
                    <h2 id="lxs-h-policy">"取链策略"</h2>
                    <span class="lxs-sec-sub">
                        "决定先问谁；四个开关改完立即生效，下一首歌就按新规则取链。"
                    </span>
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
"开启后先试 LX 自定义脚本，全部取不到才回退内置原生解析。关闭（默认）时相反：网易 / 酷我 / 咪咕 / 酷狗先走内置原生解析，失败或超时才走脚本；QQ 音乐没有原生解析，始终走脚本。",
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
                <p class="lxs-note lxs-policy-now" role="status" aria-live="polite">
                    <b class="lxs-policy-now-k">"当前生效策略"</b>
                    <span class="lxs-policy-now-text">{move || policy_summary()}</span>
                    <span class="lxs-policy-now-note">
                        "「只用 LX 脚本源」开启时「优先自定义脚本」自动失效；「只用排最前的脚本」开启时快速查询同样只试 01。"
                    </span>
                </p>
            </section>

            // ============ 02 取链跑道 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-lanes">
                <header class="ty-sec-head lxs-sec-head">
                    <h2 id="lxs-h-lanes">"取链跑道"</h2>
                    <span class="lxs-sec-sub">
                        "每个平台一条跑道：01、02… 是实际尝试顺序；成功率条越满越靠前，↑ ↓ 调序立即保存并清零该源统计。"
                    </span>
                    <div class="lxs-sec-aside">
                        <span class="lxs-dim lxs-small">"每 10 秒后台同步 · 数据有变化才更新"</span>
                        <button
                            type="button"
                            class="ty-btn small"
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
                <Show when=move || routing.get().is_some() fallback=|| ()>
                    {runway_view}
                </Show>
                <Show when=move || routing.get().is_none() fallback=|| ()>
                    <p
                        class="lxs-small"
                        class:lxs-bad=move || !routing_err.get().is_empty()
                        class:lxs-dim=move || routing_err.get().is_empty()
                        role="status"
                    >
                        {move || {
                            let e = routing_err.get();
                            if e.is_empty() {
                                "正在读取各平台顺序…".to_string()
                            } else {
                                e
                            }
                        }}
                    </p>
                </Show>
            </section>

            // ============ 03 匹配机制 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-mech">
                <header class="ty-sec-head lxs-sec-head">
                    <h2 id="lxs-h-mech">"匹配机制"</h2>
                    <span class="lxs-sec-sub">
                        {move || match routing.get() {
                            Some(r) if r.config.lx_first =>
                                "当前：自定义脚本优先，取不到再回退原生；数值取自后端实时配置。",
                            _ => "当前：原生解析优先，失败 / 超时再走 LX 自定义源；数值取自后端实时配置。",
                        }}
                    </span>
                </header>
                <div class="lxs-mech">{mech_view}</div>
            </section>

            // ============ 04 已安装脚本 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-scripts">
                <header class="ty-sec-head lxs-sec-head">
                    <h2 id="lxs-h-scripts">"已安装脚本"</h2>
                    <span class="lxs-sec-sub lxs-counts">{lib_counts}</span>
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
                            class="ty-btn small"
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
                        <button
                            type="button"
                            class="ty-btn small"
                            disabled=move || busy.get()
                            title="把已安装脚本（正文 + 来源地址 + 启用平台）导出成一份 JSON 文件；脚本只保存在这台机器上，仓库不带源"
                            on:click=move |_| {
                                if busy.get() {
                                    return;
                                }
                                busy.set(true);
                                spawn_local(async move {
                                    match api::lx_export().await {
                                        Ok(v) => match serde_json::to_string_pretty(&v) {
                                            Ok(text) => {
                                                let name = format!(
                                                    "tingyu-lx-scripts-{}.json",
                                                    crate::util::today_stamp()
                                                );
                                                crate::util::download_text_file(&name, &text);
                                                let n = v.get("count").and_then(|x| x.as_u64()).unwrap_or(0);
                                                crate::state::toast(&format!("已导出 {n} 个脚本"));
                                            }
                                            Err(e) => crate::state::toast_err(&format!("生成导出文件失败：{e}")),
                                        },
                                        Err(e) => crate::state::toast_err(&e),
                                    }
                                    busy.set(false);
                                });
                            }
                        >
                            <Icon name="i-download" />
                            "导出脚本"
                        </button>
                        <button
                            type="button"
                            class="ty-btn small"
                            disabled=move || busy.get()
                            title="选择之前导出的 JSON 脚本包导入；同名脚本会更新正文，不会重复"
                            on:click=move |_| {
                                if let Some(el) = import_input.get() {
                                    el.click();
                                }
                            }
                        >
                            <Icon name="i-download" />
                            "导入脚本"
                        </button>
                        <input
                            type="file"
                            accept=".json,application/json"
                            style="display:none"
                            aria-hidden="true"
                            node_ref=import_input
                            on:change=move |_| {
                                if busy.get_untracked() {
                                    return;
                                }
                                let Some(el) = import_input.get() else {
                                    return;
                                };
                                busy.set(true);
                                spawn_local(async move {
                                    let result = async {
                                        let text = crate::util::read_input_file_text(&el).await?;
                                        let _ = el.set_value("");
                                        let pack: serde_json::Value = serde_json::from_str(&text)
                                            .map_err(|e| format!("不是合法的 JSON 文件：{e}"))?;
                                        api::lx_import(&pack).await
                                    }
                                    .await;
                                    match result {
                                        Ok(v) => {
                                            let n = |k: &str| {
                                                v.get(k).and_then(|x| x.as_u64()).unwrap_or(0)
                                            };
                                            let failed = v
                                                .get("failed")
                                                .and_then(|x| x.as_array())
                                                .map(|a| a.len())
                                                .unwrap_or(0);
                                            let extra = if failed > 0 {
                                                format!("，失败 {failed}")
                                            } else {
                                                String::new()
                                            };
                                            crate::state::toast(&format!(
                                                "导入完成：新增 {}，更新 {}，跳过 {}{extra}",
                                                n("imported"),
                                                n("updated"),
                                                n("skipped")
                                            ));
                                            if let Ok(list) = api::lx_scripts().await {
                                                lx.set(Some(list));
                                            }
                                            fetch_routing();
                                            s.reload.update(|n| *n += 1);
                                        }
                                        Err(e) => crate::state::toast_err(&e),
                                    }
                                    busy.set(false);
                                });
                            }
                        />
                    </div>
                </header>
                <div class="lxs-quick" role="group" aria-label="一键启用平台">
                    <span class="lxs-quick-label" title="一键把「声明了该平台」的所有脚本在这个平台上启用；平台内个别脚本仍可单独点开关">
                        "一键启用平台"
                    </span>
                    {ROUTING_PLATFORMS
                        .iter()
                        .map(|(k, _)| {
                            let key: &'static str = k;
                            view! {
                                <button
                                    type="button"
                                    class="ty-chip lxs-chip lxs-quick-btn"
                                    disabled=move || busy.get()
                                    title=format!("启用所有支持「{}」的脚本", crate::source::label(key))
                                    on:click=move |_| apply_all(Some(key), true)
                                >
                                    {crate::source::label(key)}
                                </button>
                            }
                        })
                        .collect_view()}
                    <button
                        type="button"
                        class="ty-btn small"
                        disabled=move || busy.get()
                        title="所有脚本、所有声明平台一次性启用"
                        on:click=move |_| apply_all(None, true)
                    >
                        "全部启用"
                    </button>
                    <button
                        type="button"
                        class="ty-btn small"
                        disabled=move || busy.get()
                        title="所有脚本、所有声明平台一次性停用"
                        on:click=move |_| apply_all(None, false)
                    >
                        "全部停用"
                    </button>
                </div>
                <Show
                    when=move || lx.get().map(|v| !v.scripts.is_empty()).unwrap_or(false)
                    fallback=|| view! {
                        <p class="lxs-empty">
                            "还没有安装任何脚本 —— 把脚本地址或源码贴到下面「添加脚本」里就行。"
                        </p>
                    }
                >
                    <div class="lxs-scripts">
                        <div class="lxs-scripts-head" aria-hidden="true">
                            <span>"脚本"</span>
                            <span>"启用平台（点击切换）"</span>
                            <span class="lxs-scripts-head-ops">"操作"</span>
                        </div>
                        {script_rows}
                    </div>
                </Show>
            </section>

            // ============ 05 添加脚本 ============
            <section class="lxs-sec" aria-labelledby="lxs-h-add">
                <header class="ty-sec-head lxs-sec-head">
                    <h2 id="lxs-h-add">"添加脚本"</h2>
                    <span class="lxs-sec-sub">
                        "粘贴脚本源码，或填脚本地址（.js / raw 链接）；以 http(s):// 开头按地址处理，不用切模式。"
                    </span>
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
                <header class="ty-sec-head lxs-sec-head">
                    <h2 id="lxs-h-prefs">"搜索与来源偏好"</h2>
                    <span class="lxs-sec-sub">
                        "搜索时查哪些源、单个源等多久、优先哪个平台与格式；改动即时保存。"
                    </span>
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
                <header class="ty-sec-head lxs-sec-head">
                    <h2 id="lxs-h-env">"运行环境"</h2>
                    <span class="lxs-sec-sub">
                        "脚本宿主跑在哪里、能不能启动，以及自检还缺什么。"
                    </span>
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
