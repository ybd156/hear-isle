//! 设置 · 网络：监听地址、访问入口、开机自启、依赖工具。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::{self, AutostartState, ListenState, NetInfo, ToolsResp};
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{ErrLine, Spinner};

#[component]
pub fn Network() -> impl IntoView {
    let s = store();
    let net = RwSignal::new(Option::<NetInfo>::None);
    let listen = RwSignal::new(Option::<ListenState>::None);
    let auto = RwSignal::new(Option::<AutostartState>::None);
    let tools = RwSignal::new(Option::<ToolsResp>::None);
    let addr = RwSignal::new(String::new());
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    let reload = move || {
        // 网卡 / 监听地址 / 开机自启 / 依赖工具互不依赖，并发请求（原来串行 4 次）。
        let bar = crate::logic::par::Barrier::new(4, move || loading.set(false));
        let b = bar.clone();
        spawn_local(async move {
            match api::net().await {
                Ok(v) => net.set(Some(v)),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        spawn_local(async move {
            match api::net_listen().await {
                Ok(v) => {
                    addr.set(v.saved.addr.clone());
                    listen.set(Some(v));
                }
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        spawn_local(async move {
            match api::autostart().await {
                Ok(v) => auto.set(Some(v)),
                Err(e) => err.set(e),
            }
            b.finish();
        });
        let b = bar.clone();
        spawn_local(async move {
            match api::tools().await {
                Ok(v) => tools.set(Some(v)),
                Err(e) => err.set(e),
            }
            b.finish();
        });
    };

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        reload();
    });

    // 安装进行中时每 1.5s 拉一次 /api/tools，直到 ffmpeg/node 都不再 installing。
    // `watching` 保证同一时刻只有一个轮询任务（tools 每次更新都会触发 Effect）。
    let watching = RwSignal::new(false);
    Effect::new(move |_| {
        let busy = tools
            .get()
            .map(|t| t.ffmpeg.installing || t.node.installing)
            .unwrap_or(false);
        if busy && !watching.get_untracked() {
            watching.set(true);
            spawn_local(async move {
                let mut fails: u32 = 0;
                loop {
                    // 网络抖动时退避重试，避免安装状态永远停在“安装中…”。
                    let wait = if fails == 0 {
                        1500
                    } else {
                        (1500u32 << fails.min(3)).min(12_000)
                    };
                    gloo_timers::future::TimeoutFuture::new(wait).await;
                    match api::tools().await {
                        Ok(v) => {
                            fails = 0;
                            let still = v.ffmpeg.installing || v.node.installing;
                            tools.set(Some(v));
                            if !still {
                                break;
                            }
                        }
                        Err(_) => {
                            fails = fails.saturating_add(1);
                        }
                    }
                }
                watching.set(false);
            });
        }
    });

    let urls = move || {
        net.get()
            .map(|n| {
                n.urls
                    .into_iter()
                    .map(|u| {
                        let url = u.url.clone();
                        let label = format!("{} · {}", u.iface, u.ip);
                        view! {
                            <div class="ty-row">
                                <a class="name" href=url.clone() target="_blank">
                                    {url.clone()}
                                </a>
                                <span class="dim">{label}</span>
                                <div class="ty-actions">
                                    <button
                                        class="icon-btn"
                                        title="复制"
                                        on:click=move |_| crate::util::copy_text(&url)
                                    >
                                        <Icon name="i-share" />
                                    </button>
                                </div>
                            </div>
                        }
                    })
                    .collect_view()
            })
            .unwrap_or_default()
    };

    let tool_row = move |label: &'static str, t: Option<api::ToolInfo>, install_node: bool| {
        let Some(t) = t else {
            return view! { <div class="ty-row"><span class="name">{label}</span></div> }.into_any();
        };
        let ok = t.installed;
        let optional = t.optional;
        let installing = t.installing;
        let error = t.error.clone();
        let path = if t.path.is_empty() { t.note.clone() } else { t.path.clone() };
        let version = t.version.clone();
        let status = if installing {
            view! { <span class="tag">"安装中…"</span> }.into_any()
        } else if ok {
            view! { <span class="tag ok">"已安装"</span> }.into_any()
        } else if optional {
            view! { <span class="tag">"可选"</span> }.into_any()
        } else {
            view! { <span class="tag bad">"未安装"</span> }.into_any()
        };
        let action = if install_node {
            view! {
                <div class="ty-actions">
                    <button
                        class="ty-btn ghost small"
                        disabled=move || installing
                        on:click=move |_| {
                            if installing {
                                return;
                            }
                            tools.update(|t| {
                                if let Some(t) = t {
                                    t.node.installing = true;
                                    t.node.error.clear();
                                }
                            });
                            spawn_local(async move {
                                match api::tools_install_node().await {
                                    Ok(_) => crate::state::toast("正在后台安装 Node.js…"),
                                    Err(e) => {
                                        tools.update(|t| {
                                            if let Some(t) = t {
                                                t.node.installing = false;
                                            }
                                        });
                                        crate::state::toast_err(&e);
                                    }
                                }
                            });
                        }
                    >
                        <Icon name="i-download" />
                        {if installing {
                            "安装中…"
                        } else if ok {
                            "重新安装"
                        } else {
                            "安装"
                        }}
                    </button>
                </div>
            }
            .into_any()
        } else {
            ().into_any()
        };
        view! {
            <div class="ty-row ty-tool-row">
                <span class="name">{label}</span>
                {status}
                <span class="dim">{version}</span>
                <span class="dim small">{path}</span>
                {action}
                {(!error.is_empty()).then(|| view! { <span class="ty-tool-err">{error}</span> })}
            </div>
        }
        .into_any()
    };

    view! {
        <div class="ty-settings">
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>

            <section class="ty-card">
                <h2>"服务监听"</h2>
                <p class="dim small">
                    {move || {
                        net.get()
                            .map(|n| format!("当前监听 {}:{}", n.http_addr, n.http_port))
                            .unwrap_or_default()
                    }}
                </p>
                <div class="ty-field">
                    <label for="st-network-listen">"监听地址"</label>
                    <input
                        id="st-network-listen"
                        type="text"
                        placeholder="0.0.0.0:8080"
                        aria-invalid=move || if crate::views::settings::bad(s, "netListen") { "true" } else { "false" }
                        prop:value=move || addr.get()
                        on:input=move |ev| addr.set(event_target_value(&ev))
                    />
                    <crate::views::settings::FieldErr key="netListen" />
                    <p class="hint">"格式 `主机:端口`，例如 `0.0.0.0:8080`。改完要重启服务才生效。"</p>
                </div>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            let a = addr.get();
                            spawn_local(async move {
                                match api::set_net_listen(&a).await {
                                    Ok(_) => {
                                        s.settings_err.set(None);
                                        crate::state::toast("监听地址已保存，重启服务后生效");
                                    }
                                    Err(e) => {
                                        // 失败要看得见：字段内联 + 原话 toast，两处同一句话。
                                        s.settings_err.set(Some(("netListen".to_string(), e.clone())));
                                        crate::state::toast_err(&e);
                                    }
                                }
                            });
                            s.reload.update(|n| *n += 1);
                        }
                    >
                        <Icon name="i-check" />
                        "保存"
                    </button>
                    <Show
                        when=move || {
                            listen
                                .get()
                                .map(|l| l.running.addr != l.saved.addr)
                                .unwrap_or(false)
                        }
                        fallback=|| ()
                    >
                        <span class="ty-warn">"保存后需重启服务生效"</span>
                    </Show>
                    <button
                        class="ty-btn ghost"
                        on:click=move |_| {
                            s.confirm(
                                "重启服务",
                                "重启期间正在播放的会话会短暂中断。",
                                "重启",
                                true,
                                move || {
                                    spawn_local(async move {
                                        match api::restart().await {
                                            Ok(_) => crate::state::toast("服务正在重启…"),
                                            Err(e) => crate::state::toast_err(&e),
                                        }
                                    });
                                },
                            );
                        }
                    >
                        <Icon name="i-swap" />
                        "重启服务"
                    </button>
                </div>
            </section>

            <section class="ty-card">
                <h2>"访问入口"</h2>
                <div class="ty-list">{urls}</div>
            </section>

            <section class="ty-card">
                <h2>"开机自启"</h2>
                <div class="ty-field">
                    <label for="st-network-1">"随系统启动"</label>
                    <input id="st-network-1"
                        type="checkbox"
                        prop:checked=move || auto.get().map(|a| a.enabled).unwrap_or(false)
                        disabled=move || !auto.get().map(|a| a.supported).unwrap_or(false)
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            spawn_local(async move {
                                match api::set_autostart(on).await {
                                    Ok(_) => crate::state::toast("已更新"),
                                    Err(e) => crate::state::toast_err(&e),
                                }
                            });
                        }
                    />
                </div>
                <p class="dim small">
                    {move || auto.get().map(|a| a.note).unwrap_or_default()}
                </p>
                <p class="dim small">
                    {move || auto.get().map(|a| a.path).unwrap_or_default()}
                </p>
            </section>

            <section class="ty-card">
                <div class="ty-sec-head">
                    <h2>"依赖工具"</h2>
                    <button
                        class="ty-btn ghost"
                        disabled=move || tools.get().map(|t| t.ffmpeg.installing).unwrap_or(false)
                        on:click=move |_| {
                            tools.update(|t| {
                                if let Some(t) = t {
                                    t.ffmpeg.installing = true;
                                    t.ffmpeg.error.clear();
                                }
                            });
                            spawn_local(async move {
                                match api::tools_install().await {
                                    Ok(_) => crate::state::toast("正在后台安装…"),
                                    Err(e) => {
                                        tools.update(|t| {
                                            if let Some(t) = t {
                                                t.ffmpeg.installing = false;
                                            }
                                        });
                                        crate::state::toast_err(&e);
                                    }
                                }
                            });
                        }
                    >
                        <Icon name="i-download" />
                        {move || {
                            if tools.get().map(|t| t.ffmpeg.installing).unwrap_or(false) {
                                "FFmpeg 安装中…"
                            } else {
                                "一键安装"
                            }
                        }}
                    </button>
                </div>
                <div class="ty-list">
                    {move || tool_row("FFmpeg", tools.get().map(|t| t.ffmpeg), false)}
                    {move || tool_row("Node.js", tools.get().map(|t| t.node), true)}
                </div>
            </section>

            <SelfCheck />
        </div>
    }
}

/// 一键自检：逐个探一遍关键接口，只报「通 / 不通 + 原始错误」。
#[derive(Clone, PartialEq)]
struct CheckRow {
    name: &'static str,
    ok: bool,
    detail: String,
}

#[component]
fn SelfCheck() -> impl IntoView {
    let rows = RwSignal::new(Vec::<CheckRow>::new());
    let busy = RwSignal::new(false);

    let run = move |_| {
        busy.set(true);
        spawn_local(async move {
            let probes: [(&'static str, &'static str); 6] = [
                ("服务与曲库", "/api/net"),
                ("登录态", "/api/auth/me"),
                ("监听地址", "/api/net/listen"),
                ("开机自启", "/api/autostart"),
                ("依赖工具", "/api/tools"),
                ("在线源", "/api/online/health"),
            ];
            let mut out = Vec::with_capacity(probes.len());
            for (name, path) in probes {
                match api::get_any::<serde_json::Value>(path).await {
                    Ok(_) => out.push(CheckRow {
                        name,
                        ok: true,
                        detail: "正常".into(),
                    }),
                    Err(e) => out.push(CheckRow {
                        name,
                        ok: false,
                        detail: e,
                    }),
                }
            }
            rows.set(out);
            busy.set(false);
        });
    };

    view! {
        <section class="ty-card">
            <div class="ty-sec-head">
                <h2>"一键自检"</h2>
                <button class="ty-btn ghost" on:click=run disabled=move || busy.get()>
                    <Icon name="i-check" />
                    {move || if busy.get() { "检查中…" } else { "开始检查" }}
                </button>
            </div>
            <div class="ty-list">
                {move || {
                    rows.get()
                        .into_iter()
                        .map(|r| {
                            view! {
                                <div class="ty-row">
                                    <span class="name">{r.name}</span>
                                    <span class=if r.ok { "tag ok" } else { "tag bad" }>
                                        {if r.ok { "通过" } else { "异常" }}
                                    </span>
                                    <span class="dim small">{r.detail}</span>
                                </div>
                            }
                        })
                        .collect_view()
                }}
            </div>
        </section>
    }
}
