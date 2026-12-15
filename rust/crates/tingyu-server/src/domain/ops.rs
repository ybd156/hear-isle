//! 运维面：设置、曲库根、扫描、统计、目录浏览、日志、事件上报。
//!
//! 设置项的校验规则全部集中在这里（Go 版散在 `handleUpdateSettings` 里），
//! 因为飞牛兼容层也要改同一批设置，两边必须共用同一套白名单与文案。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use serde_json::{json, Map, Value};
use tingyu_core::scan::Scanner;
use tingyu_core::{Db, ScanState, Settings};

/// 曲库根信息（对外字段固定）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootInfo {
    pub path: String,
    pub track_count: usize,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddRootResult {
    pub added: bool,
    pub path: String,
    pub scanning: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsEntry {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsDirs {
    pub path: String,
    pub parent: String,
    pub dirs: Vec<FsEntry>,
}

/// 事件上报（飞牛 App 的播放统计）。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventIn {
    #[serde(default)]
    pub event_type: String,
    #[serde(default)]
    pub occurred_at: i64,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Clone)]
pub struct Ops {
    db: Arc<Db>,
    scanner: Arc<Scanner>,
    events_path: PathBuf,
}

impl Ops {
    pub fn new(db: Arc<Db>, scanner: Arc<Scanner>, data_dir: &Path) -> Self {
        Self {
            db,
            scanner,
            events_path: data_dir.join("events.jsonl"),
        }
    }

    // ── 统计 ───────────────────────────────────────────────────────────────

    /// `/api/stats` 与 `/api/settings` 里的 stats 段共用。
    pub fn stats(&self) -> Value {
        let s = self.db.stats();
        let hidden = self.db.tracks().iter().filter(|t| t.hidden).count();
        json!({
            "tracks": s.tracks,
            "albums": s.albums,
            "artists": s.artists,
            "duration": s.duration,
            "formats": s.formats,
            "hidden": hidden,
        })
    }

    // ── 曲库根 ─────────────────────────────────────────────────────────────

    pub fn roots(&self) -> Vec<RootInfo> {
        let tracks = self.db.visible_tracks();
        self.db
            .roots()
            .into_iter()
            .map(|path| {
                let count = tracks.iter().filter(|t| t.root == path).count();
                let available = Path::new(&path).is_dir();
                RootInfo {
                    path,
                    track_count: count,
                    available,
                }
            })
            .collect()
    }

