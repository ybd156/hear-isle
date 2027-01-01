//! 启动配置：命令行参数 → 环境变量 → `<data>/config.json` → 默认值。
//!
//! 参数名与 Go 版保持一致（`-data` / `-addr` / `-port` / `-user` / `-pass`
//! / `-reset-admin` / `-log` / `-base-path` / `-music`），所以 systemd 单元、
//! Docker 启动脚本、飞牛套件里的启动命令都不用改。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// 展示用版本号：`年.月日.当天第几次提交`（如 `2026.1221.1`），来自仓库根目录 `VERSION`。
/// 该文件只放版本号一行、结尾不带换行。
pub const VERSION: &str = include_str!("../../../../VERSION");
pub const DEFAULT_PORT: u16 = 52100;

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub addr: String,
    pub base_path: String,
    /// 飞牛统一网关的 Unix Socket 路径；设置后只监听该 Socket，不暴露 TCP 端口。
    pub gateway_socket: Option<PathBuf>,
    pub admin_name: String,
    pub admin_pass: String,
    pub reset_admin: bool,
    pub log_file: Option<PathBuf>,
    pub music_dirs: Vec<PathBuf>,
    pub web_dist: Option<PathBuf>,
    /// 兼容层（飞牛音乐 App）开关，默认开。
    pub fnos_compat: bool,
    /// `?url=` 直链额外放行的主机名/域名（Go 同名环境变量 `SY_ONLINE_DIRECT_HOSTS`）。
    ///
    /// 默认空 = 只放行官方源站（见 `tingyu_core::online::link::DIRECT_HOSTS`）：
    /// 自建 NAS 必须显式写进来才转发，别把内网默认放行。
    pub online_direct_hosts: Vec<String>,
    /// 放开任意 http(s) 直链（Go 同名环境变量 `SY_ONLINE_DIRECT_ANY`），默认关。
    pub online_direct_any: bool,
    /// 日志文件轮转上限（MiB，Go `SY_LOG_ROTATE_MB`，默认 8）。
    pub log_rotate_mb: u64,
    /// 日志轮转保留份数（含当前文件，Go `SY_LOG_KEEP`，默认 5）。
    pub log_keep: usize,
    /// 是否采信反代转发头（Go `SY_TRUST_PROXY`）。默认关：
    /// 关着时 `X-Forwarded-For` 一律忽略，客户端 IP 只取 TCP 对端，防伪造。
    pub trust_proxy: bool,
    /// 可信反代网段原始串（Go `SY_TRUSTED_CIDRS`）；空 = 私有网段默认值。
    pub trusted_cidrs: String,
    /// `SY_SCAN_INTERVAL` 的初值：仅在启动时播种一次 `<data>` 里的设置。
    pub scan_interval_seed: Option<String>,
    /// 启动期攒下的告警（此时 tracing 还没初始化，`main` 里再打，避免静默）。
    pub boot_warnings: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data"),
            addr: format!("0.0.0.0:{DEFAULT_PORT}"),
            base_path: String::new(),
            gateway_socket: None,
            admin_name: "admin".to_string(),
            admin_pass: String::new(),
            reset_admin: false,
            log_file: None,
            music_dirs: Vec::new(),
            web_dist: None,
            fnos_compat: true,
            online_direct_hosts: Vec::new(),
            online_direct_any: false,
            log_rotate_mb: 8,
            log_keep: 5,
            trust_proxy: false,
            trusted_cidrs: String::new(),
            scan_interval_seed: None,
            boot_warnings: Vec::new(),
        }
    }
}

