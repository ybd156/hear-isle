//! panic 兜底（对应 Go 的 gosafe.go）。
//!
//! Go 版给每个后台 goroutine 套 `defer recover()`，一个扫描任务崩了不能带走整个进程。
//! Rust 里对应的语义是 `catch_unwind`：**它只对 unwind 型 panic 有效**。
//! 注意发布 profile 若设了 `panic = "abort"`，这里的兜底就退化成「直接 abort」——
//! 所以真正会 panic 的后台任务仍应尽量返回 `Result`，本模块是最后一道网。
//!
//! 用法：
//! ```ignore
//! infra::gosafe::spawn_guarded("scan", move || { scan_once(&cfg) });
//! ```

use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::thread::{self, JoinHandle};

/// 从 panic payload 里取可读信息。
pub fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        return (*s).to_string();
    }
    if let Some(s) = payload.downcast_ref::<String>() {
        return s.clone();
    }
    "未知 panic（payload 非字符串）".to_string()
}

/// 执行 `f`，panic 时记一条日志并返回 `None`。
pub fn guard<T, F>(what: &str, f: F) -> Option<T>
where
    F: FnOnce() -> T,
{
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => Some(v),
        Err(payload) => {
            eprintln!("[gosafe] 后台任务 {what} panic: {}", panic_message(&*payload));
            None
        }
    }
}

/// 只关心「有没有正常跑完」的形态。
pub fn guard_void<F: FnOnce()>(what: &str, f: F) -> bool {
    guard(what, f).is_some()
}

/// 起一个受保护的后台线程。线程内部 panic 不会传染给调用方，
/// 但 join 结果会反映出来（`Err`）。
pub fn spawn_guarded<F>(name: &'static str, f: F) -> JoinHandle<bool>
where
    F: FnOnce() + Send + 'static,
{
    thread::Builder::new()
        .name(name.to_string())
        .spawn(move || guard_void(name, f))
        .unwrap_or_else(|e| {
            eprintln!("[gosafe] 无法创建线程 {name}: {e}");
            thread::spawn(|| false)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_through_normal_result() {
        assert_eq!(guard("t", || 1 + 1), Some(2));
        assert!(guard_void("t", || {}));
    }

    #[test]
    fn swallows_panic_and_reports_none() {
        let got: Option<()> = guard("boom", || panic!("炸了"));
        assert!(got.is_none());
        let got: Option<i32> = guard("boom-str", || panic!("{}", String::from("带 String 的 panic")));
        assert!(got.is_none());
    }

    #[test]
    fn panic_message_reads_both_payload_kinds() {
        let p = catch_unwind(|| panic!("静态")).unwrap_err();
        assert_eq!(panic_message(&*p), "静态");
        let p = catch_unwind(|| panic!("{}", String::from("动态"))).unwrap_err();
        assert_eq!(panic_message(&*p), "动态");
        let p = catch_unwind(|| std::panic::panic_any(42u8)).unwrap_err();
        assert!(panic_message(&*p).contains("未知 panic"));
    }

    #[test]
    fn guarded_thread_survives_panic() {
        let h = spawn_guarded("worker", || panic!("线程里炸"));
        assert_eq!(h.join().unwrap(), false);
        let h = spawn_guarded("worker-ok", || {});
        assert_eq!(h.join().unwrap(), true);
    }
}
