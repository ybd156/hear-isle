//! 设置视图：分组的设置页。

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

pub const GROUPS: &[(&str, &str, &str)] = &[
    ("general", "i-settings", "通用"),
    ("playback", "i-play", "播放"),
    ("appearance", "i-theme-auto", "界面"),
    ("sources", "i-cloud", "音源"),
    ("users", "i-artist", "用户与分享"),
    ("network", "i-share", "网络"),
    ("storage", "i-folder", "存储"),
    ("about", "i-info", "关于"),
];

/// 提交一个设置补丁（键名与 Go 端 JSON 字段一致）
pub fn patch(s: Store, key: &str, val: serde_json::Value) {
    settings_logic::save(s, serde_json::json!({ key: val }));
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

    view! {
        <div class="ty-page">
            <PageHead title="设置" sub="所有改动即时保存" />
            <nav class="ty-tabs">{tabs}</nav>
            {move || match g_sv.get_value().as_str() {
                "playback" => view! { <playback::Playback /> }.into_any(),
                "appearance" => view! { <appearance::Appearance /> }.into_any(),
                "sources" => view! { <sources::Sources /> }.into_any(),
                "users" => view! { <users::Users /> }.into_any(),
                "network" => view! { <network::Network /> }.into_any(),
                "storage" => view! { <storage::Storage /> }.into_any(),
                "about" => view! { <about::About /> }.into_any(),
                _ => view! { <general::General /> }.into_any(),
            }}
        </div>
    }
}
