//! 系统与维护类接口：网络信息、监听地址、重启、外部工具、开机自启、
//! 缓存清理、用户权限。
//!
//! 这些 handler 与飞牛兼容层无关（`/music/api/v1/*` 不暴露它们），所以
//! 业务逻辑留在本文件里；只有真正被两边共用的能力才下沉到 `domain`。

use std::collections::HashMap;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::{admin, auth, json_body, ok, St};
use crate::envelope::ApiError;
use crate::util::{human_bytes, now_unix, q_trim};

// ── 网络信息 ──────────────────────────────────────────────────────────────

/// 取本机对外 IPv4：连一个外部地址但不发数据，只为让内核选出出口网卡。
pub(crate) fn local_ipv4() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for probe in ["8.8.8.8:80", "114.114.114.114:80", "223.5.5.5:80"] {
        let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
            continue;
        };
        if sock.connect(probe).is_err() {
            continue;
        }
        let Ok(addr) = sock.local_addr() else {
            continue;
        };
        let ip = addr.ip().to_string();
        if ip != "0.0.0.0" && !out.contains(&ip) {
            out.push(ip);
        }
    }
    if out.is_empty() {
        out.push("127.0.0.1".to_string());
    }
    out
}

pub(crate) fn port_of(addr: &str, def: &str) -> String {
    match addr.rsplit_once(':') {
        Some((_, p)) if !p.is_empty() => p.to_string(),
        _ => def.to_string(),
    }
}

pub async fn net(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let addr = st.cfg.listen_addr();
    let port = port_of(&addr, "52100");
    let ips = local_ipv4();
    let mut urls: Vec<Value> = Vec::new();
    for ip in ips.iter() {
        urls.push(json!({
            "label": if ip == "127.0.0.1" { "本机（HTTP）" } else { "浏览器（HTTP）" },
            "url": format!("http://{ip}:{port}"),
            "ip": ip,
        }));
    }
    Ok(ok(json!({
        "httpAddr": addr,
        "httpPort": port,
        "ips": ips,
        "urls": urls,
    })))
}

// ── 监听地址（runtime.json） ──────────────────────────────────────────────

#[derive(Debug, Clone, Default, Deserialize, serde::Serialize)]
struct RuntimeConfig {
    #[serde(default)]
    addr: String,
}

fn runtime_path(data_dir: &Path) -> PathBuf {
    data_dir.join("runtime.json")
}

