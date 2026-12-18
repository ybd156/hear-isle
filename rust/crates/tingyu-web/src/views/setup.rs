//! 初次运行引导（设置向导）。
//!
//! 全新安装首次打开时由 `App` 在登录页之前展示：
//! 第 1 步：展示入口地址（可复制），让用户知道手机 / 电脑往哪打开；
//! 第 2 步：设置管理员账号（用户名 + 口令），完成后直接用新账号自动登录。
//! 也提供「用默认口令跳过」，跳过后回到普通登录页。
//!
//! 版式与登录页一致：两栏冷色登录壳（`assets/css/ios.css` 的 `.ty-login*`），
//! 表单区复用 `.ty-login-*`，向导专用列表/次要按钮样式在 `assets/css/wb-misc.css` 的 `.wb-setup*`。

use leptos::prelude::*;

use crate::api;
use crate::components::icons::{BrandDot, Icon};
use crate::logic::account;
use crate::state::{store, Auth};
use crate::theme;

#[component]
pub fn SetupWizard() -> impl IntoView {
    let s = store();
    let step = RwSignal::new(0u8);
    let user = RwSignal::new(String::new());
    let pw = RwSignal::new(String::new());
    let pw2 = RwSignal::new(String::new());
    // 空串 = 没有错误；有内容就显示在表单内的 role=alert 行里。
    let err = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let theme_label = RwSignal::new(theme::label());

    // 用户名预填服务端当前管理员名（默认 admin，或启动参数 -admin 指定的名字）。
    Effect::new(move |_| {
        if let Some(st) = s.setup.get() {
            if user.get_untracked().is_empty() && !st.admin_name.is_empty() {
                user.set(st.admin_name);
            }
        }
    });

    let do_skip = move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        err.set(String::new());
        leptos::task::spawn_local(async move {
            match api::setup_init("", "", true).await {
                Ok(_) => {
                    mark_done(s);
                    s.toast("已跳过引导：请用默认管理员账号登录，登录后尽快修改口令");
                }
                Err(e) => {
                    busy.set(false);
                    err.set(format!("跳过失败：{e}"));
                }
            }
        });
    };

    let do_finish = move || {
        if busy.get_untracked() {
            return;
        }
        let uname = user.get_untracked().trim().to_string();
        let p1 = pw.get_untracked();
        let p2 = pw2.get_untracked();
        let n = uname.chars().count();
        if !(2..=32).contains(&n) {
            err.set("用户名长度需在 2–32 个字符".into());
            return;
        }
        if uname.chars().any(|c| c.is_whitespace() || c.is_control()) {
            err.set("用户名不能包含空白或控制字符".into());
            return;
        }
        if p1.trim().chars().count() < 8 {
            err.set("密码至少 8 位（不要用 admin、12345678 这类常见口令）".into());
            return;
        }
        if p1 != p2 {
            err.set("两次输入的密码不一致".into());
            return;
        }
        err.set(String::new());
        busy.set(true);
        leptos::task::spawn_local(async move {
            match api::setup_init(&uname, &p1, false).await {
                Ok(v) => {
                    let admin = v
                        .get("admin")
                        .and_then(|x| x.as_str())
                        .map(|x| x.to_string())
                        .unwrap_or_else(|| uname.clone());
                    if let Some(mut st) = s.setup.get_untracked() {
                        st.pending = false;
                        st.admin_name = admin.clone();
                        s.setup.set(Some(st));
                    } else {
                        s.setup.set(Some(api::SetupState::default()));
                    }
                    // 引导完成即用刚设置的账号自动登录，不用再输一遍。
                    account::login(s, admin, p1);
                }
                Err(e) => {
                    busy.set(false);
                    err.set(format!("保存失败：{e}"));
                }
            }
        });
    };

    view! {
        <div class="ty-login wb-setup">
            <aside class="ty-login-art" aria-hidden="true">
                <div class="ty-login-art-glow"></div>
                <div class="ty-login-art-body">
                    <div class="ty-login-art-mark">
                        <BrandDot />
                    </div>
                    <h1 class="ty-login-art-title">"听屿"</h1>
                    <p class="ty-login-art-sub">"私人音乐库 · 初次设置"</p>
                    <ul class="ty-login-points">
                        <li>
                            <span class="ty-login-dot"></span>
                            "第一次启动：先记下入口地址，再花半分钟设置管理员账号"
                        </li>
                        <li>
                            <span class="ty-login-dot"></span>
                            "管理员账号同时用于网页和飞牛音乐 App 登录"
                        </li>
                        <li>
                            <span class="ty-login-dot"></span>
                            "曲库目录、在线源与刮削都可以进入后再调整"
                        </li>
                    </ul>
                </div>
            </aside>

            <div class="ty-login-side">
                <div class="ty-login-card wb-setup-card">
                    <div class="ty-login-brand">
                        <BrandDot />
                        <div>
                            <h1>"听屿"</h1>
                            <p class="dim">"私人音乐库 · 初次设置"</p>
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

                    <Show
                    when=move || step.get() == 0
                    fallback=move || view! {
                        <form
                            class="ty-login-form"
                            on:submit=move |ev| {
                                ev.prevent_default();
                                do_finish();
                            }
                        >
                            <h2 class="ty-login-heading">"设置管理员账号"</h2>
                            <p class="wb-setup-lead">
                                "这个账号用于网页登录，也用于飞牛音乐 App 的账号密码登录。"
                            </p>
                            <div class="ty-login-field">
                                <label for="setup-user">"用户名"</label>
                                <input
                                    id="setup-user"
                                    type="text"
                                    autocomplete="username"
                                    autocapitalize="none"
                                    spellcheck="false"
                                    placeholder="2–32 个字符"
                                    prop:value=move || user.get()
                                    on:input=move |ev| {
                                        user.set(event_target_value(&ev));
                                        if !err.get_untracked().is_empty() {
                                            err.set(String::new());
                                        }
                                    }
                                />
                            </div>
                            <div class="ty-login-field">
                                <label for="setup-pw">"密码"</label>
                                <input
                                    id="setup-pw"
                                    type="password"
                                    autocomplete="new-password"
                                    placeholder="至少 8 位"
                                    prop:value=move || pw.get()
                                    on:input=move |ev| {
                                        pw.set(event_target_value(&ev));
                                        if !err.get_untracked().is_empty() {
                                            err.set(String::new());
                                        }
                                    }
                                />
                            </div>
                            <div class="ty-login-field">
                                <label for="setup-pw2">"确认密码"</label>
                                <input
                                    id="setup-pw2"
                                    type="password"
                                    autocomplete="new-password"
                                    placeholder="再输入一次"
                                    prop:value=move || pw2.get()
                                    on:input=move |ev| {
                                        pw2.set(event_target_value(&ev));
                                        if !err.get_untracked().is_empty() {
                                            err.set(String::new());
                                        }
                                    }
                                />
                            </div>
                            <p
                                class="ty-err ty-login-err"
                                role="alert"
                                aria-live="assertive"
                                class:hidden=move || err.get().is_empty()
                            >
                                {move || err.get()}
                            </p>
                            <button
                                class="ty-btn block"
                                type="submit"
                                disabled=move || busy.get()
                            >
                                <Icon name="i-check" />
                                {move || if busy.get() { "正在保存…" } else { "完成并进入" }}
                            </button>
                            <button
                                class="ty-btn ghost block wb-setup-back"
                                type="button"
                                disabled=move || busy.get()
                                on:click=move |_| step.set(0)
                            >
                                <Icon name="i-arrow-left" />
                                "上一步"
                            </button>
                        </form>
                    }
                >
                    <div class="ty-login-form">
                        <h2 class="ty-login-heading">"欢迎使用听屿"</h2>
                        <p class="wb-setup-lead">
                            "看起来这是第一次启动。先记下下面的入口地址，再花半分钟设置管理员账号即可开始使用。"
                        </p>
                        <div class="wb-setup-block">
                            <div class="wb-setup-block-title">"入口地址"</div>
                            <ul class="wb-setup-urls">
                                <For
                                    each=move || s.setup.get().map(|x| x.urls).unwrap_or_default()
                                    key=|u| u.url.clone()
                                    children=move |u| {
                                        let url_c = u.url.clone();
                                        view! {
                                            <li class="wb-setup-url-row">
                                                <span class="wb-setup-url-label">{u.label}</span>
                                                <code class="wb-setup-url">{u.url}</code>
                                                <button
                                                    class="ty-btn wb-setup-copy"
                                                    type="button"
                                                    on:click=move |_| {
                                                        crate::util::copy_text(&url_c);
                                                        s.toast("已复制入口地址");
                                                    }
                                                >
                                                    "复制"
                                                </button>
                                            </li>
                                        }
                                    }
                                />
                            </ul>
                            <p class="ty-login-hint dim">
                                "同一局域网里的电脑 / 手机用浏览器打开上面的地址；飞牛音乐 App 里把它填作服务器地址。"
                            </p>
                        </div>
                        <p
                            class="ty-err ty-login-err"
                            role="alert"
                            aria-live="assertive"
                            class:hidden=move || err.get().is_empty()
                        >
                            {move || err.get()}
                        </p>
                        <button
                            class="ty-btn block"
                            type="button"
                            on:click=move |_| step.set(1)
                        >
                            <Icon name="i-arrow-right" />
                            "下一步：设置管理员账号"
                        </button>
                        <button
                            class="ty-btn ghost block wb-setup-skip"
                            type="button"
                            disabled=move || busy.get()
                            on:click=move |_| do_skip()
                        >
                            {move || if busy.get() { "处理中…" } else { "跳过，使用默认管理员账号" }}
                        </button>
                        <p class="ty-login-hint dim">
                            "跳过后沿用默认管理员账号，建议登录后在「设置」里尽快修改口令。"
                        </p>
                        <Show when=move || s.setup.get().map(|x| !x.data_dir.is_empty()).unwrap_or(false)>
                            <p class="wb-setup-meta">
                                {move || format!(
                                    "数据目录：{}",
                                    s.setup.get().map(|x| x.data_dir).unwrap_or_default()
                                )}
                            </p>
                        </Show>
                    </div>
                </Show>
                </div>
            </div>
        </div>
    }
}

/// 引导已结束（跳过 / 完成）：把本地引导状态置成非 pending，并兜底把未知登录态落成未登录。
fn mark_done(s: crate::state::Store) {
    if let Some(mut st) = s.setup.get_untracked() {
        st.pending = false;
        s.setup.set(Some(st));
    } else {
        s.setup.set(Some(api::SetupState::default()));
    }
    if s.auth.get_untracked() == Auth::Unknown {
        s.auth.set(Auth::LoggedOut);
    }
}
