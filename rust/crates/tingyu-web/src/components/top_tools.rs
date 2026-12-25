//! 顶栏工具区：版本 / 更新记录入口 + 管理员「系统状态」指标浮层。
//!
//! 原来系统状态藏在首页页头 `.ty-actions` 里、版本与「查看更新记录」藏在
//! 设置 · 关于里；用户反馈这两处都应该放到最顶栏，随手可点。现在统一收进
//! 顶栏右侧 `.ty-top-right`（`UserMenu` 左边），全站可见。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use leptos::prelude::*;

use crate::api::{self, Metrics};
use crate::components::icons::Icon;
use crate::components::update_modal;
use crate::state::{store, Auth};

/// 指标刷新间隔。30 秒够看出「是不是卡住了」，又不至于把
/// /api/system/metrics 刷成热点（它的 `lx.hostRunning` 要探子进程，300ms 上限）。
const METRICS_EVERY_MS: u32 = 30_000;

/// 秒 → 「3 天 4 小时」这种人话。超过一天就不要精确到秒了。
fn fmt_uptime(sec: i64) -> String {
    let s = sec.max(0);
    if s < 60 {
        format!("{s} 秒")
    } else if s < 3600 {
        format!("{} 分钟", s / 60)
    } else if s < 86400 {
        format!("{} 小时 {} 分", s / 3600, (s % 3600) / 60)
    } else {
        format!("{} 天 {} 小时", s / 86400, (s % 86400) / 3600)
    }
}

