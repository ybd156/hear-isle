//! 进程内嵌后端：把 JS 引擎抽象成一个 trait，宿主 API 由 prelude 提供。
//!
//! # 设计
//!
//! 引擎只负责「装载 prelude + 脚本」和「调一个入口函数」，其余全在
//! [`super::host_api`] 的 prelude 里。这样：
//!
//! * 换引擎（rquickjs / 别的）不用碰协议；
//! * 没有引擎也能跑通整条解析链（[`MockRuntime`] 就是干这个的，单测靠它）；
//! * 引擎不可用时给出**具体原因**，而不是一句「初始化失败」。
//!
//! # 与旧版的差别（重要）
//!
//! 旧版把 `vm` + permission model 当沙箱。进程内嵌没有 `process`/`fs`/
//! `child_process` 这些全局对象，脚本想「越狱」也无处可去 —— 能力边界由宿主
//! 提供的原生原语决定（只有 HTTP 与定时器），这比堆 permission flag 更可靠。
//!
//! # 当前状态
//!
//! 本机离线 registry 里没有 `rquickjs`（也没有 boa/quick-js），因此
//! `rquickjs` 绑定放在 `lx-embedded` feature 后面，默认不编译；默认路径是
//! `auto → node`。开启方式：给 `tingyu-core/Cargo.toml` 加
//! `rquickjs = { version = "0.9", features = ["futures"] }` 并打开 feature
//! `lx-embedded`。trait 与 prelude 已经是引擎无关的，接上即可。

use serde_json::Value;

use super::host_api::HostRequest;

/// 一次装载的脚本实例。
pub trait JsRuntime: Send + Sync {
    /// 引擎名（日志/诊断用）。
    fn name(&self) -> &'static str;

    /// 装载 prelude 与脚本正文。同一实例只装一次，重复调用由实现自行处理。
    fn load(&self, script_name: &str, code: &str) -> Result<(), String>;

    /// 调用脚本的 `request` 处理器，返回它交给宿主的原始结果。
    fn invoke(&self, req: &HostRequest) -> Result<Value, String>;

    /// 装载脚本并立刻派发一次。默认拆成两步；能原子完成的实现（内嵌引擎）
    /// 应覆盖本方法，避免并发调用时刚装载的脚本被另一路换掉。
    fn load_and_invoke(
        &self,
        script_name: &str,
        code: &str,
        req: &HostRequest,
    ) -> Result<Value, String> {
        self.load(script_name, code)?;
        self.invoke(req)
    }

    /// 脚本 `lx.send('inited', …)` 的原始载荷（`/list` 的声明来源）。
    ///
    /// 默认 `None`：不是所有引擎都能回读这条事件（占位实现、测试桩不需要）。
    fn inited(&self) -> Option<Value> {
        None
    }

    /// 带硬超时的「装载探针」：只装载脚本并回读 `inited`，不派发任何请求。
    ///
    /// 成功返回 `inited` 载荷（脚本没发 inited 时为 `None`）；失败返回可读错误，
    /// 超时错误必须带「超时」字样，供兼容性自检分类（`needs_node` / `load_failed`）。
    /// 默认实现忽略超时（占位实现与测试桩用）；内嵌引擎覆盖它做中断级超时。
    fn probe_load(
        &self,
        script_name: &str,
        code: &str,
        timeout: std::time::Duration,
    ) -> Result<Option<Value>, String> {
        let _ = timeout;
        self.load(script_name, code)?;
        Ok(self.inited())
    }
}

/// 内嵌后端是否可用，以及不可用的原因。
pub fn availability() -> (bool, &'static str) {
    #[cfg(feature = "lx-rquickjs")]
    {
        (true, "")
    }
    #[cfg(not(feature = "lx-rquickjs"))]
    {
        (
            false,
            "进程内嵌引擎未编译进来（开启 lx-rquickjs feature 后可用；默认走 node 后端）",
        )
    }
}

/// 引擎不可用时的占位实现：任何调用都返回可读原因。
pub struct UnavailableRuntime {
    reason: &'static str,
}

