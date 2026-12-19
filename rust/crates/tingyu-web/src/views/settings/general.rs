//! 设置 · 通用：扫描、转码、删除策略、补全、密码。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::SettingsResp;
use crate::components::icons::Icon;
use crate::logic::account;
use crate::logic::settings as settings_logic;
use crate::state::store;
use crate::views::settings::{patch, select_options};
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
    ("auto", "自动（左侧像歌手才拆成「歌手 - 标题」）"),
    ("split", "总是按「歌手 - 标题」拆分"),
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

#[component]
pub fn General() -> impl IntoView {
    let s = store();
    let resp = RwSignal::new(Option::<SettingsResp>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let old_pw = RwSignal::new(String::new());
    let new_pw = RwSignal::new(String::new());
    // t170：飞牛对接访问码（空 = 不校验）。用户正在输入时不被服务端值覆盖。
    let fnos_code = RwSignal::new(String::new());
    let fnos_dirty = RwSignal::new(false);
    // 对接地址 = 当前访问源 + 三个兼容接口路径（飞牛客户端要填的就是这几个）。
    let fnos_origin = web_sys::window()
        .map(|w| w.location().origin().unwrap_or_default())
        .unwrap_or_default();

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
    // 服务端以 `-no-compat` 启动时，兼容层被硬闸关死，设置页的开关应显示为
    // 关闭且不可点（保存成 true 也不会生效）。
    let fnos_forced_off = move || resp.get().map(|r| !r.fnos_compat_effective).unwrap_or(false);

    // 服务端值变化（首次加载 / 别处改过）时同步到输入框；编辑中不覆盖用户输入。
    Effect::new(move |_| {
        let v = s.settings.get().fnos_access_code;
        if !fnos_dirty.get_untracked() && fnos_code.get_untracked() != v {
            fnos_code.set(v);
        }
    });

    let fnos_urls = || {
        ["/music/api/v1", "/trimcon", "/api/v1/check-update"]
            .iter()
            .map(|p| format!("{fnos_origin}{p}"))
            .collect::<Vec<String>>()
    };

    // t158：每个下拉的「当前值」都同时读 `settings_err`——保存被服务端拒绝时
    // 这个信号会变，`prop:value` 与选项列表随之重算，把 DOM 拉回服务端值，
    // 而不是停在用户刚选的那个非法选项上。
    // t167：当前值一律读 `s.settings`（保存成功后 `save_keyed` 刷新的是它），
    // 不再读本页挂载时那份 `resp`——否则保存成功、toast「已保存」，下拉却被
    // 旧值覆盖回去（2026-12-16 用户报「删除方式保存覆盖」）。
    let cur_scan = move || {
        let _ = s.settings_err.get();
        let v = s.settings.get().scan_interval;
        let v = v.trim().to_string();
        if v.is_empty() {
            "0".to_string()
        } else {
            v
        }
    };
    let cur_del = move || {
        let _ = s.settings_err.get();
        let v = s.settings.get().delete_mode.trim().to_lowercase();
        if v.is_empty() {
            "ask".to_string()
        } else {
            v
        }
    };
    let cur_rule = move || {
        let _ = s.settings_err.get();
        let v = s.settings.get().filename_rule.trim().to_lowercase();
        if v.is_empty() {
            "auto".to_string()
        } else {
            v
        }
    };
    let cur_bitrate = move || {
        let _ = s.settings_err.get();
        let v = s.settings.get().transcode_bitrate.trim().to_string();
        if v.is_empty() {
            "192k".to_string()
        } else {
            v
        }
    };
    let cur_fmt = move || {
        let _ = s.settings_err.get();
        let v = s.settings.get().transcode_format.trim().to_lowercase();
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
                        prop:checked=move || s.settings.get().dedupe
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
                        prop:checked=move || s.settings.get().trash_off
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
                        prop:value=move || s.settings.get().trash_days.to_string()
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
                        prop:checked=move || !s.settings.get().cover_enrich_off
                        on:change=move |ev| set("coverEnrichOff", serde_json::json!(!event_target_checked(&ev)))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-general-9">"自动补全歌词"</label>
                    <input id="st-general-9"
                        type="checkbox"
                        prop:checked=move || !s.settings.get().lyric_enrich_off
                        on:change=move |ev| set("lyricEnrichOff", serde_json::json!(!event_target_checked(&ev)))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-general-10">"预览时自动保存"</label>
                    <input id="st-general-10"
                        type="checkbox"
                        prop:checked=move || s.settings.get().autosave_preview
                        on:change=move |ev| set("autosave_preview", serde_json::json!(event_target_checked(&ev)))
                    />
                </div>
            </section>

            <section class="ty-card">
                <h2>"飞牛（fnOS）对接"</h2>
                <div class="ty-field">
                    <label for="st-general-fnos">"飞牛（fnOS）兼容模式"</label>
                    <input id="st-general-fnos"
                        type="checkbox"
                        disabled=move || fnos_forced_off()
                        prop:checked=move || s.settings.get().fnos_compat && !fnos_forced_off()
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            settings_logic::save_keyed_msg(
                                s,
                                "fnosCompat",
                                serde_json::json!({ "fnosCompat": on }),
                                "已保存，即时生效",
                            );
                        }
                    />
                </div>
                <p class="dim small">
                    "开启后提供飞牛 fnOS 音乐 App 的兼容接口（/music/api/v1/*、/trimcon、/api/v1/check-update 等），供飞牛 NAS 上的听鱼客户端直接连接；关闭后这些接口统一返回 404，Subsonic 与网页端不受影响。改动即时生效，无需重启；若服务以 -no-compat 启动，则此处保持关闭。"
                </p>
                <div class="ty-field">
                    <label for="st-general-fnos-online-pls">"在飞牛客户端显示在线歌单"</label>
                    <input id="st-general-fnos-online-pls"
                        type="checkbox"
                        prop:checked=move || s.settings.get().fnos_show_online_playlists
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            settings_logic::save_keyed_msg(
                                s,
                                "fnosShowOnlinePlaylists",
                                serde_json::json!({ "fnosShowOnlinePlaylists": on }),
                                "已保存，即时生效",
                            );
                        }
                    />
                    <p class="hint">
                        "关闭后，含在线曲目的歌单不会出现在飞牛音乐 App 的歌单列表里（网页端与本地歌单不受影响）。"
                    </p>
                </div>
                <div class="ty-field">
                    <label for="st-general-fnos-code">"访问码（可选）"</label>
                    <input id="st-general-fnos-code"
                        type="text"
                        autocomplete="off"
                        placeholder="留空 = 不校验"
                        aria-invalid=move || if crate::views::settings::bad(s, "fnosAccessCode") { "true" } else { "false" }
                        prop:value=move || fnos_code.get()
                        on:input=move |ev| {
                            fnos_dirty.set(true);
                            fnos_code.set(event_target_value(&ev));
                        }
                    />
                    <crate::views::settings::FieldErr key="fnosAccessCode" />
                    <p class="hint">
                        "飞牛客户端连接时校验的访问码；留空表示不校验。保存后即时生效。"
                    </p>
                </div>
                <div class="ty-field">
                    <label for="st-general-fnos-server-ver">"服务器版本（serverVersion）"</label>
                    <input id="st-general-fnos-server-ver"
                        type="text"
                        autocomplete="off"
                        placeholder="留空 = 默认 1.9.9"
                        aria-invalid=move || if crate::views::settings::bad(s, "fnosServerVersion") { "true" } else { "false" }
                        prop:value=move || s.settings.get().fnos_server_version
                        on:change=move |ev| {
                            let v = event_target_value(&ev).trim().to_string();
                            settings_logic::save_keyed_msg(
                                s,
                                "fnosServerVersion",
                                serde_json::json!({ "fnosServerVersion": v }),
                                "已保存，即时生效",
                            );
                        }
                    />
                    <crate::views::settings::FieldErr key="fnosServerVersion" />
                </div>
                <div class="ty-field">
                    <label for="st-general-fnos-media-ver">"媒体服务版本（mediasrvVersion）"</label>
                    <input id="st-general-fnos-media-ver"
                        type="text"
                        autocomplete="off"
                        placeholder="留空 = 默认 1.9.9"
                        aria-invalid=move || if crate::views::settings::bad(s, "fnosMediaVersion") { "true" } else { "false" }
                        prop:value=move || s.settings.get().fnos_media_version
                        on:change=move |ev| {
                            let v = event_target_value(&ev).trim().to_string();
                            settings_logic::save_keyed_msg(
                                s,
                                "fnosMediaVersion",
                                serde_json::json!({ "fnosMediaVersion": v }),
                                "已保存，即时生效",
                            );
                        }
                    />
                    <crate::views::settings::FieldErr key="fnosMediaVersion" />
                </div>
                <div class="ty-field">
                    <label for="st-general-fnos-sys-ver">"系统版本（systemVersion）"</label>
                    <input id="st-general-fnos-sys-ver"
                        type="text"
                        autocomplete="off"
                        placeholder="留空 = 默认 1.9.9"
                        aria-invalid=move || if crate::views::settings::bad(s, "fnosSystemVersion") { "true" } else { "false" }
                        prop:value=move || s.settings.get().fnos_system_version
                        on:change=move |ev| {
                            let v = event_target_value(&ev).trim().to_string();
                            settings_logic::save_keyed_msg(
                                s,
                                "fnosSystemVersion",
                                serde_json::json!({ "fnosSystemVersion": v }),
                                "已保存，即时生效",
                            );
                        }
                    />
                    <crate::views::settings::FieldErr key="fnosSystemVersion" />
                </div>
                <div class="ty-field">
                    <label for="st-general-fnos-ver-code">"版本码（versionCode）"</label>
                    <input id="st-general-fnos-ver-code"
                        type="text"
                        inputmode="numeric"
                        autocomplete="off"
                        placeholder="留空 = 默认 999999999"
                        aria-invalid=move || if crate::views::settings::bad(s, "fnosVersionCode") { "true" } else { "false" }
                        prop:value=move || s.settings.get().fnos_version_code
                        on:change=move |ev| {
                            let v = event_target_value(&ev).trim().to_string();
                            settings_logic::save_keyed_msg(
                                s,
                                "fnosVersionCode",
                                serde_json::json!({ "fnosVersionCode": v }),
                                "已保存，即时生效",
                            );
                        }
                    />
                    <crate::views::settings::FieldErr key="fnosVersionCode" />
                </div>
                <p class="hint">
                    "以上版本号是飞牛兼容层向客户端上报的版本，改动即时生效、无需重启。三个版本号需为三段数字（如 1.9.9），版本码为整数；任一留空则该字段回退环境变量，未设环境变量时用默认值 1.9.9 / 999999999。"
                </p>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            let code = fnos_code.get().trim().to_string();
                            fnos_dirty.set(false);
                            settings_logic::save_keyed_msg(
                                s,
                                "fnosAccessCode",
                                serde_json::json!({ "fnosAccessCode": code }),
                                "已保存，即时生效",
                            );
                        }
                    >
                        <Icon name="i-check" />
                        "保存访问码"
                    </button>
                </div>
                <div class="ty-field">
                    <label>"对接地址"</label>
                    <div class="ty-list">
                        {fnos_urls()
                            .into_iter()
                            .map(|u| {
                                let u2 = u.clone();
                                view! {
                                    <div class="ty-row">
                                        <span class="small">{u}</span>
                                        <button
                                            class="ty-link-btn"
                                            title="复制这个地址"
                                            on:click=move |_| crate::util::copy_text(&u2)
                                        >
                                            "复制"
                                        </button>
                                    </div>
                                }
                            })
                            .collect_view()}
                    </div>
                    <p class="hint">
                        "在飞牛客户端里填上面这三个地址即可（同一台 NAS 用当前访问地址）。"
                    </p>
                </div>
                <Show when=move || fnos_forced_off() fallback=|| ()>
                    <p class="ty-warn">"当前服务以 -no-compat 启动，飞牛兼容模式被强制关闭，此处无法开启。"</p>
                </Show>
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
