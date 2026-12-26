//! 播放反馈与在线曲目信息展示组件：
//! - `LoadingHint`：`s.loading` 时显示「正在解析音源… · 已等 Ns」+ 当前平台/曲名，
//!   每秒自增，结束（`active` 变假）时由 Effect 清理定时器；
//! - `NowInfoView`：展示 `/api/online/resolve` 的结果（平台 / LX 脚本名与版本 /
//!   音质 / 大小 / 直链或代理 / 能否下载），解析中显示「解析中…」，失败显示原因。

use leptos::leptos_dom::helpers::set_interval_with_handle;
use leptos::prelude::*;

use crate::state::store;

/// 非 compact 全屏播放页上，解析失败短句最多保留的字数。
const ERROR_SHORT_MAX: usize = 40;

/// 把后端聚合后的解析失败文本压成一句可读短句：
/// - 折叠换行/连续空白，只取第一段（`；` 分隔的是各脚本的失败原因）；
/// - 超长时按字符截断并加 `…`；
/// - 完整原文由调用方放进 `title`，悬停/长按仍能看到全部细节。
fn short_error(err: &str, max_chars: usize) -> String {
    let flat = err.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return "未知原因".to_string();
    }
    let mut segments = flat.split('；').map(str::trim).filter(|seg| !seg.is_empty());
    let head = segments.next().unwrap_or("");
    let more = segments.next().is_some();
    let max_chars = max_chars.max(1);
    let mut out = String::new();
    let mut cut = false;
    for ch in head.chars() {
        if out.chars().count() >= max_chars {
            cut = true;
            break;
        }
        out.push(ch);
    }
    if (cut || more) && !out.ends_with('…') {
        out.push('…');
    }
    out
}

/// 当前 `<audio>` 是否已经载入可用音源（在暂停时也能复播，不要求正在出声）。
fn audio_load_usable(paused: bool, ready_state: u16, has_error: bool) -> bool {
    !has_error && (!paused || ready_state >= 2)
}

/// 解析失败块是否该让位于「这首歌能播」的事实：
/// 已有解析直链，或播放器已经载入了可用音源（正在播放/可续播）。
fn hide_resolve_error(has_url: bool, playable_audio: bool) -> bool {
    has_url || playable_audio
}

/// 当前加载中要显示的「平台 · 曲名 - 歌手」。
pub fn loading_detail(s: crate::state::Store) -> String {
    let Some(t) = s.current() else {
        return String::new();
    };
    let title = if t.title.trim().is_empty() {
        "未知歌曲"
    } else {
        t.title.trim()
    };
    let who = if t.artist.trim().is_empty() {
        String::new()
    } else {
        format!(" - {}", t.artist.trim())
    };
    if crate::util::is_online_track(&t) {
        let plat = crate::source::label(t.online_source.trim());
        format!("{plat} · {title}{who}")
    } else {
        format!("{title}{who}")
    }
}

#[component]
pub fn LoadingHint(
    #[prop(into)] active: Signal<bool>,
    #[prop(into)] detail: Signal<String>,
) -> impl IntoView {
    let s = store();
    let secs = RwSignal::new(0u64);
    // 已等秒数统一从 Store::loading_since 算：播放页与底栏各挂一份 LoadingHint，
    // 共用同一个开始时刻，两处显示保持一致。
    let calc = move || {
        let since = s.loading_since.get_untracked();
        if since <= 0.0 {
            return 0u64;
        }
        ((js_sys::Date::now() - since) / 1000.0).floor().max(0.0) as u64
    };
    Effect::new(move |_| {
        if !active.get() {
            secs.set(0);
            return;
        }
        secs.set(calc());
        let handle = set_interval_with_handle(
            move || secs.set(calc()),
            std::time::Duration::from_secs(1),
        );
        on_cleanup(move || {
            if let Ok(h) = handle {
                h.clear();
            }
        });
    });
    // 音源已经解析出来（`/api/online/resolve` 返回、NowInfo 不再是 pending）后，
    // 剩下的等待是音频本身加载，不该再显示「正在解析音源…」。
    let resolved = Signal::derive(move || {
        let s = store();
        let _ = (s.queue.get(), s.qindex.get());
        let Some(t) = s.current() else {
            return false;
        };
        if !crate::util::is_online_track(&t) {
            return true;
        }
        match s.now_info.get() {
            Some(ni) if ni.track_id == t.id => !ni.pending,
            _ => false,
        }
    });
    view! {
        <span
            class="ty-loading-hint wb-m-loadhint"
            role="status"
            aria-live="polite"
            class:hidden=move || !active.get()
        >
            <span class="ty-loading-main">
                {move || {
                    let head = if s.decoding.get() {
                        "正在浏览器解码…"
                    } else if resolved.get() {
                        "正在加载音频…"
                    } else {
                        "正在解析音源…"
                    };
                    format!("{head} · 已等 {}s", secs.get())
                }}
            </span>
            <span class="ty-loading-sub" class:hidden=move || detail.get().is_empty()>
                {move || detail.get()}
            </span>
        </span>
    }
}

