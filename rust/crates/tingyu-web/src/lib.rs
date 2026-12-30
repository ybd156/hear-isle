//! 听屿前端（Leptos CSR / WASM）。

pub mod api;
pub mod app;
pub mod audio_fx;
pub mod components;
pub mod keys;
pub mod logic;
pub mod lyrics;
pub mod motion;
pub mod online_info;
pub mod perf;
pub mod play_status;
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
    // 启动兜底脚本（index.html 的 rescue）在慢网络下可能再实例化一份 wasm，
    // 第二次 start 会再挂一份 App、再发一轮请求、界面重复。只让第一个实例挂载。
    let key = wasm_bindgen::JsValue::from_str("__tyStarted");
    if let Some(win) = web_sys::window() {
        let already = js_sys::Reflect::get(&win, &key)
            .map(|v| v.is_truthy())
            .unwrap_or(false);
        if already {
            return;
        }
        let _ = js_sys::Reflect::set(&win, &key, &wasm_bindgen::JsValue::TRUE);
    }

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