    pub fn add_root(&self, raw: &str) -> Result<AddRootResult, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("目录不能为空".to_string());
        }
        if !plausible_root(raw) {
            return Err("目录路径看起来不像曲库目录".to_string());
        }
        let abs = absolutize(raw).ok_or_else(|| "路径非法".to_string())?;
        let abs_str = abs.to_string_lossy().to_string();
        let md = std::fs::metadata(&abs)
            .map_err(|_| format!("目录不存在或不可访问：{abs_str}"))?;
        if !md.is_dir() {
            return Err(format!("目录不存在或不可访问：{abs_str}"));
        }
        let existed = self.db.roots().iter().any(|r| r == &abs_str);
        self.db.add_root(&abs_str);
        self.db.save();
        let started = if existed {
            false
        } else {
            self.scanner.start(true)
        };
        Ok(AddRootResult {
            added: !existed,
            path: abs_str,
            scanning: started,
        })
    }

    pub fn remove_root(&self, raw: &str) -> bool {
        let path = raw.trim();
        if path.is_empty() {
            return false;
        }
        let target = absolutize(path).unwrap_or_else(|| PathBuf::from(path));
        let target_str = target.to_string_lossy().to_string();
        let before = self.db.roots();
        self.db.remove_root(&target_str);
        if self.db.roots().len() == before.len() {
            // 传进来的可能是原始写法，再按字符串精确试一次。
            self.db.remove_root(path);
        }
        self.db.save();
        self.db.roots().len() != before.len()
    }

    /// 第一个可用的曲库根（回收站恢复时的落点）。
    pub fn first_root_dir(&self) -> Option<String> {
        let roots = self.db.roots();
        roots
            .iter()
            .find(|r| Path::new(r.as_str()).is_dir())
            .cloned()
            .or_else(|| roots.first().cloned())
    }

    /// 路径是否落在任一曲库根之内。
    pub fn within_roots(&self, target: &str) -> bool {
        tingyu_core::infra::pathsafe::within_any_root(target, &self.db.roots())
    }

    // ── 扫描 ───────────────────────────────────────────────────────────────

    pub fn scan_state(&self) -> ScanState {
        self.scanner.state()
    }

    pub fn start_scan(&self, force: bool) -> bool {
        self.scanner.start(force)
    }

    pub fn stop_scan(&self) -> bool {
        self.scanner.stop()
    }

    // ── 设置 ───────────────────────────────────────────────────────────────

    /// 白名单更新。未知键直接忽略（Go 版也只认这些键）。
    pub fn update_settings(&self, body: &Map<String, Value>) -> Result<Settings, String> {
        let mut s = self.db.settings();
        for (key, val) in body.iter() {
            match key.as_str() {
                "scanInterval" => {
                    let v = val.as_str().unwrap_or("").trim().to_string();
                    if !v.is_empty() && v != "0" {
                        if !valid_duration(&v) {
                            return Err(
                                "扫描间隔格式不对，最小 1m，例如 30m / 2h，0 表示关闭".to_string()
                            );
                        }
                    }
                    s.scan_interval = v;
                }
                "dedupe" => s.dedupe = truthy(val),
                "transcodeBitrate" => {
                    let v = val.as_str().unwrap_or("").trim().to_string();
                    if !v.is_empty()
                        && !matches!(v.as_str(), "96k" | "128k" | "192k" | "256k" | "320k")
                    {
                        return Err("转码码率只能是 96k/128k/192k/256k/320k".to_string());
                    }
                    s.transcode_bitrate = v;
                }
                "transcodeFormat" => {
                    let v = val.as_str().unwrap_or("").trim().to_lowercase();
                    if !v.is_empty() && v != "mp3" && v != "aac" {
                        return Err("转码格式只支持 mp3 / aac".to_string());
                    }
                    s.transcode_format = v;
                }
                "preferSource" => {
                    let v = val.as_str().unwrap_or("").trim().to_lowercase();
                    if !v.is_empty()
                        && !matches!(v.as_str(), "netease" | "kuwo" | "migu" | "qq" | "kugou")
                    {
                        return Err("优先源只支持 netease/kuwo/migu/qq/kugou".to_string());
                    }
                    s.prefer_source = v;
                }
                "preferFormat" => {
                    let v = val.as_str().unwrap_or("").trim().to_lowercase();
                    if !v.is_empty()
                        && !matches!(v.as_str(), "flac" | "mp3-320" | "mp3-128" | "any")
                    {
                        return Err("音质偏好只支持 flac / mp3-320 / mp3-128 / any".to_string());
                    }
                    s.prefer_format = v;
                }
                "autosave_preview" => s.autosave_preview = truthy(val),
                "crossOff" => s.cross_off = truthy(val),
                "crossOrder" => {
                    let mut order: Vec<String> = val
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str())
                                .map(|x| x.trim().to_lowercase())
                                .filter(|x| {
                                    matches!(
                                        x.as_str(),
                                        "netease" | "kuwo" | "migu" | "qq" | "kugou"
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    order.dedup();
                    s.cross_order = order;
                }
                "sourceTimeout" => {
                    let v = val.as_i64().unwrap_or(0);
                    if v != 0 && !(3..=30).contains(&v) {
                        return Err("单源超时只能是 3–30 秒".to_string());
                    }
                    if v != 0 {
                        s.source_timeout = v as i32;
                    }
                }
                "sourceLimit" => {
                    let v = val.as_i64().unwrap_or(0);
                    if v != 0 && !(10..=200).contains(&v) {
                        return Err("单源条数只能是 10–200".to_string());
                    }
                    if v != 0 {
                        s.source_limit = v as i32;
                    }
                }
                "previewQuality" => {
                    let v = val.as_str().unwrap_or("").trim().to_lowercase();
                    if !v.is_empty() && !matches!(v.as_str(), "auto" | "320k" | "128k") {
                        return Err("试听音质只能是 auto / 320k / 128k".to_string());
                    }
                    s.preview_quality = v;
                }
                "lyricPrefer" => {
                    let v = val.as_str().unwrap_or("").trim().to_lowercase();
                    if !v.is_empty()
                        && !matches!(
                            v.as_str(),
                            "auto" | "netease" | "qq" | "kugou" | "kuwo" | "migu"
                        )
                    {
                        return Err("歌词源只能是 auto/netease/qq/kugou/kuwo/migu".to_string());
                    }
                    s.lyric_prefer = v;
                }
                "deleteMode" => {
                    let v = val.as_str().unwrap_or("").trim().to_lowercase();
                    if !v.is_empty() && !matches!(v.as_str(), "ask" | "lib" | "file") {
                        return Err("删除方式只能是 ask / lib / file".to_string());
                    }
                    s.delete_mode = v;
                }
                "trashOff" => s.trash_off = truthy(val),
                "trashDays" => {
                    let v = val.as_i64().unwrap_or(0);
                    if v != 0 && !(1..=3650).contains(&v) {
                        return Err("回收站保留天数只能是 1–3650".to_string());
                    }
                    if v != 0 {
                        s.trash_days = v as i32;
                    }
                }
                "filenameRule" => {
                    let v = val.as_str().unwrap_or("").trim().to_lowercase();
                    if !v.is_empty() && !matches!(v.as_str(), "auto" | "split" | "title") {
                        return Err("文件名解析规则只能是 auto / split / title".to_string());
                    }
                    s.filename_rule = v;
                }
                "coverEnrichOff" => s.cover_enrich_off = truthy(val),
                "lyricEnrichOff" => s.lyric_enrich_off = truthy(val),
                // 下载中心全局闸门（t130）。范围校验放在这里，越界直接报错，
                // 别让一个手误的 999 把队列撑成「无限并发」。
                "downloadConcurrency" => {
                    let v = val
                        .as_i64()
                        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
                        .unwrap_or(0);
                    if !(1..=8).contains(&v) {
                        return Err("同时下载数只能是 1–8".to_string());
                    }
                    s.download_concurrency = v as i32;
                }
                "downloadRateKbps" => {
                    let v = val
                        .as_i64()
                        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
                        .unwrap_or(0);
                    if v < 0 || v > 1024 * 1024 {
                        return Err("下载限速只能是 0–1048576 KB/s（0 = 不限）".to_string());
                    }
                    s.download_rate_kbps = v as i32;
                }
                "scrapeFields" => {
                    s.scrape_fields = val
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str())
                                .map(|x| x.trim().to_lowercase())
                                .filter(|x| {
                                    matches!(
                                        x.as_str(),
                                        "title" | "artist" | "album" | "year" | "genre" | "cover"
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                }
                _ => {}
            }
        }
        self.db.set_settings(s.clone());
        self.db.save();
        Ok(s)
    }

    /// 删除方式：`?mode=` 优先，其次设置项。
    pub fn delete_mode(&self, mode_param: &str) -> String {
        let m = mode_param.trim().to_lowercase();
        if matches!(m.as_str(), "ask" | "lib" | "file" | "purge") {
            return m;
        }
        let s = self.db.settings().delete_mode;
        if s.trim().is_empty() {
            "ask".to_string()
        } else {
            s.trim().to_lowercase()
        }
    }

    // ── 目录浏览 ───────────────────────────────────────────────────────────

    pub fn fs_dirs(&self, raw: &str) -> Result<FsDirs, String> {
        let roots = self.db.roots();
        let path = if raw.trim().is_empty() {
            match roots.first() {
                Some(r) => parent_of(r),
                None => if cfg!(windows) { "C:\\".to_string() } else { "/".to_string() },
            }
        } else {
            raw.trim().to_string()
        };
        let abs = absolutize(&path).ok_or_else(|| "路径非法".to_string())?;
        let abs_str = abs.to_string_lossy().to_string();
        if !fs_allowed(&roots, &abs_str) {
            return Err("不在允许浏览的范围内".to_string());
        }
        let rd = std::fs::read_dir(&abs).map_err(|e| format!("目录不可读：{e}"))?;
        let mut dirs: Vec<FsEntry> = Vec::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            if !e.path().is_dir() {
                continue;
            }
            dirs.push(FsEntry {
                name,
                path: e.path().to_string_lossy().to_string(),
            });
        }
        dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let parent = parent_of(&abs_str);
        let parent = if crate::util::clean_path(&parent) == crate::util::clean_path(&abs_str) {
            String::new()
        } else {
            parent
        };
        Ok(FsDirs {
            path: abs_str,
            parent,
            dirs,
        })
    }

    // ── 日志 ───────────────────────────────────────────────────────────────

    /// `tail` 行日志。文件不存在时 `enabled=false`。
    pub fn logs(&self, log_path: &Path, tail: usize) -> Result<Value, String> {
        let tail = tail.clamp(1, 2000);
        if log_path.as_os_str().is_empty() || !log_path.is_file() {
            return Ok(json!({"lines": [], "enabled": false, "path": ""}));
        }
        let text = std::fs::read_to_string(log_path).map_err(|e| format!("读日志失败：{e}"))?;
        let all: Vec<&str> = text.lines().collect();
        let start = all.len().saturating_sub(tail);
        // t94 / SEC-3：日志里可能留着历史明文（`?token=<64hex>`、`?stoken=` 之类），
        // tail 出去之前逐行打码 —— 打的是「最近 N 行」这份副本，磁盘文件不动。
        let lines: Vec<String> = all[start..]
            .iter()
            .map(|s| crate::util::redact_log_line(s))
            .collect();
        Ok(json!({
            "lines": lines,
            "enabled": true,
            "path": log_path.to_string_lossy(),
        }))
    }

    // ── 事件上报 ───────────────────────────────────────────────────────────

    /// 追加一行 JSONL。事件只是审计用途，失败不影响调用方。
    pub fn record_events(&self, events: &[EventIn]) -> usize {
        if events.is_empty() {
            return 0;
        }
        if let Some(dir) = self.events_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut buf = String::new();
        let mut n = 0usize;
        for e in events {
            let row = json!({
                "eventType": e.event_type,
                "occurredAt": if e.occurred_at > 0 { e.occurred_at } else { crate::util::now_unix() },
                "payload": e.payload,
                "at": crate::util::now_unix(),
            });
            if let Ok(line) = serde_json::to_string(&row) {
                buf.push_str(&line);
                buf.push('\n');
                n += 1;
            }
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.events_path)
        {
            use std::io::Write;
            let _ = f.write_all(buf.as_bytes());
        }
        n
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
        Value::String(s) => {
            let s = s.trim().to_ascii_lowercase();
            matches!(s.as_str(), "1" | "true" | "yes" | "on")
        }
        _ => false,
    }
}

/// `30m` / `2h` / `1h30m` / `90s` 这类时长，最小 1 分钟。
pub fn valid_duration(raw: &str) -> bool {
    let mut total = 0f64;
    let mut num = String::new();
    let mut saw_unit = false;
    for ch in raw.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            num.push(ch);
            continue;
        }
        let Ok(n) = num.parse::<f64>() else {
            return false;
        };
        num.clear();
        saw_unit = true;
        let secs = match ch {
            's' => n,
            'm' => n * 60.0,
            'h' => n * 3600.0,
            _ => return false,
        };
        total += secs;
    }
    if !num.is_empty() {
        // 纯数字：Go 的 ParseDuration 不接受，这里也不接受。
        return false;
    }
    saw_unit && total >= 60.0
}