fn load_runtime(data_dir: &Path) -> RuntimeConfig {
    std::fs::read(runtime_path(data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_runtime(data_dir: &Path, rc: &RuntimeConfig) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(rc).map_err(|e| e.to_string())?;
    let path = runtime_path(data_dir);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &body).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// `:52100`、`0.0.0.0:52100`、`[::]:52100`、`1.2.3.4:80` 都算合法。
fn valid_listen(addr: &str) -> bool {
    let addr = addr.trim();
    if addr.is_empty() || addr.len() > 64 {
        return false;
    }
    if !addr.contains(':') {
        return false;
    }
    let port = port_of(addr, "");
    match port.parse::<u32>() {
        Ok(n) => (1..65536).contains(&n),
        Err(_) => false,
    }
}

pub async fn net_listen_get(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let saved = load_runtime(st.data_dir());
    Ok(ok(json!({
        "running": { "addr": st.cfg.listen_addr() },
        "saved": { "addr": saved.addr },
    })))
}

#[derive(Deserialize)]
pub struct AddrBody {
    #[serde(default)]
    pub addr: String,
}

pub async fn net_listen_set(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let b: AddrBody = json_body(&body, 1 << 14, "请求体不是合法 JSON")?;
    let addr = b.addr.trim().to_string();
    if !valid_listen(&addr) {
        return Err(ApiError::bad_request(
            "HTTP 监听地址格式不对，应形如 :52100 或 0.0.0.0:52100",
        ));
    }
    save_runtime(st.data_dir(), &RuntimeConfig { addr: addr.clone() })
        .map_err(|e| ApiError::internal(format!("写入 runtime.json 失败: {e}")))?;
    Ok(ok(json!({
        "addr": addr,
        "saved": true,
        "restartRequired": true,
        "restartUrl": "/api/system/restart",
    })))
}

// ── 重启 ──────────────────────────────────────────────────────────────────

pub async fn system_restart(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    if st.restart_requested() {
        return Err(ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "重启已在执行中，请等几秒再刷新",
        ));
    }
    let exe = std::env::current_exe()
        .map_err(|e| ApiError::internal(format!("取不到的当前程序路径: {e}")))?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    st.request_restart();
    let mut cmd = std::process::Command::new(&exe);
    cmd.args(&args);
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    // 先落盘再起新进程：新进程会立刻抢端口，旧进程必须已经不再监听。
    st.db.save();
    match cmd.spawn() {
        Ok(child) => {
            let pid = child.id() as i64;
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(600));
                // 与 library_api::restart 同一条规矩：有意退出也要留痕。
                tracing::warn!(
                    "[exit] 重启完成交接：新进程 pid={pid} 已拉起，本进程 pid={} 退出（exit(0)）",
                    std::process::id()
                );
                // 交接退出同样不跑 Drop：先放数据目录锁，新进程才能接手。
                crate::instlock::release_current();
                std::process::exit(0);
            });
            Ok(ok(json!({ "restarting": true, "pid": pid })))
        }
        Err(e) => {
            st.db.save();
            Err(ApiError::internal(format!(
                "启动新进程失败: {e}（服务已停止，请手动启动）"
            )))
        }
    }
}

// ── 外部工具（ffmpeg / node） ─────────────────────────────────────────────

const FFMPEG_URL: &str =
    "https://github.com/eugeneware/ffmpeg-static/releases/latest/download/ffmpeg-win32-x64.gz";

fn tools_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("tools")
}

fn which(name: &str) -> String {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let exts: Vec<String> = if cfg!(windows) {
        vec![
            "exe".to_string(),
            "cmd".to_string(),
            "bat".to_string(),
            String::new(),
        ]
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&path) {
        for ext in exts.iter() {
            let cand = if ext.is_empty() {
                dir.join(name)
            } else {
                dir.join(format!("{name}.{ext}"))
            };
            if cand.is_file() {
                return cand.to_string_lossy().to_string();
            }
        }
    }
    String::new()
}

fn ffmpeg_path(data_dir: &Path) -> String {
    let local = tools_dir(data_dir).join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
    if local.is_file() {
        return local.to_string_lossy().to_string();
    }
    which("ffmpeg")
}

/// Node 可执行文件：`TINGYU_NODE` 显式指定 → `<data>/tools/node`（设置页一键安装）
/// → PATH。与 `tingyu_core::online::lx::LxEngine` 的解析优先级保持一致。
fn node_path(data_dir: &Path) -> String {
    if let Ok(v) = std::env::var("TINGYU_NODE") {
        let v = v.trim();
        if !v.is_empty() {
            if v.contains('/') || v.contains('\\') {
                return if Path::new(v).is_file() {
                    v.to_string()
                } else {
                    String::new()
                };
            }
            return which(v);
        }
    }
    if let Some(p) = tingyu_core::online::lx::local_node_path(data_dir) {
        return p.to_string_lossy().to_string();
    }
    which("node")
}

/// 取工具版本的第一行，最长 120 字符（Go 版同样截断）。
fn tool_version(exe: &str, flag: &str) -> String {
    if exe.is_empty() {
        return String::new();
    }
    let out = std::process::Command::new(exe).arg(flag).output();
    let Ok(out) = out else {
        return String::new();
    };
    let text = if out.stdout.is_empty() {
        String::from_utf8_lossy(&out.stderr).to_string()
    } else {
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let line = text.lines().next().unwrap_or("").trim().to_string();
    line.chars().take(120).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolKind {
    Ffmpeg,
    Node,
}

impl ToolKind {
    /// 默认（不带 `tool` 参数或空串）仍安装 FFmpeg，兼容旧前端。
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "ffmpeg" => Some(Self::Ffmpeg),
            "node" | "nodejs" | "node.js" => Some(Self::Node),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Node => "node",
        }
    }
}

