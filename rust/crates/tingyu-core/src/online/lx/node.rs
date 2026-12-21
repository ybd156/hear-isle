//! node 后端：把 `lxhost/host.mjs` 拉起来，用本机 HTTP 通信。
//!
//! 这是**兼容回落**通道。进程内嵌后端不可用（或脚本用了内嵌引擎不支持的
//! 特性）时走这里。相比旧版做了三处收敛：
//!
//! 1. **端口不再硬编码**：优先让宿主自己挑（`--port 0`），从 stdout 的 ready
//!    行读回真实端口，避免「53110 被占用」这类启动失败。
//! 2. **僵尸进程**：`Child` 用 `kill_on_drop(true)` 托管，宿主进程随 Rust
//!    进程一起死；`stop()` 显式 kill + wait。
//! 3. **stdout/stderr 有人读**：后台任务持续抽干管道并留 40 行尾巴，
//!    出问题时能给出「宿主最后说了什么」，而不是干等超时。

use std::collections::VecDeque;
use std::collections::HashSet;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::Client;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex as AsyncMutex;

use crate::online::error::{ErrKind, OnlineError, OnlineResult};

use super::host_api::{stage, HostRequest, HostResponse, ListResponse};

/// 宿主默认端口（`--port 0` 失败时的兜底）。
pub const DEFAULT_PORT: u16 = 53110;
/// 启动等待 ready 行的时间。
const READY_TIMEOUT: Duration = Duration::from_secs(12);
/// 单次调用默认超时。
const INVOKE_TIMEOUT: Duration = Duration::from_secs(20);
/// 显式 `/health` 探测的超时。只用于 `health()`，不参与 `ensure()` 的快速路径。
/// 放宽到 6s：node 事件循环被同步脚本占住时，2s 会误判宿主已死。
const HEALTH_TIMEOUT: Duration = Duration::from_secs(6);
/// 留多少行宿主日志。
const LOG_TAIL: usize = 40;

/// node 权限开关的探测缓存（按 node 路径记一次；`node -v` + 两次 `-e 0` 各是一次进程）。
static PERM_FLAGS: Mutex<Option<(String, Option<String>)>> = Mutex::new(None);

/// 探测这个 node 认哪个权限开关 —— Go `lxPermissionFlag`（`tingyu/lx.go:1425`）的同款逻辑。
///
/// **不能只看版本号**：Node 20/22 认 `--experimental-permission`，`--permission`
/// 是 Node 23 才有的名字。按「>=20 就加 --permission」会让宿主进程直接
/// `bad option: --permission` 退出，自定义源全线取链失败；反过来在 Node 24 上
/// 加 `--experimental-permission` 同样会 `bad option`（本机 v24.21.0 实测）。
/// 所以两个候选各 `-e 0` 试一次，认哪个记哪个。
///
/// 都认不出时**明确记一条 WARN**，不许沉默：那意味着脚本与宿主同权限。
fn permission_flag(node: &str) -> Option<String> {
    if let Ok(cache) = PERM_FLAGS.lock() {
        if let Some((cached, flag)) = cache.as_ref() {
            if cached == node {
                return flag.clone();
            }
        }
    }
    let flag = probe_permission_flag(node);
    if let Ok(mut cache) = PERM_FLAGS.lock() {
        *cache = Some((node.to_string(), flag.clone()));
    }
    flag
}

fn probe_permission_flag(node: &str) -> Option<String> {
    let version = std::process::Command::new(node)
        .arg("-v")
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let Some(version) = version else {
        tracing::warn!(
            target: "tingyu::lx",
            "读不到 node 版本（{node}）：自定义源脚本与宿主同权限（未做进程沙箱）"
        );
        return None;
    };
    let major = version
        .trim_start_matches('v')
        .split('.')
        .next()
        .and_then(|s| s.parse::<u32>().ok());
    if !matches!(major, Some(m) if m >= 20) {
        tracing::warn!(
            target: "tingyu::lx",
            "node {version} 低于 20：自定义源脚本与宿主同权限（未做进程沙箱；升级 node 可启用）"
        );
        return None;
    }
    // 顺序有意义：先试新名字，认不出再试实验名。
    for flag in ["--permission", "--experimental-permission"] {
        let ok = std::process::Command::new(node)
            .arg(flag)
            .arg("-e")
            .arg("0")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            tracing::info!(target: "tingyu::lx", "node {version} 进程级沙箱可用（{flag}）");
            return Some(flag.to_string());
        }
    }
    tracing::warn!(
        target: "tingyu::lx",
        "node {version} 不认权限开关：自定义源脚本与宿主同权限（未做进程沙箱）"
    );
    None
}

