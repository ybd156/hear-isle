//! 登录页。
//!
//! 版式（见 `assets/css/ios.css` 的「t150 登录页两栏」段）：
//! - ≥900px：左右两栏，左 44% 品牌区（纯 CSS 冷色光斑 + 卖点，`aria-hidden`），右 56% 表单区；
//! - <900px：左栏 `display:none`，只留单列表单（卡片内补一个品牌小标题）；
//! - 错误**必须**在表单内可见（`role="alert"`），不依赖被壳层挡住的 toast。

use leptos::prelude::*;

use crate::components::icons::{BrandDot, Icon};
use crate::logic::account;
use crate::state::store;
use crate::theme;

#[component]
pub fn Login() -> impl IntoView {
    let s = store();
    let user = RwSignal::new(String::new());
    let pw = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    // 与侧栏同一处理：主题按钮要能读出当前值（读屏用 aria-label）
    let theme_label = RwSignal::new(theme::label());

    // 深链：进登录页前记住原本要去的路由，登录成功后回跳（见 util::take_login_target）。
    crate::util::remember_login_target();

    // 失败时把按钮放开（成功会整页切走，无需处理）。
    Effect::new(move |_| {
        if s.login_err.get().is_some() {
            busy.set(false);
        }
    });

    let submit = move || {
        let u = user.get();
        let p = pw.get();
        if u.trim().is_empty() || p.is_empty() {
            s.login_err.set(Some("请输入用户名和密码".into()));
            return;
        }
        s.login_err.set(None);
        busy.set(true);
        account::login(s, u.trim().to_string(), p);
    };

    view! {
        <div class="ty-login">
            <aside class="ty-login-art" aria-hidden="true">
                <div class="ty-login-art-glow"></div>
                <div class="ty-login-art-body">
                    <div class="ty-login-art-mark">
                        <BrandDot />
                    </div>
                    <h1 class="ty-login-art-title">"听屿"</h1>
                    <p class="ty-login-art-sub">"私人音乐库"</p>
                    <ul class="ty-login-points">
                        <li>
                            <span class="ty-login-dot"></span>
                            "自建曲库：本地目录、扫描与刮削都在自己手里"
                        </li>
                        <li>
                            <span class="ty-login-dot"></span>
                            "在线源：多个平台搜索、试听与下载"
                        </li>
                        <li>
                            <span class="ty-login-dot"></span>
                            "多端播放：桌面与手机同一份队列"
                        </li>
                    </ul>
                </div>
            </aside>

            <div class="ty-login-side">
                <div class="ty-login-card">
                    <div class="ty-login-brand">
                        <BrandDot />
                        <div>
                            <h1>"听屿"</h1>
                            <p class="dim">"私人音乐库"</p>
                        </div>
                        <button
                            class="icon-btn"
                            type="button"
                            title=move || format!("{}（点击切换）", theme_label.get())
                            aria-label=move || theme_label.get()
                            on:click=move |_| {
                                theme_label.set(theme::cycle());
                            }
                        >
                            <Icon name="i-theme-auto" />
                        </button>
                    </div>

                    <form
                        class="ty-login-form"
                        on:submit=move |ev| {
                            ev.prevent_default();
                            submit();
                        }
                    >
                        <h2 class="ty-login-heading">"登录到你的音乐库"</h2>
                        <div class="ty-login-field">
                            <label for="login-user">"用户名"</label>
                            <input
                                id="login-user"
                                type="text"
                                autocomplete="username"
                                autocapitalize="none"
                                spellcheck="false"
                                placeholder="用户名"
                                aria-invalid=move || s.login_err.get().is_some().to_string()
                                prop:value=move || user.get()
                                on:input=move |ev| {
                                    user.set(event_target_value(&ev));
                                    if s.login_err.get().is_some() {
                                        s.login_err.set(None);
                                    }
                                }
                            />
                        </div>
                        <div class="ty-login-field">
                            <label for="login-pw">"密码"</label>
                            <input
                                id="login-pw"
                                type="password"
                                autocomplete="current-password"
                                placeholder="密码"
                                aria-invalid=move || s.login_err.get().is_some().to_string()
                                prop:value=move || pw.get()
                                on:input=move |ev| {
                                    pw.set(event_target_value(&ev));
                                    if s.login_err.get().is_some() {
                                        s.login_err.set(None);
                                    }
                                }
                            />
                        </div>
                        <p
                            class="ty-err ty-login-err"
                            role="alert"
                            aria-live="assertive"
                            class:hidden=move || s.login_err.get().is_none()
                        >
                            {move || s.login_err.get().unwrap_or_default()}
                        </p>
                        <button class="ty-btn block" type="submit" disabled=move || busy.get()>
                            <Icon name="i-arrow-right" />
                            {move || if busy.get() { "登录中…" } else { "登录" }}
                        </button>
                        <p class="ty-login-hint dim">
                            "忘了密码：让管理员在「设置 → 用户与分享」里重置。"
                        </p>
                    </form>
                </div>
            </div>
        </div>
    }
}
