//! 设置视图：分组的设置页。
//!
//! t144 重整：tab 顺序按「用户会先找什么」排，每个 tab 顶部给一句「这里是干什么的、
//! 改动是否立即生效」，危险操作逐个补二次确认，保存失败必须能看见。

pub mod about;
pub mod appearance;
pub mod general;
pub mod network;
pub mod playback;
pub mod sources;
pub mod storage;
pub mod users;

use leptos::prelude::*;

use crate::components::icons::Icon;
use crate::logic::settings as settings_logic;
use crate::state::Store;
use crate::views::PageHead;

/// tab 顺序 = 用户找东西的顺序：
/// 通用（账号/扫描） → 曲库与存储（目录/回收站/备份） → 在线源 → 播放 → 界面 →
/// 网络（端口/重启） → 用户与分享 → 关于。
pub const GROUPS: &[(&str, &str, &str)] = &[
    ("general", "i-settings", "通用"),
    ("storage", "i-folder", "曲库与存储"),
    ("sources", "i-cloud", "在线源"),
    ("playback", "i-play", "播放"),
    ("appearance", "i-theme-auto", "界面"),
    ("network", "i-share", "网络"),
    ("users", "i-artist", "用户与分享"),
    ("about", "i-info", "关于"),
];

/// 每个 tab 的一句话说明（t144）：干什么的 + 改动会不会立即生效。
pub const TAB_NOTES: &[(&str, &str)] = &[
    ("general", "账号、扫描、删除策略与自动补全。改动即时保存，下一次操作就生效。"),
    ("storage", "曲库根目录、回收站、备份、缓存与导出导入。即时生效；增删根目录会立刻触发扫描。"),
    ("sources", "在线源脚本与跨源策略。启用/停用/删除即时生效，不需要重启。"),
    ("playback", "播放器行为与记忆范围。即时生效，下一次播放就用新值。"),
    ("appearance", "主题、强调色、字号与首页卡片。即时生效，切换后立刻可见。"),
    ("network", "监听地址、开机自启与依赖自检。标「需重启」的项保存后要重启服务才生效，其余即时生效。"),
    ("users", "多用户与分享链接。即时生效。"),
    ("about", "版本、曲库统计、扫描状态、快捷键与诊断入口。只读，没有需要保存的东西。"),
];

/// 提交一个设置补丁（键名与 Go 端 JSON 字段一致）。
///
/// `key` 会一路传到 `settings_logic::save_keyed`：保存失败时错误挂在对应字段上，
/// 该字段显示 `aria-invalid` + 服务端原话，而不是只闪一下 toast。
pub fn patch(s: Store, key: &str, val: serde_json::Value) {
    settings_logic::save_keyed(s, key, serde_json::json!({ key: val }));
}

/// 这个字段当前是否处于保存失败状态（t144 字段级提示）。
///
/// 返回 true 时输入框应带 `aria-invalid="true"`，并且 `<FieldErr />` 会显示
/// 服务端原话——变红只是提示，文字才是内容。
pub fn bad(s: Store, key: &str) -> bool {
    matches!(s.settings_err.get(), Some((k, _)) if k == key)
}

/// 字段下方的一行错误（`role="alert"`，屏幕阅读器会读出来）。
#[component]
pub fn FieldErr(key: &'static str) -> impl IntoView {
    let s = crate::state::store();
    view! {
        <Show when=move || bad(s, key)>
            <p class="field-err" role="alert">
                {move || match s.settings_err.get() {
                    Some((k, m)) if k == key => m,
                    _ => String::new(),
                }}
            </p>
        </Show>
    }
}

#[component]
pub fn SettingsPage(#[prop(into, default = String::new())] group: String) -> impl IntoView {
    let g = if group.is_empty() {
        "general".to_string()
    } else {
        group
    };
    let g_sv = StoredValue::new(g.clone());

    let tabs = move || {
        let cur = g_sv.get_value();
        GROUPS
            .iter()
            .map(|(key, icon, label)| {
                let href = format!("#/settings/{key}");
                let active = *key == cur;
                view! {
                    <a class="ty-tab" class:active=active href=href>
                        <Icon name=*icon />
                        <span>{*label}</span>
                    </a>
                }
            })
            .collect_view()
    };

    let note = move || {
        let cur = g_sv.get_value();
        TAB_NOTES
            .iter()
            .find(|(k, _)| *k == cur)
            .map(|(_, v)| *v)
            .unwrap_or("")
    };

    view! {
        <div class="ty-page">
            <PageHead title="设置" sub="改动默认即时保存，标「需重启」的项除外" />
            <nav class="ty-tabs">{tabs}</nav>
            <p class="hint tab-note">{note}</p>
            {move || match g_sv.get_value().as_str() {
                "storage" => view! { <storage::Storage /> }.into_any(),
                "playback" => view! { <playback::Playback /> }.into_any(),
                "appearance" => view! { <appearance::Appearance /> }.into_any(),
                "sources" => view! { <sources::Sources /> }.into_any(),
                "users" => view! { <users::Users /> }.into_any(),
                "network" => view! { <network::Network /> }.into_any(),
                "about" => view! { <about::About /> }.into_any(),
                _ => view! { <general::General /> }.into_any(),
            }}
        </div>
    }
}