impl Config {
    /// 生效的直链白名单（配置文件 + 环境变量合并；`any` 取或）。
    pub fn direct_policy(&self) -> tingyu_core::online::link::DirectPolicy {
        tingyu_core::online::link::DirectPolicy::resolve(
            self.online_direct_any,
            &self.online_direct_hosts,
        )
    }
    pub fn covers_dir(&self) -> PathBuf {
        self.data_dir.join("covers")
    }
    pub fn lyrics_dir(&self) -> PathBuf {
        self.data_dir.join("lyrics")
    }
    pub fn trash_dir(&self) -> PathBuf {
        self.data_dir.join("trash")
    }
    pub fn share_file(&self) -> PathBuf {
        self.data_dir.join("shares.json")
    }
    pub fn uploads_dir(&self) -> PathBuf {
        self.data_dir.join("uploads")
    }
    /// `host:port` → `SocketAddr` 文本；`:52100` 这类只给端口的写法按 0.0.0.0 处理。
    pub fn listen_addr(&self) -> String {
        let addr = self.addr.trim();
        if addr.is_empty() {
            return format!("0.0.0.0:{DEFAULT_PORT}");
        }
        if let Some(port) = addr.strip_prefix(':') {
            return format!("0.0.0.0:{port}");
        }
        if !addr.contains(':') {
            return format!("{addr}:{DEFAULT_PORT}");
        }
        addr.to_string()
    }
}

fn env_or(name: &str, def: &str) -> String {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => v,
        _ => def.to_string(),
    }
}

/// 读一个「新名优先、旧名兜底」的环境变量，并在旧名生效时记一条启动告警。
///
/// 为什么要有这层：这是给**已经在跑的 NAS** 升级用的。Go 版叫 `SY_LIBRARY` /
/// `SY_LOG_FILE`，Rust 版改成了 `SY_MUSIC_DIR` / `SY_LOG`；照抄旧 `.env` 的机器
/// 一旦因为改名而静默失效，曲库和日志会整个落空——用户看不到任何报错，
/// 只看到「歌没了」。所以旧名继续生效，但每次启动都提醒一次，直到用户改名。
fn env_renamed(new: &str, old: &str, warns: &mut Vec<String>) -> Option<String> {
    let newv = std::env::var(new).ok().filter(|v| !v.trim().is_empty());
    let oldv = std::env::var(old).ok().filter(|v| !v.trim().is_empty());
    match (newv, oldv) {
        (Some(n), Some(_)) => {
            warns.push(format!(
                "环境变量 {old} 已改名为 {new}：两个都设了，以 {new} 为准（{old} 已弃用，建议删掉）"
            ));
            Some(n)
        }
        (Some(n), None) => Some(n),
        (None, Some(o)) => {
            warns.push(format!(
                "环境变量 {old} 已改名为 {new}（旧名仍生效，已弃用）— 下次改配置时请写成 {new}"
            ));
            Some(o)
        }
        (None, None) => None,
    }
}

/// 对「Rust 版确实不再需要 / 语义已经不同」的旧变量，启动时明确说一声。
///
/// 静默忽略是最坏的选择：运维以为配置生效了，实际没有。
fn warn_unused(name: &str, reason: &str, warns: &mut Vec<String>) {
    if let Ok(v) = std::env::var(name) {
        if !v.trim().is_empty() {
            warns.push(format!("环境变量 {name} 已不再生效：{reason}"));
        }
    }
}

fn parse_bool(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// 解析 `-flag=value` / `-flag value` / `--flag` 三种写法。
fn parse_flags(args: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if !a.starts_with('-') {
            i += 1;
            continue;
        }
        let key = a.trim_start_matches('-').to_string();
        if let Some((k, v)) = key.split_once('=') {
            out.insert(k.to_string(), v.to_string());
            i += 1;
            continue;
        }
        let next = args.get(i + 1);
        match next {
            Some(v) if !v.starts_with('-') => {
                out.insert(key, v.clone());
                i += 2;
            }
            _ => {
                out.insert(key, "true".to_string());
                i += 1;
            }
        }
    }
    out
}

/// 从 `<data>/config.json` 读可选覆盖项（存在才生效）。
fn load_runtime_file(data_dir: &Path) -> serde_json::Value {
    let path = data_dir.join("config.json");
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        Err(_) => serde_json::Value::Null,
    }
}

