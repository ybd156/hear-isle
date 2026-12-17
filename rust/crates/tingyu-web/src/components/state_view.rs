//! 五态视图：加载 / 就绪 / 空 / 错误 / 离线。
//!
//! 铁律（t109）：`ViewState` 是**互斥枚举**，一屏只能渲染一个分支。
//! 「出错」与「没有内容」永远不可能同时出现 —— 判定全部收在 `derive_state()` 一处，
//! 调用方只负责给信号与重试回调，不再各自写 `Show` 分支（那正是 t105 审计里
//! 「同屏既有网络错误又写没有曲目」的成因）。
//!
//! 组件本身**不 fetch**：`retry` 由调用方决定（重扫 / 重拉 / 重搜）。

use leptos::prelude::*;

use crate::components::icons::Icon;

#[derive(Clone)]
pub enum ViewState {
    Loading,
    Ready,
    Empty {
        text: String,
        hint: Option<String>,
    },
    Error {
        message: String,
        retry: Callback<()>,
    },
    Offline {
        retry: Callback<()>,
    },
}

impl ViewState {
    /// 内容区是否该渲染真实数据 —— 只有 Ready 为真。
    pub fn is_ready(&self) -> bool {
        matches!(self, ViewState::Ready)
    }
}

/// 把一条错误串变成错误/离线分支（分类口径统一在 `util::classify_error`）。
pub fn from_error(msg: String, retry: Callback<()>) -> ViewState {
    if crate::util::classify_error(&msg).is_offline() {
        ViewState::Offline { retry }
    } else {
        ViewState::Error { message: msg, retry }
    }
}

/// 唯一判定入口：加载优先 → 错误/离线 → 空/就绪。
///
/// 错误串走 `util::classify_error()` 分流：连不上（Failed to fetch / NetworkError）
/// 给「网络不可用」文案，HTTP 4xx/5xx 给服务端 message，两者都带重试。
pub fn derive_state(
    loading: RwSignal<bool>,
    err: RwSignal<String>,
    count: Signal<usize>,
    empty_text: &'static str,
    retry: Callback<()>,
) -> Signal<ViewState> {
    Signal::derive(move || {
        if loading.get() {
            return ViewState::Loading;
        }
        let e = err.get();
        if !e.is_empty() {
            return from_error(e, retry);
        }
        if count.get() == 0 {
            ViewState::Empty {
                text: empty_text.to_string(),
                hint: None,
            }
        } else {
            ViewState::Ready
        }
    })
}

/// 骨架行复用 t104 的 `.ph` 扫光块（用内联高度对齐真实行高，不新增 CSS）。
#[component]
pub fn StateView(
    #[prop(into)] state: Signal<ViewState>,
    #[prop(default = 8)] rows: usize,
) -> impl IntoView {
    view! {
        {move || match state.get() {
            ViewState::Ready => ().into_any(),
            ViewState::Loading => view! {
                <div class="sk-list wb-m-skel" aria-busy="true" aria-live="polite">
                    {(0..rows)
                        .map(|_| view! { <div class="ph" style="height:var(--row-h);margin-bottom:8px"></div> })
                        .collect_view()}
                </div>
            }
                .into_any(),
            ViewState::Empty { text, hint } => view! {
                <div class="empty wb-m-state">
                    <p class="hint">{text}</p>
                    {hint.map(|h| view! { <p class="dim small">{h}</p> })}
                </div>
            }
                .into_any(),
            ViewState::Error { message, retry } => view! {
                <div class="empty state-view wb-m-state" role="alert">
                    <p class="ty-err">{message}</p>
                    <button class="ty-btn" on:click=move |_| retry.run(())>
                        <Icon name="i-swap" />
                        "重试"
                    </button>
                </div>
            }
                .into_any(),
            ViewState::Offline { retry } => view! {
                <div class="empty state-view wb-m-state" role="alert">
                    <p class="hint">"网络不可用，检查连接后重试"</p>
                    <button class="ty-btn" on:click=move |_| retry.run(())>
                        <Icon name="i-cloud" />
                        "重试"
                    </button>
                </div>
            }
                .into_any(),
        }}
    }
}
