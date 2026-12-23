//! N2「四栏工作台」检查器（DESIGN.md §7 第 5 点）：
//! 跟随当前播放曲目显示封面 / 标题 / 元数据键值与 2×2 操作。
//! - 本地曲目：格式、码率、采样率·位深·声道、大小、时长、曲目号、年份、路径；
//! - 在线曲目：用 `s.now_info`（同一 track_id）显示平台 / 来源 / 音质 / 大小 / 方式，
//!   解析中与失败各自有独立提示；
//! - 操作：收藏、加入歌单（仅本地）、复制链接、重新解析（仅在线）。

use std::cell::RefCell;

use leptos::prelude::*;

use crate::api::{self, Track};
use crate::components::drawers::LyricsBody;
use crate::components::icons::Icon;
use crate::components::queue_panel::QueuePanel;
use crate::state::{store, NowInfo, Store};
use crate::util::{self, fmt_dur};

/// 一行键值：`(标签, 值, 是否单行省略)`。空的可选项直接不进表。
pub type KvRow = (&'static str, String, bool);

/// 右侧检查器当前展示的面板模式。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum InspMode {
    Params,
    Lyrics,
    Fx,
    Swap,
    Queue,
}

impl InspMode {
    pub const ALL: [InspMode; 5] = [
        Self::Params,
        Self::Lyrics,
        Self::Fx,
        Self::Swap,
        Self::Queue,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Params => "参数",
            Self::Lyrics => "歌词",
            Self::Fx => "音效",
            Self::Swap => "换源",
            Self::Queue => "队列",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Params => "i-info",
            Self::Lyrics => "i-lyrics",
            Self::Fx => "i-sparkle",
            Self::Swap => "i-swap",
            Self::Queue => "i-queue",
        }
    }
}

/// 检查器的展开状态与当前模式（全站唯一一份，底栏按钮 / 顶栏 / 检查器共用）。
#[derive(Clone, Copy)]
struct InspCtl {
    open: RwSignal<bool>,
    mode: RwSignal<InspMode>,
}

thread_local! {
    static INSP_CTL: RefCell<Option<InspCtl>> = const { RefCell::new(None) };
}

fn insp_ctl() -> InspCtl {
    INSP_CTL.with(|slot| {
        if let Some(c) = *slot.borrow() {
            return c;
        }
        let owner = Owner::new();
        let c = owner.with(|| {
            // 宽屏（>1280px）默认展开「正在播放」检查器；窄屏默认收起，
            // 点底栏任一入口时才以右侧浮层出现（.ty-shell.insp-open）。
            let wide = util::win()
                .inner_width()
                .ok()
                .and_then(|v| v.as_f64())
                .map(|w| w > 1280.0)
                .unwrap_or(true);
            InspCtl {
                open: RwSignal::new(wide),
                mode: RwSignal::new(InspMode::Params),
            }
        });
        std::mem::forget(owner);
        *slot.borrow_mut() = Some(c);
        c
    })
}

/// 检查器是否展开（外壳 `.ty-shell` 的 `insp-open` 类读它）。
pub fn insp_open() -> RwSignal<bool> {
    insp_ctl().open
}

/// 检查器当前模式。
pub fn insp_mode() -> RwSignal<InspMode> {
    insp_ctl().mode
}

/// 底栏按钮高亮用：检查器展开且正处于该模式。
pub fn insp_mode_is(mode: InspMode) -> bool {
    let c = insp_ctl();
    c.open.get() && c.mode.get() == mode
}

/// 切到指定模式并展开检查器；进入换源页时走现有初始化逻辑，避免空面板。
pub fn set_insp_mode(mode: InspMode) {
    let c = insp_ctl();
    let prev = c.mode.get_untracked();
    if prev == InspMode::Swap && mode != InspMode::Swap {
        crate::views::now::close_swap_embedded();
    }
    if mode == InspMode::Swap {
        crate::views::now::open_swap_embedded();
    }
    c.mode.set(mode);
    c.open.set(true);
}

/// 底栏入口：同一模式再点一次收起检查器，否则切到该模式并展开。
pub fn toggle_insp_mode(mode: InspMode) {
    let c = insp_ctl();
    if c.open.get_untracked() && c.mode.get_untracked() == mode {
        close_inspector();
        return;
    }
    set_insp_mode(mode);
}

/// 收起检查器（宽屏收起为两栏，窄屏关闭右侧浮层）。
pub fn close_inspector() {
    let c = insp_ctl();
    if c.mode.get_untracked() == InspMode::Swap {
        crate::views::now::close_swap_embedded();
    }
    c.open.set(false);
}

/// 嵌入音效页的关闭按钮：收回检查器参数页（不切换全屏音效浮层）。
pub fn close_fx_inspector() {
    let c = insp_ctl();
    if c.mode.get_untracked() == InspMode::Fx {
        c.mode.set(InspMode::Params);
    }
}

/// 换源会话被全屏浮层接管 / 结束时调用：检查器若停在换源页，收回到参数页。
pub fn notify_insp_swap_closed() {
    let c = insp_ctl();
    if c.mode.get_untracked() == InspMode::Swap {
        c.mode.set(InspMode::Params);
    }
}