/// 在线曲目播放信息块（本地曲目 / 尚无信息时不渲染）。
#[component]
pub fn NowInfoView(#[prop(default = false)] compact: bool) -> impl IntoView {
    let s = store();
    let info = move || {
        let _ = (s.queue.get(), s.qindex.get());
        let t = s.current()?;
        if !crate::util::is_online_track(&t) {
            return None;
        }
        let ni = s.now_info.get()?;
        if ni.track_id == t.id {
            Some(ni)
        } else {
            None
        }
    };
    let has_info = move || info().is_some();
    let dur = move || {
        let _ = (s.queue.get(), s.qindex.get());
        s.current().map(|t| t.duration).unwrap_or(0)
    };
    // 当前音频是否已经有可用音源：读 `playing`/`loading` 让信号变化时重新求值；
    // `error` 走 JS 反射，避免为了一个只读判断去动 web-sys feature 清单。
    let audio_usable = move || {
        let _ = s.playing.get();
        if s.loading.get() {
            return false;
        }
        let Some(a) = crate::player::audio() else {
            return false;
        };
        let has_error = js_sys::Reflect::get(a.as_ref(), &wasm_bindgen::JsValue::from_str("error"))
            .ok()
            .map(|v| !v.is_null() && !v.is_undefined())
            .unwrap_or(false);
        audio_load_usable(a.paused(), a.ready_state(), has_error)
    };
    // compact 播放条保持原样；只有全屏页在「能播」时把刺眼的解析失败块藏掉。
    let hide_error = move || {
        if compact {
            return false;
        }
        let Some(ni) = info() else {
            return false;
        };
        ni.error.is_some() && hide_resolve_error(ni.has_url, audio_usable())
    };
    let body = move || {
        let ni = info()?;
        // 播放条（compact）：只给一行摘要——长错误/多枚 chip 会撑破 64px 的底栏被裁掉。
        if compact {
            if ni.pending {
                // 解析中由同栏的 LoadingHint 负责，这里不重复占行。
                return None;
            }
            if let Some(err) = ni.error.clone() {
                let short: String = err.chars().take(42).collect();
                let cut = short.len() < err.chars().count();
                return Some(view! {
                    <span class="ni-chip ni-err ni-one" role="alert" title=err.clone()>
                        {format!("解析失败：{}{}", short, if cut { "…" } else { "" })}
                    </span>
                }.into_any());
            }
            let mut parts: Vec<String> = Vec::new();
            parts.push(ni.platform_label());
            let script = crate::online_info::script_text(&ni);
            if !script.is_empty() && script != "原生" {
                parts.push(script);
            }
            let q = crate::online_info::quality_text(&ni);
            if !q.is_empty() {
                parts.push(q);
            }
            let br = crate::online_info::bitrate_text(&ni, dur());
            if !br.is_empty() {
                parts.push(br);
            }
            let sz = crate::online_info::size_text(&ni);
            if !sz.is_empty() {
                parts.push(sz);
            }
            let line = parts.join(" · ");
            let full = format!(
                "{} | {} | {} | {}",
                line,
                crate::online_info::link_kind_text(&ni),
                if ni.downloadable { "可下载" } else { "不可下载" },
                ni.note
            );
            return Some(view! {
                <span class="ni-chip ni-one" title=full>
                    <span class="ni-v">{line}</span>
                </span>
            }.into_any());
        }
        if ni.pending {
            return Some(view! {
                <span class="ni-chip ni-pending" role="status" aria-live="polite">"解析中…"</span>
            }.into_any());
        }
        if let Some(err) = ni.error.clone() {
            // 解析接口失败只说明拿不到直链/下载信息，不代表不能播——播放走
            // `/api/online/preview`。正在播放或已有可用音源时不再展示失败块。
            if hide_resolve_error(ni.has_url, audio_usable()) {
                return None;
            }
            let full = format!("解析失败：{err}");
            let short = short_error(&err, ERROR_SHORT_MAX);
            return Some(view! {
                <span class="ni-chip ni-err ni-err-short" role="alert" title=full>
                    <span class="ni-k">"解析失败"</span>
                    <span class="ni-v">{short}</span>
                </span>
            }.into_any());
        }
        let platform = ni.platform_label();
        let script = crate::online_info::script_text(&ni);
        let quality = crate::online_info::quality_text(&ni);
        let has_quality = !quality.is_empty();
        let bitrate = crate::online_info::bitrate_text(&ni, dur());
        let has_bitrate = !bitrate.is_empty();
        let size = crate::online_info::size_text(&ni);
        let has_size = !size.is_empty();
        let link = crate::online_info::link_kind_text(&ni);
        let dl = if ni.downloadable { "可下载" } else { "不可下载" };
        let note = ni.note.clone();
        let has_note = !note.is_empty();
        Some(view! {
            <span class="ni-chip" title="播放平台">
                <span class="ni-k">"平台"</span>
                <span class="ni-v">{platform}</span>
            </span>
            <span class="ni-chip" title="命中的源脚本（原生源 = 未走 LX 脚本）">
                <span class="ni-k">"LX 脚本"</span>
                <span class="ni-v">{script}</span>
            </span>
            <Show when=move || has_quality fallback=|| ()>
                <span class="ni-chip" title="实际音质 / 格式">
                    <span class="ni-k">"音质"</span>
                    <span class="ni-v">{quality.clone()}</span>
                </span>
            </Show>
            <Show when=move || has_bitrate fallback=|| ()>
                <span class="ni-chip" title="按文件大小与时长折算的平均码率">
                    <span class="ni-k">"码率"</span>
                    <span class="ni-v">{bitrate.clone()}</span>
                </span>
            </Show>
            <Show when=move || has_size fallback=|| ()>
                <span class="ni-chip" title="文件大小">
                    <span class="ni-k">"大小"</span>
                    <span class="ni-v">{size.clone()}</span>
                </span>
            </Show>
            <span class="ni-chip" title="链接形态">
                <span class="ni-k">"链接"</span>
                <span class="ni-v">{link}</span>
            </span>
            <span class="ni-chip" class:ni-ok=ni.downloadable title="能否下载">
                <span class="ni-v">{dl}</span>
            </span>
            <Show when=move || has_note fallback=|| ()>
                <span class="ni-chip ni-note" title="服务端备注">{note.clone()}</span>
            </Show>
        }.into_any())
    };
    view! {
        <div
            class="now-info wb-m-ni"
            class:compact=compact
            class:hidden=move || !has_info() || hide_error()
            aria-label="在线播放信息"
        >
            {body}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_error_takes_first_aggregated_reason_and_marks_more() {
        let err = "晴天 取链失败：脚本A 超时\n；脚本B 无版权；脚本C 502 Bad Gateway";
        assert_eq!(
            short_error(err, ERROR_SHORT_MAX),
            "晴天 取链失败：脚本A 超时…"
        );
    }

    #[test]
    fn short_error_collapses_whitespace_and_keeps_short_text() {
        assert_eq!(short_error("  脚本超时\n  请稍后重试  ", 40), "脚本超时 请稍后重试");
        assert_eq!(short_error("\t\n ", 40), "未知原因");
    }

    #[test]
    fn short_error_truncates_by_chars_with_ellipsis() {
        let err = "这是一个非常非常非常非常非常非常非常非常非常非常长的解析失败原因";
        let short = short_error(err, 10);
        assert_eq!(short.chars().count(), 11);
        assert!(short.ends_with('…'));
        assert_eq!(short.chars().take(10).collect::<String>(), err.chars().take(10).collect::<String>());
    }

    #[test]
    fn hide_error_when_link_or_audio_is_usable() {
        assert!(hide_resolve_error(true, false));
        assert!(hide_resolve_error(false, true));
        assert!(hide_resolve_error(true, true));
        assert!(!hide_resolve_error(false, false));
    }

    #[test]
    fn audio_load_usable_requires_loaded_media_without_error() {
        assert!(audio_load_usable(false, 2, false)); // 正在出声
        assert!(audio_load_usable(true, 2, false)); // 已加载，暂停后可续播
        assert!(audio_load_usable(true, 4, false));
        assert!(!audio_load_usable(true, 1, false)); // 只有元数据，还没载入可播数据
        assert!(!audio_load_usable(false, 4, true)); // 音频元素报错
    }
}

/// 本地曲目信息：复用检查器的 `local_kv`，展示本地文件参数
/// （格式 / 码率 / 采样率 / 大小 / 时长 / 音轨号 / 年份 / 路径）。
///
/// 用于「正在播放」页与检查器参数区。曲目切到本地文件（含下载完成后
/// 播放替换为本地曲目）时，随 `queue` / `qindex` / 当前曲目变化自动刷新。
#[component]
pub fn LocalInfoView(#[prop(optional)] compact: bool) -> impl IntoView {
    let s = store();
    let cur = Signal::derive(move || {
        let _ = (s.queue.get(), s.qindex.get());
        s.current()
    });
    let is_local = move || cur.get().map(|t| crate::util::is_local_track(&t)).unwrap_or(false);
    let rows = move || {
        cur.get()
            .filter(crate::util::is_local_track)
            .map(|t| crate::components::inspector::local_kv(&t))
            .unwrap_or_default()
    };
    view! {
        <div
            class="now-info wb-m-ni now-local-info"
            class:compact=compact
            class:hidden=move || !is_local()
            aria-label="本地歌曲参数"
        >
            {move || rows().into_iter().map(|(k, v, ell)| {
                let title = if ell { Some(v.clone()) } else { None };
                view! {
                    <span class="ni-chip" class:ni-one=compact title=title>
                        <span class="ni-k">{k}</span>
                        <span class="ni-v">{v}</span>
                    </span>
                }
            }).collect_view()}
        </div>
    }
}