#[component]
pub fn TopTools() -> impl IntoView {
    let s = store();
    let version = RwSignal::new(String::new());
    let metrics = RwSignal::new(Option::<Metrics>::None);
    let metrics_open = RwSignal::new(false);

    // 版本号：/api/changelog 对已登录用户开放，一次即可（与更新记录弹窗同源）。
    Effect::new(move |_| {
        if s.auth.get() != Auth::LoggedIn {
            version.set(String::new());
            return;
        }
        if !version.get_untracked().is_empty() {
            return;
        }
        leptos::task::spawn_local(async move {
            if let Ok(c) = api::changelog().await {
                version.set(c.version);
            }
        });
    });

    // 系统指标：只有管理员拉，30 秒一次，页面不可见时跳过这一轮。
    // 用 `Arc<AtomicBool>` 而不是 `Rc<Cell>`：`on_cleanup` 的闭包要求 Send + Sync。
    Effect::new(move |_| {
        if !s.admin.get() {
            metrics.set(None);
            metrics_open.set(false);
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        on_cleanup(move || stop2.store(true, Ordering::Relaxed));
        leptos::task::spawn_local(async move {
            loop {
                match api::metrics().await {
                    Ok(m) => metrics.set(Some(m)),
                    Err(_) => {}
                }
                gloo_timers::future::TimeoutFuture::new(METRICS_EVERY_MS).await;
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                // 页面不可见：这一轮不请求，等下次醒来
                while crate::util::doc().hidden() {
                    gloo_timers::future::TimeoutFuture::new(1000).await;
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                }
            }
        });
    });

    view! {
        <Show when=move || s.auth.get() == Auth::LoggedIn fallback=|| ()>
            <div class="wb-top-tools">
                // ── 系统状态（仅管理员 + 指标已到达才显示；顶栏紧凑入口 + 浮层）──
                <Show when=move || s.admin.get() && metrics.get().is_some() fallback=|| ()>
                    <button
                        class="ty-btn ghost wb-h-metrics-btn"
                        type="button"
                        aria-label="系统状态"
                        aria-haspopup="true"
                        aria-expanded=move || if metrics_open.get() { "true" } else { "false" }
                        aria-controls="wb-top-metrics-pop"
                        title=move || {
                            metrics
                                .get()
                                .map(|m| format!("系统状态 · 运行 {}", fmt_uptime(m.uptime_sec)))
                                .unwrap_or_else(|| "系统状态".to_string())
                        }
                        on:click=move |_| metrics_open.update(|v| *v = !*v)
                        on:keydown=move |ev| {
                            if ev.key() == "Escape" && metrics_open.get_untracked() {
                                ev.prevent_default();
                                metrics_open.set(false);
                            }
                        }
                    >
                        <Icon name="i-info" />
                    </button>
                    <Show when=move || metrics_open.get()>
                        <div
                            class="wb-h-metrics-scrim"
                            aria-hidden="true"
                            on:click=move |_| metrics_open.set(false)
                        ></div>
                        <div
                            class="wb-h-metrics-pop"
                            id="wb-top-metrics-pop"
                            role="region"
                            aria-label="系统状态指标"
                            on:keydown=move |ev| {
                                if ev.key() == "Escape" {
                                    ev.prevent_default();
                                    metrics_open.set(false);
                                }
                            }
                        >
                            <div class="wb-h-metrics-pop-head">
                                <span class="wb-h-metrics-pop-title">"系统状态"</span>
                                <span class="wb-h-metrics-pop-sub">"每 30 秒刷新"</span>
                            </div>
                            <div class="wb-h-metrics-grid">
                                {move || {
                                    metrics
                                        .get()
                                        .map(|m| {
                                            view! {
                                                <div class="wb-h-metric">
                                                    <span class="lbl">"运行时长"</span>
                                                    <span class="num">{fmt_uptime(m.uptime_sec)}</span>
                                                </div>
                                                <div class="wb-h-metric">
                                                    <span class="lbl">"歌曲"</span>
                                                    <span class="num">{m.tracks}</span>
                                                </div>
                                                <div class="wb-h-metric">
                                                    <span class="lbl">"24 小时播放"</span>
                                                    <span class="num">{m.plays24h}</span>
                                                </div>
                                                <div class="wb-h-metric">
                                                    <span class="lbl">"HTTP p95"</span>
                                                    <span class="num">{format!("{} ms", m.http.p95_ms)}</span>
                                                </div>
                                                <div class="wb-h-metric">
                                                    <span class="lbl">"下载中"</span>
                                                    <span class="num">{m.downloads.running}</span>
                                                </div>
                                                <div class="wb-h-metric">
                                                    <span class="lbl">"LX 后端"</span>
                                                    <span class="num">{m.lx.backend}</span>
                                                </div>
                                            }
                                                .into_any()
                                        })
                                        .unwrap_or_else(|| {
                                            view! { <div class="dim small">"暂无指标"</div> }.into_any()
                                        })
                                }}
                            </div>
                        </div>
                    </Show>
                </Show>

                // ── 版本 + 更新记录（全站顶栏入口）──
                <button
                    class="ty-btn ghost wb-top-ver"
                    type="button"
                    title=move || {
                        let v = version.get();
                        if v.is_empty() {
                            "查看更新记录".to_string()
                        } else {
                            format!("查看更新记录 · {v}")
                        }
                    }
                    aria-label="查看更新记录"
                    on:click=move |_| update_modal::open_update_log()
                >
                    <Icon name="i-history" />
                    <span class="wb-top-ver-num">
                        {move || version.get()}
                    </span>
                </button>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::fmt_uptime;

    const SRC: &str = include_str!("top_tools.rs");
    const UPLIFT_CSS: &str = include_str!("../../assets/css/uplift.css");

    fn src_has(needle: &str) -> bool {
        SRC.contains(needle)
    }

    #[test]
    fn fmt_uptime_units() {
        assert_eq!(fmt_uptime(0), "0 秒");
        assert_eq!(fmt_uptime(59), "59 秒");
        assert_eq!(fmt_uptime(60), "1 分钟");
        assert_eq!(fmt_uptime(3599), "59 分钟");
        assert_eq!(fmt_uptime(3600), "1 小时 0 分");
        assert_eq!(fmt_uptime(16_020), "4 小时 27 分");
        assert_eq!(fmt_uptime(86_400), "1 天 0 小时");
        assert_eq!(fmt_uptime(-5), "0 秒");
    }

    /// 顶栏工具区同时提供「系统状态」和「版本 / 更新记录」两个入口，六项指标一个不少。
    #[test]
    fn top_tools_has_metrics_and_version() {
        assert!(src_has(concat!("wb-top-ver", "")));
        assert!(src_has(concat!("open_update_log", "()")));
        assert!(src_has(concat!("wb-h-metrics-", "btn")));
        assert!(src_has(concat!("aria-controls=\"wb-top-metrics-", "pop\"")));
        assert!(src_has(concat!("class=\"wb-h-metrics-", "pop\"")));
        for label in [
            concat!("运行", "时长"),
            concat!("歌", "曲"),
            concat!("24 小时", "播放"),
            concat!("HTTP ", "p95"),
            concat!("下载", "中"),
            concat!("LX ", "后端"),
        ] {
            assert!(src_has(label), "浮层缺少指标 {label}");
        }
        // 顶栏右侧是浮层定位参照
        assert!(UPLIFT_CSS.contains(concat!(".ty-shell .wb-top-tools", " {")));
    }
}