struct ToolSlot {
    running: bool,
    error: String,
}

impl ToolSlot {
    const fn new() -> Self {
        Self {
            running: false,
            error: String::new(),
        }
    }
}

struct InstallState {
    ffmpeg: ToolSlot,
    node: ToolSlot,
}

impl InstallState {
    const fn new() -> Self {
        Self {
            ffmpeg: ToolSlot::new(),
            node: ToolSlot::new(),
        }
    }

    fn slot(&self, kind: ToolKind) -> &ToolSlot {
        match kind {
            ToolKind::Ffmpeg => &self.ffmpeg,
            ToolKind::Node => &self.node,
        }
    }

    fn slot_mut(&mut self, kind: ToolKind) -> &mut ToolSlot {
        match kind {
            ToolKind::Ffmpeg => &mut self.ffmpeg,
            ToolKind::Node => &mut self.node,
        }
    }
}

static INSTALL: Mutex<InstallState> = Mutex::new(InstallState::new());

pub async fn tools(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let ff = ffmpeg_path(st.data_dir());
    let node = node_path(st.data_dir());
    let (installing, err, node_installing, node_err) = {
        let g = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
        let f = g.slot(ToolKind::Ffmpeg);
        let n = g.slot(ToolKind::Node);
        (f.running, f.error.clone(), n.running, n.error.clone())
    };
    Ok(ok(json!({
        "ffmpeg": {
            "installed": !ff.is_empty(),
            "path": ff,
            "version": tool_version(&ff, "-version"),
            "installing": installing,
            "error": err,
            "url": FFMPEG_URL,
            "note": "转码 APE/WMA/DSF 等浏览器放不了的格式要用它；不装也能听 flac/mp3",
        },
        "node": {
            "installed": !node.is_empty(),
            "path": node,
            "version": tool_version(&node, "-v"),
            "optional": true,
            "installing": node_installing,
            "error": node_err,
            "url": crate::api::tool_install::NODE_DIST_BASE,
            "note": "可选：进程内嵌引擎已能跑大部分洛雪脚本；一键安装会下载当前平台 Node.js LTS 到 data/tools/node，供 LX node 后端自动使用",
        },
    })))
}

pub async fn tools_install(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let raw = q_trim(&q, "tool");
    let kind = ToolKind::parse(&raw).ok_or_else(|| {
        ApiError::bad_request(format!("未知工具：{raw}（可选 ffmpeg / node）"))
    })?;
    {
        let mut g = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
        let slot = g.slot_mut(kind);
        if slot.running {
            return Err(ApiError::new(
                axum::http::StatusCode::CONFLICT,
                "正在安装中，请稍候",
            ));
        }
        slot.running = true;
        slot.error.clear();
    }
    let dir = tools_dir(st.data_dir());
    tokio::spawn(async move {
        let result = match kind {
            ToolKind::Ffmpeg => download_ffmpeg(&dir).await,
            ToolKind::Node => crate::api::tool_install::install_node_into(&dir).await,
        };
        let mut g = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
        let slot = g.slot_mut(kind);
        slot.running = false;
        slot.error = match result {
            Ok(()) => String::new(),
            Err(e) => e,
        };
    });
    Ok(ok(json!({ "started": true, "tool": kind.as_str() })))
}

