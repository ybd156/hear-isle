use leptos::prelude::*;

use crate::state::store;

#[component]
pub fn Toast() -> impl IntoView {
    let s = store();
    view! {
        <div class="toast" class:show=move || s.toast.get().is_some() role="status" aria-live="polite">
            {move || s.toast.get().unwrap_or_default()}
        </div>
    }
}