fn plausible_root(raw: &str) -> bool {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains('\0') {
        return false;
    }
    if cfg!(windows) {
        let bytes = raw.as_bytes();
        bytes.len() >= 2 && bytes[1] == b':'
    } else {
        raw.starts_with('/')
    }
}

fn absolutize(raw: &str) -> Option<PathBuf> {
    let p = PathBuf::from(raw.trim());
    if p.is_absolute() {
        return Some(p);
    }
    std::env::current_dir().ok().map(|cwd| cwd.join(p))
}

fn parent_of(path: &str) -> String {
    let p = Path::new(path);
    match p.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_string_lossy().to_string(),
        _ => path.to_string(),
    }
}

/// 允许浏览的目录：曲库根、根的祖先、常见挂载点及其祖先/子孙、盘符根。
fn fs_allowed(roots: &[String], abs: &str) -> bool {
    let abs_clean = crate::util::clean_path(abs);
    for r in roots {
        let rc = crate::util::clean_path(r);
        if abs_clean == rc || abs_clean.starts_with(&format!("{}/", rc.trim_end_matches('/'))) {
            return true;
        }
        // 根的祖先（方便用户往上选到挂载点）
        if rc.starts_with(&format!("{}/", abs_clean.trim_end_matches('/'))) {
            return true;
        }
    }
    let mut bases: Vec<String> = roots.to_vec();
    for b in ["/music", "/mnt", "/media", "/vol", "/data", "/home"] {
        bases.push(b.to_string());
    }
    for b in bases {
        let bc = crate::util::clean_path(&b);
        if abs_clean == bc
            || abs_clean.starts_with(&format!("{}/", bc.trim_end_matches('/')))
            || bc.starts_with(&format!("{}/", abs_clean.trim_end_matches('/')))
        {
            return true;
        }
    }
    // 盘符根 / POSIX 根
    if cfg!(windows) {
        let s = abs_clean.trim_end_matches('/');
        s.len() == 2 && s.as_bytes()[1] == b':'
    } else {
        abs_clean == "/"
    }
}
