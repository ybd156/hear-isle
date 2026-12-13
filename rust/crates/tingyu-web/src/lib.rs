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
pub mod prefs;
pub mod router;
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
    state::bootstrap(s);

    leptos::mount::mount_to_body(app::App);
}
