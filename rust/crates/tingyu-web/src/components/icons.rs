use leptos::prelude::*;

#[component]
pub fn Icon(#[prop(into)] name: String) -> impl IntoView {
    view! {
        <svg class="ico" aria-hidden="true" focusable="false">
            <use href=format!("#{name}")></use>
        </svg>
    }
}

#[component]
pub fn BrandDot() -> impl IntoView {
    view! {
        <span class="brand-dot">
            <svg viewBox="0 0 64 64" aria-hidden="true" focusable="false">
                <path
                    d="M26 44V22l18-4v20"
                    fill="none"
                    stroke-width="6"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                ></path>
                <circle cx="21" cy="45" r="6"></circle>
                <circle cx="39" cy="41" r="6"></circle>
            </svg>
        </span>
    }
}
