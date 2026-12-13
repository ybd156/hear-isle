//! 日志视图：尾部日志 + 自动刷新。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{ErrLine, PageHead, Spinner};

#[component]
pub fn Logs() -> impl IntoView {
    let s = store();
    let lines = RwSignal::new(Vec::<String>::new());
    let path = RwSignal::new(String::new());
    let enabled = RwSignal::new(true);
    let auto = RwSignal::new(false);
    let tail = RwSignal::new(500usize);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    let reload = move || {
        let n = tail.get();
        spawn_local(async move {
            match api::logs(n).await {
                Ok(v) => {
                    enabled.set(v.enabled);
                    path.set(v.path);
                    lines.set(v.lines);
                }
                Err(e) => err.set(e),
            }
            loading.set(false);
        });
    };

    Effect::new(move |_| {
        let _ = s.reload.get();
        loading.set(true);
        reload();
    });

    // 自动刷新：2s 一次，关闭时清掉定时器
    Effect::new(move |_| {
        if !auto.get() {
            return;
        }
        let handle = leptos::leptos_dom::helpers::set_interval_with_handle(
            move || reload(),
            std::time::Duration::from_secs(2),
        );
        on_cleanup(move || {
            if let Ok(h) = handle {
                h.clear();
            }
        });
    });

    let body = move || lines.get().join("\n");

    view! {
        <div class="ty-page">
            <PageHead title="日志" sub="服务端运行日志尾部" />
            <div class="ty-toolbar">
                <label class="ty-check">
                    <input
                        type="checkbox"
                        prop:checked=move || auto.get()
                        on:change=move |ev| auto.set(event_target_checked(&ev))
                    />
                    <span>"自动刷新"</span>
                </label>
                <select
                    class="ty-select"
                    prop:value=move || tail.get().to_string()
                    on:change=move |ev| {
                        if let Ok(n) = event_target_value(&ev).parse::<usize>() {
                            tail.set(n);
                            reload();
                        }
                    }
                >
                    <option value="200">"200 行"</option>
                    <option value="500">"500 行"</option>
                    <option value="2000">"2000 行"</option>
                </select>
                <button class="ty-btn ghost" on:click=move |_| reload()>
                    <Icon name="i-swap" />
                    "刷新"
                </button>
                <span class="dim">{move || path.get()}</span>
            </div>
            <Show when=move || !enabled.get() fallback=|| ()>
                <p class="ty-warn">"服务端未开启日志文件（可用 --log 启动参数开启）。"</p>
            </Show>
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <pre class="ty-logbox">{body}</pre>
        </div>
    }
}
