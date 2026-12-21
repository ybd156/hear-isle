//! rquickjs 后端：在进程内跑 LX 脚本，不启 node 子进程。
//!
//! # 为什么是一个线程 + 一个通道
//!
//! `rquickjs::Runtime` / `Context` 是 `!Send`：只能留在创建它的那个线程上。
//! 而 [`JsRuntime`] 要求 `Send + Sync`（`LxEngine` 会被多个 tokio 任务共享），
//! 所以这里把引擎放进专用工作线程，外面只留一个命令发送端：
//!
//! ```text
//! LxEngine ── load/invoke ──▶ cmd channel ──▶ worker thread（Runtime + Context + ProbeSession）
//!            ◀── 结果 ────── reply channel ─┘
//! ```
//!
//! 这样既满足 `Send + Sync`，又让一次装载的脚本常驻（取链是热路径，不能每首
//! 歌重新 eval 一遍 639KB 的脚本）。调用方是同步阻塞的，`host.rs` 用
//! `spawn_blocking` 把它挪出 async worker。
//!
//! # 与 node 后端的区别
//!
//! node 那边是 `host.mjs` 起子进程 + `GET /list`、`POST /invoke` 的 localhost
//! 中转；这里是**进程内直接函数调用**，没有 HTTP、没有子进程、没有端口。
//! 垫片能力差异见 `embedded_probe::api_gaps()`。

use std::sync::atomic::{AtomicBool, Ordering};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;

use super::embedded::JsRuntime;

/// 调用方放弃等待（提前返回/超时）时置位的取消旗标：工作线程排队到这条
/// 命令时据此跳过，免得被放弃的脚本把后面的命令全堵住。
struct CancelGuard(Arc<AtomicBool>);

impl Drop for CancelGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}
use super::embedded_probe::ProbeSession;
use super::host_api::HostRequest;

/// 单条命令的等待上限。取链本身有 budget，这里只防「工作线程卡死」。
const REPLY_TIMEOUT: Duration = Duration::from_secs(60);

/// 脚本装载（含 inited 前的网络初始化）的超时。以前装载无限期占住工作线程，
/// 一个卡住的脚本就会让后面所有声明探测依次排到 60s 才超时。
const LOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// 脚本首次装载的宽限期：不少 LX 脚本在装载/`inited` 阶段会做版本检查、取 IP 等
/// 网络请求（实测星海音乐源约 5s）。装载耗时不能算进取链的尝试超时，否则脚本
/// 每次都在「刚装好就被外层超时杀掉」，表现成所有自定义源全部超时。
pub const LOAD_GRACE: Duration = Duration::from_secs(9);

/// 一条派给某个脚本常驻线程的请求。
struct Job {
    action: String,
    source: String,
    info: Value,
    timeout_ms: u64,
    reply: Sender<Result<Value, String>>,
    cancel: Arc<AtomicBool>,
}

/// 每个脚本一个常驻线程：第一次调用时装载一次 `ProbeSession`，之后复用同一会话。
/// 不同脚本互不阻塞，同一脚本的并发调用按到达顺序排队。
static SCRIPT_WORKERS: OnceLock<Mutex<HashMap<String, Sender<Job>>>> = OnceLock::new();

fn workers() -> &'static Mutex<HashMap<String, Sender<Job>>> {
    SCRIPT_WORKERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remove_worker(key: &str) {
    if let Ok(mut map) = workers().lock() {
        map.remove(key);
    }
}

fn script_sender(key: &str, code: &str) -> Result<Sender<Job>, String> {
    let mut map = workers()
        .lock()
        .map_err(|_| "内嵌脚本线程表锁中毒".to_string())?;
    if let Some(tx) = map.get(key) {
        return Ok(tx.clone());
    }
    let (tx, rx) = mpsc::channel::<Job>();
    let k = key.to_string();
    let body = code.to_string();
    std::thread::Builder::new()
        .name("tingyu-lx-script".to_string())
        .spawn(move || script_worker_loop(k, body, rx))
        .map_err(|e| format!("启动内嵌脚本线程失败：{e}"))?;
    map.insert(key.to_string(), tx.clone());
    Ok(tx)
}

