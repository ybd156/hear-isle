//! 启动配置：命令行参数 → 环境变量 → `<data>/config.json` → 默认值。
//!
//! 参数名与 Go 版保持一致（`-data` / `-addr` / `-port` / `-user` / `-pass`
//! / `-reset-admin` / `-log` / `-base-path` / `-music`），所以 systemd 单元、
//! Docker 启动脚本、飞牛套件里的启动命令都不用改。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_PORT: u16 = 52100;

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub addr: String,
    pub base_path: String,
    pub admin_name: String,
    pub admin_pass: String,
    pub reset_admin: bool,
    pub log_file: Option<PathBuf>,
    pub music_dirs: Vec<PathBuf>,
    pub web_dist: Option<PathBuf>,
    /// 兼容层（飞牛音乐 App）开关，默认开。
    pub fnos_compat: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("data"),
            addr: format!("0.0.0.0:{DEFAULT_PORT}"),
            base_path: String::new(),
            admin_name: "admin".to_string(),
            admin_pass: String::new(),
            reset_admin: false,
            log_file: None,
            music_dirs: Vec::new(),
            web_dist: None,
            fnos_compat: true,
        }
    }
}

impl Config {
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
    if let Ok(v) = std::env::var("SY_LOG") {
        if !v.trim().is_empty() {
            cfg.log_file = Some(PathBuf::from(v));
        }
    }
    if let Ok(v) = std::env::var("SY_MUSIC_DIR") {
        cfg.music_dirs = v
            .split([';', ','])
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
    }
    if let Ok(v) = std::env::var("SY_FNOS_COMPAT") {
        cfg.fnos_compat = parse_bool(&v);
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
    if let Some(v) = flags.get("music") {
        cfg.music_dirs = v
            .split([';', ','])
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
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
        if cfg.log_file.is_none() && std::env::var("SY_LOG").is_err() {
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
    }

    cfg.base_path = tingyu_core::infra::basepath::normalize_prefix(&cfg.base_path);
    cfg
}
