//! 设置视图：分组的设置页。
//!
//! t144 重整：tab 顺序按「用户会先找什么」排，每个 tab 顶部给一句「这里是干什么的、
//! 改动是否立即生效」，危险操作逐个补二次确认，保存失败必须能看见。

pub mod about;
pub mod account;
pub mod appearance;
pub mod fnos;
pub mod general;
pub mod network;
pub mod playback;
pub mod sources;
pub mod storage;
pub mod users;
pub mod shares;

use leptos::prelude::*;

use crate::components::icons::Icon;
use crate::logic::settings as settings_logic;
use crate::state::Store;
use crate::views::PageHead;

/// tab 顺序 = 用户找东西的顺序：
/// 通用（账号/扫描） → 曲库与存储（目录/回收站/备份） → 在线源 → 播放 → 界面 →
/// 网络（端口/重启） → 用户与分享 → 关于。
pub const GROUPS: &[(&str, &str, &str)] = &[
    ("account", "i-artist", "账号"),
    ("general", "i-settings", "通用"),
    ("storage", "i-folder", "曲库与存储"),
    ("sources", "i-cloud", "在线源"),
    ("fnos", "i-music", "飞牛"),
    ("playback", "i-play", "播放"),
    ("appearance", "i-theme-auto", "界面"),
    ("network", "i-share", "网络"),
    ("users", "i-artist", "用户"),
    ("shares", "i-share", "分享"),
    ("about", "i-info", "关于"),
];

/// 每个 tab 的一句话说明（t144）：干什么的 + 改动会不会立即生效。
pub const TAB_NOTES: &[(&str, &str)] = &[
    ("account", "当前登录账号与自助修改密码。所有登录用户都可用，不需要管理员授权。"),
    ("general", "扫描、删除策略与自动补全。改动即时保存，下一次操作就生效。"),
    ("storage", "曲库根目录、回收站、备份、缓存与导出导入。即时生效；增删根目录会立刻触发扫描。"),
    ("sources", "在线源脚本与跨源策略。启用/停用/删除即时生效，不需要重启。"),
    ("fnos", "飞牛（fnOS）兼容对接、客户端显示开关与听过的歌曲缓存管理。全部即时生效，无需重启。"),
    ("playback", "播放器行为与记忆范围。即时生效，下一次播放就用新值。"),
    ("appearance", "主题、强调色、字号与首页卡片。即时生效，切换后立刻可见。"),
    ("network", "监听地址、开机自启与依赖自检。标「需重启」的项保存后要重启服务才生效，其余即时生效。"),
    ("users", "多用户与权限分配。即时生效。"),
    ("shares", "分享链接管理：公开、仅分享者账号或链接密钥访问。即时生效。"),
    ("about", "版本、曲库统计、扫描状态、快捷键与诊断入口。只读，没有需要保存的东西。"),
];

/// 左侧竖向导航的分组（键名必须出现在 [`GROUPS`] 里；顺序即显示顺序）。
///
/// 桌面偏好设置式布局：左 176px 分组导航，右内容面板。
pub const NAV_GROUPS: &[(&str, &[&str])] = &[
    ("我的", &["account"]),
    ("资料库", &["general", "storage", "sources", "fnos"]),
    ("播放与界面", &["playback", "appearance"]),
    ("系统", &["network", "users", "shares", "about"]),
];

/// 提交一个设置补丁（键名与 Go 端 JSON 字段一致）。
///
/// `key` 会一路传到 `settings_logic::save_keyed`：保存失败时错误挂在对应字段上，
/// 该字段显示 `aria-invalid` + 服务端原话，而不是只闪一下 toast。
pub fn patch(s: Store, key: &str, val: serde_json::Value) {
    settings_logic::save_keyed(s, key, serde_json::json!({ key: val }));
}

/// 当前账号能否查看某个设置分组：管理员全开；「账号」「关于」所有人可见；其余看授权列表。
pub fn can_group(s: Store, key: &str) -> bool {
    if s.admin.get() || key == "about" || key == "account" {
        return true;
    }
    s.perms.get().iter().any(|p| p == key)
}