pub fn load() -> Config {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flags = parse_flags(&args);
    let mut cfg = Config::default();

    cfg.data_dir = PathBuf::from(env_or("SY_DATA", "data"));
    cfg.addr = env_or("SY_ADDR", &format!("0.0.0.0:{DEFAULT_PORT}"));
    cfg.admin_name = env_or("SY_ADMIN_USER", "admin");
    cfg.admin_pass = env_or("SY_ADMIN_PASS", "");
    cfg.base_path = env_or("SY_BASE_PATH", "");
    cfg.gateway_socket = std::env::var("SY_GATEWAY_SOCKET")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    // 日志文件：Rust 叫 `SY_LOG`，Go 叫 `SY_LOG_FILE`（旧名继续生效，见 env_renamed）。
    let env_log = env_renamed("SY_LOG", "SY_LOG_FILE", &mut cfg.boot_warnings);
    if let Some(v) = env_log.clone() {
        cfg.log_file = Some(PathBuf::from(v));
    }
    // 曲库目录：Rust 叫 `SY_MUSIC_DIR`，Go 叫 `SY_LIBRARY`。
    if let Some(v) = env_renamed("SY_MUSIC_DIR", "SY_LIBRARY", &mut cfg.boot_warnings) {
        cfg.music_dirs = v
            .split([';', ','])
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
    }
    // 日志轮转（Go 同名变量；以前 Rust 没读，等于设了也不生效）。
    if let Ok(v) = std::env::var("SY_LOG_ROTATE_MB") {
        match v.trim().parse::<u64>() {
            Ok(n) if n > 0 => cfg.log_rotate_mb = n,
            _ if v.trim().is_empty() => {}
            _ => cfg.boot_warnings.push(format!(
                "环境变量 SY_LOG_ROTATE_MB=\"{v}\" 不是正整数（MiB），已忽略，仍用 {}",
                cfg.log_rotate_mb
            )),
        }
    }
    if let Ok(v) = std::env::var("SY_LOG_KEEP") {
        match v.trim().parse::<usize>() {
            Ok(n) if n > 0 => cfg.log_keep = n,
            _ if v.trim().is_empty() => {}
            _ => cfg.boot_warnings.push(format!(
                "环境变量 SY_LOG_KEEP=\"{v}\" 不是正整数，已忽略，仍用 {}",
                cfg.log_keep
            )),
        }
    }
    // 反代信任：默认关，关着时所有 X-Forwarded-* 一律不采信（防伪造）。
    if let Ok(v) = std::env::var("SY_TRUST_PROXY") {
        if !v.trim().is_empty() {
            cfg.trust_proxy = parse_bool(&v);
        }
    }
    if let Ok(v) = std::env::var("SY_TRUSTED_CIDRS") {
        if !v.trim().is_empty() {
            cfg.trusted_cidrs = v;
        }
    }
    // 定时扫描：Go 用它播种设置里的 scanInterval（之后以库里为准，设置页可改）。
    if let Ok(v) = std::env::var("SY_SCAN_INTERVAL") {
        let v = v.trim().to_string();
        if !v.is_empty() && v != "0" {
            if crate::domain::ops::valid_duration(&v) {
                cfg.scan_interval_seed = Some(v);
            } else {
                cfg.boot_warnings.push(format!(
                    "环境变量 SY_SCAN_INTERVAL=\"{v}\" 不是合法时长（最小 1m，如 30m / 2h），已忽略"
                ));
            }
        }
    }
    // 以下四个是「Rust 版没有这个机制」，逐个说明理由，不静默忽略。
    warn_unused(
        "SY_ONLINE_TOKEN",
        "Rust 版在同一进程里拉起洛雪宿主（node 子进程，走本机回环），\
         没有需要配置的共享 API_TOKEN；Go 版那个 token 是给外部 sidecar 用的",
        &mut cfg.boot_warnings,
    );
    warn_unused(
        "SY_LX_PORT",
        "Rust 版让宿主自己挑端口（`--port 0`）并从 ready 行读回，端口不能预先指定",
        &mut cfg.boot_warnings,
    );
    warn_unused(
        "SY_CFG_RAW",
        "这是 Go 兼容层的调试开关（直接吞 sys/config 原始 JSON），Rust 版没有等价实现",
        &mut cfg.boot_warnings,
    );
    // `SY_ONLINE_URL` 语义变了：Go 是「外部 sidecar 地址」，Rust 只有「是否自启进程内宿主」。
    if let Ok(v) = std::env::var("SY_ONLINE_URL") {
        let v = v.trim();
        if !v.is_empty() {
            cfg.boot_warnings.push(format!(
                "SY_ONLINE_URL={v} 的语义与 Go 版不同：Go 表示「连接这个外部 sidecar 地址」，\
                 Rust 版只把「这个变量非空」当作开启进程内 LX 宿主自启的开关，地址本身不被使用\
                 （见 state.rs 的 boot 段；想关掉自启用 SY_ONLINE_AUTOSTART=0）"
            ));
        }
    }
    if let Ok(v) = std::env::var("SY_FNOS_COMPAT") {
        cfg.fnos_compat = parse_bool(&v);
    }
    // 直链白名单：与 Go 同名环境变量（`onlineDirectAllowed` 的唯一配置入口）。
    let env_direct_hosts = std::env::var(tingyu_core::online::link::DIRECT_HOSTS_ENV).ok();
    if let Some(v) = env_direct_hosts.as_deref() {
        let raw: Vec<String> = v
            .split(',')
            .map(str::to_string)
            .filter(|s| !s.trim().is_empty())
            .collect();
        let (ok, bad) = tingyu_core::online::link::DirectPolicy::clean_extra(&raw);
        if !bad.is_empty() {
            // 非法项不静默吞掉：说清楚哪些被丢、为什么不生效。
            tracing::warn!(
                "[config] {} 里这些项不是合法主机名，已忽略：{}（只接受主机名，不支持通配符/协议/路径）",
                tingyu_core::online::link::DIRECT_HOSTS_ENV,
                bad.join(", ")
            );
        }
        cfg.online_direct_hosts = ok;
    }
    if let Ok(v) = std::env::var(tingyu_core::online::link::DIRECT_ANY_ENV) {
        cfg.online_direct_any = parse_bool(&v);
    }

    if let Some(v) = flags.get("data") {
        cfg.data_dir = PathBuf::from(v);
    }
    if let Some(v) = flags.get("addr") {
        cfg.addr = v.clone();
    }
    if let Some(v) = flags.get("port") {
        if let Ok(p) = v.trim().parse::<u16>() {
            let host = cfg
                .addr
                .rsplit_once(':')
                .map(|(h, _)| h.to_string())
                .unwrap_or_else(|| "0.0.0.0".to_string());
            let host = if host.is_empty() { "0.0.0.0".to_string() } else { host };
            cfg.addr = format!("{host}:{p}");
        }
    }
    if let Some(v) = flags.get("user") {
        cfg.admin_name = v.clone();
    }
    if let Some(v) = flags.get("pass") {
        cfg.admin_pass = v.clone();
    }
    if let Some(v) = flags.get("log") {
        cfg.log_file = if v.trim().is_empty() {
            None
        } else {
            Some(PathBuf::from(v))
        };
    }
    if let Some(v) = flags.get("base-path") {
        cfg.base_path = v.clone();
    }
    if let Some(v) = flags.get("gateway-socket") {
        cfg.gateway_socket = if v.trim().is_empty() {
            None
        } else {
            Some(PathBuf::from(v.trim()))
        };
    }
    if let Some(v) = flags.get("music") {
        cfg.music_dirs = v
            .split([';', ','])
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
    }
    // Go 版的命令行写法继续认：`-library`（= `-music`）、`-log-file`（= `-log`）。
    // systemd 单元和启动脚本里的旧参数不该因为改名而静默失效。
    if cfg.music_dirs.is_empty() {
        if let Some(v) = flags.get("library") {
            cfg.music_dirs = v
                .split([';', ','])
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect();
            if !cfg.music_dirs.is_empty() {
                cfg.boot_warnings.push(
                    "命令行参数 -library 已改名为 -music（旧写法仍生效，建议改名）".to_string(),
                );
            }
        }
    }
    if let Some(v) = flags.get("log-file") {
        cfg.log_file = if v.trim().is_empty() {
            None
        } else {
            Some(PathBuf::from(v))
        };
        if cfg.log_file.is_some() {
            cfg.boot_warnings
                .push("命令行参数 -log-file 已改名为 -log（旧写法仍生效，建议改名）".to_string());
        }
    }
    if let Some(v) = flags.get("scan-interval") {
        let v = v.trim().to_string();
        if v.is_empty() || v == "0" {
            cfg.scan_interval_seed = None;
        } else if crate::domain::ops::valid_duration(&v) {
            cfg.scan_interval_seed = Some(v);
        } else {
            cfg.boot_warnings.push(format!(
                "命令行参数 -scan-interval=\"{v}\" 不是合法时长，已忽略"
            ));
        }
    }
    if let Some(v) = flags.get("trust-proxy") {
        cfg.trust_proxy = v.trim().is_empty() || parse_bool(v);
    }
    if let Some(v) = flags.get("trusted-cidrs") {
        cfg.trusted_cidrs = v.clone();
    }
    if let Some(v) = flags.get("log-rotate-mb") {
        if let Ok(n) = v.trim().parse::<u64>() {
            if n > 0 {
                cfg.log_rotate_mb = n;
            }
        }
    }
    if let Some(v) = flags.get("log-keep") {
        if let Ok(n) = v.trim().parse::<usize>() {
            if n > 0 {
                cfg.log_keep = n;
            }
        }
    }
    for gone in ["ffmpeg", "online-url", "online-token"] {
        if flags.contains_key(gone) {
            let reason = match gone {
                "ffmpeg" => "Rust 版按 PATH 与 <data>/tools/ffmpeg 自动探测，不读该参数",
                "online-url" => "语义已变：Rust 版在同进程内拉起 LX 宿主，外部 sidecar 地址不再使用",
                _ => "Rust 版没有需要配置的共享 token（宿主走本机回环）",
            };
            cfg.boot_warnings
                .push(format!("命令行参数 -{gone} 已不再生效：{reason}"));
        }
    }
    if let Some(v) = flags.get("web") {
        if !v.trim().is_empty() {
            cfg.web_dist = Some(PathBuf::from(v));
        }
    }
    if flags.contains_key("reset-admin") {
        cfg.reset_admin = true;
    }
    if flags.contains_key("no-compat") {
        cfg.fnos_compat = false;
    }

    // 运行期配置文件只覆盖「没在命令行/环境变量里显式给过」的项。
    let rt = load_runtime_file(&cfg.data_dir);
    if let Some(obj) = rt.as_object() {
        if !flags.contains_key("addr") && std::env::var("SY_ADDR").is_err() {
            if let Some(v) = obj.get("addr").and_then(|v| v.as_str()) {
                if !v.trim().is_empty() {
                    cfg.addr = v.to_string();
                }
            }
        }
        if !flags.contains_key("base-path") && std::env::var("SY_BASE_PATH").is_err() {
            if let Some(v) = obj.get("basePath").and_then(|v| v.as_str()) {
                cfg.base_path = v.to_string();
            }
        }
        // 环境变量（含旧名 SY_LOG_FILE）优先于 `<data>/config.json`。
        if cfg.log_file.is_none() && env_log.is_none() {
            if let Some(v) = obj.get("log").and_then(|v| v.as_str()) {
                if !v.trim().is_empty() {
                    cfg.log_file = Some(PathBuf::from(v));
                }
            }
        }
        if cfg.web_dist.is_none() {
            if let Some(v) = obj.get("webDist").and_then(|v| v.as_str()) {
                if !v.trim().is_empty() {
                    cfg.web_dist = Some(PathBuf::from(v));
                }
            }
        }
        // 直链白名单：`onlineDirectHosts` 可以是数组或逗号串，`onlineDirectAny` 是布尔。
        if env_direct_hosts.is_none() {
            let mut raw: Vec<String> = Vec::new();
            match obj.get("onlineDirectHosts") {
                Some(serde_json::Value::Array(items)) => {
                    for it in items {
                        if let Some(s) = it.as_str() {
                            raw.push(s.to_string());
                        }
                    }
                }
                Some(serde_json::Value::String(s)) => {
                    raw.extend(s.split(',').map(str::to_string));
                }
                _ => {}
            }
            let (ok, bad) = tingyu_core::online::link::DirectPolicy::clean_extra(&raw);
            if !bad.is_empty() {
                tracing::warn!(
                    "[config] config.json onlineDirectHosts 里这些项不是合法主机名，已忽略：{}",
                    bad.join(", ")
                );
            }
            if !ok.is_empty() {
                cfg.online_direct_hosts = ok;
            }
        }
        if std::env::var(tingyu_core::online::link::DIRECT_ANY_ENV).is_err() {
            if let Some(v) = obj.get("onlineDirectAny").and_then(|v| v.as_bool()) {
                cfg.online_direct_any = v;
            }
        }
    }

    // 日志文件默认开启：Go 的 `-log-file` 帮助原文就是「留空则写到 <data>/tingyu.log」，
    // Rust 版一度把「未配置」当成「不写文件」→ 日志页永远空、排障没有落盘记录。
    // 这里对齐 Go：仍未指定时，写到 `<data>/tingyu.log`（轮转 8 MiB × 5 份）。
    // 注意必须放在 config.json 分支之外：没有 config.json 时 rt 是 Null，
    // 旧写法只在 `if let Some(obj)` 里赋值，导致「从未改过设置」的机器日志页永远显示未启用。
    if cfg.log_file.is_none() {
        cfg.log_file = Some(cfg.data_dir.join("tingyu.log"));
    }

    // t94 / SEC-4：开了「采信转发头」却没指名可信网段，等于允许私网里的任何人自报来源 IP。
    //
    // 默认的 `auth::DEFAULT_TRUSTED_CIDRS` 是整段私网（含 `172.17.0.0/16` 这种 docker 网桥），
    // 而 docker 端口映射的 peer 恰好就是网桥地址 —— 于是**任何一个**能连进来的客户端都能
    // 自带 `X-Forwarded-For`，限流按伪造 IP 分包，撞库失去上限。
    // 这里选择保守：打一条带修复指引的告警并强制关闭；显式给了网段（反代所在网段）才采信。
    cfg.trust_proxy = enforce_trust_policy(cfg.trust_proxy, &cfg.trusted_cidrs, &mut cfg.boot_warnings);

    cfg.base_path = tingyu_core::infra::basepath::normalize_prefix(&cfg.base_path);
    // 飞牛统一网关入口固定为 /app/tingyu；启动脚本未显式给 -base-path 时自动补齐。
    if cfg.gateway_socket.is_some() && cfg.base_path.is_empty() {
        cfg.base_path = "/app/tingyu".to_string();
    }
    cfg
}

