//! 设置 · 关于：版本、运行状态、扫描进度。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, ScanState, SettingsResp};
use crate::components::icons::Icon;
use crate::logic::{library, settings as settings_logic};
use crate::state::store;
use crate::views::{ErrLine, Spinner};

#[component]
pub fn About() -> impl IntoView {
    let s = store();
    let resp = RwSignal::new(Option::<SettingsResp>::None);
    let scan = RwSignal::new(Option::<ScanState>::None);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        // 版本信息与扫描状态互不依赖，并发请求。
        let bar = crate::logic::par::Barrier::new(2, move || loading.set(false));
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
            match api::scan_state().await {
                Ok(v) => scan.set(Some(v)),
                Err(e) => err.set(e),
            }
            b.finish();
        });
    });

    let scan_pct = move || {
        scan.get()
            .filter(|s| s.total > 0)
            .map(|s| (s.done as f64 / s.total as f64 * 100.0).min(100.0))
            .unwrap_or(0.0)
    };

    view! {
        <div class="ty-settings ty-about">
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>

            <section class="ty-card">
                <h2>"版本"</h2>
                <div class="ty-row ty-tool-row">
                    <span class="name">"听屿"</span>
                    <span class="dim">
                        {move || resp.get().map(|r| r.version).unwrap_or_default()}
                    </span>
                    <button
                        class="ty-btn ghost small wb-update-open-btn"
                        type="button"
                        title="查看更新记录"
                        on:click=move |_| crate::components::update_modal::open_update_log()
                    >
                        <Icon name="i-history" />
                        "查看更新记录"
                    </button>
                </div>
                <div class="ty-row">
                    <span class="name">"当前用户"</span>
                    <span class="dim">
                        {move || resp.get().map(|r| r.user).unwrap_or_default()}
                    </span>
                </div>
                <div class="ty-row">
                    <span class="name">"数据目录"</span>
                    <span class="dim small">
                        {move || resp.get().map(|r| r.data_dir).unwrap_or_default()}
                    </span>
                </div>
                <div class="ty-row">
                    <span class="name">"FFmpeg"</span>
                    <span class="dim small">
                        {move || resp.get().map(|r| r.ffmpeg).unwrap_or_default()}
                    </span>
                </div>
                <div class="ty-row">
                    <span class="name">"在线源"</span>
                    <span class="dim">
                        {move || {
                            resp.get()
                                .map(|r| {
                                    if r.online.configured {
                                        if r.online.healthy { "已配置 · 正常".to_string() }
                                        else { format!("已配置 · 异常：{}", r.online.error) }
                                    } else {
                                        "未配置".to_string()
                                    }
                                })
                                .unwrap_or_default()
                        }}
                    </span>
                </div>
                <div class="ty-row">
                    <span class="name">"飞牛（fnOS）兼容"</span>
                    <span class="dim">
                        {move || {
                            resp.get()
                                .map(|r| {
                                    if r.fnos_compat_effective {
                                        "已启用 · /music/api/v1/*".to_string()
                                    } else {
                                        "已关闭".to_string()
                                    }
                                })
                                .unwrap_or_default()
                        }}
                    </span>
                </div>
            </section>

            <section class="ty-card">
                <h2>"曲库统计"</h2>
                <div class="ty-stat-row">
                    <div class="ty-stat">
                        <span class="num">
                            {move || resp.get().map(|r| r.stats.tracks).unwrap_or(0)}
                        </span>
                        <span class="lbl">"歌曲"</span>
                    </div>
                    <div class="ty-stat">
                        <span class="num">
                            {move || resp.get().map(|r| r.stats.albums).unwrap_or(0)}
                        </span>
                        <span class="lbl">"专辑"</span>
                    </div>
                    <div class="ty-stat">
                        <span class="num">
                            {move || resp.get().map(|r| r.stats.artists).unwrap_or(0)}
                        </span>
                        <span class="lbl">"歌手"</span>
                    </div>
                    <div class="ty-stat">
                        <span class="num">
                            {move || resp.get().map(|r| r.stats.hidden).unwrap_or(0)}
                        </span>
                        <span class="lbl">"已隐藏"</span>
                    </div>
                </div>
            </section>

            <section class="ty-card">
                <div class="ty-sec-head">
                    <h2>"扫描状态"</h2>
                    <div class="ty-actions">
                        <button class="ty-btn ghost" on:click=move |_| library::rescan(s, false)>
                            <Icon name="i-sparkle" />
                            "增量扫描"
                        </button>
                        <button
                            class="ty-btn ghost"
                            on:click=move |_| {
                                s.confirm(
                                    "全量重扫",
                                    "会丢弃现有扫描结果，把每个根目录从头再读一遍（按文件重新入库）。\
                                     音频文件不会被删除；收藏/歌单按歌曲 ID 关联，重扫后仍指向原歌曲。\
                                     曲库大时可能要几分钟，期间播放不受影响。",
                                    "开始重扫",
                                    true,
                                    move || library::rescan(s, true),
                                );
                            }
                        >
                            <Icon name="i-swap" />
                            "全量重扫"
                        </button>
                        <Show
                            when=move || scan.get().map(|x| x.running).unwrap_or(false)
                            fallback=|| ()
                        >
                            <button
                                class="ty-btn ghost"
                                on:click=move |_| {
                                    spawn_local(async move {
                                        match api::scan_stop().await {
                                            Ok(_) => crate::state::toast("正在停止…"),
                                            Err(e) => crate::state::toast_err(&e),
                                        }
                                    });
                                }
                            >
                                <Icon name="i-close" />
                                "停止"
                            </button>
                        </Show>
                    </div>
                </div>
                <p class="dim">
                    {move || {
                        scan.get()
                            .map(|x| {
                                if x.running {
                                    format!(
                                        "扫描中 {}/{} · 新增 {} · 更新 {} · 移除 {} · 失败 {}",
                                        x.done, x.total, x.added, x.updated, x.removed, x.failed
                                    )
                                } else if x.error.is_empty() {
                                    "空闲".to_string()
                                } else {
                                    format!("上次扫描出错：{}", x.error)
                                }
                            })
                            .unwrap_or_else(|| "空闲".to_string())
                    }}
                </p>
                <Show when=move || scan.get().map(|x| x.running).unwrap_or(false)>
                    <div class="ty-progress">
                        <span style=move || format!("width:{:.0}%", scan_pct())></span>
                    </div>
                </Show>
            </section>

            <section class="ty-card">
                <h2>"快捷键"</h2>
                <div class="ty-kbd-list">
                    <div><kbd>"Space"</kbd><span>"播放 / 暂停"</span></div>
                    <div><kbd>"←"</kbd><span>"后退 5 秒"</span></div>
                    <div><kbd>"→"</kbd><span>"前进 5 秒"</span></div>
                    <div><kbd>"J"</kbd><span>"上一首"</span></div>
                    <div><kbd>"K"</kbd><span>"下一首"</span></div>
                    <div><kbd>"L"</kbd><span>"显示歌词"</span></div>
                    <div><kbd>"Q"</kbd><span>"播放队列"</span></div>
                </div>
            </section>

            <section class="ty-card">
                <h2>"日志与诊断"</h2>
                <div class="ty-actions">
                    <a class="ty-btn ghost" href="#/logs">
                        <Icon name="i-info" />
                        "查看运行日志"
                    </a>
                    <button
                        class="ty-btn ghost"
                        on:click=move |_| {
                            let ok = move || {
                                spawn_local(async move {
                                    match api::downloads_clear(false).await {
                                        Ok(_) => crate::state::toast("已清空下载记录（文件保留）"),
                                        Err(e) => crate::state::toast_err(&e),
                                    }
                                });
                            };
                            s.confirm(
                                "清空下载记录",
                                "只删记录，已下载的文件留在磁盘上。",
                                "清空",
                                true,
                                ok,
                            );
                        }
                    >
                        <Icon name="i-close" />
                        "清空下载记录"
                    </button>
                </div>
                <p class="dim small">"日志里带请求路径与耗时，排查白屏、接口 500 先看这里。"</p>
            </section>

            <section class="ty-card">
                <h2>"项目与文档"</h2>
                <p class="dim small">
                    "听屿 · 自托管音乐库与在线音源聚合，兼容飞牛音乐（fnOS）客户端。"
                </p>
                <div class="ty-actions">
                    <a
                        class="ty-btn ghost"
                        href="https://github.com/ybd156/hear-isle"
                        target="_blank"
                        rel="noopener noreferrer"
                    >
                        <Icon name="i-info" />
                        "GitHub 仓库"
                    </a>
                    <a
                        class="ty-btn ghost"
                        href="https://github.com/ybd156/hear-isle#readme"
                        target="_blank"
                        rel="noopener noreferrer"
                    >
                        <Icon name="i-cloud" />
                        "部署与使用文档"
                    </a>
                    <a
                        class="ty-btn ghost"
                        href="https://github.com/ybd156/hear-isle/issues"
                        target="_blank"
                        rel="noopener noreferrer"
                    >
                        <Icon name="i-share" />
                        "问题反馈"
                    </a>
                    <a
                        class="ty-btn ghost"
                        href="https://github.com/ybd156/hear-isle/blob/main/LICENSE"
                        target="_blank"
                        rel="noopener noreferrer"
                    >
                        <Icon name="i-info" />
                        "许可协议"
                    </a>
                </div>
                <p class="dim small">
                    "代码采用 PolyForm Noncommercial License 1.0.0（非商业用途）；第三方组件许可见仓库 docs/third-party.md。"
                </p>
            </section>
        </div>
    }
}