/// 拉静态构建、解 gzip、落到 `<dir>/ffmpeg`（先写临时文件再改名，避免半截文件）。
async fn download_ffmpeg(dir: &Path) -> Result<(), String> {
    use std::io::Read;
    std::fs::create_dir_all(dir).map_err(|e| format!("建目录失败：{e}"))?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| format!("建客户端失败：{e}"))?;
    let resp = client
        .get(FFMPEG_URL)
        .send()
        .await
        .map_err(|e| format!("下载失败：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("下载失败：HTTP {}", resp.status().as_u16()));
    }
    let raw = resp
        .bytes()
        .await
        .map_err(|e| format!("下载失败：{e}"))?;
    let mut gz = flate2::read::GzDecoder::new(raw.as_ref());
    let mut buf: Vec<u8> = Vec::new();
    gz.read_to_end(&mut buf)
        .map_err(|e| format!("解压失败：{e}"))?;
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let tmp = dir.join("ffmpeg.tmp");
    std::fs::write(&tmp, &buf).map_err(|e| format!("写入失败：{e}"))?;
    let final_path = dir.join(name);
    if final_path.exists() {
        let _ = std::fs::remove_file(&final_path);
    }
    std::fs::rename(&tmp, &final_path).map_err(|e| format!("写入失败：{e}"))?;
    Ok(())
}

// ── 开机自启（Windows 写 HKCU Run） ───────────────────────────────────────

const AUTOSTART_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_VALUE: &str = "tingyu";

fn autostart_supported() -> bool {
    cfg!(windows)
}

fn autostart_command() -> String {
    let Ok(exe) = std::env::current_exe() else {
        return String::new();
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        format!("\"{}\"", exe.display())
    } else {
        format!("\"{}\" {}", exe.display(), args.join(" "))
    }
}

fn autostart_state() -> (bool, String) {
    if !cfg!(windows) {
        return (false, String::new());
    }
    let out = std::process::Command::new("reg")
        .args(["query", AUTOSTART_KEY, "/v", AUTOSTART_VALUE])
        .output();
    let Ok(out) = out else {
        return (false, String::new());
    };
    if !out.status.success() {
        return (false, String::new());
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    // 输出形如：  tingyu    REG_SZ    "C:\path\tingyu.exe" -data ...
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix(AUTOSTART_VALUE) {
            if let Some(idx) = rest.find("REG_SZ") {
                return (true, rest[idx + "REG_SZ".len()..].trim().to_string());
            }
        }
    }
    (true, String::new())
}

fn autostart_set(on: bool) -> Result<(), String> {
    if on {
        let cmd = autostart_command();
        if cmd.is_empty() {
            return Err("取不到的当前程序路径".to_string());
        }
        let out = std::process::Command::new("reg")
            .args([
                "add",
                AUTOSTART_KEY,
                "/v",
                AUTOSTART_VALUE,
                "/t",
                "REG_SZ",
                "/d",
                &cmd,
                "/f",
            ])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        Ok(())
    } else {
        let out = std::process::Command::new("reg")
            .args(["delete", AUTOSTART_KEY, "/v", AUTOSTART_VALUE, "/f"])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            // 值本来就不存在：删不掉的报错等于「已经是关的」，不当失败。
            if err.contains("找不到") || err.to_lowercase().contains("unable to find") {
                return Ok(());
            }
            return Err(err);
        }
        Ok(())
    }
}

pub async fn autostart_get(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let (enabled, cmd) = autostart_state();
    Ok(ok(json!({
        "supported": autostart_supported(),
        "enabled": enabled,
        "command": cmd,
        "want": autostart_command(),
    })))
}

#[derive(Deserialize)]
pub struct EnabledBody {
    #[serde(default)]
    pub enabled: bool,
}

pub async fn autostart_set_handler(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    if !autostart_supported() {
        return Err(ApiError::bad_request("当前系统不支持在应用内设置开机自启"));
    }
    let b: EnabledBody = json_body(&body, 1 << 14, "请求体不是合法 JSON")?;
    autostart_set(b.enabled).map_err(ApiError::internal)?;
    let (enabled, cmd) = autostart_state();
    Ok(ok(json!({
        "supported": true,
        "enabled": enabled,
        "command": cmd,
    })))
}

// ── 缓存与临时文件 ────────────────────────────────────────────────────────

