//! 设置 · 账号：当前登录账号与自助修改密码（所有登录用户可用，不需要管理员授权）。

use leptos::prelude::*;

use crate::components::icons::Icon;
use crate::logic::account;
use crate::state::store;

#[component]
pub fn Account() -> impl IntoView {
    let s = store();
    let old_pw = RwSignal::new(String::new());
    let new_pw = RwSignal::new(String::new());

    view! {
        <div class="ty-settings">
            <section class="ty-card">
                <h2>"当前账号"</h2>
                <p class="hint">
                    "已登录：" <strong>{move || s.user.get().unwrap_or_default()}</strong>
                </p>
                <p class="hint">"修改密码只需输入当前密码，保存后其它设备上的登录会失效。"</p>
            </section>

            <section class="ty-card">
                <h2>"修改密码"</h2>
                <div class="ty-field">
                    <label for="st-account-1">"当前密码"</label>
                    <input id="st-account-1"
                        type="password"
                        autocomplete="current-password"
                        prop:value=move || old_pw.get()
                        on:input=move |ev| old_pw.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-field">
                    <label for="st-account-2">"新密码"</label>
                    <input id="st-account-2"
                        type="password"
                        autocomplete="new-password"
                        prop:value=move || new_pw.get()
                        on:input=move |ev| new_pw.set(event_target_value(&ev))
                    />
                </div>
                <div class="ty-actions">
                    <button
                        class="ty-btn"
                        on:click=move |_| {
                            account::change_pw(s, old_pw.get(), new_pw.get());
                            old_pw.set(String::new());
                            new_pw.set(String::new());
                        }
                    >
                        <Icon name="i-check" />
                        "修改密码"
                    </button>
                </div>
            </section>
        </div>
    }
}
