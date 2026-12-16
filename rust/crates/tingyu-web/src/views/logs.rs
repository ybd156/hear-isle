//! 日志视图：尾部日志 + 自动刷新。
//!
//! 三态（服务端 t154 起 `/api/logs` 未配置也回 200，字段 `configured`/`enabled`/`items`/`note`）：
//! - `configured=false` → 灰底提示 `note`（默认「未启用文件日志（设 SY_LOG 后重启）」）；
//! - `configured=true && enabled=false` → 灰底提示「日志文件还没产生内容（首次写入后出现）」；
//! - 两者都真 → 正常渲染 `items`。
//! **未配置不是错误**：只出灰底说明，不出红色错误横幅。

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{ErrLine, PageHead, Spinner};

const NOTE_UNCONFIGURED: &str = "未启用文件日志（设 SY_LOG 后重启）";
const NOTE_NOT_BORN: &str = "日志文件还没产生内容（首次写入后出现）";

#[component]
pub fn Logs() -> impl IntoView {
    let s = store();
    let lines = RwSignal::new(Vec::<String>::new());
    let path = RwSignal::new(String::new());
    let enabled = RwSignal::new(true);
    let configured = RwSignal::new(true);
    let note = RwSignal::new(String::new());
    let auto = RwSignal::new(false);
    let tail = RwSignal::new(500usize);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);

    let reload = move || {
        let n = tail.get();
        spawn_local(async move {
            match api::logs(n).await {
                Ok(v) => {
                    configured.set(v.configured);
                    enabled.set(v.enabled);
                    path.set(v.path);
                    note.set(v.note);
                    // 新字段 `items` 与旧字段 `lines` 同源；老服务端只给 `lines`。
                    lines.set(if !v.items.is_empty() { v.items } else { v.lines });
                    err.set(String::new());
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

    let notice = move || {
        if !configured.get() {
            let n = note.get();
            if n.is_empty() {
                NOTE_UNCONFIGURED.to_string()
            } else {
                n
            }
        } else if !enabled.get() {
            NOTE_NOT_BORN.to_string()
        } else {
            String::new()
        }
    };
    let has_logs = move || configured.get() && enabled.get();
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
            <Show when=move || !notice().is_empty() fallback=|| ()>
                <p class="ty-loginfo" role="status">{move || notice()}</p>
            </Show>
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            <Show when=has_logs fallback=|| ()>
                <pre class="ty-logbox">{body}</pre>
            </Show>
        </div>
    }
}