#[cfg(windows)]
fn disk_free(path: &Path) -> i64 {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            total_free: *mut u64,
        ) -> i32;
    }
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut free_to_caller: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_to_caller,
            &mut total,
            &mut total_free,
        )
    };
    if ok == 0 {
        0
    } else {
        free_to_caller as i64
    }
}

#[cfg(unix)]
fn disk_free(path: &Path) -> i64 {
    use std::ffi::{c_char, c_int, CString};
    use std::os::unix::ffi::OsStrExt;

    // `struct statvfs` 在 Linux / macOS 上开头都是：
    //   unsigned long f_bsize, f_frsize;
    //   fsblkcnt_t f_blocks, f_bfree, f_bavail; ...
    // 只取前 5 个字段；用足够大的定长缓冲接收，避免手写各平台尾部字段。
    extern "C" {
        fn statvfs(path: *const c_char, buf: *mut u64) -> c_int;
    }
    let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
        return 0;
    };
    let mut buf = [0u64; 32];
    let rc = unsafe { statvfs(cpath.as_ptr(), buf.as_mut_ptr()) };
    if rc != 0 {
        return 0;
    }
    let block_size = if buf[1] > 0 { buf[1] } else { buf[0] };
    let free = (buf[4] as u128).saturating_mul(block_size as u128);
    free.min(i64::MAX as u128) as i64
}

#[cfg(not(any(windows, unix)))]
fn disk_free(_path: &Path) -> i64 {
    0
}

struct DirStat {
    files: usize,
    bytes: i64,
    oldest: i64,
    newest: i64,
}

/// 递归收集目录下所有普通文件（不跟随目录符号链接的层级过深场景；缓存目录最大 4 层）。
fn collect_files(
    dir: &Path,
    depth: usize,
    out: &mut Vec<(SystemTime, u64, PathBuf)>,
) {
    if depth == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            collect_files(&e.path(), depth - 1, out);
        } else if ft.is_file() {
            let Ok(md) = e.metadata() else { continue };
            out.push((
                md.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                md.len(),
                e.path(),
            ));
        }
    }
}

fn stat_dirs(dirs: &[PathBuf]) -> DirStat {
    let mut st = DirStat {
        files: 0,
        bytes: 0,
        oldest: 0,
        newest: 0,
    };
    let mut files = Vec::new();
    for dir in dirs {
        collect_files(dir, 4, &mut files);
    }
    for (mtime, len, _path) in files {
        st.files += 1;
        st.bytes += len as i64;
        let secs = mtime
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if secs > 0 {
            if st.oldest == 0 || secs < st.oldest {
                st.oldest = secs;
            }
            if secs > st.newest {
                st.newest = secs;
            }
        }
    }
    st
}

/// 按「先删超过 min_age 的，再按最旧优先压到 max_bytes 以内」清理目录。
fn prune_dir(dir: &Path, max_bytes: i64, min_age: Duration) -> (usize, i64) {
    prune_dirs(std::slice::from_ref(&dir.to_path_buf()), max_bytes, min_age)
}

/// 跨多个目录统一统计总量并清理（淘汰顺序与单目录一致）。
fn prune_dirs(dirs: &[PathBuf], max_bytes: i64, min_age: Duration) -> (usize, i64) {
    let now = SystemTime::now();
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for dir in dirs {
        collect_files(dir, 4, &mut files);
    }
    let mut total: i64 = files.iter().map(|(_, len, _)| *len as i64).sum();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut removed = 0usize;
    let mut freed = 0i64;
    let mut keep: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for (mtime, len, path) in files {
        let expired = now
            .duration_since(mtime)
            .map(|age| age > min_age)
            .unwrap_or(false);
        if expired {
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
                freed += len as i64;
                total -= len as i64;
            }
            continue;
        }
        keep.push((mtime, len, path));
    }
    for (_mtime, len, path) in keep {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
            freed += len as i64;
            total -= len as i64;
        }
    }
    (removed, freed)
}

fn tee_dir(st: &crate::state::AppState) -> PathBuf {
    st.data_dir().join("tee")
}

