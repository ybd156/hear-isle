//! 运维面：设置、曲库根、扫描、统计、目录浏览、日志、事件上报。
//!
//! 设置项的校验规则全部集中在这里（Go 版散在 `handleUpdateSettings` 里），
//! 因为飞牛兼容层也要改同一批设置，两边必须共用同一套白名单与文案。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use serde_json::{json, Map, Value};
use tingyu_core::scan::Scanner;
use tingyu_core::{Db, ScanState, Settings, Track};

/// 曲库根信息（对外字段固定）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootInfo {
    pub path: String,
    pub track_count: usize,
    pub available: bool,
}

/// 按根统计曲目数（从 `Ops::roots` 里抽出来的纯函数，方便单测）。
///
/// 口径与 `Db::stats().tracks` 一致 —— **只数非 hidden 的曲目**，且**不按「文件
/// 是否存在」过滤**。后者是 t145 的教训：在线曲目 `path` 为空，拿文件存在性判它是
/// 「已删除」，一次扫描就把 22 条在线曲目清光了。
///
/// 归属规则：
/// - 本地曲目：`track.root == 根路径`（精确相等，`rel_path` 已按根切好）；
/// - **在线曲目（`path` 与 `root` 都为空）没有根，归入第一个根**。它们的文件本来就
///   不在任何本地目录里，但确实属于曲库；不这么算，只有一个根时设置页显示
///   「/music · 0 首」而 `/api/settings` 的 `stats.tracks` 说 19 首（线上实例的
///   现象）。归入第一个根还保证了「各根之和 == stats.tracks」，不会重复计数。
pub fn root_infos(tracks: &[Track], roots: &[String]) -> Vec<RootInfo> {
    let mut counts = vec![0usize; roots.len()];
    for t in tracks {
        if t.hidden {
            continue;
        }
        if t.path.is_empty() && t.root.is_empty() {
            // 在线（虚拟）曲目：无根，记到第一个根名下。
            if let Some(first) = counts.first_mut() {
                *first += 1;
            }
            continue;
        }
        if let Some(i) = roots.iter().position(|r| r == &t.root) {
            counts[i] += 1;
        }
    }
    roots
        .iter()
        .zip(counts)
        .map(|(path, count)| RootInfo {
            available: Path::new(path).is_dir(),
            path: path.clone(),
            track_count: count,
        })
        .collect()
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

    /// `/api/stats`、`/api/settings` 与系统信息里的 stats 段共用。
    ///
    /// `include_online` 传设置项 `chartsInLibrary`：关闭榜单曲目入库后，
    /// 统计不能再把在线虚拟曲目算进去，否则侧栏计数与歌曲列表会对不上。
    pub fn stats(&self, include_online: bool) -> Value {
        let s = self.db.stats_with_online(include_online);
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
        // 一次读锁里算完：改前是 `visible_tracks()` 整份 clone 再按 root 过滤，
        // 5000 首库上光这一条就要复制几万个 String（设置页一打开就跑）。
        let g = self.db.read();
        root_infos(&g.data.tracks, &g.data.roots)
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
                    if !v.is_empty()
                        && !matches!(v.as_str(), "auto" | "flac24bit" | "flac" | "320k" | "128k")
                    {
                        return Err("试听音质只能是 auto / flac24bit / flac / 320k / 128k".to_string());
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
                "fnosCompat" => s.fnos_compat = truthy(val),
                "fnosShowOnlinePlaylists" => s.fnos_show_online_playlists = truthy(val),
                "fnosShowOnlineCharts" => s.fnos_show_online_charts = truthy(val),
                "chartsInLibrary" => s.charts_in_library = truthy(val),
                "fnosChartsInLibrary" => s.fnos_charts_in_library = truthy(val),
                "fnosCachePlayed" => s.fnos_cache_played = truthy(val),
                "lxAutoUpdate" => s.lx_auto_update = truthy(val),
                "lxOnly" => s.lx_only = truthy(val),
                "lxFirst" => s.lx_first = truthy(val),
                "lxFixedOrder" => s.lx_fixed_order = truthy(val),
                "lxTopOnly" => s.lx_top_only = truthy(val),
                // 飞牛访问码：空串 = 回退环境变量 SY_FNOS_ACCESS_CODE。
                // 限长是防「整段配置误粘贴进输入框」，不是安全边界。
                "fnosAccessCode" => {
                    let v = match val {
                        Value::Null => "",
                        Value::String(s) => s.trim(),
                        _ => return Err("访问码必须是文本".to_string()),
                    };
                    if v.chars().count() > 128 {
                        return Err("访问码最长 128 个字符".to_string());
                    }
                    s.fnos_access_code = v.to_string();
                }
                // 飞牛（fnOS）兼容层上报的版本号：留空 = 回退环境变量 / 默认 1.9.9。
                // 版本号必须是三段数字（客户端正则解析不了四段号，会判「过旧」）。
                "fnosServerVersion" | "fnosMediaVersion" | "fnosSystemVersion" => {
                    let v = match val {
                        Value::Null => "",
                        Value::String(s) => s.trim(),
                        _ => return Err("版本号必须是文本".to_string()),
                    };
                    if !v.is_empty() && !valid_version_triplet(v) {
                        return Err("版本号需为三段数字格式，例如 1.9.9".to_string());
                    }
                    match key.as_str() {
                        "fnosServerVersion" => s.fnos_server_version = v.to_string(),
                        "fnosMediaVersion" => s.fnos_media_version = v.to_string(),
                        _ => s.fnos_system_version = v.to_string(),
                    }
                }
                // 整型版本码：留空 = 回退环境变量 SY_COMPAT_VERSION_CODE / 默认。
                "fnosVersionCode" => {
                    let v = match val {
                        Value::Null => String::new(),
                        Value::String(s) => s.trim().to_string(),
                        Value::Number(n) => n.to_string(),
                        _ => return Err("版本码必须是整数".to_string()),
                    };
                    if v.is_empty() {
                        s.fnos_version_code = String::new();
                    } else {
                        let n: i64 = v
                            .parse()
                            .map_err(|_| "版本码必须是整数".to_string())?;
                        if !(0..=i32::MAX as i64).contains(&n) {
                            return Err("版本码范围 0–2147483647".to_string());
                        }
                        s.fnos_version_code = n.to_string();
                    }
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
        self.record_events_for("", events)
    }

    /// 同 [`Ops::record_events`]，但把上报者写进每行（按用户归属，便于审计/隔离）。
    pub fn record_events_for(&self, user: &str, events: &[EventIn]) -> usize {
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
                "user": user,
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

/// 三段数字版本号（允许 `v` 前缀）：`1.9.9` / `v2.0.1`。
fn valid_version_triplet(v: &str) -> bool {
    let v = v.strip_prefix('v').unwrap_or(v);
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn track(root: &str, path: &str, hidden: bool) -> Track {
        Track {
            id: format!("{root}|{path}"),
            path: path.to_string(),
            root: root.to_string(),
            hidden,
            ..Track::default()
        }
    }

    /// 工单 t149 ①：一个根下 2 条本地 + 3 条在线 → 5，且 hidden 不算（与
    /// `stats.tracks` 同口径）。
    #[test]
    fn root_count_includes_online_and_skips_hidden() {
        let tracks = vec![
            track("/music", "/music/本地/1.flac", false),
            track("/music", "/music/本地/2.flac", false),
            // 在线曲目：path / root 都为空。
            track("", "", false),
            track("", "", false),
            track("", "", false),
            // 隐藏曲目不计。
            track("/music", "/music/本地/3.flac", true),
            // 不属于任何根的本地曲目（根被删掉了）也不计。
            track("/gone", "/gone/4.flac", false),
        ];
        let roots = vec!["/music".to_string()];
        let got = root_infos(&tracks, &roots);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].path, "/music");
        assert_eq!(got[0].track_count, 5, "2 本地 + 3 在线");
    }

    /// 多个根时在线曲目只记到第一个根，各根之和仍等于曲库可见曲目数。
    #[test]
    fn root_count_online_goes_to_first_root_only() {
        let tracks = vec![
            track("/a", "/a/1.flac", false),
            track("/a", "/a/2.flac", false),
            track("/b", "/b/1.flac", false),
            track("", "", false),
            track("", "", false),
        ];
        let roots = vec!["/a".to_string(), "/b".to_string()];
        let got = root_infos(&tracks, &roots);
        assert_eq!(got.iter().map(|r| r.track_count).collect::<Vec<_>>(), vec![4, 1]);
        let visible = tracks.iter().filter(|t| !t.hidden).count();
        assert_eq!(got.iter().map(|r| r.track_count).sum::<usize>(), visible);
    }

    /// 没有配置根时返回空表（不 panic，也不把在线曲目吞掉算到虚根上）。
    #[test]
    fn root_count_without_roots_is_empty() {
        let tracks = vec![track("", "", false)];
        assert!(root_infos(&tracks, &[]).is_empty());
    }

    /// 取链策略四个开关（含 lxOnly）都必须进白名单并落盘，否则刷新/更新后回退。
    #[test]
    fn update_settings_persists_lx_policy_switches() {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-ops-lx-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let db = Arc::new(Db::open(&dir).expect("开库"));
        let scanner = Arc::new(Scanner::new(db.clone(), dir.join("lyrics")));
        let ops = Ops::new(db.clone(), scanner, &dir);

        let mut body = Map::new();
        body.insert("lxOnly".to_string(), json!(true));
        body.insert("lxFirst".to_string(), json!(true));
        body.insert("lxFixedOrder".to_string(), json!(false));
        body.insert("lxTopOnly".to_string(), json!(true));
        let saved = ops.update_settings(&body).expect("保存取链策略");
        assert!(saved.lx_only, "lxOnly 必须被白名单接受");
        assert!(saved.lx_first);
        assert!(!saved.lx_fixed_order);
        assert!(saved.lx_top_only);

        // 重新打开数据库验证真正落盘（刷新后 GET /api/settings 读同一份）。
        let reopened = Db::open(&dir).expect("重开库");
        let persisted = reopened.settings();
        assert!(persisted.lx_only);
        assert!(persisted.lx_first);
        assert!(!persisted.lx_fixed_order);
        assert!(persisted.lx_top_only);

        // 关闭开关也必须能保存。
        let mut off = Map::new();
        off.insert("lxOnly".to_string(), json!(false));
        assert!(!ops.update_settings(&off).expect("关闭 lxOnly").lx_only);
        assert!(!Db::open(&dir).expect("重开库").settings().lx_only);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 榜单曲目入库的两个开关（服务端 chartsInLibrary / 飞牛客户端 fnosChartsInLibrary）
    /// 必须各自进白名单、独立生效并落盘。
    #[test]
    fn update_settings_persists_charts_in_library_switches() {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-ops-charts-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let db = Arc::new(Db::open(&dir).expect("开库"));
        let scanner = Arc::new(Scanner::new(db.clone(), dir.join("lyrics")));
        let ops = Ops::new(db.clone(), scanner, &dir);

        // 默认都为 true；只关服务端开关时飞牛开关保持 true。
        let mut body = Map::new();
        body.insert("chartsInLibrary".to_string(), json!(false));
        let saved = ops.update_settings(&body).expect("保存服务端开关");
        assert!(!saved.charts_in_library, "chartsInLibrary 必须被白名单接受");
        assert!(saved.fnos_charts_in_library, "两个开关互相独立");
        let persisted = Db::open(&dir).expect("重开库").settings();
        assert!(!persisted.charts_in_library);
        assert!(persisted.fnos_charts_in_library);

        // 再关飞牛开关，服务端开关保持 false；随后单独打开服务端开关不影响飞牛。
        let mut fnos_off = Map::new();
        fnos_off.insert("fnosChartsInLibrary".to_string(), json!(false));
        let saved = ops.update_settings(&fnos_off).expect("关闭飞牛开关");
        assert!(!saved.charts_in_library);
        assert!(!saved.fnos_charts_in_library);

        let mut server_on = Map::new();
        server_on.insert("chartsInLibrary".to_string(), json!(true));
        let saved = ops.update_settings(&server_on).expect("打开服务端开关");
        assert!(saved.charts_in_library);
        assert!(!saved.fnos_charts_in_library);
        let persisted = Db::open(&dir).expect("重开库").settings();
        assert!(persisted.charts_in_library);
        assert!(!persisted.fnos_charts_in_library);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 关闭榜单曲目入库后，Ops 统计的曲目/时长/格式/专辑/歌手都要剔除在线虚拟曲目。
    #[test]
    fn stats_respects_charts_in_library() {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-ops-stats-charts-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let db = Arc::new(Db::open(&dir).expect("开库"));
        let scanner = Arc::new(Scanner::new(db.clone(), dir.join("lyrics")));
        let ops = Ops::new(db.clone(), scanner, &dir);

        let mut local = track("/music", "/music/本地/1.flac", false);
        local.title = "本地歌".into();
        local.artist = "本地歌手".into();
        local.album = "本地专辑".into();
        local.format = "flac".into();
        local.duration = 180;
        db.upsert_track(local);

        let online = Track {
            id: "on-1".into(),
            title: "榜单歌".into(),
            artist: "榜单歌手".into(),
            album: "榜单专辑".into(),
            format: "mp3".into(),
            duration: 200,
            online_source: "netease".into(),
            online_id: "123".into(),
            ..Track::default()
        };
        db.upsert_track(online);
        db.reindex();

        let all = ops.stats(true);
        assert_eq!(all["tracks"], json!(2), "开启时包含在线虚拟曲目");
        assert_eq!(all["albums"], json!(1));
        assert_eq!(all["artists"], json!(1));
        assert_eq!(all["duration"], json!(380));

        let mut body = Map::new();
        body.insert("chartsInLibrary".to_string(), json!(false));
        ops.update_settings(&body).expect("关闭 chartsInLibrary");

        let off = ops.stats(db.settings().charts_in_library);
        assert_eq!(off["tracks"], json!(1), "关闭时不含在线虚拟曲目");
        assert_eq!(off["albums"], json!(1));
        assert_eq!(off["artists"], json!(1));
        assert_eq!(off["duration"], json!(180));
        assert_eq!(off["formats"], json!({"flac": 1}));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
