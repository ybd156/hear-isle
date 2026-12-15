//! 登录页。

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
    let err = RwSignal::new(String::new());
    // 与侧栏同一处理：主题按钮要能读出当前值（读屏用 aria-label）
    let theme_label = RwSignal::new(theme::label());

    // 深链：进登录页前记住原本要去的路由，登录成功后回跳（见 util::take_login_target）。
    crate::util::remember_login_target();

    let submit = move || {
        let u = user.get();
        let p = pw.get();
        if u.trim().is_empty() || p.is_empty() {
            err.set("请输入用户名和密码".into());
            return;
        }
        err.set(String::new());
        busy.set(true);
        account::login(s, u.trim().to_string(), p);
        busy.set(false);
    };

    view! {
        <div class="ty-login">
            <div class="ty-login-card">
                <div class="ty-login-brand">
                    <BrandDot />
                    <div>
                        <h1>"听屿"</h1>
                        <p class="dim">"私人音乐库"</p>
                    </div>
                    <button
                        class="icon-btn"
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
                    <label>
                        <span>"用户名"</span>
                        <input
                            type="text"
                            autocomplete="username"
                            placeholder="用户名"
                            prop:value=move || user.get()
                            on:input=move |ev| user.set(event_target_value(&ev))
                        />
                    </label>
                    <label>
                        <span>"密码"</span>
                        <input
                            type="password"
                            autocomplete="current-password"
                            placeholder="密码"
                            prop:value=move || pw.get()
                            on:input=move |ev| pw.set(event_target_value(&ev))
                        />
                    </label>
                    <p class="ty-err" class:hidden=move || err.get().is_empty()>
                        {move || err.get()}
                    </p>
                    <button class="ty-btn block" type="submit" disabled=move || busy.get()>
                        <Icon name="i-arrow-right" />
                        "登录"
                    </button>
                </form>
            </div>
        </div>
    }
}