/// 统计 / 清理覆盖的真实图片缓存目录：
/// - `<data>/covers`（含 `.thumbs/` 缩略图，递归统计）
/// - `<data>/remote-cache`（外链封面服务端缓存 `.rc` 文件）
/// - `<data>/imgcache`（旧版/兼容布局的图片缓存，存在才计）
fn cache_dirs(st: &crate::state::AppState) -> Vec<PathBuf> {
    let data = st.data_dir();
    vec![
        st.covers_dir(),
        data.join(crate::api::media_api::REMOTE_CACHE_DIR),
        data.join("imgcache"),
    ]
}

pub async fn cache_stats(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let dirs = cache_dirs(&st);
    let s = stat_dirs(&dirs);
    let free = disk_free(st.data_dir());
    Ok(ok(json!({
        "cover": {
            "files": s.files,
            "bytes": s.bytes,
            "bytesTxt": human_bytes(s.bytes),
            "oldest": crate::util::rfc3339(s.oldest),
            "newest": crate::util::rfc3339(s.newest),
        },
        "teeDir": tee_dir(&st).to_string_lossy(),
        "diskFree": free,
        "diskFreeTxt": human_bytes(free),
        "skipped": 0,
    })))
}

#[derive(Deserialize, Default)]
pub struct PruneBody {
    #[serde(default, rename = "maxMB")]
    pub max_mb: i64,
    #[serde(default, rename = "minAgeMin")]
    pub min_age_min: i64,
}

pub async fn cache_prune(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let mut b: PruneBody = if body.is_empty() {
        PruneBody::default()
    } else {
        serde_json::from_slice(&body).unwrap_or_default()
    };
    if b.max_mb <= 0 {
        b.max_mb = 512;
    }
    if b.min_age_min <= 0 {
        b.min_age_min = 30;
    }
    let (removed, freed) = prune_dirs(
        &cache_dirs(&st),
        b.max_mb.saturating_mul(1 << 20),
        Duration::from_secs((b.min_age_min as u64).saturating_mul(60)),
    );
    // 文件删了，索引里还留着死路径 —— 重扫一遍（万张封面也只在这里付一次成本，
    // 读路径 `/api/cover` 不会再为它买单）。
    if removed > 0 {
        st.reload_covers();
    }
    Ok(ok(json!({
        "removed": removed,
        "freed": freed,
        "freedTxt": human_bytes(freed),
    })))
}

#[derive(Deserialize, Default)]
pub struct TeeBody {
    #[serde(default, rename = "olderMin")]
    pub older_min: i64,
}

pub async fn cache_clean_tee(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let mut b: TeeBody = if body.is_empty() {
        TeeBody::default()
    } else {
        serde_json::from_slice(&body).unwrap_or_default()
    };
    if b.older_min <= 0 {
        b.older_min = 60;
    }
    let dir = tee_dir(&st);
    let (removed, freed) = prune_dir(
        &dir,
        0,
        Duration::from_secs((b.older_min as u64).saturating_mul(60)),
    );
    Ok(ok(json!({
        "removed": removed,
        "freed": freed,
        "freedTxt": human_bytes(freed),
    })))
}

// ── 用户权限 ──────────────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct AdminBody {
    #[serde(default)]
    pub admin: bool,
}

pub async fn set_user_admin(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    axum::extract::Path(name): axum::extract::Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let b: AdminBody = json_body(&body, 1 << 20, "参数错误")?;
    let name = name.trim().to_string();
    let Some(mut user) = st.db.user(&name) else {
        return Err(ApiError::not_found("用户不存在"));
    };
    if user.admin && !b.admin {
        let admins = st.db.users().iter().filter(|u| u.admin).count();
        if admins <= 1 {
            return Err(ApiError::bad_request("至少要保留一个管理员"));
        }
    }
    user.admin = b.admin;
    st.db.put_user(user);
    st.db.save();
    Ok(ok(json!({ "ok": true, "admin": b.admin })))
}

