//! 设置 · 飞牛（fnOS）：兼容对接、客户端显示开关与听过的歌曲缓存管理。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, FnosCacheList, SettingsResp};
use crate::components::icons::Icon;
use crate::logic::settings as settings_logic;
use crate::state::store;
use crate::views::{Empty, ErrLine, Spinner};

/// 秒 → `mm:ss`（缓存列表用，超过 1 小时也按总分钟显示）。
fn fmt_mmss(sec: i64) -> String {
    let sec = sec.max(0);
    format!("{:02}:{:02}", sec / 60, sec % 60)
}

/// 缓存操作接口返回 `{removed, freed, freedTxt}` → 一行提示文案。
fn result_line(v: &serde_json::Value) -> String {
    let removed = v.get("removed").and_then(|x| x.as_i64()).unwrap_or(0);
    let freed = v
        .get("freedTxt")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    if freed.is_empty() {
        format!("已删除 {removed} 首缓存")
    } else {
        format!("已删除 {removed} 首缓存，释放 {freed}")
    }
}

#[component]
pub fn Fnos() -> impl IntoView {
    let s = store();
    let resp = RwSignal::new(Option::<SettingsResp>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    // t170：飞牛对接访问码（空 = 不校验）。用户正在输入时不被服务端值覆盖。
    let fnos_code = RwSignal::new(String::new());
    let fnos_dirty = RwSignal::new(false);
    // 对接地址 = 当前访问源 + 三个兼容接口路径（飞牛客户端要填的就是这几个）。
    let fnos_origin = web_sys::window()
        .map(|w| w.location().origin().unwrap_or_default())
        .unwrap_or_default();

    // ---- 已缓存的歌曲
    let cache = RwSignal::new(Option::<FnosCacheList>::None);
    let cache_err = RwSignal::new(String::new());
    let cache_loading = RwSignal::new(true);
    // 勾选的缓存 id；重载后自动剔除已不存在的项。
    let sel = RwSignal::new(Vec::<String>::new());
    let busy = RwSignal::new(false);

    let reload_cache = move || {
        cache_loading.set(true);
        cache_err.set(String::new());
        spawn_local(async move {
            match api::fnos_cache_list().await {
                Ok(v) => {
                    let ids: Vec<String> = v.items.iter().map(|i| i.id.clone()).collect();
                    sel.update(|cur| cur.retain(|x| ids.contains(x)));
                    cache.set(Some(v));
                }
                Err(e) => cache_err.set(e),
            }
            cache_loading.set(false);
        });
    };

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        err.set(String::new());
        spawn_local(async move {
            match settings_logic::load().await {
                Ok(v) => resp.set(Some(v)),
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
        reload_cache();
    });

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

    // ---- 批量操作
    let on_delete_selected = move |_| {
        if busy.get_untracked() {
            return;
        }
        let ids = sel.get_untracked();
        if ids.is_empty() {
            crate::state::toast("请先勾选要删除的缓存歌曲");
            return;
        }
        let n = ids.len();
        s.confirm(
            "删除所选缓存",
            format!("删除所选的 {n} 首缓存歌曲？删除后再次在飞牛 App 播放会重新缓存。"),
            "删除",
            true,
            move || {
                if busy.get_untracked() {
                    return;
                }
                busy.set(true);
                let ids2 = ids.clone();
                spawn_local(async move {
                    match api::fnos_cache_delete(&ids2).await {
                        Ok(v) => {
                            crate::state::toast(&result_line(&v));
                            sel.set(Vec::new());
                            reload_cache();
                        }
                        Err(e) => crate::state::toast_err(&e),
                    }
                    busy.set(false);
                });
            },
        );
    };

    let on_clear_all = move |_| {
        if busy.get_untracked() {
            return;
        }
        let body = match cache.get_untracked() {
            Some(c)
                if c.total.files > 0
                    && !c.total.bytes_txt.trim().is_empty() =>
            {
                format!(
                    "清空全部缓存歌曲（{} 个文件，共 {}）？删除后再次在飞牛 App 播放会重新缓存。",
                    c.total.files, c.total.bytes_txt
                )
            }
            Some(c) if c.total.files > 0 => format!(
                "清空全部缓存歌曲（{} 个文件）？删除后再次在飞牛 App 播放会重新缓存。",
                c.total.files
            ),
            _ => "清空全部缓存歌曲？删除后再次在飞牛 App 播放会重新缓存。".to_string(),
        };
        s.confirm("清空全部缓存", body, "全部清空", true, move || {
            if busy.get_untracked() {
                return;
            }
            busy.set(true);
            spawn_local(async move {
                match api::fnos_cache_clear().await {
                    Ok(v) => {
                        crate::state::toast(&result_line(&v));
                        sel.set(Vec::new());
                        reload_cache();
                    }
                    Err(e) => crate::state::toast_err(&e),
                }
                busy.set(false);
            });
        });
    };

    // ---- 缓存列表行
    let rows = move || {
        let selected = sel.get();
        let items = cache.get().map(|c| c.items).unwrap_or_default();
        items
            .into_iter()
            .map(|it| {
                let id = it.id.clone();
                let id_chk = it.id.clone();
                let id_del = it.id.clone();
                let checked = selected.contains(&id);
                let cover = crate::util::img_src(&it.cover);
                let title = if it.title.trim().is_empty() {
                    it.file_name.clone()
                } else {
                    it.title.clone()
                };
                let title_aria = title.clone();
                let title_del = title.clone();
                let artist = if it.artist.trim().is_empty() {
                    "未知歌手".to_string()
                } else {
                    it.artist.clone()
                };
                let fmt_up = it.format.trim().to_uppercase();
                let rate = if it.bitrate_kbps > 0 {
                    format!("{} kbps", it.bitrate_kbps)
                } else {
                    "—".to_string()
                };
                let fmt_rate = if fmt_up.is_empty() {
                    rate
                } else {
                    format!("{fmt_up} · {rate}")
                };
                let dur = fmt_mmss(it.duration);
                let size = if it.size_txt.trim().is_empty() {
                    let t = crate::util::fmt_size(it.size as f64);
                    if t.is_empty() {
                        "—".to_string()
                    } else {
                        t
                    }
                } else {
                    it.size_txt.clone()
                };
                view! {
                    <div class="fnos-set-row" class:on=checked>
                        <input
                            class="fnos-set-check"
                            type="checkbox"
                            aria-label=format!("选择 {title_aria}")
                            prop:checked=checked
                            on:change=move |ev| {
                                let on = event_target_checked(&ev);
                                sel.update(|cur| {
                                    if on {
                                        if !cur.contains(&id_chk) {
                                            cur.push(id_chk.clone());
                                        }
                                    } else {
                                        cur.retain(|x| x != &id_chk);
                                    }
                                });
                            }
                        />
                        <img class="fnos-set-cover" src=cover alt="" loading="lazy" />
                        <div class="fnos-set-meta">
                            <span class="fnos-set-title" title=title.clone()>{title.clone()}</span>
                            <span class="fnos-set-artist" title=artist.clone()>{artist.clone()}</span>
                        </div>
                        <div class="fnos-set-sub">
                            <span class="fnos-set-format">{fmt_rate}</span>
                            <span class="fnos-set-dur">{dur}</span>
                            <span class="fnos-set-size">{size}</span>
                        </div>
                        <button
                            class="ty-btn small ghost danger fnos-set-del"
                            title="删除这条缓存"
                            disabled=move || busy.get()
                            on:click=move |_| {
                                if busy.get_untracked() {
                                    return;
                                }
                                let id = id_del.clone();
                                let t = title_del.clone();
                                s.confirm(
                                    "删除缓存歌曲",
                                    format!("删除「{t}」的本地缓存？删除后再次在飞牛 App 播放会重新缓存。"),
                                    "删除",
                                    true,
                                    move || {
                                        if busy.get_untracked() {
                                            return;
                                        }
                                        busy.set(true);
                                        let ids = vec![id.clone()];
                                        spawn_local(async move {
                                            match api::fnos_cache_delete(&ids).await {
                                                Ok(v) => {
                                                    crate::state::toast(&result_line(&v));
                                                    sel.update(|cur| cur.retain(|x| x != &ids[0]));
                                                    reload_cache();
                                                }
                                                Err(e) => crate::state::toast_err(&e),
                                            }
                                            busy.set(false);
                                        });
                                    },
                                );
                            }
                        >
                            <Icon name="i-trash" />
                            "删除"
                        </button>
                    </div>
                }
            })
            .collect_view()
    };

    view! {
        <div class="ty-settings fnos-set">
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>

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
                <Show when=move || fnos_forced_off() fallback=|| ()>
                    <p class="ty-warn">"当前服务以 -no-compat 启动，飞牛兼容模式被强制关闭，此处无法开启。"</p>
                </Show>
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
                    <p class="hint">
                        "飞牛客户端连接时校验的访问码；留空表示不校验。保存后即时生效。"
                    </p>
                    <crate::views::settings::FieldErr key="fnosAccessCode" />
                </div>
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
                <div class="ty-field">
                    <label>"对接地址"</label>
                    <div class="ty-list fnos-set-urls">
                        {fnos_urls()
                            .into_iter()
                            .map(|u| {
                                let u2 = u.clone();
                                view! {
                                    <div class="ty-row">
                                        <span class="small fnos-set-url">{u}</span>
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
            </section>

            <section class="ty-card">
                <h2>"飞牛客户端显示"</h2>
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
                    <label for="st-fnos-online-charts">"在飞牛客户端显示在线榜单"</label>
                    <input id="st-fnos-online-charts"
                        type="checkbox"
                        prop:checked=move || s.settings.get().fnos_show_online_charts
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            settings_logic::save_keyed_msg(
                                s,
                                "fnosShowOnlineCharts",
                                serde_json::json!({ "fnosShowOnlineCharts": on }),
                                "已保存，即时生效",
                            );
                        }
                    />
                    <p class="hint">
                        "关闭后，在线榜单不会出现在飞牛音乐 App 的榜单列表中（网页端不受影响）。"
                    </p>
                </div>
                <div class="ty-field">
                    <label for="st-charts-in-library">"服务端歌曲库收录榜单曲目"</label>
                    <input id="st-charts-in-library"
                        type="checkbox"
                        prop:checked=move || s.settings.get().charts_in_library
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            settings_logic::save_keyed_msg(
                                s,
                                "chartsInLibrary",
                                serde_json::json!({ "chartsInLibrary": on }),
                                "已保存，即时生效",
                            );
                        }
                    />
                    <p class="hint">
                        "控制网页端歌曲库列表是否显示榜单曲目；关闭后榜单照常展示和播放，只是不显示在网页端歌曲库列表中（飞牛音乐 App 不受影响）。"
                    </p>
                </div>
                <div class="ty-field">
                    <label for="st-fnos-charts-in-library">"飞牛客户端歌曲库收录榜单曲目"</label>
                    <input id="st-fnos-charts-in-library"
                        type="checkbox"
                        prop:checked=move || s.settings.get().fnos_charts_in_library
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            settings_logic::save_keyed_msg(
                                s,
                                "fnosChartsInLibrary",
                                serde_json::json!({ "fnosChartsInLibrary": on }),
                                "已保存，即时生效",
                            );
                        }
                    />
                    <p class="hint">
                        "控制飞牛音乐 App 的歌曲库列表是否显示榜单曲目；关闭后榜单照常展示和播放，只是不显示在飞牛音乐 App 的歌曲库列表中（网页端不受影响）。"
                    </p>
                </div>
            </section>

            <section class="ty-card">
                <h2>"飞牛听过的歌曲缓存"</h2>
                <div class="ty-field">
                    <label for="st-fnos-cache-played">"缓存飞牛听过的音乐"</label>
                    <input id="st-fnos-cache-played"
                        type="checkbox"
                        prop:checked=move || s.settings.get().fnos_cache_played
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            settings_logic::save_keyed_msg(
                                s,
                                "fnosCachePlayed",
                                serde_json::json!({ "fnosCachePlayed": on }),
                                "已保存，即时生效",
                            );
                        }
                    />
                    <p class="hint">
                        "开启后在飞牛 App 播放的在线歌曲会在服务端缓存真实音频，再次播放直接走本地缓存并显示真实音质信息。"
                    </p>
                </div>
            </section>

            <section class="ty-card fnos-set-cache-card">
                <div class="ty-sec-head fnos-set-cache-head">
                    <h2>"已缓存的歌曲"</h2>
                    <span class="fnos-set-total">
                        {move || {
                            cache
                                .get()
                                .map(|c| {
                                    let txt = c.total.bytes_txt.trim();
                                    if txt.is_empty() {
                                        format!("{} 个文件", c.total.files)
                                    } else {
                                        format!("{} 个文件 · 占用 {}", c.total.files, txt)
                                    }
                                })
                                .unwrap_or_default()
                        }}
                    </span>
                    <div class="ty-actions fnos-set-cache-ops">
                        <button
                            class="ty-btn small ghost"
                            disabled=move || busy.get() || sel.get().is_empty()
                            on:click=on_delete_selected
                        >
                            <Icon name="i-trash" />
                            {move || {
                                let n = sel.get().len();
                                if n > 0 {
                                    format!("删除所选（{n}）")
                                } else {
                                    "删除所选".to_string()
                                }
                            }}
                        </button>
                        <button
                            class="ty-btn small ghost danger"
                            disabled=move || {
                                busy.get()
                                    || cache
                                        .get()
                                        .map(|c| c.items.is_empty())
                                        .unwrap_or(true)
                            }
                            on:click=on_clear_all
                        >
                            <Icon name="i-trash" />
                            "全部清空"
                        </button>
                    </div>
                </div>
                <Show
                    when=move || cache.get().map(|c| !c.enabled).unwrap_or(false)
                    fallback=|| ()
                >
                    <p class="hint">
                        "「缓存飞牛听过的音乐」当前未开启；下面列出的是此前已经缓存的歌曲，仍可继续管理。"
                    </p>
                </Show>
                <ErrLine err=cache_err />
                <Show when=move || cache_loading.get() fallback=|| ()>
                    <Spinner />
                </Show>
                {move || match cache.get() {
                    None => ().into_any(),
                    Some(c) if c.items.is_empty() => {
                        view! { <Empty text="还没有缓存歌曲" /> }.into_any()
                    }
                    Some(_) => {
                        view! { <div class="ty-list fnos-set-cache-list">{rows()}</div> }.into_any()
                    }
                }}
                <p class="hint">
                    "缓存文件保存在服务端；删除后再次在飞牛 App 播放该歌曲会重新缓存。"
                </p>
            </section>
        </div>
    }
}
