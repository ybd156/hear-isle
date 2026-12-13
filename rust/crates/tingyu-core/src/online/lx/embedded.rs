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
}

/// 内嵌后端是否可用，以及不可用的原因。
pub fn availability() -> (bool, &'static str) {
    #[cfg(feature = "lx-embedded")]
    {
        (true, "")
    }
    #[cfg(not(feature = "lx-embedded"))]
    {
        (
            false,
            "进程内嵌引擎未编译进来（离线 registry 无 rquickjs；开启 lx-embedded feature 后可用）",
        )
    }
}

/// 引擎不可用时的占位实现：任何调用都返回可读原因。
pub struct UnavailableRuntime {
    reason: &'static str,
}

impl UnavailableRuntime {
    pub fn new() -> Self {
        UnavailableRuntime {
            reason: availability().1,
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

/// rquickjs 后端。
///
/// 结构说明：`AsyncRuntime` + `AsyncContext` 由 `rquickjs` 提供；原生原语
/// （`__tingyu_native.request/setTimer/clearTimer/send`）用 Rust 闭包注册到
/// 全局对象上；HTTP 用 `reqwest` 发，结果通过 `Ctx::spawn` 回灌 JS 回调。
///
/// 代码放在 feature 后面，避免离线构建时因为缺依赖而整体失败。
#[cfg(feature = "lx-embedded")]
pub mod quickjs {
    use super::*;
    use std::sync::Mutex;

    pub struct QuickJsRuntime {
        rt: rquickjs::AsyncRuntime,
        ctx: rquickjs::AsyncContext,
        loaded: Mutex<Option<String>>,
    }

    impl QuickJsRuntime {
        pub fn new() -> Result<Self, String> {
            let rt = rquickjs::AsyncRuntime::new().map_err(|e| format!("创建 JS 运行时失败：{e}"))?;
            let ctx = rquickjs::AsyncContext::full(&rt)
                .map_err(|e| format!("创建 JS 上下文失败：{e}"))?;
            Ok(QuickJsRuntime {
                rt,
                ctx,
                loaded: Mutex::new(None),
            })
        }
    }

    impl JsRuntime for QuickJsRuntime {
        fn name(&self) -> &'static str {
            "embedded"
        }

        fn load(&self, script_name: &str, code: &str) -> Result<(), String> {
            let mut guard = self.loaded.lock().map_err(|_| "引擎锁中毒".to_string())?;
            if guard.as_deref() == Some(script_name) {
                return Ok(());
            }
            let prelude = super::super::host_api::prelude();
            let name = script_name.to_string();
            let body = code.to_string();
            let rt = self.rt.clone();
            let ctx = self.ctx.clone();
            rt.block_on(async move {
                ctx.with(|ctx| {
                    ctx.globals()
                        .set("__tingyu_script_name", name.clone())
                        .map_err(|e| format!("设置脚本名失败：{e}"))?;
                    ctx.eval::<(), _>(prelude.as_bytes())
                        .map_err(|e| format!("prelude 装载失败：{e}"))?;
                    ctx.eval::<(), _>(body.as_bytes())
                        .map_err(|e| format!("脚本装载失败：{e}"))?;
                    Ok::<(), String>(())
                })
                .await
            })?;
            *guard = Some(script_name.to_string());
            Ok(())
        }

        fn invoke(&self, req: &HostRequest) -> Result<Value, String> {
            // 引擎侧只做「把请求塞进脚本的 request 处理器」这一件事，
            // 处理器本身由 prelude 的 lx.on('request') 注册。
            let payload = serde_json::to_string(req).map_err(|e| e.to_string())?;
            let rt = self.rt.clone();
            let ctx = self.ctx.clone();
            rt.block_on(async move {
                ctx.with(|ctx| {
                    let out: String = ctx
                        .eval::<String, _>(format!("__tingyu_invoke({payload})").as_bytes())
                        .map_err(|e| format!("脚本执行失败：{e}"))?;
                    serde_json::from_str::<Value>(&out).map_err(|e| format!("脚本返回非法 JSON：{e}"))
                })
                .await
            })
        }
    }
}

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
        assert!(rt.load("a.js", "x=1").unwrap_err().contains("引擎"));
        let err = rt.invoke(&HostRequest::default()).unwrap_err();
        assert!(err.contains("rquickjs") || err.contains("引擎"), "{err}");
    }

    #[test]
    fn availability_matches_feature() {
        let (ok, reason) = availability();
        if cfg!(feature = "lx-embedded") {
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