/// `/healthz`：不需要鉴权，给探活用。
pub async fn healthz() -> Response {
    ok(json!({ "ok": true, "time": now_unix() }))
}

/// `GET /api/system/metrics` —— 进程运行指标（t127）。
///
/// **只读、需登录**（和 `/api/system/*` 同级）：里面有路径无关但足以判断"这台机器
/// 在忙什么"的信息，不给未登录访问。
///
/// 每个数字的**采集时刻**要说清楚，否则看板会把不同时刻的值当同一张快照比：
/// - `http.total` / `byStatus` 是**已经发出的响应**，本次请求自己还没落地
///   （中间件在 body 写完之后才 +1），所以连打两次会看到 +1 的递增，而不是"和计数相等"。
/// - `http.p95Ms` 是「进中间件 → 响应头就绪」的耗时，**不含音频 body 的流式传输**。
/// - `plays24h` 是小时桶的滚动 24 小时，见 `store::Db::plays_last_24h`。
/// - `lx.hostRunning` 现读（懒启动的宿主没起是正常的），300ms 拿不到就报 false
///   —— 指标接口不该被一个卡住的子进程拖成 p99 长尾。
pub async fn metrics(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;
    let now = now_unix();
    let (total, s2, s3, s4, s5, p95) = crate::metrics::http_snapshot();
    let (searches, resolves, errors) = crate::metrics::online_snapshot();
    let lib = st.db.stats();
    let dl = st.dl_queue.stats();

    let online = st.online.status();
    let backend = online
        .get("backend")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    // 与 `/api/lx/status` 同一读路径（`lx.scripts` 回执里的 `host.running`）；
    // 超时不报错、按"没在跑"算，理由见上面注释。
    let lx_running = match tokio::time::timeout(
        Duration::from_millis(300),
        st.online.call("lx.scripts", &json!({})),
    )
    .await
    {
        Ok(Ok(v)) => v
            .get("host")
            .and_then(|h| h.get("running"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        Ok(Err(_)) | Err(_) => false,
    };

    Ok(ok(json!({
        "uptimeSec": (now - st.started_at).max(0),
        "version": crate::config::VERSION,
        "tracks": lib.tracks,
        "albums": lib.albums,
        "artists": lib.artists,
        "plays24h": st.db.plays_last_24h(now),
        "http": {
            "total": total,
            "byStatus": { "2xx": s2, "3xx": s3, "4xx": s4, "5xx": s5 },
            "p95Ms": p95,
        },
        "online": { "searches": searches, "resolves": resolves, "errors": errors },
        "downloads": {
            "running": dl.running,
            "pending": dl.queued,
            "done": dl.done,
            "failed": dl.failed,
        },
        "lx": { "backend": backend, "hostRunning": lx_running },
        "mem": { "rssBytes": crate::metrics::rss_bytes() },
    })))
}

/// 兼容层/前端都可能带 `?addr=`：这里只做参数存在性校验的占位实现，
/// 避免 handler 签名各处不一致（Go 版没有这个查询参数）。
pub fn _unused_addr(q: &HashMap<String, String>) -> String {
    q_trim(q, "addr")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        p.push(format!("tingyu-cache-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&p).expect("建临时目录");
        p
    }

    /// `/api/tools/install` 不带 tool（或空串）必须仍是 FFmpeg；Node 走显式参数。
    #[test]
    fn tool_kind_defaults_to_ffmpeg_and_accepts_node() {
        assert_eq!(ToolKind::parse(""), Some(ToolKind::Ffmpeg));
        assert_eq!(ToolKind::parse("ffmpeg"), Some(ToolKind::Ffmpeg));
        assert_eq!(ToolKind::parse(" FFMPEG "), Some(ToolKind::Ffmpeg));
        assert_eq!(ToolKind::parse("node"), Some(ToolKind::Node));
        assert_eq!(ToolKind::parse("NodeJS"), Some(ToolKind::Node));
        assert_eq!(ToolKind::parse("node.js"), Some(ToolKind::Node));
        assert_eq!(ToolKind::parse("python"), None);
        assert_eq!(ToolKind::parse("").unwrap().as_str(), "ffmpeg");
        assert_eq!(ToolKind::parse("node").unwrap().as_str(), "node");
    }

    /// 统计必须覆盖 covers 顶层、covers/.thumbs 缩略图、remote-cache 的 .rc 与 imgcache。
    #[test]
    fn cache_stats_include_thumb_and_remote_cache() {
        let data = temp_dir("stats");
        let covers = data.join("covers");
        let thumbs = covers.join(".thumbs");
        let remote = data.join(crate::api::media_api::REMOTE_CACHE_DIR);
        let imgcache = data.join("imgcache");
        std::fs::create_dir_all(&thumbs).unwrap();
        std::fs::create_dir_all(&remote).unwrap();
        std::fs::create_dir_all(&imgcache).unwrap();

        std::fs::write(covers.join("v3abc.jpg"), vec![1u8; 10]).unwrap();
        std::fs::write(thumbs.join("v3abc@160.jpg"), vec![2u8; 20]).unwrap();
        std::fs::write(remote.join("deadbeef.rc"), vec![3u8; 30]).unwrap();
        std::fs::write(imgcache.join("legacy.bin"), vec![4u8; 40]).unwrap();

        let dirs = vec![covers.clone(), remote.clone(), imgcache.clone()];
        let st = stat_dirs(&dirs);
        assert_eq!(st.files, 4, "4 个真实缓存文件都要计入");
        assert_eq!(st.bytes, 100);
        assert!(st.newest > 0, "mtime 应被记录");

        let _ = std::fs::remove_dir_all(&data);
    }

    /// 清理要跨目录统一执行：covers / .thumbs / remote-cache 中过期或超限的文件都被删掉。
    #[test]
    fn cache_prune_cleans_thumb_and_remote_cache() {
        let data = temp_dir("prune");
        let covers = data.join("covers");
        let thumbs = covers.join(".thumbs");
        let remote = data.join(crate::api::media_api::REMOTE_CACHE_DIR);
        std::fs::create_dir_all(&thumbs).unwrap();
        std::fs::create_dir_all(&remote).unwrap();

        // min_age = 0 时刚写入的文件也会过期（now > mtime），应全部清理。
        std::fs::write(covers.join("v3a.jpg"), vec![1u8; 5]).unwrap();
        std::fs::write(thumbs.join("v3a@160.jpg"), vec![2u8; 7]).unwrap();
        std::fs::write(remote.join("abc.rc"), vec![3u8; 11]).unwrap();

        let dirs = vec![covers.clone(), remote.clone()];
        let (removed, freed) = prune_dirs(&dirs, 1 << 20, Duration::from_secs(0));
        assert_eq!(removed, 3);
        assert_eq!(freed, 23);
        assert!(!covers.join("v3a.jpg").exists());
        assert!(!thumbs.join("v3a@160.jpg").exists());
        assert!(!remote.join("abc.rc").exists());

        // 未过期但总量超过 max_bytes：按最旧优先压到上限以内（这里上限 0 全删）。
        std::fs::write(covers.join("v3b.jpg"), vec![1u8; 5]).unwrap();
        std::fs::write(remote.join("def.rc"), vec![2u8; 9]).unwrap();
        let (removed, freed) = prune_dirs(&dirs, 0, Duration::from_secs(3600));
        assert_eq!(removed, 2);
        assert_eq!(freed, 14);
        assert!(!covers.join("v3b.jpg").exists());
        assert!(!remote.join("def.rc").exists());

        let _ = std::fs::remove_dir_all(&data);
    }

    /// Linux 分支必须返回真实可用空间（旧实现恒为 0）。
    #[cfg(any(windows, unix))]
    #[test]
    fn disk_free_reports_positive_space() {
        let dir = temp_dir("free");
        let free = disk_free(&dir);
        assert!(free > 0, "临时目录所在分区应有可用空间，实际 {free}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