/// 脚本常驻线程：装载一次，之后逐条派发（每次派发只按该条自己的 timeout 计时）。
fn script_worker_loop(key: String, code: String, rx: Receiver<Job>) {
    let session = ProbeSession::load(&code).map(|s| {
        let _ = s.pump(64);
        s
    });
    match session {
        Ok(s) => {
            while let Ok(job) = rx.recv() {
                if job.cancel.load(Ordering::Relaxed) {
                    continue;
                }
                let limit = if job.timeout_ms == 0 {
                    None
                } else {
                    Some(Duration::from_millis(job.timeout_ms))
                };
                let out = s.dispatch_with_timeout(&job.action, &job.source, &job.info, limit);
                let _ = job.reply.send(out);
            }
        }
        Err(e) => {
            // 装载失败：把排队的调用都回以同一个错误，并把自己从表里摘掉，
            // 下次调用会重新建线程再试（脚本可能刚更新修好了）。
            remove_worker(&key);
            while let Ok(job) = rx.recv() {
                let _ = job.reply.send(Err(e.clone()));
            }
        }
    }
    remove_worker(&key);
}

/// 命令：只有装载与派发两种，外加一个退出。
enum Cmd {
    /// 装载脚本；回 `inited` 载荷（可能为 `None`，脚本没发）。
    Load {
        name: String,
        code: String,
        timeout_ms: u64,
        reply: Sender<Result<Option<Value>, String>>,
        cancel: Arc<AtomicBool>,
    },
    /// 派发 `request` 事件；回脚本返回值。
    Invoke {
        action: String,
        source: String,
        info: Value,
        reply: Sender<Result<Value, String>>,
        cancel: Arc<AtomicBool>,
    },
    /// 装载（同脚本复用会话）并立刻派发：同一条命令里完成，
    /// 并发调用时不会出现「刚装载的脚本被另一路换掉」的竞态。
    Run {
        name: String,
        code: String,
        action: String,
        source: String,
        info: Value,
        timeout_ms: u64,
        reply: Sender<Result<Value, String>>,
        cancel: Arc<AtomicBool>,
    },
    /// 兼容性自检的隔离探针：新开一个会话装载脚本、只回读 `inited` 就丢弃，
    /// 不替换工作线程上常驻的生产会话（坏脚本/超时脚本不污染取链状态）。
    Probe {
        name: String,
        code: String,
        timeout_ms: u64,
        reply: Sender<Result<Option<Value>, String>>,
        cancel: Arc<AtomicBool>,
    },
    Shutdown,
}

/// 进程内 rquickjs 后端（`feature = "lx-rquickjs"`）。
pub struct RquickjsBackend {
    tx: Mutex<Option<Sender<Cmd>>>,
    inited: Mutex<Option<Value>>,
    loaded: Mutex<Option<String>>,
}

impl RquickjsBackend {
    pub fn new() -> Self {
        RquickjsBackend {
            tx: Mutex::new(None),
            inited: Mutex::new(None),
            loaded: Mutex::new(None),
        }
    }

    /// 懒启动工作线程（第一次 load/invoke 时才付线程与 Runtime 的成本）。
    fn channel(&self) -> Result<Sender<Cmd>, String> {
        let mut guard = self.tx.lock().map_err(|_| "内嵌引擎命令锁中毒".to_string())?;
        if let Some(tx) = guard.as_ref() {
            return Ok(tx.clone());
        }
        let (tx, rx) = mpsc::channel::<Cmd>();
        std::thread::Builder::new()
            .name("tingyu-lx-rquickjs".to_string())
            .spawn(move || worker(rx))
            .map_err(|e| format!("启动内嵌引擎线程失败：{e}"))?;
        *guard = Some(tx.clone());
        Ok(tx)
    }

