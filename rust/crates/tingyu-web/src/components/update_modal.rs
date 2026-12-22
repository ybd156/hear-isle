//! 全局「发现更新」弹窗：进入主界面时对比本地已读版本，有新版就展示更新记录。
//!
//! - 数据来自 `GET /api/changelog`（公开接口）：版本号、项目地址、按日期倒序的更新记录。
//! - 「已读版本」记在 localStorage（[`SEEN_VERSION_KEY`]），与接口返回的原始 `version` 比较；
//!   版本没变就不再打扰，用户仍可从「设置 → 关于」手动打开更新记录。
//! - 自动弹出另记一个 sessionStorage 标记（[`SESSION_POPPED_KEY`]）：同一次浏览器会话
//!   （含刷新）只自动弹一次；即使 localStorage 写入失败也不会反复弹。
//! - 接口失败一律静默：不弹 toast、不写已读版本，下次进入再试。

use std::cell::RefCell;

use leptos::prelude::*;
use crate::api::{self, ChangelogEntry, ChangelogResp};
use crate::components::icons::Icon;
use crate::util;

/// localStorage 里记录「已读版本」的键（存接口返回的原始 version 字符串）。
pub const SEEN_VERSION_KEY: &str = "tingyu_seen_version";
/// sessionStorage 里记录「本次会话已经自动弹过更新弹窗」的键。
pub const SESSION_POPPED_KEY: &str = "tingyu_update_popped";

// ---------------------------------------------------------------- 纯函数

/// 展示用版本号：统一加 `v` 前缀，已是 `v` 开头不重复加。
pub fn version_label(version: &str) -> String {
    let v = version.trim();
    if v.is_empty() {
        return String::new();
    }
    if v.starts_with('v') || v.starts_with('V') {
        v.to_string()
    } else {
        format!("v{v}")
    }
}

/// 本地已读版本与当前版本不同（或从未记录）时需要弹窗。
pub fn should_show_update(seen: Option<&str>, current: &str) -> bool {
    let cur = current.trim();
    if cur.is_empty() {
        return false;
    }
    match seen.map(str::trim) {
        Some(s) if !s.is_empty() && s == cur => false,
        _ => true,
    }
}

/// 自动弹出判定：版本有变化（未读）且本次浏览器会话尚未自动弹过。
///
/// - 版本相同（已读）或版本号为空：永不自动弹；
/// - 版本不同但本会话已弹过：不重复弹（即使 localStorage 已读版本没写成功）。
pub fn should_auto_popup(seen: Option<&str>, current: &str, popped_in_session: bool) -> bool {
    !popped_in_session && should_show_update(seen, current)
}

/// 当天修改条数：优先用服务端 `count`，缺失时回退为 `changes.len()`。
pub fn day_count(entry: &ChangelogEntry) -> usize {
    if entry.count > 0 {
        entry.count
    } else {
        entry.changes.len()
    }
}

/// 日期分组标题：`2026-12-21 · 当天 18 项修改`。
pub fn day_title(date: &str, count: usize) -> String {
    format!("{date} · 当天 {count} 项修改")
}

/// 默认只展示最新一天；展开后展示全部。
pub fn visible_entries(entries: &[ChangelogEntry], show_all: bool) -> &[ChangelogEntry] {
    if show_all || entries.len() <= 1 {
        entries
    } else {
        &entries[..1]
    }
}

/// 是否还有更早的日期可展开。
pub fn has_more_days(entries: &[ChangelogEntry]) -> bool {
    entries.len() > 1
}

// ---------------------------------------------------------------- 全局状态

#[derive(Clone, Copy)]
struct UpdateState {
    open: RwSignal<bool>,
    show_all: RwSignal<bool>,
    data: RwSignal<Option<ChangelogResp>>,
    loading: RwSignal<bool>,
    tried: RwSignal<bool>,
}

thread_local! {
    static STATE: RefCell<Option<UpdateState>> = const { RefCell::new(None) };
}

fn state() -> UpdateState {
    STATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(UpdateState {
                open: RwSignal::new(false),
                show_all: RwSignal::new(false),
                data: RwSignal::new(None),
                loading: RwSignal::new(false),
                tried: RwSignal::new(false),
            });
        }
        slot.unwrap()
    })
}

/// 进入主界面时调用一次：拉取更新记录；本地已读版本与当前不同就弹出并记为已读。
/// 失败静默（不写已读、不弹 toast），下次进入再试。
pub fn check_on_start() {
    let st = state();
    if st.tried.get_untracked() || st.loading.get_untracked() {
        return;
    }
    st.tried.set(true);
    st.loading.set(true);
    leptos::task::spawn_local(async move {
        let r = api::changelog().await;
        st.loading.set(false);
        match r {
            Ok(resp) => {
                let seen = util::ls_get(SEEN_VERSION_KEY);
                let popped = util::ss_get(SESSION_POPPED_KEY).as_deref() == Some("1");
                if should_auto_popup(seen.as_deref(), &resp.version, popped) {
                    // 先写会话标记：即便 localStorage 写入失败，本会话也不会反复弹。
                    util::ss_set(SESSION_POPPED_KEY, "1");
                    util::ls_set(SEEN_VERSION_KEY, resp.version.trim());
                    st.data.set(Some(resp));
                    st.show_all.set(false);
                    st.open.set(true);
                } else {
                    st.data.set(Some(resp));
                }
            }
            Err(_) => {
                // 静默失败：允许下次进入主界面时重试。
                st.tried.set(false);
            }
        }
    });
}