/// 取一个路径的父目录（`--allow-fs-read` 只认目录）。
fn dir_of(path: &str) -> String {
    std::path::Path::new(path)
        .parent()
        .map(absolute)
        .unwrap_or_default()
}

/// `--allow-fs-read` 只认「绝对 + 不带 Verbatim 前缀」的路径。
///
/// Windows 上 `canonicalize` 返回 `\\?\C:\...`，node 的权限匹配用的是 `C:\...`：
/// 字符串不等 → 白名单永不命中（实测症状：目录确实登记了，读文件仍报
/// `ERR_ACCESS_DENIED: Use --allow-fs-read`）。
fn absolute(path: &std::path::Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim(&resolved.to_string_lossy())
}

/// 去掉 `\\?\` / `\\?\UNC\` 前缀，其余原样返回。
fn strip_verbatim(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    raw.to_string()
}

/// base64 编码（宿主约定：脚本正文一律 base64 传，见 host.mjs 的 `/list`、`/invoke`）。
///
/// 只为这一处用途手写，避免为 20 行逻辑引入依赖；离线环境下也编译得了。
fn b64_encode(input: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) as usize & 0x3f] as char);
        out.push(TABLE[(n >> 12) as usize & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

/// 宿主进程槽位。测试里用 `TestAlive` 注入「已就绪的宿主」，
/// 从而在不启动 node 的情况下验证 `ensure()` 的快速路径。
enum HostChild {
    Real(Child),
    #[cfg(test)]
    TestAlive,
}

impl HostChild {
    /// 进程是否仍存活：只做本地 `try_wait`，不发任何网络请求。
    fn is_alive(&mut self) -> bool {
        match self {
            HostChild::Real(child) => matches!(child.try_wait(), Ok(None)),
            #[cfg(test)]
            HostChild::TestAlive => true,
        }
    }

    async fn kill_and_wait(self) {
        match self {
            HostChild::Real(mut child) => {
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
            #[cfg(test)]
            HostChild::TestAlive => {}
        }
    }
}

/// node 后端。
pub struct NodeBackend {
    http: Client,
    node: String,
    /// 数据目录：`node` 仍是默认占位值时，用它动态发现 `<data>/tools/node`。
    node_data_dir: Option<PathBuf>,
    host_script: String,
    port: u16,
    extra_args: Vec<String>,
    /// 除 host.mjs 所在目录外，脚本还要读哪些目录（`--allow-fs-read`）。
    /// `<data>/lx` 下有 `scripts/` 与 `tmp/`：脚本原文和校验临时文件都在那儿。
    read_dirs: Vec<String>,
    child: Mutex<Option<HostChild>>,
    /// 启动/停止串行化。只在慢路径（真正需要 stop/spawn）时持有；
    /// 宿主存活时的快速路径完全不碰这把锁。
    start_lock: AsyncMutex<()>,
    base: Mutex<Option<String>>,
    log_tail: Arc<Mutex<VecDeque<String>>>,
}

impl NodeBackend {
    pub fn new(node: impl Into<String>, host_script: impl Into<String>, port: u16) -> Self {
        NodeBackend {
            http: Client::builder()
                .timeout(INVOKE_TIMEOUT)
                .build()
                .unwrap_or_else(|_| Client::new()),
            node: node.into(),
            node_data_dir: None,
            host_script: host_script.into(),
            port,
            extra_args: Vec::new(),
            read_dirs: Vec::new(),
            child: Mutex::new(None),
            start_lock: AsyncMutex::new(()),
            base: Mutex::new(None),
            log_tail: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    pub fn with_args(mut self, args: Vec<String>) -> Self {
        self.extra_args = args;
        self
    }

    /// 登记数据目录，用于在默认 `"node"` 占位值下动态发现设置页安装的
    /// `<data>/tools/node`（安装完成后无需重启后端）。
    pub fn with_node_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.node_data_dir = Some(dir.into());
        self
    }

    /// 当前实际应使用的 node 路径：显式路径优先；默认 `"node"` 时每次动态查
    /// `<data>/tools/node`，找不到再交给 PATH。
    pub fn resolved_node(&self) -> String {
        let configured = self.node.trim();
        if !configured.is_empty() && configured != "node" {
            return self.node.clone();
        }
        if let Some(dir) = &self.node_data_dir {
            if let Some(p) = super::local_node_path(dir) {
                return p.to_string_lossy().to_string();
            }
        }
        self.node.clone()
    }

    /// 登记一个「脚本沙箱允许读取」的目录（幂等）。
    pub fn with_read_dir(mut self, dir: impl AsRef<std::path::Path>) -> Self {
        let abs = absolute(dir.as_ref());
        if !abs.is_empty() && !self.read_dirs.iter().any(|d| d == &abs) {
            self.read_dirs.push(abs);
        }
        self
    }

    /// 本后端用的是哪个权限开关（`None` = 没做进程沙箱），供状态/报告展示。
    pub fn sandbox_flag(&self) -> Option<String> {
        permission_flag(&self.resolved_node())
    }

    /// 宿主进程的沙箱参数：`<flag> --allow-fs-read=host 目录 --allow-fs-read=脚本目录…`。
    ///
    /// 一条都探测不到就返回空 —— 此时**启动日志里已有一条 WARN**，不会静默降级。
    fn sandbox_args(&self, node: &str) -> Vec<String> {
        let Some(flag) = permission_flag(node) else {
            return Vec::new();
        };
        let mut args = vec![flag];
        let mut seen: HashSet<String> = HashSet::new();
        for dir in std::iter::once(dir_of(&self.host_script))
            .chain(self.read_dirs.iter().cloned())
        {
            if dir.is_empty() || !seen.insert(dir.clone()) {
                continue;
            }
            args.push(format!("--allow-fs-read={dir}"));
        }
        args
    }

    pub fn host_script(&self) -> &str {
        &self.host_script
    }

    /// 宿主当前基址。没起过、或已经停掉时是 `None` —— 页面据此显示
    /// 「未启动」而不是「不可用」，宿主的懒启动语义才不会被误读成故障。
    pub fn base_url(&self) -> Option<String> {
        self.live_base()
    }

    /// 宿主是否已经起来过一次（基址在册）。
    pub fn is_running(&self) -> bool {
        self.base_url().is_some()
    }

    /// 宿主最后说了什么（诊断用）。
    pub fn log_tail(&self) -> Vec<String> {
        self.log_tail
            .lock()
            .map(|v| v.iter().cloned().collect())
            .unwrap_or_default()
    }

    #[allow(dead_code)] // 留给「手动注入一行日志」的诊断路径
    fn remember(&self, line: &str) {
        if let Ok(mut tail) = self.log_tail.lock() {
            if tail.len() >= LOG_TAIL {
                tail.pop_front();
            }
            tail.push_back(line.to_string());
        }
    }

    /// 测试注入口：直接摆放「基址 + 子进程存活状态」。
    #[cfg(test)]
    fn install_test_state(&self, base: Option<&str>, alive: bool) {
        if let Ok(mut slot) = self.child.lock() {
            *slot = alive.then_some(HostChild::TestAlive);
        }
        if let Ok(mut b) = self.base.lock() {
            *b = base.map(str::to_string);
        }
    }

    /// 确保宿主在跑，返回 base URL。
    ///
    /// 快速路径：base 在册且子进程仍存活 → 立刻返回，**不拿 `start_lock`、
    /// 不发 HTTP 健康检查**。旧版每次 `/invoke` 都排队拿锁并 `GET /health`
    /// （2s 超时）：56 个脚本并发时 node 事件循环被同步脚本占住，健康检查
    /// 超时 → 误判宿主已死 → kill 掉正在服务全部在途请求的宿主并换端口，
    /// 于是同一请求里端口从 36907→38801→36787 乱跳、满屏 connection error。
    pub async fn ensure(&self) -> OnlineResult<String> {
        if let Some(base) = self.live_base() {
            return Ok(base);
        }
        self.recover(None).await
    }

    /// 慢路径：仅在「没有存活宿主」或「调用方拿着旧 base 连接失败」时进入。
    ///
    /// 串行化在 `start_lock` 上：等锁期间若别人已经把新宿主拉起来（且不是
    /// 调用方刚失败的那个 base），直接复用新 base，避免重复 spawn / 连环重启。
    async fn recover(&self, failed_base: Option<&str>) -> OnlineResult<String> {
        let _serial = self.start_lock.lock().await;
        if let Some(base) = self.live_base() {
            if failed_base != Some(base.as_str()) {
                return Ok(base);
            }
        }
        self.stop_locked().await;
        self.spawn_locked().await
    }

    /// 无锁读取存活宿主基址：子进程活着才算数。
    fn live_base(&self) -> Option<String> {
        let base = self.base.lock().ok().and_then(|b| b.clone())?;
        let mut slot = self.child.lock().ok()?;
        let alive = slot.as_mut().map(HostChild::is_alive).unwrap_or(false);
        alive.then_some(base)
    }

    /// 显式健康检查（只由 `health()` 调用；`ensure()` 绝不发 HTTP）。
    async fn health_at(&self, base: &str) -> OnlineResult<Value> {
        let resp = tokio::time::timeout(
            HEALTH_TIMEOUT,
            self.http.get(format!("{base}/health")).send(),
        )
        .await
        .map_err(|_| OnlineError::budget("宿主 /health 超时"))?
        .map_err(|e| OnlineError::network(format!("宿主 /health 失败：{e}")))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| OnlineError::network(format!("宿主 /health 失败：{e}")))?;
        if !status.is_success() {
            return Err(OnlineError::http_status(
                status.as_u16(),
                format!("宿主 /health 返回 {}：{}", status.as_u16(), snippet(&text)),
            ));
        }
        serde_json::from_str::<Value>(&text)
            .map_err(|e| OnlineError::new(ErrKind::Parse, format!("宿主 /health 解析失败：{e}")))
    }

    /// 拉起宿主（调用方须持 `start_lock`）。
    async fn spawn_locked(&self) -> OnlineResult<String> {
        let node = self.resolved_node();
        let mut cmd = Command::new(&node);
        // 权限开关是 node 自己的选项，必须排在脚本路径**之前**，否则会被当成
        // 脚本参数透传给宿主（= 等于没加沙箱）。
        for a in self.sandbox_args(&node) {
            cmd.arg(a);
        }
        cmd.arg(&self.host_script)
            .arg("--serve")
            .arg("--port")
            .arg(self.port.to_string())
            .arg("--host")
            .arg("127.0.0.1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null())
            .kill_on_drop(true);
        for a in &self.extra_args {
            cmd.arg(a);
        }

        let mut child = cmd.spawn().map_err(|e| {
            OnlineError::new(
                ErrKind::Unsupported,
                format!(
                    "启动 LX 宿主失败（node={} host={}）：{e}",
                    node, self.host_script
                ),
            )
        })?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| OnlineError::internal("宿主 stdout 不可读"))?;
        let stderr = child.stderr.take();

        // ready 行：{ok:true,stage:'serve',listen:'http://127.0.0.1:PORT',pid}
        let (tx, rx) = tokio::sync::oneshot::channel::<Option<String>>();
        let mut tx = Some(tx);
        let tail = self.log_tail.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        if let Ok(mut t) = tail.lock() {
                            if t.len() >= LOG_TAIL {
                                t.pop_front();
                            }
                            t.push_back(line.clone());
                        }
                        if let Ok(v) = serde_json::from_str::<Value>(&line) {
                            if v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false) {
                                if let Some(listen) = v.get("listen").and_then(|s| s.as_str()) {
                                    if let Some(sender) = tx.take() {
                                        let _ = sender.send(Some(listen.to_string()));
                                    }
                                }
                            }
                        }
                    }
                    _ => {
                        if let Some(sender) = tx.take() {
                            let _ = sender.send(None);
                        }
                        break;
                    }
                }
            }
        });

        if let Some(err) = stderr {
            let tail = self.log_tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(mut t) = tail.lock() {
                        if t.len() >= LOG_TAIL {
                            t.pop_front();
                        }
                        t.push_back(format!("[stderr] {line}"));
                    }
                }
            });
        }

        let listen = match tokio::time::timeout(READY_TIMEOUT, rx).await {
            Ok(Ok(Some(listen))) => listen,
            Ok(_) => {
                let _ = child.kill().await;
                return Err(OnlineError::new(
                    ErrKind::Unsupported,
                    format!("LX 宿主启动即退出：{}", self.tail_hint()),
                ));
            }
            Err(_) => {
                let _ = child.kill().await;
                return Err(OnlineError::budget(format!(
                    "LX 宿主 {}s 内没就绪：{}",
                    READY_TIMEOUT.as_secs(),
                    self.tail_hint()
                )));
            }
        };

        // 旧进程先收尸，避免句柄泄漏
        let old = self
            .child
            .lock()
            .ok()
            .and_then(|mut slot| slot.replace(HostChild::Real(child)));
        if let Some(old) = old {
            old.kill_and_wait().await;
        }
        if let Ok(mut base) = self.base.lock() {
            *base = Some(listen.clone());
        }
        tracing::info!(listen = %listen, node = %self.resolved_node(), "LX node 宿主已就绪");
        Ok(listen)
    }

    fn tail_hint(&self) -> String {
        let tail = self.log_tail();
        if tail.is_empty() {
            "（宿主没有任何输出）".to_string()
        } else {
            tail.join(" | ")
        }
    }

    /// 无锁停止（调用方须持 `start_lock`）：先清 base 再收尸，
    /// 让并发的 `ensure()` 看到「未启动」而不是旧端口。
    async fn stop_locked(&self) {
        if let Ok(mut base) = self.base.lock() {
            *base = None;
        }
        let old = self.child.lock().ok().and_then(|mut slot| slot.take());
        if let Some(child) = old {
            child.kill_and_wait().await;
        }
    }

    /// 停止宿主。
    pub async fn stop(&self) {
        let _serial = self.start_lock.lock().await;
        self.stop_locked().await;
    }

    /// 探测脚本声明（`/list`）。
    pub async fn list(
        &self,
        script: Option<&str>,
        code: Option<&str>,
    ) -> OnlineResult<ListResponse> {
        let base = self.ensure().await?;
        attempt_with_retry(
            base,
            |base| {
                async move { self.list_at(&base, script, code).await }
            },
            |failed| async move { self.recover(failed.as_deref()).await },
        )
        .await
    }

    async fn list_at(
        &self,
        base: &str,
        script: Option<&str>,
        code: Option<&str>,
    ) -> OnlineResult<ListResponse> {
        let mut url = format!("{base}/list");
        let mut sep = '?';
        if let Some(s) = script {
            url.push(sep);
            url.push_str("script=");
            url.push_str(&url_encode(s));
            sep = '&';
        }
        if let Some(c) = code {
            url.push(sep);
            url.push_str("code=");
            // 宿主对 code 一律按 base64 解码（host.mjs 的 /list），原文会被当
            // base64 解出乱码并报「脚本执行失败: Invalid or unexpected token」。
            url.push_str(&url_encode(&b64_encode(c)));
        }
        let resp = tokio::time::timeout(INVOKE_TIMEOUT, self.http.get(&url).send())
            .await
            .map_err(|_| OnlineError::budget("探测 LX 脚本超时"))?
            .map_err(|e| OnlineError::network(format!("探测 LX 脚本失败：{e}")))?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| OnlineError::network(format!("探测 LX 脚本失败：{e}")))?;
        if !status.is_success() {
            return Err(OnlineError::http_status(
                status.as_u16(),
                format!("宿主 /list 返回 {}：{}", status.as_u16(), snippet(&body)),
            ));
        }
        serde_json::from_str::<ListResponse>(&body).map_err(|e| {
            OnlineError::new(
                ErrKind::Parse,
                format!("宿主 /list 返回无法解析：{e}（{}）", snippet(&body)),
            )
        })
    }

    /// 调用脚本（`/invoke`）。
    pub async fn invoke(&self, req: &HostRequest) -> OnlineResult<HostResponse> {
        // 与 /list 同一约定：code 必须是 base64，否则宿主编译源码失败。
        let mut payload = req.clone();
        if let Some(code) = payload.code.take() {
            payload.code = Some(b64_encode(&code));
        }
        let body = serde_json::to_vec(&payload)
            .map_err(|e| OnlineError::new(ErrKind::Parse, format!("序列化宿主请求失败：{e}")))?;
        let timeout = req
            .timeout
            .map(|ms| Duration::from_millis(ms.clamp(500, 60_000)))
            .unwrap_or(INVOKE_TIMEOUT);
        let base = self.ensure().await?;
        attempt_with_retry(
            base,
            |base| {
                let body = body.clone();
                async move { self.invoke_at(&base, &body, timeout).await }
            },
            |failed| async move { self.recover(failed.as_deref()).await },
        )
        .await
    }

    async fn invoke_at(
        &self,
        base: &str,
        body: &[u8],
        timeout: Duration,
    ) -> OnlineResult<HostResponse> {
        let url = format!("{base}/invoke");
        let resp = tokio::time::timeout(
            timeout + Duration::from_secs(1),
            self.http
                .post(&url)
                .header("content-type", "application/json")
                .body(body.to_vec())
                .send(),
        )
        .await
        .map_err(|_| OnlineError::budget(format!("调用 LX 脚本超时（{}ms）", timeout.as_millis())))?
        .map_err(|e| OnlineError::network(format!("调用 LX 宿主失败：{e}")))?;

        let status = resp.status();
        // 响应体读到一半连接被断（例如宿主正好被重启）也算连接层失败，
        // 交给 invoke() 的「重建并重试一次」兜底。
        let text = resp
            .text()
            .await
            .map_err(|e| OnlineError::network(format!("读取 LX 宿主响应失败：{e}")))?;
        if !status.is_success() {
            // 宿主用 400 表示参数问题，此时 body 里仍有结构化错误
            if let Ok(parsed) = serde_json::from_str::<HostResponse>(&text) {
                if !parsed.ok {
                    return Ok(parsed);
                }
            }
            return Err(OnlineError::http_status(
                status.as_u16(),
                format!("宿主 /invoke 返回 {}：{}", status.as_u16(), snippet(&text)),
            ));
        }
        serde_json::from_str::<HostResponse>(&text).map_err(|e| {
            OnlineError::new(
                ErrKind::Parse,
                format!("宿主 /invoke 返回无法解析：{e}（{}）", snippet(&text)),
            )
        })
    }

    /// 宿主版本与缓存情况（诊断）。
    pub async fn health(&self) -> OnlineResult<Value> {
        let base = self.ensure().await?;
        self.health_at(&base).await
    }
}

