//! 登录页。
//!
//! Workbench 风格：一张干净居中的卡片（品牌标 + 标题 + 用户名/密码 + 登录按钮 + 错误行），
//! 去掉海报式左右分栏。样式见 `assets/css/wb-misc.css` 的 `.wb-m-login*`。
//! - 错误**必须**在表单内可见（`role="alert"`），不依赖被壳层挡住的 toast；
//! - 独立壳层（`.ty-login-page`）与主壳层内（`.ty-shell`）都居中显示。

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
        <div class="wb-m-login">
            <div class="wb-m-login-card">
                <div class="wb-m-login-brand">
                    <span class="wb-m-login-mark" aria-hidden="true">
                        <BrandDot />
                    </span>
                    <div class="wb-m-login-bt">
                        <h1>"听屿"</h1>
                        <p>"私人音乐库"</p>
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
                    class="wb-m-login-form"
                    on:submit=move |ev| {
                        ev.prevent_default();
                        submit();
                    }
                >
                    <h2 class="wb-m-login-heading">"登录到你的音乐库"</h2>
                    <div class="wb-m-login-field">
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
                    <div class="wb-m-login-field">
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
                        class="ty-err ty-login-err wb-m-login-err"
                        role="alert"
                        aria-live="assertive"
                        class:hidden=move || s.login_err.get().is_none()
                    >
                        {move || s.login_err.get().unwrap_or_default()}
                    </p>
                    <button
                        class="ty-btn primary wb-m-login-submit"
                        type="submit"
                        disabled=move || busy.get()
                    >
                        <Icon name="i-arrow-right" />
                        {move || if busy.get() { "登录中…" } else { "登录" }}
                    </button>
                    <p class="wb-m-login-hint">
                        "忘了密码：让管理员在「设置 → 用户与分享」里重置。"
                    </p>
                </form>
            </div>
        </div>
    }
}
