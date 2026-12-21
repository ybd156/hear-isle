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
///
/// 加载中但**已有内容**（`count > 0`）时不退回 `Loading`：那是刷新（`s.reload` 代次
/// 变化）/ 换排序 / 重拉，旧内容还在。详情页的骨架与 `<Show when=has_detail>` 是
/// 各自独立渲染的，此时若给 `Loading` 会出现「骨架 + 旧内容」叠着把页面撑高一倍、
/// 数据到了再缩回；列表页则会被压成 8 行骨架再长回来。保留旧内容、数据到了原地
/// 替换；只有还没有任何内容的首次加载才画骨架（第 4 批反馈：加载时页面上下跳）。
pub fn derive_state(
    loading: RwSignal<bool>,
    err: RwSignal<String>,
    count: Signal<usize>,
    empty_text: &'static str,
    retry: Callback<()>,
) -> Signal<ViewState> {
    Signal::derive(move || {
        if loading.get() {
            return loading_state(count.get() > 0);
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

/// 加载中的分支：只有还没有任何内容（`has_content == false`）才给骨架；
/// 已有内容时保持 `Ready`（原地刷新，不回骨架）。见 [`derive_state`] 的说明。
pub(crate) fn loading_state(has_content: bool) -> ViewState {
    if has_content {
        ViewState::Ready
    } else {
        ViewState::Loading
    }
}

/// 加载态骨架的形态。
///
/// 第 4 批反馈：「歌单详情等页面加载解析时先空白像被拉下来，然后又拉上去」。
/// 根因是加载态只画了 `rows` 行 36px 的纯横条（且每行多出 8px 下边距），
/// 数据到达时整块换成「168px 封面 hero + 曲目表」——整页被撑高一大截，
/// 再叠加 `page-enter` / `row-enter` 的 translateY，看起来就是整页上下弹。
///
/// 所以骨架不再只有一种形态：详情页用与真实内容同构的 [`DetailSkeleton`]
/// （同一对 flex 子节点：`header.wb-l-hero` + `div.tracks-wrap`），尺寸/间距/
/// 行高全部复用真实样式，换真实内容时头部与表格位置不动；列表页仍用行骨架。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SkeletonKind {
    /// 列表页：`rows` 行等宽扫光条（`components/state_view.rs` 默认）。
    #[default]
    Rows,
    /// 详情页（歌单 / 专辑 / 歌手）：hero + 曲目表同构骨架。
    Detail,
}

/// 详情页加载骨架：结构、尺寸与真实内容一致。
///
/// - 两个根节点直接作为 `.ty-page`（flex column + gap）的子项，与数据到达后的
///   `<header class="wb-l-hero">` / `<div class="tracks-wrap wb-l-tracks">` 是同一对
///   兄弟节点，间距、168px 封面、文案行高、操作按钮高度、表头 32px、曲目行
///   `var(--row-h)` 全部复用真实 CSS，不另写一套尺寸。
/// - 因此骨架 → 真实内容时，头部与表格起点高度不变，页面不会被撑高再弹回。
/// - 扫光用既有 `.ph` 块（`ios.css`），不引入新的动效。
#[component]
pub fn DetailSkeleton(#[prop(default = 8)] rows: usize) -> impl IntoView {
    view! {
        <header class="wb-l-hero wb-l-hero-skel" role="status" aria-busy="true" aria-label="加载中">
            <div class="wb-l-hero-cover">
                <div class="ph wb-l-skel-cover"></div>
            </div>
            <div class="wb-l-hero-body">
                <div class="ph wb-l-skel-line wb-l-skel-eyebrow"></div>
                <div class="ph wb-l-skel-line wb-l-skel-title"></div>
                <div class="ph wb-l-skel-line wb-l-skel-meta"></div>
                <div class="wb-l-hero-actions">
                    <div class="ph wb-l-skel-btn"></div>
                    <div class="ph wb-l-skel-btn wb-l-skel-btn-ghost"></div>
                </div>
            </div>
        </header>
        <div class="tracks-wrap wb-l-tracks wb-l-tracks-skel" aria-hidden="true">
            <div class="wb-l-skel-thead"></div>
            {(0..rows)
                .map(|_| {
                    view! {
                        <div class="wb-l-skel-row">
                            <span class="ph wb-l-skel-cell wb-l-skel-idx"></span>
                            <span class="ph wb-l-skel-cell wb-l-skel-titlecell"></span>
                            <span class="ph wb-l-skel-cell wb-l-skel-artist"></span>
                            <span class="ph wb-l-skel-cell wb-l-skel-dur"></span>
                        </div>
                    }
                })
                .collect_view()}
        </div>
    }
}

/// 骨架行复用 t104 的 `.ph` 扫光块（用内联高度对齐真实行高，不新增 CSS）。
///
/// `skeleton` 决定 Loading 分支画哪种骨架：列表页默认 `Rows`，详情页传
/// `SkeletonKind::Detail`（见 [`DetailSkeleton`]）。
#[component]
pub fn StateView(
    #[prop(into)] state: Signal<ViewState>,
    #[prop(default = 8)] rows: usize,
    #[prop(default = SkeletonKind::Rows)] skeleton: SkeletonKind,
) -> impl IntoView {
    view! {
        {move || match state.get() {
            ViewState::Ready => ().into_any(),
            ViewState::Loading => match skeleton {
                SkeletonKind::Detail => view! { <DetailSkeleton rows=rows /> }.into_any(),
                SkeletonKind::Rows => view! {
                    <div class="sk-list wb-m-skel" aria-busy="true" aria-live="polite">
                        {(0..rows)
                            .map(|_| view! { <div class="ph" style="height:var(--row-h);margin-bottom:8px"></div> })
                            .collect_view()}
                    </div>
                }
                    .into_any(),
            },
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

#[cfg(test)]
mod tests {
    use super::{loading_state, ViewState};

    /// 第 4 批反馈（加载解析时页面上下跳）：刷新 / 换排序 / 重拉时 `loading = true`
    /// 但已有内容，必须保持 Ready（旧内容原地替换）；只有首次加载（无内容）才给骨架。
    #[test]
    fn loading_with_existing_content_keeps_content_visible() {
        assert!(matches!(loading_state(true), ViewState::Ready));
        assert!(matches!(loading_state(false), ViewState::Loading));
    }

    /// 取 `@keyframes <name> { … }` 的完整花括号体（按深度配对，不依赖换行风格）。
    fn keyframe_block(css: &'static str, name: &str) -> &'static str {
        let head = format!("@keyframes {name}");
        let start = css
            .find(&head)
            .unwrap_or_else(|| panic!("ios.css 缺少 {head}"));
        let bytes = css.as_bytes();
        let mut i = start + head.len();
        while i < bytes.len() && bytes[i] != b'{' {
            i += 1;
        }
        let body_start = i + 1;
        let mut depth = 1usize;
        i = body_start;
        while i < bytes.len() && depth > 0 {
            match bytes[i] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            i += 1;
        }
        assert_eq!(depth, 0, "@keyframes {name} 花括号未闭合");
        &css[body_start..i - 1]
    }

    /// 整页 / 表格行入场只做透明度淡入，不得再带 translateY —— 整块上移会把
    /// 正在加载的页面整体拽一下（反馈里的「先被拉下来又拉上去」）。
    #[test]
    fn page_and_row_enter_fade_without_translate() {
        let css = include_str!("../../assets/css/ios.css");
        for name in ["page-enter", "row-enter"] {
            let block = keyframe_block(css, name);
            assert!(
                !block.contains("translate"),
                "@keyframes {name} 不得再含 translate：入场位移会让加载中的页面上下跳"
            );
            assert!(
                block.contains("opacity"),
                "@keyframes {name} 应保留透明度淡入"
            );
        }
    }

    /// 滚动条出现/消失不应改变内容宽度（否则整页横向抖一下再回弹）。
    #[test]
    fn main_scroll_container_reserves_scrollbar_gutter() {
        for css in [
            include_str!("../../assets/css/app.css"),
            include_str!("../../assets/css/workbench.css"),
        ] {
            assert!(
                css.contains("scrollbar-gutter: stable"),
                ".ty-main 需要 scrollbar-gutter: stable 以稳定滚动条槽宽"
            );
        }
    }

    /// 详情页骨架与真实 hero / 曲目表共用同一组尺寸类，防止两侧高度漂移。
    #[test]
    fn detail_skeleton_shares_real_layout_metrics() {
        let css = include_str!("../../assets/css/wb-library.css");
        for sel in [
            ".wb-l-hero-skel",
            ".wb-l-skel-thead",
            ".wb-l-skel-row",
            "height: var(--row-h)",
            "height: 32px",
        ] {
            assert!(css.contains(sel), "wb-library.css 缺少详情骨架规则：{sel}");
        }
    }
}