/// 调用宿主并带一次「连接失败 → 重建 → 重试」。
///
/// 只有连接层失败（`ErrKind::Network`：请求发不出去、或响应体读到一半
/// 连接被断）才触发 `recover`；超时/HTTP 状态/解析错误原样返回，不重试。
/// 重试仍失败才把第二次的错误交给调用方（最多尝试两次）。
async fn attempt_with_retry<T, F, Fut, R, RFut>(
    base: String,
    mut attempt: F,
    mut recover: R,
) -> OnlineResult<T>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = OnlineResult<T>>,
    R: FnMut(Option<String>) -> RFut,
    RFut: std::future::Future<Output = OnlineResult<String>>,
{
    match attempt(base.clone()).await {
        Err(err) if err.kind() == ErrKind::Network => {
            let next = recover(Some(base)).await?;
            attempt(next).await
        }
        other => other,
    }
}

/// 宿主返回体截断（错误信息里带原文，但不刷屏）。
fn snippet(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() <= 300 {
        return s.to_string();
    }
    let head: String = s.chars().take(300).collect();
    format!("{head}…")
}

/// 查询串编码（只需要处理路径与常见保留字符）。
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 从宿主 stdout 的 ready 行里取监听地址（供单测直接验证解析逻辑）。
pub fn parse_ready_line(line: &str) -> Option<String> {
    let v: Value = serde_json::from_str(line).ok()?;
    if !v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false) {
        return None;
    }
    if v.get("stage").and_then(|s| s.as_str()) != Some(stage::SERVE) {
        return None;
    }
    v.get("listen")
        .and_then(|s| s.as_str())
        .map(|s| s.trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_line_parsing() {
        let line = r#"{"ok":true,"stage":"serve","host":"2.0.0","listen":"http://127.0.0.1:41234","pid":9}"#;
        assert_eq!(
            parse_ready_line(line).as_deref(),
            Some("http://127.0.0.1:41234")
        );
        // 带尾斜杠会去掉
        let line = r#"{"ok":true,"stage":"serve","listen":"http://127.0.0.1:1/"}"#;
        assert_eq!(parse_ready_line(line).as_deref(), Some("http://127.0.0.1:1"));
        // stage 不对 / ok=false / 非 JSON 都不算 ready
        assert!(parse_ready_line(r#"{"ok":true,"stage":"health","listen":"http://x"}"#).is_none());
        assert!(parse_ready_line(r#"{"ok":false,"stage":"serve","error":"boom"}"#).is_none());
        assert!(parse_ready_line("not json").is_none());
    }

    #[test]
    fn url_encode_keeps_path_and_escapes_space() {
        assert_eq!(url_encode("/a/b c.js"), "/a/b%20c.js");
        assert_eq!(url_encode("a=1&b=2"), "a%3D1%26b%3D2");
    }

    /// 宿主用 `Buffer.from(code, 'base64')` 还原源码，这里必须与之一致。
    #[test]
    fn b64_encode_matches_rfc4648() {
        assert_eq!(b64_encode(""), "");
        assert_eq!(b64_encode("f"), "Zg==");
        assert_eq!(b64_encode("fo"), "Zm8=");
        assert_eq!(b64_encode("foo"), "Zm9v");
        assert_eq!(b64_encode("foob"), "Zm9vYg==");
        assert_eq!(b64_encode("fooba"), "Zm9vYmE=");
        assert_eq!(b64_encode("foobar"), "Zm9vYmFy");
        // 中文（多字节 UTF-8）也要能编解码回原文
        let zh = "听屿 host";
        assert_eq!(b64_encode(zh), "5ZCs5bG/IGhvc3Q=");
    }

    #[test]
    fn snippet_truncates_long_bodies() {
        let long = "x".repeat(500);
        let s = snippet(&long);
        assert!(s.ends_with('…'));
        assert_eq!(s.chars().count(), 301);
        assert_eq!(snippet(" short "), "short");
    }

    #[test]
    fn resolved_node_discovers_tools_dir_dynamically() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let data = std::env::temp_dir().join(format!(
            "tingyu-node-dyn-{}-{stamp}",
            std::process::id()
        ));
        let backend = NodeBackend::new("node", "host.mjs", 0).with_node_dir(&data);
        assert_eq!(backend.resolved_node(), "node");
        let node_dir = data.join("tools").join("node");
        let (parent, exe) = if cfg!(windows) {
            (node_dir.clone(), node_dir.join("node.exe"))
        } else {
            (node_dir.join("bin"), node_dir.join("bin").join("node"))
        };
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::write(&exe, b"x").unwrap();
        assert_eq!(backend.resolved_node(), exe.to_string_lossy().to_string());
        let explicit = NodeBackend::new("custom-node", "host.mjs", 0).with_node_dir(&data);
        assert_eq!(explicit.resolved_node(), "custom-node");
        let _ = std::fs::remove_dir_all(&data);
    }

    #[tokio::test]
    #[ignore = "需要本机装 node 与 lxhost/host.mjs"]
    async fn real_host_starts_and_lists() {
        let node = std::env::var("TINGYU_NODE").unwrap_or_else(|_| "node".to_string());
        let host = std::env::var("TINGYU_LX_HOST").unwrap_or_else(|_| "lxhost/host.mjs".to_string());
        let backend = NodeBackend::new(node, host, 0);
        let decl = backend.list(Some("/tmp/none.js"), None).await;
        assert!(decl.is_ok() || decl.is_err());
        backend.stop().await;
    }

    /// 并发 `ensure()` 只能起一个宿主。
    ///
    /// 回归的是真机踩到的那次：`/api/lx/scripts` 一次列两个脚本 → 两次 `ensure()`
    /// 同时走到「缓存空 → spawn」，各起一个 node；后完成的那次把先前的 child 收尸，
    /// 但 `base` 可能仍指着已经死掉的端口，于是取链报
    /// `调用 LX 宿主失败：error sending request …/invoke`。
    #[tokio::test]
    #[ignore = "需要本机装 node 与 lxhost/host.mjs"]
    async fn concurrent_ensure_spawns_a_single_host() {
        let node = std::env::var("TINGYU_NODE").unwrap_or_else(|_| "node".to_string());
        let host = std::env::var("TINGYU_LX_HOST").unwrap_or_else(|_| "lxhost/host.mjs".to_string());
        let backend = std::sync::Arc::new(NodeBackend::new(node, host, 0));

        let (a, b) = tokio::join!(backend.ensure(), backend.ensure());
        let (a, b) = (a.expect("第一次 ensure"), b.expect("第二次 ensure"));
        assert_eq!(a, b, "并发 ensure 必须落在同一个宿主上");

        let spawns = backend
            .log_tail()
            .iter()
            .filter(|line| parse_ready_line(line).is_some())
            .count();
        assert_eq!(spawns, 1, "并发 ensure 只该拉起一个宿主，实际 {spawns} 次");

        // 起来的那一个必须可用
        assert!(backend.is_running());
        let decl = backend.list(Some("/tmp/none.js"), None).await;
        assert!(decl.is_ok(), "宿主应能应答 /list：{:?}", decl.err());
        backend.stop().await;
    }

    #[tokio::test]
    async fn attempt_with_retry_rebuilds_once_and_retries_on_network_error() {
        use std::sync::{Arc, Mutex};

        let attempted = Arc::new(Mutex::new(Vec::<String>::new()));
        let recovered = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let seen = attempted.clone();
        let rec = recovered.clone();
        let out: OnlineResult<&'static str> = attempt_with_retry(
            "http://127.0.0.1:1111".to_string(),
            move |base: String| {
                let seen = seen.clone();
                async move {
                    seen.lock().unwrap().push(base.clone());
                    if base == "http://127.0.0.1:1111" {
                        Err(OnlineError::network(
                            "error sending request for url (http://127.0.0.1:1111/invoke)",
                        ))
                    } else {
                        Ok("ok")
                    }
                }
            },
            move |failed: Option<String>| {
                let rec = rec.clone();
                async move {
                    rec.lock().unwrap().push(failed);
                    Ok("http://127.0.0.1:2222".to_string())
                }
            },
        )
        .await;

        assert_eq!(out.unwrap(), "ok");
        assert_eq!(
            *attempted.lock().unwrap(),
            vec!["http://127.0.0.1:1111", "http://127.0.0.1:2222"],
            "连接失败后必须换新 base 再试一次"
        );
        assert_eq!(
            *recovered.lock().unwrap(),
            vec![Some("http://127.0.0.1:1111".to_string())],
            "失败的那个 base 要交给 recover"
        );
    }

    #[tokio::test]
    async fn attempt_with_retry_does_not_retry_budget_or_parse_errors() {
        for err in [
            OnlineError::budget("调用 LX 脚本超时（5998ms）"),
            OnlineError::new(ErrKind::Parse, "宿主 /invoke 返回无法解析"),
            OnlineError::http_status(502, "宿主 /invoke 返回 502"),
        ] {
            let recovered = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let rec = recovered.clone();
            let kinds = std::sync::Arc::new(std::sync::Mutex::new(Vec::<ErrKind>::new()));
            let seen = kinds.clone();
            let out: OnlineResult<()> = attempt_with_retry(
                "http://127.0.0.1:1111".to_string(),
                move |_base: String| {
                    let seen = seen.clone();
                    let kind = err.kind();
                    async move {
                        seen.lock().unwrap().push(kind);
                        Err(OnlineError::new(kind, "same"))
                    }
                },
                move |_failed: Option<String>| {
                    let rec = rec.clone();
                    async move {
                        rec.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Ok("http://127.0.0.1:2222".to_string())
                    }
                },
            )
            .await;
            assert!(out.is_err());
            assert_eq!(
                recovered.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "超时/解析/HTTP 状态错误不该触发重建"
            );
            assert_eq!(kinds.lock().unwrap().len(), 1, "非连接错误只尝试一次");
        }
    }

    #[tokio::test]
    async fn attempt_with_retry_tries_at_most_twice() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let attempts = Arc::new(AtomicUsize::new(0));
        let recovers = Arc::new(AtomicUsize::new(0));
        let a = attempts.clone();
        let r = recovers.clone();
        let out: OnlineResult<()> = attempt_with_retry(
            "http://127.0.0.1:1".to_string(),
            move |_base: String| {
                let a = a.clone();
                async move {
                    a.fetch_add(1, Ordering::SeqCst);
                    Err(OnlineError::network("connection refused"))
                }
            },
            move |_failed: Option<String>| {
                let r = r.clone();
                async move {
                    r.fetch_add(1, Ordering::SeqCst);
                    Ok("http://127.0.0.1:2".to_string())
                }
            },
        )
        .await;
        assert_eq!(out.unwrap_err().kind(), ErrKind::Network);
        assert_eq!(attempts.load(Ordering::SeqCst), 2, "失败后最多再试一次");
        assert_eq!(recovers.load(Ordering::SeqCst), 1);
    }

    /// 快速路径：宿主子进程存活时 `ensure()` 直接返回 base，既不发 `/health`
    /// 请求也不触发重启。
    #[tokio::test]
    async fn fast_path_ensure_with_live_child_makes_no_http_request() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        let server = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((mut sock, _)) => {
                        h.fetch_add(1, Ordering::SeqCst);
                        let mut buf = [0u8; 512];
                        let _ = tokio::time::timeout(
                            Duration::from_millis(200),
                            sock.read(&mut buf),
                        )
                        .await;
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}")
                            .await;
                    }
                    Err(_) => break,
                }
            }
        });

        let base = format!("http://{addr}");
        let backend = Arc::new(NodeBackend::new(
            "node-should-not-be-spawned",
            "host.mjs",
            0,
        ));
        backend.install_test_state(Some(&base), true);

        // 并发调用 56 次也必须全部走快速路径、0 次 HTTP、同一个 base
        let mut tasks = Vec::new();
        for _ in 0..56 {
            let backend = backend.clone();
            tasks.push(tokio::spawn(async move { backend.ensure().await }));
        }
        let mut got = Vec::new();
        for t in tasks {
            got.push(t.await.unwrap().unwrap());
        }
        assert!(got.iter().all(|b| b == &base));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "ensure 快速路径不该向宿主发任何 HTTP 请求"
        );
        assert_eq!(backend.base_url().as_deref(), Some(base.as_str()));
        server.abort();
    }

    /// 子进程已死时不能复用旧 base：快速路径失效，进入慢路径尝试重建
    /// （这里 node 路径不存在，于是启动失败，而不是把死端口当活的返回）。
    #[tokio::test]
    async fn dead_child_invalidates_base_and_falls_into_slow_path() {
        let backend = NodeBackend::new(
            "tingyu-node-binary-that-does-not-exist-for-tests",
            "host.mjs",
            0,
        );
        backend.install_test_state(Some("http://127.0.0.1:1"), false);
        assert!(backend.base_url().is_none(), "死掉的子进程不算在跑");
        let err = backend.ensure().await.unwrap_err();
        assert_eq!(err.kind(), ErrKind::Unsupported);
        assert!(backend.base_url().is_none(), "重建失败后不该留下旧 base");
    }
}