/// 手动打开更新记录（关于页按钮）：有缓存直接开；否则请求一次，成功再开，失败静默。
pub fn open_update_log() {
    let st = state();
    if st.data.get_untracked().is_some() {
        st.show_all.set(false);
        st.open.set(true);
        return;
    }
    if st.loading.get_untracked() {
        return;
    }
    st.loading.set(true);
    leptos::task::spawn_local(async move {
        let r = api::changelog().await;
        st.loading.set(false);
        if let Ok(resp) = r {
            st.tried.set(true);
            st.data.set(Some(resp));
            st.show_all.set(false);
            st.open.set(true);
        }
    });
}

/// Esc 分层关闭用：弹窗开着就关掉并返回 true。
pub fn close_if_open() -> bool {
    let st = state();
    if st.open.get_untracked() {
        st.open.set(false);
        true
    } else {
        false
    }
}

// ---------------------------------------------------------------- 组件

#[component]
pub fn UpdateModalHost() -> impl IntoView {
    let st = state();

    // 主界面壳子只在已登录时挂载：挂载即检查一次更新（内部用 get_untracked，不重复触发）。
    Effect::new(move |_| {
        check_on_start();
    });

    let close = move || {
        st.open.set(false);
    };

    let is_open = move || st.open.get() && st.data.get().is_some();

    let body = move || {
        let Some(resp) = st.data.get() else {
            return view! { <div class="wb-update-loading">"正在读取更新记录…"</div> }.into_any();
        };
        let entries = resp.entries.clone();
        let shown = visible_entries(&entries, st.show_all.get());
        let list = shown
            .iter()
            .map(|e| {
                let date = e.date.clone();
                let count = day_count(e);
                let title = day_title(&date, count);
                let changes = e.changes.clone();
                view! {
                    <section class="wb-update-day" title=title>
                        <div class="wb-update-day-head">
                            <span class="wb-update-date">{date}</span>
                            <span class="wb-update-count">{format!("当天 {count} 项修改")}</span>
                        </div>
                        <ul class="wb-update-changes">
                            {changes.into_iter().map(|c| view! { <li>{c}</li> }).collect_view()}
                        </ul>
                    </section>
                }
            })
            .collect_view();
        let empty = entries.is_empty();
        let repo = resp.repo.trim().to_string();
        let version = version_label(&resp.version);
        view! {
            <div class="wb-update-hero">
                <div class="wb-update-ver">
                    <span class="wb-update-ver-tag">"当前版本"</span>
                    <span class="wb-update-ver-num">{version}</span>
                </div>
                {(!repo.is_empty()).then(|| view! {
                    <a
                        class="wb-update-repo"
                        href=repo.clone()
                        target="_blank"
                        rel="noopener noreferrer"
                    >
                        <Icon name="i-share" />
                        "项目地址"
                    </a>
                })}
            </div>
            {if empty {
                view! { <p class="dim small wb-update-empty">"暂无更新记录"</p> }.into_any()
            } else {
                view! { <div class="wb-update-list">{list}</div> }.into_any()
            }}
        }
        .into_any()
    };

    let can_expand = move || {
        st.data
            .get()
            .map(|d| has_more_days(&d.entries))
            .unwrap_or(false)
    };
    let toggle_label = move || {
        let n = st.data.get().map(|d| d.entries.len()).unwrap_or(0);
        if st.show_all.get() {
            "只看最新一天".to_string()
        } else {
            format!("查看全部更新（{n} 天）")
        }
    };

    view! {
        <Show when=is_open>
            <div
                class="modal wb-update-modal"
                role="dialog"
                aria-modal="true"
                aria-labelledby="wb-update-title"
                on:click=move |ev| {
                    // 点遮罩空白处关闭；点卡片内部不关。
                    // 直接比较事件目标与当前监听节点（遮罩本身），无需读取 DOM。
                    let on_backdrop = js_sys::Object::is(
                        ev.target().as_ref().map(|t| t.as_ref()).unwrap_or(&wasm_bindgen::JsValue::NULL),
                        ev.current_target().as_ref().map(|t| t.as_ref()).unwrap_or(&wasm_bindgen::JsValue::NULL),
                    );
                    if on_backdrop {
                        close();
                    }
                }
            >
                <div class="modal-card wb-update-card">
                    <div class="modal-head wb-update-head">
                        <b id="wb-update-title">"发现更新"</b>
                        <button
                            class="icon-btn"
                            type="button"
                            title="关闭"
                            aria-label="关闭更新记录"
                            on:click=move |_| close()
                        >
                            <Icon name="i-close" />
                        </button>
                    </div>
                    <div class="modal-body wb-update-body">{body}</div>
                    <div class="modal-foot wb-update-foot">
                        <Show when=can_expand>
                            <button
                                class="btn ghost wb-update-toggle"
                                type="button"
                                on:click=move |_| st.show_all.update(|v| *v = !*v)
                            >
                                {toggle_label}
                            </button>
                        </Show>
                        <button
                            class="btn primary wb-update-ok"
                            type="button"
                            on:click=move |_| close()
                        >
                            "我知道了"
                        </button>
                    </div>
                </div>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(date: &str, count: usize, changes: &[&str]) -> ChangelogEntry {
        ChangelogEntry {
            date: date.to_string(),
            count,
            changes: changes.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn version_label_adds_single_v_prefix() {
        assert_eq!(version_label("2026.1221.1"), "v2026.1221.1");
        assert_eq!(version_label("v0.2.0"), "v0.2.0");
        assert_eq!(version_label("V1.0"), "V1.0");
        assert_eq!(version_label("  "), "");
        assert_eq!(version_label(" 0.2.0 "), "v0.2.0");
    }

    #[test]
    fn should_show_update_only_when_version_changed() {
        assert!(should_show_update(None, "2026.1221.1"));
        assert!(!should_show_update(Some("2026.1221.1"), "2026.1221.1"));
        assert!(!should_show_update(Some(" 2026.1221.1 "), "2026.1221.1"));
        assert!(should_show_update(Some("2026.1220.1"), "2026.1221.1"));
        assert!(should_show_update(Some(""), "2026.1221.1"));
        // 空版本号不弹（接口异常时不该弹一个空弹窗）
        assert!(!should_show_update(None, ""));
        assert!(!should_show_update(Some("x"), "  "));
    }

    #[test]
    fn auto_popup_respects_version_and_session_marker() {
        // 版本相同：已读，永不自动弹（无论会话是否弹过）
        assert!(!should_auto_popup(Some("2026.1221.1"), "2026.1221.1", false));
        assert!(!should_auto_popup(Some(" 2026.1221.1 "), "2026.1221.1", true));
        // 版本不同且本会话未弹：弹
        assert!(should_auto_popup(Some("2026.1220.1"), "2026.1221.1", false));
        assert!(should_auto_popup(None, "2026.1221.1", false));
        // 版本不同但本会话已弹：不重复弹
        assert!(!should_auto_popup(Some("2026.1220.1"), "2026.1221.1", true));
        assert!(!should_auto_popup(None, "2026.1221.1", true));
        // 空版本号不弹
        assert!(!should_auto_popup(None, "", false));
    }

    #[test]
    fn day_count_prefers_server_count_and_falls_back_to_changes_len() {
        assert_eq!(day_count(&entry("2026-12-21", 5, &["a"])), 5);
        assert_eq!(day_count(&entry("2026-12-21", 0, &["a", "b", "c"])), 3);
        assert_eq!(day_count(&entry("2026-12-21", 0, &[])), 0);
    }

    #[test]
    fn day_title_contains_date_and_count() {
        let t = day_title("2026-12-21", 18);
        assert!(t.contains("2026-12-21"));
        assert!(t.contains("18"));
    }

    #[test]
    fn visible_entries_defaults_to_latest_day_only() {
        let entries = vec![
            entry("2026-12-21", 2, &["a", "b"]),
            entry("2026-12-20", 1, &["c"]),
        ];
        assert_eq!(visible_entries(&entries, false).len(), 1);
        assert_eq!(visible_entries(&entries, false)[0].date, "2026-12-21");
        assert_eq!(visible_entries(&entries, true).len(), 2);
        assert!(has_more_days(&entries));
        let one = vec![entry("2026-12-21", 1, &["a"])];
        assert!(!has_more_days(&one));
        assert_eq!(visible_entries(&one, false).len(), 1);
        assert!(!has_more_days(&[]));
    }

    #[test]
    fn changelog_resp_deserializes_with_defaults() {
        let v = serde_json::json!({
            "version": "2026.1221.1",
            "repo": "https://github.com/ybd156/hear-isle",
            "entries": [
                { "date": "2026-12-21", "count": 2, "changes": ["a", "b"] }
            ]
        });
        let r: ChangelogResp = serde_json::from_value(v).expect("deserialize");
        assert_eq!(r.version, "2026.1221.1");
        assert_eq!(r.entries.len(), 1);
        assert_eq!(r.entries[0].count, 2);
        // 缺字段时用默认值兜底
        let r2: ChangelogResp = serde_json::from_value(serde_json::json!({})).expect("defaults");
        assert!(r2.version.is_empty());
        assert!(r2.entries.is_empty());
    }
}
