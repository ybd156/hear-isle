//! 全局快捷键：空格播放/暂停、←→ 快退快进、J/K 上下首、L 歌词、Q 队列。

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use leptos::prelude::*;

use crate::state::Store;
use crate::util;
use crate::{player, state};

pub fn init(s: Store) {
    let cb = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |ev: web_sys::KeyboardEvent| {
        if ev.ctrl_key() || ev.meta_key() || ev.alt_key() {
            return;
        }
        if let Some(t) = ev.target() {
            if let Ok(el) = t.dyn_into::<web_sys::HtmlElement>() {
                let tag = el.tag_name();
                if tag == "INPUT" || tag == "TEXTAREA" || tag == "SELECT" || el.is_content_editable() {
                    return;
                }
            }
        }
        if state::try_store().is_none() {
            return;
        }
        match ev.key().as_str() {
            " " => {
                ev.prevent_default();
                player::toggle(s);
            }
            "ArrowLeft" => {
                ev.prevent_default();
                player::seek_rel(s, -5.0);
            }
            "ArrowRight" => {
                ev.prevent_default();
                player::seek_rel(s, 5.0);
            }
            "j" | "J" => player::back(s),
            "k" | "K" => player::advance(s, false),
            "l" | "L" => {
                let v = !s.lyrics_open.get_untracked();
                s.lyrics_open.set(v);
            }
            "q" | "Q" => {
                let v = !s.queue_open.get_untracked();
                s.queue_open.set(v);
            }
            _ => {}
        }
    });
    let _ = util::doc().add_event_listener_with_callback("keydown", cb.as_ref().unchecked_ref());
    cb.forget();
}