    fn call_load(&self, name: &str, code: &str) -> Result<Option<Value>, String> {
        self.call_load_with(name, code, LOAD_TIMEOUT)
    }

    fn call_load_with(
        &self,
        name: &str,
        code: &str,
        timeout: Duration,
    ) -> Result<Option<Value>, String> {
        let tx = self.channel()?;
        let (rtx, rrx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let _guard = CancelGuard(cancel.clone());
        tx.send(Cmd::Load {
            name: name.to_string(),
            code: code.to_string(),
            timeout_ms: timeout.as_millis().min(u64::MAX as u128) as u64,
            reply: rtx,
            cancel,
        })
        .map_err(|_| "内嵌引擎线程已退出".to_string())?;
        let inited = rrx
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(|_| format!("内嵌引擎装载 {name} 超时（{}s）", REPLY_TIMEOUT.as_secs()))??;
        if let Ok(mut slot) = self.inited.lock() {
            *slot = inited.clone();
        }
        if let Ok(mut slot) = self.loaded.lock() {
            *slot = Some(name.to_string());
        }
        Ok(inited)
    }

    fn call_run(
        &self,
        name: &str,
        code: &str,
        req: &HostRequest,
        timeout: Option<Duration>,
    ) -> Result<Value, String> {
        let tx = self.channel()?;
        let (rtx, rrx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let _guard = CancelGuard(cancel.clone());
        let timeout_ms = timeout
            .map(|d| d.as_millis().min(u64::MAX as u128) as u64)
            .unwrap_or(0);
        tx.send(Cmd::Run {
            name: name.to_string(),
            code: code.to_string(),
            action: req.action.clone(),
            source: req.source.clone(),
            info: req
                .info
                .clone()
                .unwrap_or_else(|| Value::Object(Default::default())),
            timeout_ms,
            reply: rtx,
            cancel,
        })
        .map_err(|_| "内嵌引擎线程已退出".to_string())?;
        let wait = timeout
            .map(|d| (d + LOAD_GRACE).min(REPLY_TIMEOUT))
            .unwrap_or(REPLY_TIMEOUT);
        let out = rrx
            .recv_timeout(wait)
            .map_err(|_| format!("内嵌引擎派发超时（{}s）", REPLY_TIMEOUT.as_secs()))??;
        if let Ok(mut slot) = self.loaded.lock() {
            *slot = Some(name.to_string());
        }
        Ok(out)
    }

    /// 隔离探针：只装载 + 回读 `inited`，带硬超时（QuickJS 中断打断）。
    fn call_probe(
        &self,
        name: &str,
        code: &str,
        timeout: Duration,
    ) -> Result<Option<Value>, String> {
        let tx = self.channel()?;
        let (rtx, rrx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let _guard = CancelGuard(cancel.clone());
        tx.send(Cmd::Probe {
            name: name.to_string(),
            code: code.to_string(),
            timeout_ms: timeout.as_millis().min(u64::MAX as u128) as u64,
            reply: rtx,
            cancel,
        })
        .map_err(|_| "内嵌引擎线程已退出".to_string())?;
        let wait = (timeout + LOAD_GRACE).min(REPLY_TIMEOUT);
        rrx.recv_timeout(wait)
            .map_err(|_| format!("内嵌引擎装载超时（{}ms）", timeout.as_millis().max(1)))?
    }
}

impl Default for RquickjsBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl JsRuntime for RquickjsBackend {
    fn name(&self) -> &'static str {
        "rquickjs"
    }

    fn load(&self, script_name: &str, code: &str) -> Result<(), String> {
        self.call_load(script_name, code).map(|_| ())
    }

    fn invoke(&self, req: &HostRequest) -> Result<Value, String> {
        // `/invoke` 允许带脚本正文：先装载再派发（与 node 宿主的语义一致）。
        if let Some(code) = req.code.as_deref() {
            let name = req.script.clone().unwrap_or_else(|| "inline.js".to_string());
            self.call_load(&name, code)?;
        } else if self.loaded.lock().map(|g| g.is_none()).unwrap_or(true) {
            return Err("内嵌引擎还没装载脚本：先 load 或随请求带 code".to_string());
        }
        let tx = self.channel()?;
        let (rtx, rrx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let _guard = CancelGuard(cancel.clone());
        tx.send(Cmd::Invoke {
            action: req.action.clone(),
            source: req.source.clone(),
            info: req.info.clone().unwrap_or_else(|| Value::Object(Default::default())),
            reply: rtx,
            cancel,
        })
        .map_err(|_| "内嵌引擎线程已退出".to_string())?;
        rrx.recv_timeout(REPLY_TIMEOUT)
            .map_err(|_| format!("内嵌引擎派发超时（{}s）", REPLY_TIMEOUT.as_secs()))?
    }

    fn inited(&self) -> Option<Value> {
        self.inited.lock().ok().and_then(|g| g.clone())
    }

    fn probe_load(
        &self,
        script_name: &str,
        code: &str,
        timeout: Duration,
    ) -> Result<Option<Value>, String> {
        self.call_probe(script_name, code, timeout)
    }

    fn load_and_invoke(
        &self,
        script_name: &str,
        code: &str,
        req: &HostRequest,
    ) -> Result<Value, String> {
        let timeout = req.timeout.map(Duration::from_millis);
        self.call_run(script_name, code, req, timeout)
    }
}

impl Drop for RquickjsBackend {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(Cmd::Shutdown);
            }
        }
    }
}

