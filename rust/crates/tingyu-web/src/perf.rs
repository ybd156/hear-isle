//! 性能埋点。四项指标数值待确认，这里只做测量点。
//!
//! - 首屏可交互：`mark_first_interactive()`
//! - 路由切换：`route_start()` / `route_end()`
//! - 长列表滚动帧率：`start_scroll_probe()` / `stop_scroll_probe()`
//! - WASM 体积：`probe_wasm_size()`

use std::cell::RefCell;

use wasm_bindgen::JsCast;

use wasm_bindgen::JsValue;

thread_local! {
    static RECORDS: RefCell<Vec<(String, f64)>> = const { RefCell::new(Vec::new()) };
    static ROUTE_T0: RefCell<f64> = const { RefCell::new(0.0) };
    static RAF: RefCell<Option<js_sys::Function>> = const { RefCell::new(None) };
}

fn perf() -> Option<web_sys::Performance> {
    crate::util::win().performance()
}

fn now() -> f64 {
    perf().map(|p| p.now()).unwrap_or_else(js_sys::Date::now)
}

pub fn mark(name: &str) {
    if let Some(p) = perf() {
        p.mark(name).ok();
    }
}

fn record(name: &str, ms: f64) {
    RECORDS.with(|r| r.borrow_mut().push((name.to_string(), ms)));
    // 同时挂到 window.__ty_perf，方便外部采集
    let win = crate::util::win();
    let arr = js_sys::Reflect::get(&win, &JsValue::from_str("__ty_perf"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Array>().ok())
        .unwrap_or_else(|| {
            let a = js_sys::Array::new();
            let _ = js_sys::Reflect::set(&win, &JsValue::from_str("__ty_perf"), &a);
            a
        });
    let o = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&o, &JsValue::from_str("name"), &JsValue::from_str(name));
    let _ = js_sys::Reflect::set(&o, &JsValue::from_str("ms"), &JsValue::from_f64(ms));
    arr.push(&o);
}

/// 首屏可交互：从 navigationStart 到 App 挂载完成
pub fn mark_first_interactive() {
    let t = perf()
        .map(|p| p.timing().navigation_start())
        .unwrap_or(0.0);
    let ms = if t > 0.0 { now() - t } else { now() };
    record("first-interactive", ms);
    mark("ty:first-interactive");
}

pub fn route_start() {
    ROUTE_T0.with(|t| *t.borrow_mut() = now());
}

pub fn route_end(route: &str) {
    let t0 = ROUTE_T0.with(|t| *t.borrow());
    if t0 > 0.0 {
        record(&format!("route:{route}"), now() - t0);
    }
}

/// 用 rAF 采样帧间隔，给出平均/最差帧率（滚动期间调用）
pub fn start_scroll_probe() {
    if RAF.with(|r| r.borrow().is_some()) {
        return;
    }
    let frames = std::rc::Rc::new(RefCell::new(Vec::<f64>::new()));
    let last = std::rc::Rc::new(RefCell::new(now()));
    let f = {
        let frames = frames.clone();
        let last = last.clone();
        let cb = move || {
            let t = now();
            let mut l = last.borrow_mut();
            let d = t - *l;
            *l = t;
            frames.borrow_mut().push(d);
        };
        wasm_bindgen::closure::Closure::<dyn FnMut()>::new(cb)
    };
    let _ = crate::util::win().request_animation_frame(f.as_ref().unchecked_ref());
    f.forget();
    // 2 秒后汇总
    leptos::task::spawn_local(async move {
        gloo_timers::future::TimeoutFuture::new(2000).await;
        let v = frames.borrow();
        if v.len() > 2 {
            let sum: f64 = v.iter().sum();
            let avg = sum / v.len() as f64;
            let worst = v.iter().cloned().fold(0.0, f64::max);
            record(
                "scroll-fps",
                if avg > 0.0 { 1000.0 / avg } else { 0.0 },
            );
            record("scroll-worst-frame-ms", worst);
        }
    });
}

pub fn stop_scroll_probe() {
    RAF.with(|r| *r.borrow_mut() = None);
}

/// WASM 体积：从当前脚本标签推断 glue 名再 HEAD 一把
pub fn probe_wasm_size() {
    leptos::task::spawn_local(async move {
        let doc = crate::util::doc();
        let Ok(Some(script)) = doc.query_selector("script[type=module][src$='.js']") else {
            return;
        };
        let Some(src) = script.get_attribute("src") else { return };
        let wasm = src.trim_end_matches(".js").to_string() + "_bg.wasm";
        if let Ok(res) = gloo_net::http::Request::get(&wasm).send().await {
            if let Some(len) = res.headers().get("content-length") {
                if let Ok(n) = len.parse::<f64>() {
                    record("wasm-bytes", n);
                }
            }
        }
    });
}

pub fn snapshot() -> Vec<(String, f64)> {
    RECORDS.with(|r| r.borrow().clone())
}