/// Esc 收口：仅窄屏浮层态才由 Esc 收起（宽屏常驻栏不抢 Esc）。
pub fn close_float_if_open() -> bool {
    let c = insp_ctl();
    if !c.open.get_untracked() {
        return false;
    }
    let wide = util::win()
        .inner_width()
        .ok()
        .and_then(|v| v.as_f64())
        .map(|w| w > 1280.0)
        .unwrap_or(true);
    if wide {
        return false;
    }
    close_inspector();
    true
}

#[component]
pub fn Inspector() -> impl IntoView {
    let s = store();
    let ctl_mode = insp_mode();
    // 进入全屏播放页时检查器会被隐藏：若正嵌着换源页，收回参数页并结束嵌入会话。
    Effect::new(move |_| {
        if matches!(s.route.get(), crate::router::Route::Now) {
            let c = insp_ctl();
            if c.mode.get_untracked() == InspMode::Swap {
                crate::views::now::close_swap_embedded();
            }
        }
    });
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
                <div class="insp-head-main">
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
                <button
                    type="button"
                    class="insp-collapse"
                    title="收起检查器"
                    aria-label="收起检查器"
                    on:click=move |_| close_inspector()
                >
                    <Icon name="i-close" />
                </button>
            </div>

            <div class="insp-tabs" role="tablist" aria-label="检查器面板">
                <For
                    each=|| InspMode::ALL
                    key=|m: &InspMode| *m
                    let:m
                >
                    <button
                        type="button"
                        class="insp-tab"
                        role="tab"
                        class:on=move || insp_mode_is(m)
                        aria-selected=move || if insp_mode_is(m) { "true" } else { "false" }
                        title=m.label()
                        on:click=move |_| set_insp_mode(m)
                    >
                        <Icon name=m.icon() />
                        <span>{m.label()}</span>
                    </button>
                </For>
            </div>

            <div class="insp-body">
            <Show when=move || ctl_mode.get() == InspMode::Params fallback=|| ()>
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
                    // 本地曲目标识：下载入库 / 扫描入库的本地文件统一显示「本地歌曲」。
                    <Show when=move || !online() fallback=|| ()>
                        <div class="insp-local-row">
                            <span class="tag src local insp-local" title="本地文件（已下载到磁盘）">{util::LOCAL_BADGE}</span>
                        </div>
                    </Show>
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
            </Show>

            <Show when=move || ctl_mode.get() == InspMode::Lyrics fallback=|| ()>
                <div class="insp-embed insp-embed-lyrics">
                    <LyricsBody follow_scroll=true />
                </div>
            </Show>

            <Show when=move || ctl_mode.get() == InspMode::Fx fallback=|| ()>
                <div class="insp-embed insp-embed-fx">
                    <crate::audio_fx::FxPanelBody embedded=true />
                </div>
            </Show>

            <Show when=move || ctl_mode.get() == InspMode::Swap fallback=|| ()>
                <div class="insp-embed insp-embed-swap wb-m-now wb-swap-embed">
                    <crate::views::now::SwapPanelBody embedded=true />
                </div>
            </Show>

            <Show when=move || ctl_mode.get() == InspMode::Queue fallback=|| ()>
                <div class="insp-embed insp-embed-queue">
                    <QueuePanel />
                </div>
            </Show>
            </div>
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

/// 本地曲目的元数据行：格式 / 码率 / 采样率(位深·声道) / 大小 / 时长 / 音轨号 / 年份 / 路径。
pub fn local_kv(t: &Track) -> Vec<KvRow> {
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

#[cfg(test)]
mod tests {
    //! 布局回归：检查器宽度/模式类/队列与换源行结构的静态契约。
    //! 真浏览器验收在验证阶段；这里锁住「默认 284、工具 360、换源 440、
    //! 宽度走 --inspector-w、窄屏浮层 ≤92vw」以及两处行结构不被改回单行挤压。

    use super::*;

    const TOKENS_CSS: &str = include_str!("../../assets/css/tokens.css");
    const WORKBENCH_CSS: &str = include_str!("../../assets/css/workbench.css");
    const WB_MISC_CSS: &str = include_str!("../../assets/css/wb-misc.css");
    const RESPONSIVE_CSS: &str = include_str!("../../assets/css/responsive.css");
    const APP_RS: &str = include_str!("../app.rs");
    const NOW_RS: &str = include_str!("../views/now.rs");
    const QUEUE_RS: &str = include_str!("queue_panel.rs");

    #[test]
    fn five_modes_are_kept() {
        assert_eq!(InspMode::ALL.len(), 5);
        let labels: Vec<&str> = InspMode::ALL.iter().map(|m| m.label()).collect();
        assert_eq!(labels, vec!["参数", "歌词", "音效", "换源", "队列"]);
    }

    #[test]
    fn default_params_width_stays_284() {
        assert!(TOKENS_CSS.contains("--inspector-w: 284px;"));
    }

    #[test]
    fn tool_modes_widen_to_360_and_swap_to_440() {
        for mode in ["lyrics", "fx", "queue"] {
            let sel = format!(".ty-shell.insp-mode-{mode}");
            assert!(WORKBENCH_CSS.contains(&sel), "missing selector {sel}");
        }
        assert!(WORKBENCH_CSS.contains(".ty-shell.insp-mode-lyrics,\n.ty-shell.insp-mode-fx,\n.ty-shell.insp-mode-queue {\n    --inspector-w: 360px;"));
        assert!(WORKBENCH_CSS.contains(".ty-shell.insp-mode-swap {\n    --inspector-w: 440px;"));
    }

    #[test]
    fn width_var_drives_grid_column_and_player_bar() {
        assert!(WORKBENCH_CSS.contains("grid-template-columns: var(--browse-w) minmax(0, 1fr) var(--inspector-w);"));
        assert!(RESPONSIVE_CSS.contains("right: calc(var(--inspector-w) + 22px);"));
    }

    #[test]
    fn narrow_overlay_keeps_24px_margin_and_92vw_cap() {
        assert!(WORKBENCH_CSS.contains("width: min(var(--inspector-w), calc(100vw - 24px), 92vw);"));
    }

    #[test]
    fn shell_binds_mode_classes_to_open_inspector_mode() {
        for (mode, class) in [
            ("Lyrics", "insp-mode-lyrics"),
            ("Fx", "insp-mode-fx"),
            ("Swap", "insp-mode-swap"),
            ("Queue", "insp-mode-queue"),
        ] {
            let line = format!("class:{class}=move || crate::components::inspector::insp_mode_is(InspMode::{mode})");
            assert!(APP_RS.contains(&line), "app shell missing binding: {line}");
        }
    }

    #[test]
    fn queue_rows_are_two_line() {
        assert!(QUEUE_RS.contains("class=\"q-main-row\""));
        assert!(QUEUE_RS.contains("class=\"q-foot\""));
        assert!(QUEUE_RS.contains("class=\"icon-btn q-del\""));
        assert!(WB_MISC_CSS.contains(".ty-shell .wb-m-queue-list .q-main-row {"));
        assert!(WB_MISC_CSS.contains(".ty-shell .wb-m-queue-list .q-foot {"));
    }

    #[test]
    fn swap_rows_have_separate_meta_and_actions_cells() {
        assert!(NOW_RS.contains("class=\"wb-m-sim-meta\""));
        assert!(NOW_RS.contains("class=\"wb-m-sim-acts\""));
        assert!(WB_MISC_CSS.contains("\"main acts\""));
        assert!(WB_MISC_CSS.contains("\"meta acts\""));
    }

    #[test]
    fn swap_filter_chips_scroll_without_wrapping() {
        let chips_rule = WB_MISC_CSS
            .split(".ty-shell .wb-m-now .wb-ls-chips {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("wb-ls-chips rule");
        assert!(chips_rule.contains("flex-wrap: nowrap;"));
        assert!(chips_rule.contains("overflow-x: auto;"));
    }

    #[test]
    fn local_kv_shows_file_metadata() {
        let t = Track {
            id: "loc-1".into(),
            path: "/music/demo.flac".into(),
            rel_path: "demo.flac".into(),
            format: "flac".into(),
            bitrate: 920,
            sample_rate: 44_100,
            bits_per_sample: 16,
            channels: 2,
            size: 31_457_280,
            duration: 240,
            track_no: 3,
            disc_no: 1,
            year: 2020,
            // 回填了在线来源的本地曲目仍是本地曲目：参数必须走 local_kv。
            online_source: "kw".into(),
            ..Default::default()
        };
        let rows = local_kv(&t);
        let labels: Vec<&str> = rows.iter().map(|(k, _, _)| *k).collect();
        assert_eq!(
            labels,
            vec!["格式", "码率", "采样率", "大小", "时长", "音轨号", "年份", "路径"]
        );
        assert_eq!(rows[0].1, "FLAC");
        assert_eq!(rows[1].1, "920 kbps");
        assert_eq!(rows[2].1, "44.1 kHz · 16 bit · 2 ch");
        assert_eq!(rows[3].1, "30.00 MB");
        assert_eq!(rows[4].1, "4:00");
        assert_eq!(rows[5].1, "1-03");
        assert_eq!(rows[6].1, "2020");
        assert_eq!(rows[7].1, "demo.flac");
        assert!(rows[7].2, "路径行单行省略");
    }

    #[test]
    fn local_badge_markup_and_style_are_wired() {
        let src = include_str!("inspector.rs");
        assert!(src.contains("util::LOCAL_BADGE"), "参数页本地徽标绑定语义词");
        assert!(src.contains("class=\"tag src local insp-local\""));
        assert!(src.contains("class=\"insp-local-row\""));
        let cue = WORKBENCH_CSS
            .split(".ty-shell .tag.src.local {")
            .nth(1)
            .and_then(|rest| rest.split('}').next())
            .expect("local source tag rule");
        assert!(cue.contains("var(--success-wash)"));
        assert!(cue.contains("var(--success)"));
    }
}