/// 采信转发头的前置条件检查：开了开关就必须显式给可信网段。
///
/// 规则本身与「从哪读配置」无关，所以拆成纯函数，单测直接打它（`Config::load()` 读
/// 进程 argv，测试里没法安全地伪造）。
fn enforce_trust_policy(enabled: bool, cidrs: &str, warnings: &mut Vec<String>) -> bool {
    if !enabled || !cidrs.trim().is_empty() {
        return enabled;
    }
    warnings.push(
        "SY_TRUST_PROXY 已开启但未配置 SY_TRUSTED_CIDRS：此时会信任整段私网（含 docker 网桥 \
         172.17.0.0/16）转发的 X-Forwarded-For，任何能从私网地址连进来的客户端都能自报 IP，\
         登录限流会被按伪造 IP 分包（等于关掉限流）。已强制关闭信任代理；\
         请把反代/网桥所在网段写进 SY_TRUSTED_CIDRS（如 172.17.0.0/16）后再开启。"
            .to_string(),
    );
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// t94 / SEC-4：只开开关、不给网段 → 强制关闭 + 一条带修复指引的告警。
    #[test]
    fn trust_proxy_without_cidrs_is_forced_off_with_warning() {
        let mut warns = Vec::new();
        // 开了、但没给网段：关掉并告警。
        assert!(!enforce_trust_policy(true, "", &mut warns));
        assert_eq!(warns.len(), 1);
        assert!(warns[0].contains("SY_TRUSTED_CIDRS"), "{:?}", warns);
        assert!(warns[0].contains("172.17.0.0/16"), "告警要给出可照抄的网段例子");

        // 只有空白也算没给。
        let mut warns = Vec::new();
        assert!(!enforce_trust_policy(true, "   ", &mut warns));
        assert_eq!(warns.len(), 1);

        // 给了网段：保持开启、不告警。
        let mut warns = Vec::new();
        assert!(enforce_trust_policy(true, "172.17.0.0/16", &mut warns));
        assert!(warns.is_empty());

        // 没开：无论如何都不该告警（用了默认私网也不会被这条规则误伤）。
        let mut warns = Vec::new();
        assert!(!enforce_trust_policy(false, "", &mut warns));
        assert!(warns.is_empty());
    }

    /// 默认配置 = Go 口径：表里没有自建主机 → 内网直链默认拒。
    #[test]
    fn default_config_keeps_direct_gate_closed() {
        let cfg = Config::default();
        assert!(cfg.online_direct_hosts.is_empty());
        assert!(!cfg.online_direct_any);
        let p = cfg.direct_policy();
        assert!(p.check("http://192.168.1.9/x.mp3").is_err());
        assert!(p.check("https://webfs.tx.kugou.com/a.mp3").is_ok());
    }

    /// 配了 config.json 的 onlineDirectHosts 就只放行那些主机。
    #[test]
    fn configured_hosts_open_only_that_host() {
        let mut cfg = Config::default();
        cfg.online_direct_hosts = vec!["192.168.1.9".to_string()];
        let p = cfg.direct_policy();
        assert!(p.check("http://192.168.1.9:5005/a.mp3").is_ok());
        assert!(p.check("http://192.168.1.10/a.mp3").is_err());
        assert!(p.describe().contains("192.168.1.9"));
    }

    // ── Go → Rust 环境变量改名：旧 .env 必须还能用 ─────────────────────────

    /// 这些变量是进程级的，测试之间会互相踩；统一串行化。
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static L: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
        L.get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// 清掉所有会影响 `load()` 的变量，再按需设置。
    fn load_with(pairs: &[(&str, &str)], clears: &[&str]) -> Config {
        for name in clears {
            std::env::remove_var(name);
        }
        for (k, v) in pairs {
            std::env::set_var(k, v);
        }
        // `SY_DATA` 指到临时目录，别去读仓库里的 data/config.json。
        std::env::set_var(
            "SY_DATA",
            std::env::temp_dir().join(format!("tingyu-cfg-{}", std::process::id())),
        );
        let cfg = load();
        for (k, _) in pairs {
            std::env::remove_var(k);
        }
        std::env::remove_var("SY_DATA");
        cfg
    }

    /// 只设旧名 `SY_LIBRARY`：曲库目录必须照旧生效（2024 年的老 `.env` 升级不丢库）。
    #[test]
    fn legacy_sy_library_still_feeds_music_dirs() {
        let _g = env_lock();
        let cfg = load_with(
            &[("SY_LIBRARY", "/legacy/music;/legacy/music2")],
            &["SY_MUSIC_DIR", "SY_LOG", "SY_LOG_FILE"],
        );
        assert_eq!(
            cfg.music_dirs,
            vec![
                PathBuf::from("/legacy/music"),
                PathBuf::from("/legacy/music2")
            ],
            "旧名 SY_LIBRARY 必须仍然生效"
        );
        assert!(
            cfg.boot_warnings
                .iter()
                .any(|w| w.contains("SY_LIBRARY") && w.contains("SY_MUSIC_DIR")),
            "旧名生效时必须有一条改名告警：{:?}",
            cfg.boot_warnings
        );
    }

    /// 新旧都设：新名赢，且告警里说清楚「以新名为准」。
    #[test]
    fn new_music_dir_wins_over_legacy_library() {
        let _g = env_lock();
        let cfg = load_with(
            &[("SY_LIBRARY", "/legacy/music"), ("SY_MUSIC_DIR", "/new/music")],
            &["SY_LOG", "SY_LOG_FILE"],
        );
        assert_eq!(cfg.music_dirs, vec![PathBuf::from("/new/music")]);
        assert!(
            cfg.boot_warnings
                .iter()
                .any(|w| w.contains("以 SY_MUSIC_DIR 为准")),
            "两个都设时必须说明以新名为准：{:?}",
            cfg.boot_warnings
        );
    }

    /// 旧名 `SY_LOG_FILE` 也要能指定日志文件。
    #[test]
    fn legacy_sy_log_file_still_sets_log_file() {
        let _g = env_lock();
        let cfg = load_with(
            &[("SY_LOG_FILE", "/var/log/tingyu.log")],
            &["SY_LOG", "SY_MUSIC_DIR", "SY_LIBRARY"],
        );
        assert_eq!(cfg.log_file, Some(PathBuf::from("/var/log/tingyu.log")));
        assert!(
            cfg.boot_warnings
                .iter()
                .any(|w| w.contains("SY_LOG_FILE") && w.contains("SY_LOG")),
            "旧名生效时必须有一条改名告警：{:?}",
            cfg.boot_warnings
        );
    }

    /// 未配置日志路径时默认写到 `<data>/tingyu.log`；没有 config.json 的机器
    /// （`load()` 走 rt=Null 分支）也必须拿到默认值，否则日志页永远显示未启用。
    #[test]
    fn log_file_defaults_to_data_dir_without_config_json() {
        let _g = env_lock();
        let data = std::env::temp_dir().join(format!("tingyu-cfg-{}", std::process::id()));
        let cfg = load_with(
            &[],
            &["SY_LOG", "SY_LOG_FILE", "SY_MUSIC_DIR", "SY_LIBRARY"],
        );
        assert_eq!(cfg.data_dir, data);
        assert_eq!(cfg.log_file, Some(data.join("tingyu.log")));
    }

    /// 反代信任默认关；开了才解析网段。
    #[test]
    fn trust_proxy_is_off_by_default_and_parses_cidrs_when_on() {
        let _g = env_lock();
        let cfg = load_with(
            &[],
            &["SY_TRUST_PROXY", "SY_TRUSTED_CIDRS", "SY_MUSIC_DIR", "SY_LIBRARY"],
        );
        assert!(!cfg.trust_proxy, "默认不采信转发头");
        let p = crate::auth::ProxyTrust::from_config(false, "").expect("关闭时总能构造");
        assert!(!p.enabled());

        std::env::set_var("SY_TRUST_PROXY", "1");
        std::env::set_var("SY_TRUSTED_CIDRS", "10.0.0.0/8, 192.168.1.5");
        let cfg = load();
        std::env::remove_var("SY_TRUST_PROXY");
        std::env::remove_var("SY_TRUSTED_CIDRS");
        assert!(cfg.trust_proxy);
        assert_eq!(cfg.trusted_cidrs.trim(), "10.0.0.0/8, 192.168.1.5");
        let p = crate::auth::ProxyTrust::from_config(cfg.trust_proxy, &cfg.trusted_cidrs)
            .expect("合法网段");
        assert_eq!(p.cidrs(), vec!["10.0.0.0/8", "192.168.1.5/32"]);
    }

    /// 不再生效的变量必须留下告警（静默忽略是最坏的选择）。
    #[test]
    fn retired_variables_are_reported_not_swallowed() {
        let _g = env_lock();
        let cfg = load_with(
            &[("SY_ONLINE_TOKEN", "secret"), ("SY_LX_PORT", "53000")],
            &["SY_MUSIC_DIR", "SY_LIBRARY", "SY_LOG", "SY_LOG_FILE", "SY_ONLINE_URL"],
        );
        for name in ["SY_ONLINE_TOKEN", "SY_LX_PORT"] {
            assert!(
                cfg.boot_warnings
                    .iter()
                    .any(|w| w.contains(name) && w.contains("不再生效")),
                "{name} 必须有「不再生效」告警：{:?}",
                cfg.boot_warnings
            );
        }
    }

    /// `SY_ONLINE_URL` 语义变了：设置了就必须在启动日志里说明清楚。
    #[test]
    fn online_url_semantic_change_is_announced() {
        let _g = env_lock();
        let cfg = load_with(
            &[("SY_ONLINE_URL", "http://127.0.0.1:53000")],
            &["SY_MUSIC_DIR", "SY_LIBRARY", "SY_LOG", "SY_LOG_FILE"],
        );
        assert!(
            cfg.boot_warnings
                .iter()
                .any(|w| w.contains("SY_ONLINE_URL") && w.contains("语义与 Go 版不同")),
            "必须告警语义变化：{:?}",
            cfg.boot_warnings
        );
    }
}
