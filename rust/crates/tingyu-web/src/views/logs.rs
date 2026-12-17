//! 日志视图：尾部日志 + 自动刷新。
//!
//! 三态（服务端 t154 起 `/api/logs` 未配置也回 200，字段 `configured`/`enabled`/`items`/`note`）：
//! - `configured=false` → 灰底提示 `note`（默认「未启用文件日志（设 SY_LOG 后重启）」）；
//! - `configured=true && enabled=false` → 灰底提示「日志文件还没产生内容（首次写入后出现）」；
//! - 两者都真 → 正常渲染 `items`。
//! **未配置不是错误**：只出灰底说明，不出红色错误横幅。
//!
//! t170（用户投诉「日志页空」）修了四处：
//! 1. **只要服务端给了行就渲染**，不再要求 `configured && enabled` 同时为真 ——
//!    服务端的这两个标志是「有没有配日志文件 / 能不能读到」的说明，不是内容的门槛；
//!    标志与内容打架时（真机出现过 enabled=false 但 items 有 200 行）按内容显示。
//! 2. **剥掉 ANSI 转义序列**再显示：`slog` 彩色输出里的 `\x1b[32m` 之类在 `<pre>`
//!    里会变成一串乱码方块，看起来像「日志坏了」。
//! 3. 默认勾选「自动刷新」，切行数/刷新/自动刷新都走同一条 `reload`。
//! 4. 每次刷新后**滚动到底部**（看日志只看最新几行）。
//! 请求失败时把服务端原话显示在红色横幅里，并在日志框位置给一句「读取失败」，
//! 不再是一块什么都没有的空白页。

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::components::icons::Icon;
use crate::state::store;
use crate::views::{ErrLine, PageHead, Spinner};

const NOTE_UNCONFIGURED: &str = "未启用文件日志（设 SY_LOG 后重启）";
const NOTE_NOT_BORN: &str = "日志文件还没产生内容（首次写入后出现）";

/// 去掉 ANSI 转义序列与控制字符。
///
/// 只处理日志里真实会出现的两类：CSI（`ESC [ … 终止字节`，颜色/光标）与
/// 单独出现的 ESC；其余不可见控制字符（除 `\t`）一并丢掉，避免 `<pre>` 里
/// 出现方块。`\r` 也丢掉：服务端按行切好之后它只会把行尾弄脏。
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\x1b' => match it.peek() {
                // CSI：ESC [ 参数字节 中间字节 终止字节(0x40..=0x7e)
                Some('[') => {
                    it.next();
                    while let Some(&n) = it.peek() {
                        it.next();
                        if ('\x40'..='\x7e').contains(&n) {
                            break;
                        }
                    }
                }
                // OSC：ESC ] … BEL 或 ESC \
                Some(']') => {
                    it.next();
                    while let Some(&n) = it.peek() {
                        it.next();
                        if n == '\x07' {
                            break;
                        }
                        if n == '\\' {
                            break;
                        }
                    }
                }
                // 其它两字节序列：ESC + 一个字符
                Some(_) => {
                    it.next();
                }
                None => {}
            },
            '\r' => {}
            '\t' => out.push('\t'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[component]
pub fn Logs() -> impl IntoView {
    let s = store();
    let lines = RwSignal::new(Vec::<String>::new());
    let path = RwSignal::new(String::new());
    let enabled = RwSignal::new(true);
    let configured = RwSignal::new(true);
    let note = RwSignal::new(String::new());
    // t170：默认开启自动刷新（用户打开日志页就是想看实时输出）。
    let auto = RwSignal::new(true);
    let tail = RwSignal::new(500usize);
    let err = RwSignal::new(String::new());
    let loading = RwSignal::new(true);
    let box_ref = NodeRef::<html::Pre>::new();

    let scroll_to_end = move || {
        if let Some(el) = box_ref.get() {
            // 先滚到最底：scrollHeight 在换行重排后才是最终值，这里用
            // scroll_top = scroll_height 的写法避免依赖 viewport 高度。
            el.set_scroll_top(el.scroll_height());
        }
    };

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
                    let raw = if !v.items.is_empty() { v.items } else { v.lines };
                    // 逐行剥 ANSI：日志里的颜色码不该出现在网页上。
                    let cleaned: Vec<String> = raw.iter().map(|l| strip_ansi(l)).collect();
                    lines.set(cleaned);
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

    // 内容变化后滚到底（首次渲染、自动刷新、手动刷新都覆盖）。
    Effect::new(move |_| {
        let _ = lines.get();
        scroll_to_end();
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
    let row_count = move || lines.get().len();
    let body = move || lines.get().join("\n");
    // t170：有没有内容只看行数。服务端标志（configured/enabled）可能滞后，
    // 拿它当渲染门槛会让「明明有日志」的页面一片空白 —— 用户投诉的就是这个。
    let has_rows = move || !lines.get().is_empty();
    let empty_hint = move || {
        if !has_rows() && err.get().is_empty() && !loading.get() {
            "（没有可显示的日志行）"
        } else {
            ""
        }
    };

    view! {
        <div class="ty-page wb-m-logs">
            <PageHead title="日志" sub="服务端运行日志尾部" />
            <div class="ty-toolbar wb-m-logs-bar">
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
                <span class="dim wb-m-logs-path" title=move || path.get()>
                    {move || path.get()}
                </span>
                <span class="dim small wb-m-logs-count">
                    {move || format!("{} 行", row_count())}
                </span>
            </div>
            <Show when=move || !notice().is_empty() fallback=|| ()>
                <p class="ty-loginfo" role="status">{move || notice()}</p>
            </Show>
            <ErrLine err=err />
            <Show when=move || loading.get() fallback=|| ()>
                <Spinner />
            </Show>
            // 渲染门槛只看「有没有行」：有内容就必须看得见。
            <Show
                when=has_rows
                fallback=move || view! { <p class="dim small">{empty_hint}</p> }
            >
                <pre class="ty-logbox wb-m-logbox" node_ref=box_ref>{body}</pre>
            </Show>
        </div>
    }
}