impl UnavailableRuntime {
    pub fn new() -> Self {
        // 注意：不能拿 `availability().1` 当文案 —— 开了 lx-rquickjs 后它是空串
        // （可用的 Runtime 不该由 UnavailableRuntime 代表）。这里给一句独立的自述。
        UnavailableRuntime {
            reason: "内嵌 JS 引擎不可用（未启用 lx-rquickjs feature，或宿主线程未起来）",
        }
    }

    pub fn reason(&self) -> &'static str {
        self.reason
    }
}

impl Default for UnavailableRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl JsRuntime for UnavailableRuntime {
    fn name(&self) -> &'static str {
        "unavailable"
    }

    fn load(&self, _script_name: &str, _code: &str) -> Result<(), String> {
        Err(self.reason.to_string())
    }

    fn invoke(&self, _req: &HostRequest) -> Result<Value, String> {
        Err(self.reason.to_string())
    }
}

/// rquickjs 后端的可用入口。
///
/// 实现在 `embedded_quickjs.rs`（工作线程 + 命令通道，因为 `Runtime`/`Context`
/// 是 `!Send`）。这里只做「按特性暴露」这一件事，避免 `mod.rs` 里到处写 cfg。
#[cfg(feature = "lx-rquickjs")]
pub use super::embedded_quickjs::{backend, RquickjsBackend};

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// 假引擎：不执行 JS，只把请求原样记下来并回一个固定结果。
    ///
    /// 它的价值不是「模拟 JS」，而是证明**解析链与引擎解耦**：
    /// 换引擎不影响取链、缓存、降级、记录统计这些逻辑。
    struct MockRuntime {
        loaded: Mutex<Option<String>>,
        calls: Mutex<Vec<String>>,
        reply: String,
    }

    impl MockRuntime {
        fn new(reply: &str) -> Self {
            MockRuntime {
                loaded: Mutex::new(None),
                calls: Mutex::new(Vec::new()),
                reply: reply.to_string(),
            }
        }
        fn calls(&self) -> Vec<String> {
            self.calls.lock().map(|v| v.clone()).unwrap_or_default()
        }
    }

    impl JsRuntime for MockRuntime {
        fn name(&self) -> &'static str {
            "mock"
        }
        fn load(&self, script_name: &str, code: &str) -> Result<(), String> {
            if code.is_empty() {
                return Err("脚本为空".to_string());
            }
            *self.loaded.lock().unwrap() = Some(script_name.to_string());
            Ok(())
        }
        fn invoke(&self, req: &HostRequest) -> Result<Value, String> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("{}:{}", req.source, req.action));
            serde_json::from_str(&self.reply).map_err(|e| e.to_string())
        }
    }

    #[test]
    fn unavailable_runtime_explains_itself() {
        let rt = UnavailableRuntime::new();
        assert_eq!(rt.name(), "unavailable");
        let err = rt.load("a.js", "x=1").unwrap_err();
        assert!(err.contains("引擎") || err.contains("rquickjs"), "{err}");
        let err = rt.invoke(&HostRequest::default()).unwrap_err();
        assert!(err.contains("rquickjs") || err.contains("引擎"), "{err}");
    }

    #[test]
    fn availability_matches_feature() {
        let (ok, reason) = availability();
        if cfg!(feature = "lx-rquickjs") {
            assert!(ok);
            assert!(reason.is_empty());
        } else {
            assert!(!ok);
            assert!(reason.contains("rquickjs"), "{reason}");
        }
    }

    #[test]
    fn mock_runtime_drives_invoke_path() {
        let rt = MockRuntime::new(r#""https://a.test/x.flac""#);
        rt.load("a.js", "var x = 1").unwrap();
        let req = HostRequest {
            source: "wy".into(),
            action: "musicUrl".into(),
            ..Default::default()
        };
        let out = rt.invoke(&req).unwrap();
        assert_eq!(out, serde_json::json!("https://a.test/x.flac"));
        assert_eq!(rt.calls(), vec!["wy:musicUrl"]);
        assert!(rt.load("a.js", "").is_err());
    }
}
