use leptos::prelude::*;

use crate::state::Store;

/// 全局环境光背景：取当前曲目封面，模糊放大后铺在所有面板后方。
/// 只在有封面时显示；不拦截鼠标事件，且对读屏隐藏。
#[component]
pub fn AmbientBackdrop(s: Store) -> impl IntoView {
    let art_style = Memo::new(move |_| {
        let queue = s.queue.get();
        let idx = s.qindex.get();
        if idx < 0 {
            return "display:none".to_string();
        }
        let Some(mut track) = queue.get(idx as usize).cloned() else {
            return "display:none".to_string();
        };
        crate::util::swap_apply(&mut track);
        let cover = crate::util::track_cover(&track);
        if cover.is_empty() {
            return "display:none".to_string();
        }
        format!(
            "background-image:url('{}')",
            cover.replace('\\', "%5C").replace('\'', "%27")
        )
    });

    view! {
        <div class="ty-ambient" aria-hidden="true">
            <div class="ty-ambient-art" style=move || art_style.get()></div>
        </div>
    }
}
