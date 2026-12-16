//! 并发加载小工具：把「N 个互不依赖的请求串行 await」改成同时发出，
//! 全部回来后统一收尾（关 loading / 汇总错误）。
//!
//! 不引入新依赖：用 `Rc<Cell<u32>>` 计数 + `Rc<dyn Fn()>` 收尾回调。
//! 只用于 wasm 单线程的 `spawn_local`，所以不需要 Send/Sync。
//!
//! 用法：
//! ```ignore
//! let bar = Barrier::new(3, move || loading.set(false));
//! let b = bar.clone();
//! spawn_local(async move { /* 请求 1 */; b.finish(); });
//! let b = bar.clone();
//! spawn_local(async move { /* 请求 2 */; b.finish(); });
//! let b = bar.clone();
//! spawn_local(async move { /* 请求 3 */; b.finish(); });
//! ```
//! 计数器归零时只触发一次收尾；之后多余的 `finish()` 不会再次触发。

use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone)]
pub struct Barrier {
    left: Rc<Cell<u32>>,
    done: Rc<dyn Fn()>,
}

impl Barrier {
    /// `n` 为任务数（`n == 0` 时立即触发收尾）。`on_all_done` 在最后一个任务
    /// 调用 [`finish`](Self::finish) 时执行一次。
    pub fn new(n: u32, on_all_done: impl Fn() + 'static) -> Self {
        let b = Self {
            left: Rc::new(Cell::new(n)),
            done: Rc::new(on_all_done),
        };
        if n == 0 {
            (b.done)();
        }
        b
    }

    /// 报告一个任务结束；最后一个结束时触发收尾回调。
    pub fn finish(&self) {
        let n = self.left.get().saturating_sub(1);
        self.left.set(n);
        if n == 0 {
            (self.done)();
        }
    }
}