/// 生成一组 `<option>`，每项自带 `selected`（t158 修「下拉空白」，t161 起为
/// general / sources / playback 三页共用）。
///
/// 旧写法只给 `<select>` 设 `prop:value`，选项是 `collect_view` 动态渲染的：
/// 值先设、选项后到，`<select>` 匹配不到就显示空白（`scanInterval=30m`、
/// `deleteMode=ask`、播放页的速率/睡眠/阈值/每页条数都是这个原因）。
/// 这里让每个 `<option>` 自带 `selected`，并在当前值不在候选表里时补一条
/// 「（当前值）」，避免库里有自定义值时又变空白。
pub fn select_options(cur: String, items: &[(&str, &str)]) -> AnyView {
    let owned: Vec<(String, String)> = items
        .iter()
        .map(|(v, l)| (v.to_string(), l.to_string()))
        .collect();
    select_options_owned(cur, &owned)
}

/// 同 [`select_options`]，但候选标签是运行时拼出来的（例如 `format!("{v}×")`）。
pub fn select_options_owned(cur: String, items: &[(String, String)]) -> AnyView {
    let mut list: Vec<(String, String)> = items.to_vec();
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
    let s = crate::state::store();
    let default_group = || {
        // 默认落在当前账号能看的第一个分组：管理员仍进「通用」，
        // 没有任何设置权限的普通用户进「账号」（自助改密）。
        if can_group(s, "general") {
            "general".to_string()
        } else {
            GROUPS
                .iter()
                .find(|(k, _, _)| *k != "account" && *k != "about" && can_group(s, k))
                .map(|(k, _, _)| (*k).to_string())
                .unwrap_or_else(|| "account".to_string())
        }
    };
    let g = if group.is_empty() || !can_group(s, &group) {
        // 空分组（`#/settings`）或没有权限的分组（旧书签 / 手敲 hash）都回退到
        // 可访问的默认分组，不再渲染一整页「没有权限」。
        default_group()
    } else {
        group
    };
    let g_sv = StoredValue::new(g.clone());

    let nav = move || {
        let cur = g_sv.get_value();
        NAV_GROUPS
            .iter()
            .filter_map(|(title, keys)| {
                let items = keys
                    .iter()
                    .filter(|key| can_group(s, key))
                    .filter_map(|key| GROUPS.iter().find(|(k, _, _)| k == key))
                    .map(|(key, icon, label)| {
                        let href = format!("#/settings/{key}");
                        let active = *key == cur;
                        let on_attr = if active { "page" } else { "false" };
                        view! {
                            <a
                                class="wb-m-set-item"
                                class:on=active
                                href=href
                                aria-current=on_attr
                            >
                                <Icon name=*icon />
                                <span>{*label}</span>
                            </a>
                        }
                    })
                    .collect_view();
                let any = keys.iter().any(|key| can_group(s, key));
                if !any {
                    return None;
                }
                Some(view! {
                    <div class="wb-m-set-group">
                        <div class="wb-m-set-group-t">{*title}</div>
                        {items}
                    </div>
                })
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
        <div class="ty-page wb-m-set">
            <PageHead title="设置" sub="改动默认即时保存，标「需重启」的项除外" />
            <div class="wb-m-set-shell">
                <nav class="wb-m-set-nav" aria-label="设置分组">
                    {nav}
                </nav>
                <div class="wb-m-set-main">
                    <p class="hint wb-m-set-note">{note}</p>
                    <div class="wb-m-set-body">
                        {move || if !can_group(s, g_sv.get_value().as_str()) {
                            view! {
                                <div class="ty-card">
                                    <h2>"没有权限"</h2>
                                    <p class="hint">"当前账号未被授予该设置分组的权限，请联系管理员分配。"</p>
                                </div>
                            }
                            .into_any()
                        } else {
                            match g_sv.get_value().as_str() {
                            "account" => view! { <account::Account /> }.into_any(),
                            "storage" => view! { <storage::Storage /> }.into_any(),
                            "fnos" => view! { <fnos::Fnos /> }.into_any(),
                            "playback" => view! { <playback::Playback /> }.into_any(),
                            "appearance" => view! { <appearance::Appearance /> }.into_any(),
                            "sources" => view! { <sources::Sources /> }.into_any(),
                            "users" => view! { <users::Users /> }.into_any(),
                            "shares" => view! { <shares::Shares /> }.into_any(),
                            "network" => view! { <network::Network /> }.into_any(),
                            "about" => view! { <about::About /> }.into_any(),
                            _ => view! { <general::General /> }.into_any(),
                            }
                        }}
                    </div>
                </div>
            </div>
        </div>
    }
}
