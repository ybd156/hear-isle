//! 视图层。只做「取数 + 渲染」，业务动作走 `logic/`。

pub mod album;
pub mod artist;
pub mod charts;
pub mod downloads;
pub mod home;
pub mod library;
pub mod login;
pub mod logs;
pub mod now;
pub mod online;
pub mod playlists;
pub mod playlist;
pub mod scrape;
pub mod search;
pub mod setup;
pub mod settings;

use leptos::prelude::*;

/// 页面标题栏
#[component]
pub fn PageHead(
    #[prop(into)] title: String,
    #[prop(into, default = String::new())] sub: String,
) -> impl IntoView {
    let has_sub = !sub.is_empty();
    view! {
        <header class="ty-page-head">
            <h1>{title}</h1>
            <p class="dim" class:hidden=move || !has_sub>
                {sub}
            </p>
        </header>
    }
}

/// 空态
#[component]
pub fn Empty(
    #[prop(into, default = String::from("这里还没有内容"))] text: String,
) -> impl IntoView {
    view! {
        <div class="empty">
            <p class="hint">{text}</p>
        </div>
    }
}

/// 加载态
#[component]
pub fn Spinner(
    #[prop(into, default = String::from("加载中…"))] text: String,
) -> impl IntoView {
    view! {
        <div class="ty-loading">
            <span class="ty-dot"></span>
            <span>{text}</span>
        </div>
    }
}

/// 错误提示行
#[component]
pub fn ErrLine(err: RwSignal<String>) -> impl IntoView {
    view! {
        <p class="ty-err" class:hidden=move || err.get().is_empty()>
            {move || err.get()}
        </p>
    }
}
