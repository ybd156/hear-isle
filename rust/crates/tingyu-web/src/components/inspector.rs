//! N2「四栏工作台」检查器（DESIGN.md §7 第 5 点）：
//! 跟随当前播放曲目显示封面 / 标题 / 元数据键值与 2×2 操作。
//! - 本地曲目：格式、码率、采样率·位深·声道、大小、时长、曲目号、年份、路径；
//! - 在线曲目：用 `s.now_info`（同一 track_id）显示平台 / 来源 / 音质 / 大小 / 方式，
//!   解析中与失败各自有独立提示；
//! - 操作：收藏、加入歌单（仅本地）、复制链接、重新解析（仅在线）。

use leptos::prelude::*;

use crate::api::{self, Track};
use crate::components::icons::Icon;
use crate::state::{store, NowInfo, Store};
use crate::util::{self, fmt_dur};

/// 一行键值：`(标签, 值, 是否单行省略)`。空的可选项直接不进表。
type KvRow = (&'static str, String, bool);

#[component]
pub fn Inspector() -> impl IntoView {
    let s = store();
    // `Store::current()` 是 untracked 快照，这里显式读两个底层 signal 建立响应式依赖。
    let cur = move || {
        let _ = (s.queue.get(), s.qindex.get());
        s.current()
    };
    let has_cur = move || cur().is_some();
    let online = move || cur().map(|t| util::is_online_track(&t)).unwrap_or(false);
    let cover = move || cur().map(|t| util::track_cover(&t)).unwrap_or_default();
    let title = move || {
        cur()
            .map(|t| {
                let v = t.title.trim();
                if v.is_empty() {
                    "未知歌曲".to_string()
                } else {
                    v.to_string()
                }
            })
            .unwrap_or_default()
    };
    let sub = move || {
        cur()
            .map(|t| {
                let mut parts: Vec<&str> = Vec::new();
                if !t.artist.trim().is_empty() {
                    parts.push(t.artist.trim());
                }
                if !t.album.trim().is_empty() {
                    parts.push(t.album.trim());
                }
                parts.join(" · ")
            })
            .unwrap_or_default()
    };
    // 与当前曲目同一 track_id 的在线解析信息（切歌后不串台）。
    let info = move || -> Option<NowInfo> {
        let t = cur()?;
        if !util::is_online_track(&t) {
            return None;
        }
        let ni = s.now_info.get()?;
        if ni.track_id == t.id {
            Some(ni)
        } else {
            None
        }
    };
    // 本地曲目键值
    let local_rows = move || -> Vec<KvRow> {
        let Some(t) = cur() else {
            return Vec::new();
        };
        if util::is_online_track(&t) {
            return Vec::new();
        }
        local_kv(&t)
    };
    // 在线曲目键值（解析成功时）
    let online_rows = move || -> Vec<KvRow> {
        let Some(ni) = info() else {
            return Vec::new();
        };
        if ni.pending || ni.error.is_some() {
            return Vec::new();
        }
        let dur = cur().map(|t| t.duration).unwrap_or(0);
        online_kv(&ni, dur)
    };
    let show_local_kv = move || !online() && !local_rows().is_empty();
    let show_online_kv = move || !online_rows().is_empty();
    let online_no_info = move || online() && info().is_none();
    let online_pending = move || info().map(|ni| ni.pending).unwrap_or(false);
    let online_err = move || {
        info().and_then(|ni| {
            if ni.pending {
                None
            } else {
                ni.error.clone()
            }
        })
    };
    let is_fav = move || cur().map(|t| s.is_fav(&t.id)).unwrap_or(false);

    // ---- 状态头：加载中 / 播放中 / 已暂停 --------------------------------
    let state_loading = move || s.loading.get();
    let state_playing = move || !s.loading.get() && s.playing.get();
    let state_paused = move || !s.loading.get() && !s.playing.get() && has_cur();

    // ---- 操作 ---------------------------------------------------------------
    let on_fav = move |_: web_sys::MouseEvent| {
        let Some(t) = s.current() else {
            return;
        };
        let id = t.id.clone();
        leptos::task::spawn_local(async move {
            match api::set_favorite(&id, true).await {
                Ok(_) => {
                    let mut set = s.favs.get_untracked();
                    set.insert(id.clone());
                    s.favs.set(set);
                    s.toast("已收藏");
                }
                Err(e) => crate::state::toast_err(&e),
            }
        });
    };
    let on_pick = move |_: web_sys::MouseEvent| {
        if let Some(t) = s.current() {
            if !util::is_online_track(&t) {
                s.pl_pick.set(Some(vec![t.id.clone()]));
            }
        }
    };
    let on_copy = move |_: web_sys::MouseEvent| {
        let Some(t) = s.current() else {
            return;
        };
        let url = share_url(s, &t);
        if !url.is_empty() {
            util::copy_text(&url);
        }
    };
    let on_resolve = move |_: web_sys::MouseEvent| {
        if let Some(t) = s.current() {
            if util::is_online_track(&t) {
                crate::online_info::load(s, &t);
            }
        }
    };

    view! {
        <aside class="ty-inspector" aria-label="正在播放检查器">
            <div class="insp-head">
                <span class="insp-cap">"正在播放"</span>
                <Show when=state_loading fallback=move || view! {
                    <Show when=state_playing fallback=move || view! {
                        <Show when=state_paused fallback=|| ()>
                            <span class="insp-state is-paused">"已暂停"</span>
                        </Show>
                    }>
                        <span class="insp-state is-playing">
                            <span class="insp-dot" aria-hidden="true"></span>
                            "播放中"
                        </span>
                    </Show>
                }>
                    <span class="insp-state is-loading">"加载中"</span>
                </Show>
            </div>

            <Show when=has_cur fallback=move || view! {
                <div class="insp-empty">
                    <div class="insp-empty-t">"未在播放"</div>
                    <div class="insp-empty-s">"从曲库挑一首开始"</div>
                </div>
            }>
                <div class="insp-now">
                    <Show when=move || !cover().is_empty() fallback=|| ()>
                        <div class="insp-cover">
                            <img src=cover alt="" loading="lazy" />
                        </div>
                    </Show>
                    <div class="insp-title" title=title>{title}</div>
                    <div class="insp-sub" title=sub>{sub}</div>
                </div>

                // ---- 本地曲目键值 ----
                <Show when=show_local_kv fallback=|| ()>
                    <dl class="insp-kv">
                        {move || local_rows().into_iter().map(|(k, v, ell)| kv_row(k, v, ell)).collect_view()}
                    </dl>
                </Show>

                // ---- 在线曲目 ----
                <Show when=online fallback=|| ()>
                    <Show when=online_no_info fallback=|| ()>
                        <div class="insp-note" role="status" aria-live="polite">"正在解析音源…"</div>
                    </Show>
                    <Show when=online_pending fallback=|| ()>
                        <div class="insp-note" role="status" aria-live="polite">"正在解析音源…"</div>
                    </Show>
                    <Show when=move || online_err().is_some() fallback=|| ()>
                        {move || {
                            online_err()
                                .map(|e| {
                                    let full = format!("解析失败：{e}");
                                    let tip = full.clone();
                                    view! {
                                        <div class="insp-err" role="alert" title=tip>{full}</div>
                                    }
                                })
                        }}
                    </Show>
                    <Show when=show_online_kv fallback=|| ()>
                        <dl class="insp-kv">
                            {move || online_rows().into_iter().map(|(k, v, ell)| kv_row(k, v, ell)).collect_view()}
                        </dl>
                    </Show>
                </Show>

                // ---- 2×2 操作 ----
                <div class="insp-actions">
                    <button
                        class="insp-act"
                        class:on=is_fav
                        aria-pressed=move || if is_fav() { "true" } else { "false" }
                        title="收藏当前歌曲"
                        on:click=on_fav
                    >
                        <span class="ico" class:hidden=move || !is_fav()><Icon name="i-heart-fill" /></span>
                        <span class="ico" class:hidden=is_fav><Icon name="i-heart" /></span>
                        <span>{move || if is_fav() { "已收藏" } else { "收藏" }}</span>
                    </button>
                    <Show when=move || !online() fallback=|| ()>
                        <button class="insp-act" title="加入歌单" on:click=on_pick>
                            <Icon name="i-plus" />
                            <span>"加入歌单"</span>
                        </button>
                    </Show>
                    <button class="insp-act" title="复制播放链接" on:click=on_copy>
                        <Icon name="i-share" />
                        <span>"复制链接"</span>
                    </button>
                    <Show when=online fallback=|| ()>
                        <button class="insp-act" title="重新解析在线音源" on:click=on_resolve>
                            <Icon name="i-swap" />
                            <span>"重新解析"</span>
                        </button>
                    </Show>
                </div>
            </Show>
        </aside>
    }
}

/// 一行键值：`.insp-kv-k` 固定标签列，`.insp-kv-v` 值列（`ell` 时单行省略 + title）。
fn kv_row(k: &'static str, v: String, ell: bool) -> impl IntoView {
    let title = if ell {
        Some(v.clone())
    } else {
        None
    };
    view! {
        <div class="insp-kv-row" class:ell=ell>
            <dt class="insp-kv-k">{k}</dt>
            <dd class="insp-kv-v" title=title>{v}</dd>
        </div>
    }
}

/// 本地曲目的元数据行。
fn local_kv(t: &Track) -> Vec<KvRow> {
    let mut rows: Vec<KvRow> = Vec::new();
    let fmt = t.format.trim();
    rows.push((
        "格式",
        if fmt.is_empty() {
            "—".to_string()
        } else {
            fmt.to_uppercase()
        },
        false,
    ));
    rows.push((
        "码率",
        if t.bitrate > 0 {
            // 扫描器写入的是 kbps（lofty 的 audio_bitrate）；旧数据可能是 bps，做一次归一。
            let kbps = if t.bitrate >= 10_000 {
                (t.bitrate as f64 / 1000.0).round() as i64
            } else {
                t.bitrate
            };
            format!("{} kbps", kbps)
        } else {
            "—".to_string()
        },
        false,
    ));
    let mut sr: Vec<String> = Vec::new();
    if t.sample_rate > 0 {
        let k = t.sample_rate as f64 / 1000.0;
        if (k - k.round()).abs() < 0.05 {
            sr.push(format!("{} kHz", k.round() as i64));
        } else {
            sr.push(format!("{:.1} kHz", k));
        }
    }
    if t.bits_per_sample > 0 {
        sr.push(format!("{} bit", t.bits_per_sample));
    }
    if t.channels > 0 {
        sr.push(format!("{} ch", t.channels));
    }
    rows.push((
        "采样率",
        if sr.is_empty() {
            "—".to_string()
        } else {
            sr.join(" · ")
        },
        false,
    ));
    rows.push((
        "大小",
        if t.size > 0 {
            format!("{:.2} MB", t.size as f64 / 1_048_576.0)
        } else {
            "—".to_string()
        },
        false,
    ));
    if t.duration > 0 {
        rows.push(("时长", fmt_dur(t.duration as f64), false));
    }
    if t.track_no > 0 {
        let no = if t.disc_no > 0 {
            format!("{}-{:02}", t.disc_no, t.track_no)
        } else {
            format!("{:02}", t.track_no)
        };
        rows.push(("音轨号", no, false));
    }
    if t.year > 0 {
        rows.push(("年份", t.year.to_string(), false));
    }
    let path = if t.rel_path.trim().is_empty() {
        t.path.trim()
    } else {
        t.rel_path.trim()
    };
    if !path.is_empty() {
        rows.push(("路径", path.to_string(), true));
    }
    rows
}

/// 在线曲目解析结果行。
fn online_kv(ni: &NowInfo, duration_sec: i64) -> Vec<KvRow> {
    let mut rows: Vec<KvRow> = Vec::new();
    rows.push(("平台", ni.platform_label(), false));
    let script = ni.script.trim();
    let ver = ni.script_version.trim();
    let src = if script.is_empty() {
        "原生源".to_string()
    } else if ver.is_empty() {
        format!("LX 脚本 {script}")
    } else {
        format!("LX 脚本 {script} v{ver}")
    };
    rows.push(("来源", src, false));
    let q = crate::online_info::quality_text(ni);
    if !q.is_empty() {
        rows.push(("音质", q, false));
    }
    let br = crate::online_info::bitrate_text(ni, duration_sec);
    if !br.is_empty() {
        rows.push(("码率", br, false));
    }
    let sz = crate::online_info::size_text(ni);
    if !sz.is_empty() {
        rows.push(("大小", sz, false));
    }
    rows.push((
        "方式",
        if ni.direct {
            "LX 直链 · 可下载".to_string()
        } else {
            "服务端代理播放".to_string()
        },
        false,
    ));
    rows
}

/// 复制链接用的绝对地址：本地 = `location.origin + play_src`；
/// 在线优先用解析到的直链 `now_info.url`，否则退回 `play_src`。
fn share_url(s: Store, t: &Track) -> String {
    if util::is_online_track(t) {
        let direct = s
            .now_info
            .get_untracked()
            .filter(|ni| ni.track_id == t.id && !ni.url.trim().is_empty())
            .map(|ni| ni.url.clone());
        return direct.unwrap_or_else(|| util::play_src(t));
    }
    let origin = util::win()
        .location()
        .origin()
        .ok()
        .unwrap_or_default();
    format!("{origin}{}", util::play_src(t))
}