/// 工作线程主循环：持有唯一的 `ProbeSession`，按命令装载/派发。
fn worker(rx: Receiver<Cmd>) {
    let mut session: Option<ProbeSession> = None;
    let mut loaded_key = String::new();
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Load {
                name,
                code,
                timeout_ms,
                reply,
                cancel,
            } => {
                // 调用方已放弃（提前返回/超时）：别把后面的排队命令也拖死。
                if cancel.load(Ordering::Relaxed) {
                    continue;
                }
                // 同一份脚本重复装载直接复用：取链是热路径，不能每首歌重 eval。
                let key = format!("{name}#{}", short_hash(&code));
                if session.is_some() && key == loaded_key {
                    let inited = session.as_ref().and_then(|s| s.inited());
                    let _ = reply.send(Ok(inited));
                    continue;
                }
                let limit = Duration::from_millis(timeout_ms.max(1));
                match ProbeSession::load_with_timeout(&code, Some(limit)) {
                    Ok(s) => {
                        let inited = s.inited();
                        // 装载后再推一轮：有些脚本把源声明放在 setTimeout 里。
                        let _ = s.pump(64);
                        let inited = inited.or_else(|| s.inited());
                        session = Some(s);
                        loaded_key = key;
                        let _ = reply.send(Ok(inited));
                    }
                    Err(e) => {
                        // 装载失败只影响这次新脚本：`ProbeSession::load` 每次都建全新的
                        // Runtime/Context，失败不会污染已装载的旧会话。旧会话必须保留——
                        // 以前这里把 session 清成 None，一次坏脚本探测（list_script）或
                        // 并发装载失败就会让下一次 invoke 报「内嵌引擎里没有已装载的脚本」。
                        let _ = reply.send(Err(e));
                    }
                }
            }
            Cmd::Invoke {
                action,
                source,
                info,
                reply,
                cancel,
            } => {
                if cancel.load(Ordering::Relaxed) {
                    continue;
                }
                let Some(s) = session.as_ref() else {
                    let _ = reply.send(Err("内嵌引擎里没有已装载的脚本".to_string()));
                    continue;
                };
                let out = s.dispatch(&action, &source, &info);
                let _ = reply.send(out);
            }
            Cmd::Run {
                name,
                code,
                action,
                source,
                info,
                timeout_ms,
                reply,
                cancel,
                } => {
                // 按脚本分发到各自的常驻线程：脚本只装载一次（装载阶段可能做 5s
                // 左右的版本检查），之后复用会话、只按本次派发的 timeout 计时；
                // 不同脚本并行，互不阻塞。以前每次调用新开线程重新装载，装载 5s +
                // 派发 0.5s 必然超过 2.5s/6s 的尝试超时，导致所有脚本全超时。
                let key = format!("{name}#{}", short_hash(&code));
                let job = Job {
                    action,
                    source,
                    info,
                    timeout_ms,
                    reply,
                    cancel,
                };
                match script_sender(&key, &code) {
                    Ok(tx) => {
                        if let Err(mpsc::SendError(job)) = tx.send(job) {
                            remove_worker(&key);
                            match script_sender(&key, &code) {
                                Ok(tx2) => {
                                    if let Err(mpsc::SendError(job)) = tx2.send(job) {
                                        let _ = job.reply.send(Err(
                                            "内嵌脚本线程已退出".to_string(),
                                        ));
                                    }
                                }
                                Err(e) => {
                                    let _ = job.reply.send(Err(e));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let _ = job.reply.send(Err(e));
                    }
                }
            }
            Cmd::Probe {
                name: _name,
                code,
                timeout_ms,
                reply,
                cancel,
            } => {
                if cancel.load(Ordering::Relaxed) {
                    continue;
                }
                let limit = Duration::from_millis(timeout_ms.max(1));
                let out = ProbeSession::load_with_timeout(&code, Some(limit))
                    .map(|s| s.inited());
                let _ = reply.send(out);
            }
            Cmd::Shutdown => break,
        }
    }
}

/// 内容指纹（FNV-1a 64）：只为判断「同一份脚本」，不做安全用途。
fn short_hash(text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// 按当前编译特性给出可用的后端（`None` 表示没有装进来）。
pub fn backend() -> Option<Arc<dyn JsRuntime>> {
    Some(Arc::new(RquickjsBackend::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 最小可跑脚本：注册 request 处理器 + 发 inited。
    const MINI: &str = r#"
const sources = { kw: { name: 'mini', actions: ['musicUrl'], qualitys: ['128k'] } };
lx.on(lx.EVENT_NAMES.request, ({ source, action, info }) => {
  if (action === 'musicUrl') return Promise.resolve('http://kw.example.test/' + info.musicInfo.hash + '.mp3');
  return Promise.resolve('');
});
lx.send(lx.EVENT_NAMES.inited, { openDevTools: false, sources });
"#;

    #[test]
    fn loads_inited_and_dispatches_over_the_channel() {
        let be = RquickjsBackend::new();
        be.load("mini.js", MINI).expect("load");
        // inited 必须被回读（/list 的声明来源）
        let inited = be.inited().expect("inited");
        assert_eq!(
            inited["sources"]["kw"]["name"], "mini",
            "inited 载荷没带源声明：{inited}"
        );
        let req = HostRequest {
            action: "musicUrl".to_string(),
            source: "kw".to_string(),
            info: Some(json!({ "musicInfo": { "hash": "deadbeef" } })),
            ..Default::default()
        };
        let out = be.invoke(&req).expect("invoke");
        assert_eq!(out, json!("http://kw.example.test/deadbeef.mp3"));
    }

    #[test]
    fn send_after_await_is_still_captured() {
        // t43 的结构性坑：`send` 写在 `await` 之后。没有 pump 就永远 0 源。
        let code = r#"
const sources = { wy: { name: 'late', actions: ['musicUrl'], qualitys: ['128k'] } };
lx.on(lx.EVENT_NAMES.request, () => Promise.resolve('x'));
(async () => {
  await new Promise((r) => setTimeout(r, 10));
  lx.send(lx.EVENT_NAMES.inited, { sources });
})();
"#;
        let be = RquickjsBackend::new();
        be.load("late.js", code).expect("load");
        let inited = be.inited().expect("await 之后的 send 必须被捕获");
        assert_eq!(inited["sources"]["wy"]["name"], "late");
    }

    #[test]
    fn load_failure_is_reported_and_not_cached() {
        let be = RquickjsBackend::new();
        let err = be.load("bad.js", "this is not js (((").unwrap_err();
        assert!(err.contains("脚本执行失败") || err.contains("垫片"), "{err}");
        assert!(be.inited().is_none());
        // 失败后还能装载正常脚本（工作线程没被毒死）
        be.load("mini.js", MINI).expect("recover");
        assert!(be.inited().is_some());
    }

    /// 回归：装载超时必须打断脚本并释放工作线程，不能把后面的装载探测全堵死。
    #[test]
    fn slow_load_times_out_without_blocking_next_load() {
        let be = RquickjsBackend::new();
        let started = std::time::Instant::now();
        let err = be
            .call_load_with("hang.js", "while (true) {}", Duration::from_millis(300))
            .unwrap_err();
        assert!(err.contains("超时"), "应返回超时错误：{err}");
        assert!(started.elapsed() < Duration::from_secs(3), "超时没有打断装载");
        be.load("mini.js", MINI).expect("工作线程应还能装载");
        assert!(be.inited().is_some());
    }

    #[test]
    fn same_script_is_not_reloaded() {
        let be = RquickjsBackend::new();
        be.load("mini.js", MINI).expect("first");
        be.load("mini.js", MINI).expect("second");
        assert!(be.inited().is_some());
    }

    /// 回归：一次失败的装载（例如 `/api/lx/scripts` 探测坏脚本）不能把已装载的
    /// 会话清空，否则下一次 invoke 会报「内嵌引擎里没有已装载的脚本」。
    #[test]
    fn failed_load_keeps_previous_session() {
        let be = RquickjsBackend::new();
        be.load("mini.js", MINI).expect("load good");
        let err = be.load("bad.js", "this is not js (((").unwrap_err();
        assert!(err.contains("脚本执行失败") || err.contains("垫片"), "{err}");
        let req = HostRequest {
            action: "musicUrl".to_string(),
            source: "kw".to_string(),
            info: Some(json!({ "musicInfo": { "hash": "cafe" } })),
            ..Default::default()
        };
        let out = be.invoke(&req).expect("旧会话应仍然可派发");
        assert_eq!(out, json!("http://kw.example.test/cafe.mp3"));
        // 坏脚本之后仍能正常换成另一份好脚本（load_and_invoke 懒装载）。
        let alt = MINI.replace("kw.example.test", "alt.example.test");
        let out = be
            .load_and_invoke("alt.js", &alt, &req)
            .expect("load_and_invoke 应重新装载");
        assert_eq!(out, json!("http://alt.example.test/cafe.mp3"));
    }

    /// 回归：多路并发 load_and_invoke 不同脚本时，任何一路都不该拿到
    /// 「没有已装载的脚本」或另一份脚本的结果。
    #[test]
    fn concurrent_load_and_invoke_keeps_scripts_isolated() {
        let be = Arc::new(RquickjsBackend::new());
        let alt = MINI.replace("kw.example.test", "alt.example.test");
        let mut handles = Vec::new();
        for t in 0..8usize {
            let be = be.clone();
            let alt = alt.clone();
            handles.push(std::thread::spawn(move || {
                let (name, code, host) = if t % 2 == 0 {
                    ("mini.js", MINI.to_string(), "kw.example.test")
                } else {
                    ("alt.js", alt, "alt.example.test")
                };
                for i in 0..12 {
                    let req = HostRequest {
                        action: "musicUrl".to_string(),
                        source: "kw".to_string(),
                        info: Some(json!({ "musicInfo": { "hash": format!("h{t}-{i}") } })),
                        ..Default::default()
                    };
                    let out = be
                        .load_and_invoke(name, &code, &req)
                        .unwrap_or_else(|e| panic!("线程 {t} 第 {i} 次失败：{e}"));
                    assert_eq!(
                        out,
                        json!(format!("http://{host}/h{t}-{i}.mp3")),
                        "线程 {t} 第 {i} 次拿到了别的脚本的结果"
                    );
                }
            }));
        }
        for h in handles {
            h.join().expect("并发线程 panic");
        }
    }
}
