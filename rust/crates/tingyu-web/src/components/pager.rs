//! 共享分页条：在线搜索/在线歌单详情/资料库/歌单详情/下载记录统一使用。
//!
//! - 默认每页 30 条；可在 10 / 30 / 50 之间切换（切换后回到第 1 页）。
//! - 首页 / 上一页 / 页码窗口（最多 7 个）/ 下一页 / 末页 + 页码输入框（回车或失焦跳转并 clamp）。
//! - 页码与每页条数都由调用方传入信号，分页条只负责改信号，数据切片/请求由页面响应式重算。

use leptos::prelude::*;

use crate::components::icons::Icon;

/// 可选每页条数（产品约定：10 / 30 / 50；设置里遗留的 20/100 也会作为当前项兼容显示）。
pub const PAGE_SIZES: [usize; 3] = [10, 30, 50];

pub fn page_count(total: usize, per: usize) -> usize {
    let per = per.max(1);
    if total == 0 {
        1
    } else {
        (total + per - 1) / per
    }
}

pub fn clamp_page(page: usize, total: usize, per: usize) -> usize {
    page.max(1).min(page_count(total, per))
}

/// 页码窗口：总页数 ≤ 7 全显示；否则尽量让当前页居中，贴近首尾时窗口贴边。
fn page_window(cur: usize, last: usize) -> Vec<usize> {
    const WINDOW: usize = 7;
    let last = last.max(1);
    let c = cur.clamp(1, last);
    let start = if last <= WINDOW || c <= 4 {
        1
    } else if c + 3 >= last {
        last - WINDOW + 1
    } else {
        c - 3
    };
    let end = (start + WINDOW - 1).min(last);
    (start..=end).collect()
}

#[component]
pub fn Pager(
    page: RwSignal<usize>,
    #[prop(into)] total: Signal<usize>,
    /// 每页条数信号：分页条内的 10/30/50 选择器直接改它；页面据此重算切片/重新请求。
    #[prop(into)] per: RwSignal<usize>,
    #[prop(default = "条")] unit: &'static str,
) -> impl IntoView {
    let ps = move || per.get().max(1);
    let pages = move || page_count(total.get(), ps());
    let cur = move || clamp_page(page.get(), total.get(), ps());
    let nums = move || page_window(cur(), pages());

    // 页码输入框：外部翻页/总数变化时同步成当前页；回车或失焦时解析并 clamp 到 1..=pages。
    let jump = RwSignal::new(String::new());
    Effect::new(move |_| {
        jump.set(cur().to_string());
    });
    let commit = move || {
        let last = pages();
        let parsed = jump.get_untracked().trim().parse::<usize>().ok();
        let target = match parsed {
            Some(v) => v.clamp(1, last),
            None => cur(),
        };
        jump.set(target.to_string());
        if target != page.get_untracked() {
            page.set(target);
        }
    };

    view! {
        <nav class="pgbar" aria-label="分页">
            <span class="pg-total">{move || format!("共 {} {}", total.get(), unit)}</span>
            <label class="pg-size">
                <span>"每页"</span>
                <select
                    class="pg-select"
                    aria-label="每页条数"
                    on:change=move |ev| {
                        let v = event_target_value(&ev).trim().parse::<usize>().unwrap_or(0);
                        if PAGE_SIZES.contains(&v) && per.get_untracked() != v {
                            // 切换页容量：先重置到第 1 页，再改 per 触发页面重新切片/请求。
                            page.set(1);
                            per.set(v);
                            crate::prefs::set_page_size(v);
                        }
                    }
                >
                    {move || {
                        let c = ps();
                        let mut opts = PAGE_SIZES.to_vec();
                        if !opts.contains(&c) {
                            opts.push(c);
                            opts.sort_unstable();
                        }
                        opts.into_iter()
                            .map(|n| {
                                view! {
                                    <option value=n.to_string() selected=move || ps() == n>
                                        {format!("{n} 条")}
                                    </option>
                                }
                            })
                            .collect_view()
                    }}
                </select>
            </label>
            <div class="pg-btns">
                <button
                    type="button"
                    class="pg-btn pg-nav"
                    title="首页"
                    aria-label="首页"
                    disabled=move || { cur() <= 1 }
                    on:click=move |_| page.set(1)
                >
                    "首页"
                </button>
                <button
                    type="button"
                    class="pg-btn pg-nav"
                    disabled=move || { cur() <= 1 }
                    on:click=move |_| page.set(cur().saturating_sub(1).max(1))
                >
                    <Icon name="i-arrow-left" />
                    <span>"上一页"</span>
                </button>
                {move || {
                    nums()
                        .into_iter()
                        .map(|n| {
                            view! {
                                <button
                                    type="button"
                                    class="pg-btn"
                                    class:on=move || cur() == n
                                    aria-current=move || if cur() == n { "page" } else { "false" }
                                    on:click=move |_| page.set(n)
                                >
                                    {n.to_string()}
                                </button>
                            }
                        })
                        .collect_view()
                }}
                <button
                    type="button"
                    class="pg-btn pg-nav"
                    disabled=move || { cur() >= pages() }
                    on:click=move |_| page.set((cur() + 1).min(pages()))
                >
                    <span>"下一页"</span>
                    <Icon name="i-arrow-right" />
                </button>
                <button
                    type="button"
                    class="pg-btn pg-nav"
                    title="末页"
                    aria-label="末页"
                    disabled=move || { cur() >= pages() }
                    on:click=move |_| page.set(pages())
                >
                    "末页"
                </button>
            </div>
            <span class="pg-jump">
                <span>"跳至"</span>
                <input
                    class="pg-input"
                    type="text"
                    inputmode="numeric"
                    aria-label="跳转页码"
                    autocomplete="off"
                    prop:value=move || jump.get()
                    on:input=move |ev| jump.set(event_target_value(&ev))
                    on:keydown=move |ev| {
                        if ev.key() == "Enter" {
                            ev.prevent_default();
                            commit();
                        }
                    }
                    on:blur=move |_| commit()
                />
                <span>{move || format!("页 / 共 {} 页", pages())}</span>
            </span>
            <span class="pg-pos">{move || format!("第 {} / {} 页", cur(), pages())}</span>
        </nav>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_count_and_clamp_handle_edges() {
        assert_eq!(page_count(0, 30), 1);
        assert_eq!(page_count(30, 30), 1);
        assert_eq!(page_count(31, 30), 2);
        assert_eq!(page_count(1001, 10), 101);
        assert_eq!(clamp_page(0, 100, 30), 1);
        assert_eq!(clamp_page(99, 100, 30), 4);
        assert_eq!(clamp_page(2, 0, 30), 1);
    }

    #[test]
    fn page_window_stays_within_seven_and_touches_edges() {
        assert_eq!(page_window(1, 3), vec![1, 2, 3]);
        assert_eq!(page_window(1, 10), vec![1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(page_window(5, 10), vec![2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(page_window(10, 10), vec![4, 5, 6, 7, 8, 9, 10]);
        assert_eq!(page_window(50, 101).len(), 7);
        assert_eq!(page_sizes_include_ten_thirty_fifty(), true);
    }

    fn page_sizes_include_ten_thirty_fifty() -> bool {
        PAGE_SIZES == [10, 30, 50]
    }
}
