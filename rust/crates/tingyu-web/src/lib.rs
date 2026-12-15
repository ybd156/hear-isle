//! 听屿前端（Leptos CSR / WASM）。

pub mod api;
pub mod app;
pub mod components;
pub mod keys;
pub mod logic;
pub mod lyrics;
pub mod motion;
pub mod perf;
pub mod player;
pub mod persist;
pub mod prefs;
pub mod router;
pub mod search_hist;
pub mod sleep;
pub mod source;
pub mod state;
pub mod theme;
pub mod util;
pub mod views;

use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
    theme::init();
    motion::init();

    let s = state::init();
    router::install(s.route);
    player::init(s);
    keys::init(s);

    // `bootstrap` 里用了 `spawn_local`，必须等 `mount_to_body` 把 executor 装好再调，
    // 否则 any_spawner 会 panic（"before the Executor had been set"），整页白屏。
    leptos::mount::mount_to_body(app::App);
    state::bootstrap(s);
}
