//! `/api/*` 调用层。
//!
//! 字段名严格照抄 Go 版 `tingyu/model.go` 与 `tingyu/api.go`（这是硬契约：
//! 改名 = 白屏）。所有结构体统一 `#[serde(default)]`，服务端 `omitempty`
//! 掉的字段不会让整条响应解析失败。

use gloo_net::http::{Request, RequestBuilder};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

pub const TOKEN_KEY: &str = "ty_token";

// ---------------------------------------------------------------- 存储 / token

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

pub fn token() -> Option<String> {
    storage()?.get_item(TOKEN_KEY).ok().flatten().filter(|s| !s.is_empty())
}

pub fn set_token(t: &str) {
    if let Some(s) = storage() {
        let _ = s.set_item(TOKEN_KEY, t);
    }
}

pub fn clear_token() {
    if let Some(s) = storage() {
        let _ = s.remove_item(TOKEN_KEY);
    }
}

// ---------------------------------------------------------------- 请求执行

async fn exec(req: Request, auth_redirect: bool) -> Result<Value, String> {
    let res = req.send().await.map_err(|e| format!("网络错误：{e}"))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    if status == 401 {
        // 401 有两种含义：会话过期（要踢回登录页）与「用户名或密码错误」（登录接口）。
        // 服务端给的 message 一律照抄——否则用户输错密码会看到「登录已过期，请重新登录」，
        // 完全指错方向（线上实例真机复现过）。
        let server_msg = serde_json::from_str::<Value>(&text).ok().and_then(|v| {
            v.get("message")
                .and_then(|m| m.as_str())
                .filter(|m| !m.is_empty() && *m != "ok")
                .map(|m| m.to_string())
        });
        if auth_redirect {
            crate::state::force_logout();
        }
        return Err(server_msg.unwrap_or_else(|| "登录已过期，请重新登录".into()));
    }
    if status >= 400 {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(m) = v.get("message").and_then(|x| x.as_str()) {
                if !m.is_empty() && m != "ok" {
                    return Err(m.to_string());
                }
            }
            if let Some(m) = v.get("error").and_then(|x| x.as_str()) {
                return Err(m.to_string());
            }
        }
        return Err(format!("请求失败（HTTP {status}）"));
    }
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| format!("响应不是合法 JSON：{e}"))?;
    match v.get("code").and_then(|c| c.as_i64()) {
        Some(0) => Ok(v.get("data").cloned().unwrap_or(Value::Null)),
        Some(_) => Err(v
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("请求失败")
            .to_string()),
        // 分享页等少数接口不走 {code,message,data} 信封
        None => Ok(v),
    }
}

fn with_auth(b: RequestBuilder) -> RequestBuilder {
    match token() {
        Some(t) => b.header("Authorization", &format!("Bearer {t}")),
        None => b,
    }
}

fn json_req(b: RequestBuilder, body: &str) -> Result<Request, String> {
    b.header("Content-Type", "application/json")
        .body(body.to_string())
        .map_err(|e| format!("构造请求失败：{e}"))
}

fn body_json<B: Serialize>(b: &B) -> Result<String, String> {
    serde_json::to_string(b).map_err(|e| format!("请求体序列化失败：{e}"))
}

async fn finish<T: DeserializeOwned>(v: Value) -> Result<T, String> {
    serde_json::from_value(v).map_err(|e| format!("响应字段不匹配：{e}"))
}

fn build(b: RequestBuilder) -> Result<Request, String> {
    b.build().map_err(|e| format!("构造请求失败：{e}"))
}

/// 网关子路径下直接构造带前缀的绝对路径，避免把带请求体的 `Request`
/// 交给 Safari 不兼容的 fetch 垫片重建（设置保存等 PUT/POST 会直接网络错误）。
pub fn abs_url(path: &str) -> String {
    if !path.starts_with('/') || path.starts_with("//") {
        return path.to_string();
    }
    let base = web_sys::window()
        .and_then(|w| {
            js_sys::Reflect::get(&w, &wasm_bindgen::JsValue::from_str("__tyBase")).ok()
        })
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    let base = base.trim_end_matches('/');
    if base.is_empty()
        || path == base
        || path
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'))
    {
        return path.to_string();
    }
    format!("{base}{path}")
}

pub async fn get<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    let url = abs_url(path);
    finish(exec(build(with_auth(Request::get(&url)))?, true).await?).await
}

/// 不因 401 触发登出的读接口（轮询扫描状态等）。
pub async fn get_any<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    let url = abs_url(path);
    finish(exec(build(with_auth(Request::get(&url)))?, false).await?).await
}

pub async fn get_text(path: &str) -> Result<String, String> {
    let url = abs_url(path);
    let res = build(with_auth(Request::get(&url)))?
        .send()
        .await
        .map_err(|e| format!("网络错误：{e}"))?;
    if !res.ok() {
        return Err(format!("HTTP {}", res.status()));
    }
    res.text().await.map_err(|e| format!("读取失败：{e}"))
}

pub async fn post<B: Serialize, T: DeserializeOwned>(path: &str, b: &B) -> Result<T, String> {
    let body = body_json(b)?;
    let url = abs_url(path);
    let req = json_req(with_auth(Request::post(&url)), &body)?;
    finish(exec(req, true).await?).await
}

pub async fn put<B: Serialize, T: DeserializeOwned>(path: &str, b: &B) -> Result<T, String> {
    let body = body_json(b)?;
    let url = abs_url(path);
    let req = json_req(with_auth(Request::put(&url)), &body)?;
    finish(exec(req, true).await?).await
}

pub async fn patch<B: Serialize, T: DeserializeOwned>(path: &str, b: &B) -> Result<T, String> {
    let body = body_json(b)?;
    let url = abs_url(path);
    let b = with_auth(Request::patch(&url));
    let req = json_req(b, &body)?;
    finish(exec(req, true).await?).await
}

pub async fn del<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    let url = abs_url(path);
    finish(exec(build(with_auth(Request::delete(&url)))?, true).await?).await
}

pub async fn post_empty<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    let url = abs_url(path);
    let req = json_req(with_auth(Request::post(&url)), "{}")?;
    finish(exec(req, true).await?).await
}

// ---- 兼容层：直接传已序列化好的 JSON 字符串
pub async fn get_json<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    get(path).await
}

pub async fn get_json_any<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    get_any(path).await
}

pub async fn post_json<T: DeserializeOwned>(path: &str, body: &str) -> Result<T, String> {
    let url = abs_url(path);
    let req = json_req(with_auth(Request::post(&url)), body)?;
    finish(exec(req, true).await?).await
}

pub async fn put_json<T: DeserializeOwned>(path: &str, body: &str) -> Result<T, String> {
    let url = abs_url(path);
    let req = json_req(with_auth(Request::put(&url)), body)?;
    finish(exec(req, true).await?).await
}

// ---------------------------------------------------------------- 数据类型

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    pub id: String,
    pub path: String,
    pub root: String,
    #[serde(rename = "relPath")]
    pub rel_path: String,
    pub title: String,
    pub artist: String,
    #[serde(rename = "albumArtist")]
    pub album_artist: String,
    pub album: String,
    pub genre: String,
    pub year: i64,
    #[serde(rename = "trackNo")]
    pub track_no: i64,
    #[serde(rename = "discNo")]
    pub disc_no: i64,
    pub duration: i64,
    pub bitrate: i64,
    #[serde(rename = "sampleRate")]
    pub sample_rate: i64,
    pub channels: i64,
    #[serde(rename = "bitsPerSample")]
    pub bits_per_sample: i64,
    pub format: String,
    pub size: i64,
    pub mtime: i64,
    #[serde(rename = "coverKey")]
    pub cover_key: String,
    #[serde(rename = "hasCover")]
    pub has_cover: bool,
    #[serde(rename = "lyricPath")]
    pub lyric_path: String,
    #[serde(rename = "addedAt")]
    pub added_at: i64,
    pub hidden: bool,
    #[serde(rename = "onlineSource")]
    pub online_source: String,
    #[serde(rename = "onlineId")]
    pub online_id: String,
    /// 本地曲目的原始在线来源（下载时由服务端写回），用于找回歌词/评论。
    #[serde(rename = "originSource")]
    pub origin_source: String,
    #[serde(rename = "originId")]
    pub origin_id: String,
    #[serde(rename = "onlineCover")]
    pub online_cover: String,
    #[serde(rename = "albumId")]
    pub album_id: String,
    #[serde(rename = "artistId")]
    pub artist_id: String,
}

impl Track {
    pub fn is_virtual(&self) -> bool {
        !self.online_source.is_empty() && self.path.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Album {
    pub id: String,
    pub name: String,
    pub artist: String,
    pub year: i64,
    pub genre: String,
    #[serde(rename = "coverKey")]
    pub cover_key: String,
    pub cover: String,
    #[serde(rename = "trackCount")]
    pub track_count: i64,
    pub duration: i64,
    #[serde(rename = "addedAt")]
    pub added_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Artist {
    pub id: String,
    pub name: String,
    #[serde(rename = "albumCount")]
    pub album_count: i64,
    #[serde(rename = "trackCount")]
    pub track_count: i64,
    #[serde(rename = "coverKey")]
    pub cover_key: String,
    /// 服务端派生的封面地址（取该艺术家某张专辑的封面）。
    #[serde(default)]
    pub cover: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub owner: String,
    /// 列表接口（`/api/playlists`）给的是 `PlaylistSummary`：只有 `trackCount`，没有 `trackIds`。
    #[serde(rename = "trackCount")]
    pub track_count: i64,
    /// 详情接口才有；列表接口里为空。
    #[serde(rename = "trackIds")]
    pub track_ids: Vec<String>,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
    #[serde(rename = "updatedAt")]
    pub updated_at: i64,
    pub cover: String,
}

impl Playlist {
    /// 曲目数：列表看 `trackCount`，详情看 `trackIds`（两者缺一按另一个兜底）。
    pub fn count(&self) -> usize {
        if self.track_ids.is_empty() {
            self.track_count.max(0) as usize
        } else {
            self.track_ids.len()
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HistoryEntry {
    #[serde(rename = "trackId")]
    pub track_id: String,
    pub at: i64,
    pub source: String,
    pub position: i64,
    pub user: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Download {
    pub id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub source: String,
    pub path: String,
    pub bytes: i64,
    pub at: i64,
    pub ok: bool,
    pub error: String,
    /// 服务端按曲目封面生成的 `/api/cover/...` 地址，可能为空。
    pub cover: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    #[serde(rename = "scanInterval")]
    pub scan_interval: String,
    pub dedupe: bool,
    #[serde(rename = "transcodeBitrate")]
    pub transcode_bitrate: String,
    #[serde(rename = "transcodeFormat")]
    pub transcode_format: String,
    #[serde(rename = "preferSource")]
    pub prefer_source: String,
    #[serde(rename = "preferFormat")]
    pub prefer_format: String,
    pub autosave_preview: bool,
    #[serde(rename = "crossOff")]
    pub cross_off: bool,
    #[serde(rename = "crossOrder")]
    pub cross_order: Vec<String>,
    #[serde(rename = "sourceTimeout")]
    pub source_timeout: i64,
    #[serde(rename = "sourceLimit")]
    pub source_limit: i64,
    #[serde(rename = "previewQuality")]
    pub preview_quality: String,
    #[serde(rename = "lyricPrefer")]
    pub lyric_prefer: String,
    #[serde(rename = "lxOnly")]
    pub lx_only: bool,
    /// 优先自定义脚本（服务端 `lxFirst`）：先试 LX 脚本，取不到再回退原生解析。
    #[serde(rename = "lxFirst")]
    pub lx_first: bool,
    /// 固定脚本顺序（服务端 `lxFixedOrder`）：忽略成功率统计，只按手动排序先后尝试。
    #[serde(rename = "lxFixedOrder")]
    pub lx_fixed_order: bool,
    /// 只用排最前的脚本（服务端 `lxTopOnly`）：每个平台只尝试第 1 个脚本。
    #[serde(rename = "lxTopOnly")]
    pub lx_top_only: bool,
    #[serde(rename = "deleteMode")]
    pub delete_mode: String,
    #[serde(rename = "trashOff")]
    pub trash_off: bool,
    #[serde(rename = "trashDays")]
    pub trash_days: i64,
    #[serde(rename = "filenameRule")]
    pub filename_rule: String,
    #[serde(rename = "coverEnrichOff")]
    pub cover_enrich_off: bool,
    #[serde(rename = "lyricEnrichOff")]
    pub lyric_enrich_off: bool,
    #[serde(rename = "scrapeFields")]
    pub scrape_fields: Vec<String>,
    /// t130：下载并发上限（1..=8，服务端 `downloadConcurrency`）。
    #[serde(rename = "downloadConcurrency")]
    pub download_concurrency: i64,
    /// t130：下载限速 KB/s（0 = 不限，服务端 `downloadRateKbps`）。
    #[serde(rename = "downloadRateKbps")]
    pub download_rate_kbps: i64,
    /// 飞牛（fnOS）兼容模式：关闭后 `/music/api/v1/*` 等 FNOS 兼容接口统一 404。
    /// 默认开启；启动参数 `-no-compat` 时服务端强制关闭（`fnosCompatEffective=false`）。
    #[serde(rename = "fnosCompat")]
    pub fnos_compat: bool,
    /// 在线源脚本自动更新（服务端 `lxAutoUpdate`）：开启后服务端定时检查带 URL 的脚本并拉新版。
    #[serde(rename = "lxAutoUpdate")]
    pub lx_auto_update: bool,
    /// 飞牛（fnOS）对接访问码（服务端 `fnosAccessCode`）：空串 = 不校验。
    #[serde(rename = "fnosAccessCode")]
    pub fnos_access_code: String,
    /// 飞牛（fnOS）兼容层上报的 `serverVersion`：留空 = 环境变量 / 默认 1.9.9。
    #[serde(rename = "fnosServerVersion")]
    pub fnos_server_version: String,
    /// 飞牛（fnOS）兼容层上报的 `mediasrvVersion`：留空 = 环境变量 / 默认 1.9.9。
    #[serde(rename = "fnosMediaVersion")]
    pub fnos_media_version: String,
    /// 飞牛（fnOS）兼容层上报的 `systemVersion`：留空 = 环境变量 / 默认 1.9.9。
    #[serde(rename = "fnosSystemVersion")]
    pub fnos_system_version: String,
    /// 飞牛（fnOS）兼容层上报的整型版本码：留空 = 环境变量 / 默认 999999999。
    #[serde(rename = "fnosVersionCode")]
    pub fnos_version_code: String,
    /// 飞牛（fnOS）兼容层是否把在线歌单（含在线曲目的歌单）展示给客户端。
    #[serde(rename = "fnosShowOnlinePlaylists")]
    pub fnos_show_online_playlists: bool,
    /// 飞牛（fnOS）兼容层是否把在线榜单展示给客户端。
    #[serde(rename = "fnosShowOnlineCharts")]
    pub fnos_show_online_charts: bool,
    /// 服务端（网页端）歌曲库列表是否收录榜单曲目。
    #[serde(rename = "chartsInLibrary")]
    pub charts_in_library: bool,
    /// 飞牛客户端歌曲库列表是否收录榜单曲目。
    #[serde(rename = "fnosChartsInLibrary")]
    pub fnos_charts_in_library: bool,
    /// 是否在服务端缓存飞牛 App 播放过的在线歌曲真实音频。
    #[serde(rename = "fnosCachePlayed")]
    pub fnos_cache_played: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Me {
    pub user: String,
    #[serde(rename = "weakPw")]
    pub weak_pw: bool,
    pub admin: bool,
    #[serde(default)]
    pub perms: Vec<String>,
    /// 当前是否由飞牛统一网关注入身份（无需本地密码/token）。
    #[serde(default)]
    pub gateway: bool,
}

/// 初次运行引导状态（`GET /api/setup/state`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SetupState {
    pub pending: bool,
    pub admin_name: String,
    pub urls: Vec<SetupUrl>,
    pub port: String,
    pub version: String,
    pub data_dir: String,
}

/// 引导页展示的一条入口地址。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SetupUrl {
    pub label: String,
    pub url: String,
    pub ip: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ScanState {
    pub running: bool,
    pub stopping: bool,
    pub cancelled: bool,
    #[serde(rename = "startedAt")]
    pub started_at: i64,
    #[serde(rename = "endedAt")]
    pub ended_at: i64,
    pub total: i64,
    pub done: i64,
    pub added: i64,
    pub updated: i64,
    pub removed: i64,
    pub failed: i64,
    pub error: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Stats {
    pub tracks: i64,
    pub albums: i64,
    pub artists: i64,
    pub hidden: i64,
    #[serde(flatten)]
    pub rest: std::collections::HashMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct List<T> {
    pub items: Vec<T>,
    pub total: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AlbumDetail {
    pub album: Album,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ArtistDetail {
    pub artist: Artist,
    pub albums: Vec<Album>,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PlaylistDetail {
    pub playlist: Playlist,
    pub tracks: Vec<Track>,
    pub cover: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SearchResult {
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    /// 歌单命中（字段由服务端 t148 补齐）：老服务端不回这一项，
    /// 所以整段 `#[serde(default)]`，前端按空列表处理即可。
    pub playlists: Vec<SearchPlaylist>,
}

/// 搜索命中的歌单。字段与 `Playlist` 不完全一致（详情页要 `trackIds`，
/// 搜索结果只要数量），所以单独一个宽松结构：**少字段不报错**。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SearchPlaylist {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub cover: String,
    #[serde(alias = "trackCount")]
    pub track_count: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FavoritesResp {
    pub tracks: Vec<Track>,
    pub items: Vec<Track>,
    pub total: i64,
}

impl FavoritesResp {
    pub fn list(self) -> Vec<Track> {
        if self.tracks.is_empty() {
            self.items
        } else {
            self.tracks
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RootItem {
    pub path: String,
    #[serde(rename = "trackCount")]
    pub track_count: i64,
    pub available: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FolderResp {
    pub root: String,
    pub path: String,
    pub dirs: Vec<FolderDir>,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FolderDir {
    pub name: String,
    pub path: String,
    pub tracks: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SettingsResp {
    pub version: String,
    pub user: String,
    pub roots: Vec<RootItem>,
    pub settings: Settings,
    #[serde(rename = "weakPassword")]
    pub weak_password: bool,
    #[serde(rename = "dataDir")]
    pub data_dir: String,
    pub ffmpeg: String,
    pub transcode: bool,
    pub online: OnlineState,
    pub stats: Stats,
    /// 服务端当前**实际生效**的飞牛兼容开关（`-no-compat` 时恒为 false）。
    #[serde(rename = "fnosCompatEffective")]
    pub fnos_compat_effective: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineState {
    pub configured: bool,
    pub healthy: bool,
    /// 外部 musicdl 服务地址。Rust 版把源内嵌进进程，服务端固定回 `null`，
    /// 所以这里必须是 `Option`，否则 `null → String` 会让整个 /api/settings
    /// 反序列化失败（设置页、音源页、关于页全都拿不到数据）。
    pub musicdl: Option<String>,
    /// 实际接线的后端名（`tingyu-core` / `unconfigured`）。
    pub backend: String,
    #[serde(rename = "sourceTimeout")]
    pub source_timeout: i64,
    #[serde(rename = "sourceLimit")]
    pub source_limit: i64,
    pub error: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NetInfo {
    #[serde(rename = "httpAddr")]
    pub http_addr: String,
    #[serde(rename = "httpPort")]
    pub http_port: String,
    pub ips: Vec<Value>,
    pub urls: Vec<NetUrl>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NetUrl {
    pub url: String,
    pub ip: String,
    pub iface: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ListenState {
    pub running: ListenAddr,
    pub saved: ListenAddr,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ListenAddr {
    pub addr: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AutostartState {
    pub enabled: bool,
    pub supported: bool,
    pub path: String,
    pub note: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LogsResp {
    /// 老读法（服务端仍保留）
    pub lines: Vec<String>,
    pub enabled: bool,
    pub path: String,
    /// t154 起的新字段：`configured=false` 表示根本没配日志文件（HTTP 仍是 200），
    /// `enabled=true && configured=true` 才是正常有日志可渲染。
    pub items: Vec<String>,
    pub total: i64,
    pub configured: bool,
    pub note: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ToolsResp {
    pub ffmpeg: ToolInfo,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ToolInfo {
    pub installed: bool,
    pub path: String,
    pub version: String,
    pub installing: bool,
    pub error: String,
    pub url: String,
    pub note: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LxScripts {
    pub scripts: Vec<LxScript>,
    pub sources: Vec<String>,
    pub host: LxHost,
    /// 当前实际生效的引擎后端：`embedded`（进程内嵌引擎）。
    pub backend: String,
}

/// `/api/online/setup` 自检结果（服务端 `core_backend::setup`）。真机形状：
/// `{ready, sources, scripts, host:{…}, missing:[…], hints:[…]}`。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineSetup {
    pub ready: bool,
    pub sources: i64,
    pub scripts: i64,
    pub host: OnlineHost,
    pub missing: Vec<String>,
    pub hints: Vec<String>,
}

/// `setup.host`：在线引擎状态（当前恒为内嵌引擎）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineHost {
    pub backend: String,
}

/// `/api/lx/status` 的目标形状（t19：`enabled` + 宿主 + 计数 + 人话 note）。
/// 字段全部 `#[serde(default)]`：服务端还没跟上时取默认值，不 panic、不整块失败。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LxStatus {
    pub enabled: bool,
    #[serde(rename = "hostRunning")]
    pub host_running: bool,
    #[serde(rename = "hostBase")]
    pub host_base: String,
    /// 脚本总数。
    pub scripts: i64,
    /// 至少在一个源上启用的脚本数。
    #[serde(rename = "enabledScripts")]
    pub enabled_scripts: i64,
    /// 当前可用的 LX 源键（wy/kg/tx/mg/kw…）。
    pub sources: Vec<String>,
    pub note: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LxHost {
    pub running: bool,
    pub base: String,
    #[serde(rename = "canStart")]
    pub can_start: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LxScript {
    pub id: String,
    pub name: String,
    pub enabled: std::collections::HashMap<String, bool>,
    pub sources: std::collections::HashMap<String, LxSourceDecl>,
    pub rank: std::collections::HashMap<String, Value>,
    pub stats: std::collections::HashMap<String, LxStat>,
    pub version: String,
    pub author: String,
    /// 脚本来源 URL（`POST /api/lx/scripts {name,url}` 导入时记下的地址）。
    /// 老服务端/手工粘贴的脚本没有这个键 —— 空串表示「无来源，不能一键更新」。
    pub url: String,
    /// 上一次从 URL 更新的 unix 秒（0 = 从未更新过）。
    #[serde(rename = "updatedAt", deserialize_with = "de_ts")]
    pub updated_at: i64,
    /// 脚本入库时间；core 的 `ScriptEntry` 用的键是 `addedAt`（不是 `createdAt`）。
    #[serde(rename = "addedAt")]
    pub added_at: i64,
    /// 脚本正文最近一次落盘（首次导入 / 在线更新成功）的 unix 秒。
    #[serde(deserialize_with = "de_ts")]
    pub mtime: i64,
    /// 上一次在线检查/自动更新尝试的 unix 秒（失败也会刷新）。
    #[serde(rename = "checkedAt", deserialize_with = "de_ts")]
    pub checked_at: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LxSourceDecl {
    pub qualitys: Vec<String>,
    pub name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LxStat {
    pub ok: i64,
    pub fail: i64,
    /// 最后一次成败统计的 unix 秒（0 = 从未调用）。
    #[serde(deserialize_with = "de_ts")]
    pub at: i64,
}

/// 时间戳字段的宽松反序列化：服务端不同版本给 i64 秒、数字字符串或 null，
/// 一律折成 i64 秒（解析不了就 0）。教训：DTO 对齐前先 curl 真实响应（见 docs/ui.md）。
fn de_ts<'de, D>(d: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Value::deserialize(d).unwrap_or(Value::Null);
    Ok(match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TrashResp {
    pub items: Vec<TrashItem>,
    pub count: i64,
    pub bad: i64,
    #[serde(rename = "totalTxt")]
    pub total_txt: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TrashItem {
    /// 服务端 t149 补了 `id`；老版本只有 `batch`（形如 `20261215-111628`），
    /// 用 alias 兼容两种形状，避免「服务端还没升级」时整页红条。
    pub id: String,
    /// 原本文件路径：新版本叫 `original`，老版本叫 `path`。
    pub original: String,
    pub name: String,
    pub size: i64,
    #[serde(rename = "sizeTxt")]
    pub size_txt: String,
    /// **秒级 i64**（真机 `deletedAt: 1797333397`）。这里曾经写成 `String`，
    /// 直接导致 `invalid type: integer … expected a string` 把整个响应打挂 —— 时间戳一律 i64。
    #[serde(rename = "deletedAt", deserialize_with = "de_ts")]
    pub deleted_at: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BackupResp {
    pub dir: String,
    pub items: Vec<BackupItem>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BackupItem {
    pub name: String,
    pub size: i64,
    #[serde(rename = "sizeTxt")]
    pub size_txt: String,
    /// 服务端 t149 统一成 `createdAt`（秒级 i64）；老版本给 `modTime`。
    #[serde(rename = "createdAt", alias = "modTime", deserialize_with = "de_ts")]
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CacheStats {
    pub cover: CacheCover,
    #[serde(rename = "teeDir")]
    pub tee_dir: String,
    #[serde(rename = "diskFree")]
    pub disk_free: i64,
    #[serde(rename = "diskFreeTxt")]
    pub disk_free_txt: String,
    pub skipped: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CacheCover {
    pub files: i64,
    pub bytes: i64,
    #[serde(rename = "bytesTxt")]
    pub bytes_txt: String,
    pub oldest: String,
    pub newest: String,
}

/// 飞牛（fnOS）听过的歌曲缓存：单条记录。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FnosCacheItem {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub format: String,
    #[serde(rename = "bitrateKbps")]
    pub bitrate_kbps: i64,
    pub size: u64,
    #[serde(rename = "sizeTxt")]
    pub size_txt: String,
    pub duration: i64,
    pub cover: String,
    #[serde(rename = "cachedAt")]
    pub cached_at: i64,
    #[serde(rename = "fileName")]
    pub file_name: String,
}

/// 飞牛（fnOS）听过的歌曲缓存：汇总。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FnosCacheTotal {
    pub files: u64,
    pub bytes: u64,
    #[serde(rename = "bytesTxt")]
    pub bytes_txt: String,
}

/// 飞牛（fnOS）听过的歌曲缓存：列表响应。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FnosCacheList {
    pub enabled: bool,
    pub total: FnosCacheTotal,
    pub items: Vec<FnosCacheItem>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ShareItem {
    pub token: String,
    /// 服务端 `Share` 只给 `token/trackIds/playlistId/title/createdAt/expiresAt`，
    /// 下面几个展示字段由前端从这些推出来（老接口才直接给）。
    pub kind: String,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    /// 服务端 `Share.created_at` / `expires_at` 是 **秒级 i64**（`domain/sharing.rs:328`），
    /// 曾经写成 `String` 会在 `GET /api/shares` 整页红条 —— 与 `/api/trash` 同一类坑。
    #[serde(rename = "createdAt", deserialize_with = "de_ts")]
    pub created_at: i64,
    /// 0 = 永久
    #[serde(rename = "expiresAt", deserialize_with = "de_ts")]
    pub expires_at: i64,
    pub hits: i64,
    pub url: String,
    #[serde(rename = "trackIds")]
    pub track_ids: Vec<String>,
    #[serde(rename = "playlistId")]
    pub playlist_id: String,
    /// 访问方式：public（公开）/ account（仅分享者账号）/ key（链接密钥）。
    #[serde(default)]
    pub access: String,
    /// key 模式下的访问密钥；公开/账号模式为空。
    #[serde(default, rename = "accessKey")]
    pub access_key: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UserItem {
    pub name: String,
    pub admin: bool,
    #[serde(default)]
    pub perms: Vec<String>,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ArtistRules {
    pub path: String,
    pub content: String,
    pub aliases: Value,
    pub drop: Value,
    pub strip: Value,
    pub unknown: String,
    pub example: String,
}

// ---- 在线（sidecar / 内置源） ----
/// 容错数字反序列化：`null` / 字符串 / 浮点都收，坏值退化为默认值。
/// 在线源各家字段类型不统一（有的给 `null`，有的给 `"240"`，有的给 `240.0`），
/// 一个字段类型不符不该让整条流式结果全空。
fn de_i64_lossy<'de, D>(d: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize as _;
    Ok(match Option::<serde_json::Value>::deserialize(d)? {
        Some(serde_json::Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    })
}

fn de_f64_lossy<'de, D>(d: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize as _;
    Ok(match Option::<serde_json::Value>::deserialize(d)? {
        Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(serde_json::Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineItem {
    pub source: String,
    pub id: String,
    pub token: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub cover: String,
    pub ext: String,
    /// 服务端已把 `duration_s` / 文本时长统一进 `duration`（秒）
    #[serde(deserialize_with = "de_i64_lossy")]
    pub duration: i64,
    #[serde(rename = "duration_s")]
    #[serde(deserialize_with = "de_f64_lossy")]
    pub duration_s: f64,
    pub quality: String,
    pub songmid: String,
    #[serde(flatten)]
    pub rest: std::collections::HashMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineSearch {
    pub items: Vec<OnlineItem>,
    pub errors: Vec<OnlineError>,
    pub total: i64,
    #[serde(rename = "partial")]
    pub partial: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineError {
    pub source: String,
    pub error: String,
}

/// 只读评论区的一条评论（网易云 / 酷我 / 酷狗 / QQ 音乐）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineComment {
    pub user: String,
    pub avatar: String,
    pub content: String,
    pub liked: i64,
    pub time: i64,
    /// 评论者用户 id（源站没给时为空串）。
    pub uid: String,
}

/// `/api/online/comments` 的响应体。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineComments {
    pub items: Vec<OnlineComment>,
    #[serde(rename = "hasMore")]
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineChartList {
    pub items: Vec<OnlineChartEntry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineChartEntry {
    pub source: String,
    pub id: String,
    pub name: String,
    pub cover: String,
    pub count: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineChart {
    pub name: String,
    pub cover: String,
    pub source: String,
    pub id: String,
    pub items: Vec<OnlineItem>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlinePlaylist {
    pub name: String,
    pub cover: String,
    pub source: String,
    pub id: String,
    pub tracks: Vec<OnlineItem>,
    pub items: Vec<OnlineItem>,
    /// `/api/online/playlist/search` 的命中歌单列表（普通歌单接口不带这个键）。
    pub playlists: Vec<OnlineItem>,
    /// 创建者昵称（源站有则给，没有为空串）。
    pub creator_nickname: String,
    /// 创建者头像（源站有则给，没有为空串；绝不回退成歌单封面）。
    pub creator_avatar: String,
    /// 创建者用户 id（源站有则给，没有为空串）。
    pub creator_id: String,
}

impl OnlinePlaylist {
    pub fn track_list(&self) -> &Vec<OnlineItem> {
        if !self.tracks.is_empty() {
            &self.tracks
        } else {
            &self.items
        }
    }
}

/// `/api/online/user/search`：用户搜索一页（对应 `tingyu-sources::UserSearchPage`）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineUserProfile {
    pub source: String,
    pub uid: String,
    pub nickname: String,
    pub avatar: String,
    pub signature: String,
    #[serde(deserialize_with = "de_i64_lossy")]
    pub playlist_count: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineUserSearch {
    pub items: Vec<OnlineUserProfile>,
    #[serde(deserialize_with = "de_i64_lossy")]
    pub total: i64,
    #[serde(deserialize_with = "de_i64_lossy")]
    pub limit: i64,
    #[serde(deserialize_with = "de_i64_lossy")]
    pub offset: i64,
    #[serde(rename = "has_more")]
    pub has_more: bool,
}

/// 用户空间里的一个歌单（对应 `tingyu-sources::UserPlaylistItem`）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineUserPlaylist {
    pub id: String,
    pub name: String,
    pub cover: String,
    #[serde(deserialize_with = "de_i64_lossy")]
    pub track_count: i64,
    pub play_count: Option<i64>,
    pub creator: String,
    pub creator_uid: String,
    pub description: String,
    pub subscribed: Option<bool>,
}

/// `/api/online/user/playlists`：用户歌单列表一页（网易云只给 `more`，没有总数）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineUserPlaylists {
    pub items: Vec<OnlineUserPlaylist>,
    #[serde(rename = "more")]
    pub more: bool,
    #[serde(deserialize_with = "de_i64_lossy")]
    pub limit: i64,
    #[serde(deserialize_with = "de_i64_lossy")]
    pub offset: i64,
}

/// `/api/online/playlist/tracks`：歌单曲目分页一页（突破源站 1000 首上限）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlinePlaylistTracksPage {
    pub source: String,
    pub id: String,
    pub name: String,
    pub cover: String,
    pub items: Vec<OnlineItem>,
    #[serde(deserialize_with = "de_i64_lossy")]
    pub total: i64,
    #[serde(deserialize_with = "de_i64_lossy")]
    pub limit: i64,
    #[serde(deserialize_with = "de_i64_lossy")]
    pub offset: i64,
    #[serde(rename = "has_more")]
    pub has_more: bool,
    /// 创建者昵称（源站有则给，没有为空串）。
    pub creator_nickname: String,
    /// 创建者头像（源站有则给，没有为空串；绝不回退成歌单封面）。
    pub creator_avatar: String,
    /// 创建者用户 id（源站有则给，没有为空串）。
    pub creator_id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ProbeResp {
    pub items: Vec<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MetaResp {
    pub items: Vec<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ImportJob {
    pub id: String,
    pub state: String,
    pub total: i64,
    pub done: i64,
    pub failed: i64,
    pub added: i64,
    pub error: String,
    #[serde(rename = "playlistId")]
    pub playlist_id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DownloadsResp {
    pub total: i64,
    pub items: Vec<Download>,
    pub counts: DownloadCounts,
    pub tasks: Vec<Value>,
    /// 「等待下载」列表：批量下载已入列、后台解析直链中/等待/失败。
    pub pending: Vec<PendingDownload>,
    /// t130 起的全局暂停开关（顶层镜像 `counts.paused` 的布尔态）。
    pub paused: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PendingDownload {
    pub id: String,
    pub source: String,
    #[serde(rename = "trackId")]
    pub track_id: String,
    pub name: String,
    pub singer: String,
    pub album: String,
    pub quality: String,
    pub state: String,
    pub error: String,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DownloadCounts {
    pub pending: i64,
    pub running: i64,
    pub done: i64,
    pub failed: i64,
    pub records: i64,
    pub tasks: i64,
    /// t130：被全局暂停挂起的任务数（已在跑的不计入）。
    pub paused: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ScrapeResp {
    /// 服务端（`core_backend::scrape`）返回 `{items, changed, dryRun, touched, counts, notes, note}`；
    /// 每条 `items[]` 见 [`ScrapeItem`]。旧服务端少给 `counts/notes/note` 时全靠
    /// `#[serde(default)]` 兜底，整包不会反序列化失败。
    #[serde(rename = "dryRun")]
    pub dry_run: bool,
    /// 保留 `Value`：逐条走 [`ScrapeItem::from_value`] 解析，某一条字段类型漂移
    /// 只影响那一行，不会让整页空掉。
    pub items: Vec<Value>,
    pub changed: i64,
    pub touched: i64,
    /// t61 起的汇总计数（`applied/upToDate/noCandidate/noMatch/searchFailed/failed/stopped`）。
    pub counts: ScrapeCounts,
    /// t61 起的逐类提示句，每条已经是给用户看的中文。
    pub notes: Vec<String>,
    /// t61 起的一句话总述（各类都有时等于 `notes.join("；")`，可能为空串）。
    pub note: String,
    #[serde(flatten)]
    pub rest: std::collections::HashMap<String, Value>,
}

/// `/api/scrape` 的汇总计数。键名 camelCase 与服务端逐字一致。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ScrapeCounts {
    /// `applied` 与 `partial` 都记在这里（真的改了东西）。
    pub applied: i64,
    #[serde(rename = "upToDate")]
    pub up_to_date: i64,
    /// 源搜索一条候选都没返回 —— 用户动作是「换源 / 核对曲目名」。
    #[serde(rename = "noCandidate")]
    pub no_candidate: i64,
    /// 有候选但都不像这首歌 —— 用户动作是「改曲名 / 换源」。
    #[serde(rename = "noMatch")]
    pub no_match: i64,
    /// 源搜索本身失败（超时 / 上游报错）—— 用户动作是「稍后重试」。
    #[serde(rename = "searchFailed")]
    pub search_failed: i64,
    pub failed: i64,
    pub stopped: i64,
}

/// `/api/scrape` 的单条结局。t61 起新增 `state` / `reason` / `reasonDetail` /
/// `appliedCount`，旧键（`applied` / `skipped` / `errors` / `error` / `changed`）全部保留。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ScrapeItem {
    pub id: String,
    /// 服务端同时给 `title` 与 `name`（历史上换过名），任取其一非空即可。
    pub title: String,
    pub name: String,
    pub artist: String,
    /// 命中的音源键（部分形状叫 `candidate_id`，由 [`ScrapeItem::from_value`] 兜底）。
    pub candidate: String,
    pub changed: i64,
    pub applied: Vec<Value>,
    pub skipped: Vec<Value>,
    pub errors: Vec<String>,
    pub error: String,
    /// `applied | partial | up-to-date | no-candidate | no-match | search-failed | error | stopped`。
    /// 旧服务端没有这个键 → 空串，视图退回改造前的文案逻辑。
    pub state: String,
    pub reason: String,
    /// 人话解释，已经是对用户说的话（「可换源，或核对曲目名/歌手」），视图直接展示，不再自己拼。
    #[serde(rename = "reasonDetail")]
    pub reason_detail: String,
    /// 本次实际改动的字段数。用 `Option` 区分「服务端给了 0」与「旧服务端没这个键」。
    #[serde(rename = "appliedCount")]
    pub applied_count: Option<i64>,
}

impl ScrapeItem {
    /// 从原始 JSON 解析一条；形状漂移时退回逐键取值，保证这一行还能显示标题。
    pub fn from_value(v: &Value) -> Self {
        if let Ok(item) = serde_json::from_value::<ScrapeItem>(v.clone()) {
            return item;
        }
        let s = |k: &str| {
            v.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string()
        };
        ScrapeItem {
            id: s("id"),
            title: s("title"),
            name: s("name"),
            artist: s("artist"),
            candidate: s("candidate"),
            ..Default::default()
        }
    }

    /// 展示用曲名（`title` 优先，历史形状里可能只有 `name`）。
    pub fn display_title(&self) -> &str {
        if self.title.is_empty() {
            &self.name
        } else {
            &self.title
        }
    }

    /// 本次改动字段数：新服务端给 `appliedCount`，旧服务端只能数 `applied` 数组。
    pub fn applied_n(&self) -> i64 {
        self.applied_count
            .unwrap_or(self.applied.len() as i64)
            .max(0)
    }
}

// ---------------------------------------------------------------- 便捷封装

/// 公开接口：是否需要走初次运行引导（不会因 401 踢登录态）。
pub async fn setup_state() -> Result<SetupState, String> {
    get_any("/api/setup/state").await
}

/// 公开接口：完成（或跳过）初次运行引导。仅在待引导状态可用。
pub async fn setup_init(username: &str, pw: &str, skip: bool) -> Result<Value, String> {
    let body = json!({ "username": username, "pw": pw, "skip": skip }).to_string();
    let url = abs_url("/api/setup/init");
    let req = json_req(with_auth(Request::post(&url)), &body)?;
    finish(exec(req, false).await?).await
}

pub async fn me() -> Result<Me, String> {
    get("/api/auth/me").await
}

pub async fn login(user: &str, password: &str) -> Result<Value, String> {
    let v: Value = post(
        "/api/auth/login",
        &json!({ "username": user, "pw": password }),
    )
    .await?;
    Ok(v)
}

pub async fn stats() -> Result<Stats, String> {
    get("/api/stats").await
}

/// 规范化查询串：`""` → 空；缺 `?` 自动补；`sort=recent limit=12` 这种用空格
/// 拼参数的写法按 `&` 处理。
///
/// 历史坑：`/api/albums` + `sort=recent&limit=12` 直接拼会得到
/// `/api/albumssort=recent&limit=12`（丢了 `?`），服务端只会报「接口不存在」。
/// 调用方写干净更好，但这里兜一层，避免再犯。
fn with_query(query: &str) -> String {
    let q = query.trim().trim_start_matches('?').trim();
    if q.is_empty() {
        String::new()
    } else {
        format!("?{}", q.replace(' ', "&"))
    }
}

pub async fn albums(query: &str) -> Result<List<Album>, String> {
    get(&format!("/api/albums{}", with_query(query))).await
}

pub async fn album(id: &str) -> Result<AlbumDetail, String> {
    get(&format!("/api/album/{}", crate::util::enc(id))).await
}

pub async fn artists() -> Result<List<Artist>, String> {
    get("/api/artists").await
}

pub async fn artist(id: &str) -> Result<ArtistDetail, String> {
    get(&format!("/api/artist/{}", crate::util::enc(id))).await
}

pub async fn tracks(query: &str) -> Result<List<Track>, String> {
    get(&format!("/api/tracks{}", with_query(query))).await
}

pub async fn track(id: &str) -> Result<Track, String> {
    // `/api/track/:id` 的 data 是 `{ track, lyric }`，不是裸 Track。直接按 Track 反序列化
    // 会因为每个字段都有 default 而「成功」返回一个空 id 的曲目（persist.rs 踩过这个坑）。
    let w: TrackWrap = get(&format!("/api/track/{}", crate::util::enc(id))).await?;
    if w.track.id.is_empty() {
        return Err("歌曲不存在".to_string());
    }
    Ok(w.track)
}

#[derive(Debug, Clone, Deserialize)]
struct TrackWrap {
    track: Track,
}

/// 播放统计行（`/api/stats/recent|top` 的 `items[]`）。字段名与 t127 的接口逐字对齐。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct StatItem {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 已是可直接用的地址（`/api/cover/…` 或图片代理），空串表示无封面
    pub cover: String,
    #[serde(rename = "lastPlayedAt")]
    pub last_played_at: i64,
    pub plays: i64,
    /// 音频格式（如 `flac` / `mp3`），空串表示未知
    #[serde(default)]
    pub format: String,
    /// 码率（扫描器写入 kbps，旧数据可能是 bps）
    #[serde(default)]
    pub bitrate: i32,
    /// 在线平台来源 key（空串 = 本地曲目）
    #[serde(default, rename = "onlineSource")]
    pub online_source: String,
    /// 时长（秒）
    #[serde(default)]
    pub duration: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct StatItems {
    items: Vec<StatItem>,
}

/// 最近播放（`lastPlayedAt` 降序），limit 由服务端夹在 200 以内。
pub async fn stats_recent(limit: usize) -> Result<Vec<StatItem>, String> {
    let v: StatItems = get(&format!("/api/stats/recent?limit={limit}")).await?;
    Ok(v.items)
}

/// 最常听。`window` = `30d` 或 `all`（服务端语义：先按近 30 天筛，再按累计次数排）。
pub async fn stats_top(limit: usize, window: &str) -> Result<Vec<StatItem>, String> {
    let v: StatItems = get(&format!("/api/stats/top?limit={limit}&window={window}")).await?;
    Ok(v.items)
}

/// `/api/system/metrics` 的进程指标（t127）。全部 `serde(default)`：服务端加字段
/// 不该让首页白屏，减字段也不该。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Metrics {
    #[serde(rename = "uptimeSec")]
    pub uptime_sec: i64,
    pub version: String,
    pub tracks: i64,
    pub albums: i64,
    pub artists: i64,
    #[serde(rename = "plays24h")]
    pub plays24h: i64,
    pub http: HttpMetrics,
    pub online: OnlineMetrics,
    pub downloads: DownloadMetrics,
    pub lx: LxMetrics,
    pub mem: MemMetrics,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HttpMetrics {
    pub total: i64,
    #[serde(rename = "p95Ms")]
    pub p95_ms: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineMetrics {
    pub searches: i64,
    pub resolves: i64,
    pub errors: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DownloadMetrics {
    pub running: i64,
    pub pending: i64,
    pub done: i64,
    pub failed: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LxMetrics {
    pub backend: String,
    #[serde(rename = "hostRunning")]
    pub host_running: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MemMetrics {
    #[serde(rename = "rssBytes")]
    pub rss_bytes: i64,
}

pub async fn metrics() -> Result<Metrics, String> {
    get("/api/system/metrics").await
}

pub async fn favorites() -> Result<List<Track>, String> {
    get("/api/favorites").await
}

pub async fn history(limit: usize) -> Result<List<HistoryEntry>, String> {
    get(&format!("/api/history?limit={limit}")).await
}

/// 最近播放的完整曲目：服务端一次查询返回，避免逐条 `/api/track/{id}`。
pub async fn history_tracks(limit: usize) -> Result<List<Track>, String> {
    get(&format!("/api/history/tracks?limit={limit}")).await
}

pub async fn add_history(track_id: &str, source: &str, position: i64) -> Result<Value, String> {
    post(
        "/api/history",
        &json!({ "track_id": track_id, "source": source, "position": position }),
    )
    .await
}

pub async fn set_favorite(track_id: &str, on: bool) -> Result<Value, String> {
        post("/api/favorite", &json!({ "track_id": track_id, "on": on })).await
}

pub async fn playlists() -> Result<List<Playlist>, String> {
    get("/api/playlists").await
}

pub async fn playlist(id: &str) -> Result<PlaylistDetail, String> {
    get(&format!("/api/playlist/{}", crate::util::enc(id))).await
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HealthCounts {
    #[serde(rename = "localMissing")]
    pub local_missing: usize,
    #[serde(rename = "noCopyright")]
    pub no_copyright: usize,
    #[serde(rename = "resolveFailed")]
    pub resolve_failed: usize,
    pub unchecked: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HealthIssue {
    #[serde(rename = "trackId")]
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub source: String,
    #[serde(rename = "onlineId")]
    pub online_id: String,
    /// `local_missing` / `no_copyright` / `resolve_failed` / `unchecked`
    pub kind: String,
    pub reason: String,
    pub detail: String,
    pub position: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PlaylistHealth {
    #[serde(rename = "playlistId")]
    pub playlist_id: String,
    pub total: usize,
    pub ok: usize,
    pub checked: usize,
    pub counts: HealthCounts,
    pub issues: Vec<HealthIssue>,
    pub unchecked: Vec<HealthIssue>,
    #[serde(rename = "checkedAt")]
    pub checked_at: i64,
}

/// `GET /api/playlist/:id/health`：歌单缺歌体检。
/// `online=false` 只检查本地文件；`limit` 限制单次在线检查的曲目数。
pub async fn playlist_health(
    id: &str,
    online: bool,
    limit: usize,
) -> Result<PlaylistHealth, String> {
    get(&format!(
        "/api/playlist/{}/health?online={}&limit={}",
        crate::util::enc(id),
        if online { 1 } else { 0 },
        limit
    ))
    .await
}

pub async fn create_playlist(name: &str, ids: &[String]) -> Result<Playlist, String> {
    post(
        "/api/playlists",
        &json!({ "name": name, "track_ids": ids }),
    )
    .await
}

pub async fn delete_playlist(id: &str) -> Result<Value, String> {
    del(&format!("/api/playlist/{}", crate::util::enc(id))).await
}

pub async fn rename_playlist(id: &str, name: &str) -> Result<Value, String> {
    patch(
        &format!("/api/playlist/{}", crate::util::enc(id)),
        &json!({ "name": name }),
    )
    .await
}

pub async fn playlist_add(id: &str, track_id: &str) -> Result<Value, String> {
    post(
        &format!("/api/playlist/{}/tracks", crate::util::enc(id)),
        &json!({ "track_ids": [track_id] }),
    )
    .await
}

/// 把在线搜索结果（虚拟曲目）直接加进歌单：服务端会先登记虚拟曲目。
pub async fn playlist_add_online(id: &str, item: &OnlineItem) -> Result<Value, String> {
    post(
        &format!("/api/playlist/{}/tracks", crate::util::enc(id)),
        &json!({
            "track": {
                "source": item.source,
                "id": item.id,
                "name": item.name,
                "singer": item.singer,
                "album": item.album,
                "duration_s": item.duration as f64,
                "cover": item.cover,
            }
        }),
    )
    .await
}

pub async fn playlist_remove(id: &str, track_id: &str) -> Result<Value, String> {
    del(&format!(
        "/api/playlist/{}/tracks/{}",
        crate::util::enc(id),
        crate::util::enc(track_id)
    ))
    .await
}

pub async fn search(q: &str) -> Result<SearchResult, String> {
    get(&format!("/api/search?q={}", crate::util::enc(q))).await
}

pub async fn roots() -> Result<List<RootItem>, String> {
    get("/api/library/roots").await
}

pub async fn add_root(path: &str) -> Result<Value, String> {
    post("/api/library/roots", &json!({ "path": path })).await
}

pub async fn remove_root(path: &str) -> Result<Value, String> {
    del(&format!("/api/library/roots?path={}", crate::util::enc(path))).await
}

pub async fn folders(root: &str, path: &str) -> Result<FolderResp, String> {
    get(&format!(
        "/api/folders?root={}&path={}",
        crate::util::enc(root),
        crate::util::enc(path)
    ))
    .await
}

pub async fn scan_state() -> Result<ScanState, String> {
    get_any("/api/scan").await
}

pub async fn scan(force: bool) -> Result<Value, String> {
    let path = if force { "/api/scan?force=1" } else { "/api/scan" };
    post_empty(path).await
}

pub async fn scan_stop() -> Result<Value, String> {
    post_empty("/api/scan/stop").await
}

pub async fn cover_enrich_state() -> Result<Value, String> {
    get_any("/api/covers/enrich").await
}

pub async fn cover_enrich(limit: i64) -> Result<Value, String> {
    post("/api/covers/enrich", &json!({ "limit": limit })).await
}

pub async fn settings() -> Result<SettingsResp, String> {
    get("/api/settings").await
}

pub async fn update_settings(body: Value) -> Result<Value, String> {
    put("/api/settings", &body).await
}

pub async fn delete_track(id: &str, mode: &str) -> Result<Value, String> {
    del(&format!(
        "/api/track/{}?mode={}",
        crate::util::enc(id),
        crate::util::enc(mode)
    ))
    .await
}

pub async fn delete_tracks(ids: &[String], mode: &str) -> Result<Value, String> {
    post(
        &format!("/api/tracks/batch-delete?mode={}", crate::util::enc(mode)),
        &json!({ "track_ids": ids }),
    )
    .await
}

pub async fn delete_album(id: &str, mode: &str) -> Result<Value, String> {
    del(&format!(
        "/api/album/{}?mode={}",
        crate::util::enc(id),
        crate::util::enc(mode)
    ))
    .await
}

pub async fn delete_artist(id: &str, mode: &str) -> Result<Value, String> {
    del(&format!(
        "/api/artist/{}?mode={}",
        crate::util::enc(id),
        crate::util::enc(mode)
    ))
    .await
}

pub async fn artist_rules() -> Result<ArtistRules, String> {
    get("/api/artists/rules").await
}

pub async fn save_artist_rules(content: &str) -> Result<Value, String> {
    post("/api/artists/rules", &json!({ "content": content })).await
}

pub async fn logs(tail: usize) -> Result<LogsResp, String> {
    get(&format!("/api/logs?lines={tail}")).await
}

pub async fn net() -> Result<NetInfo, String> {
    get("/api/net").await
}

pub async fn net_listen() -> Result<ListenState, String> {
    get("/api/net/listen").await
}

pub async fn set_net_listen(addr: &str) -> Result<Value, String> {
    post("/api/net/listen", &json!({ "addr": addr })).await
}

pub async fn autostart() -> Result<AutostartState, String> {
    get("/api/autostart").await
}

pub async fn set_autostart(enabled: bool) -> Result<Value, String> {
    post("/api/autostart", &json!({ "enabled": enabled })).await
}

pub async fn restart() -> Result<Value, String> {
    post_empty("/api/system/restart").await
}

pub async fn tools() -> Result<ToolsResp, String> {
    get("/api/tools").await
}

pub async fn tools_install() -> Result<Value, String> {
    post_empty("/api/tools/install").await
}

pub async fn trash() -> Result<TrashResp, String> {
    get("/api/trash").await
}

pub async fn trash_restore(id: &str) -> Result<Value, String> {
    post("/api/trash/restore", &json!({ "id": id })).await
}

pub async fn trash_purge(days: i64) -> Result<Value, String> {
    post("/api/trash/purge", &json!({ "days": days })).await
}

/// 清空回收站（全部条目）。
///
/// 不能用 `trash_purge(0)` 代替：服务端 `collections_api::trash_purge`（以及 Go
/// `handleTrashPurge`）都把 `days <= 0` 兜成 30，即「只删 30 天前的」。刚删进回收站
/// 的东西一条都不会动，界面却提示「已清空」—— 用户现场就是这么撞上的。
/// `/api/trash/empty` 走 `st.trash.empty("")`，`all=true` 时清掉全部批次。
pub async fn trash_empty() -> Result<Value, String> {
    post("/api/trash/empty", &json!({ "all": true })).await
}

pub async fn backup_list() -> Result<BackupResp, String> {
    get("/api/backup").await
}

pub async fn backup_run() -> Result<Value, String> {
    post_empty("/api/backup").await
}

pub async fn backup_restore(name: &str) -> Result<Value, String> {
    post("/api/backup/restore", &json!({ "name": name })).await
}

pub async fn cache_stats() -> Result<CacheStats, String> {
    get("/api/cache/stats").await
}

pub async fn cache_prune(max_mb: i64, min_age_min: i64) -> Result<Value, String> {
    post(
        "/api/cache/prune",
        &json!({ "max_mb": max_mb, "min_age_min": min_age_min }),
    )
    .await
}

pub async fn cache_tee_clean(older_min: i64) -> Result<Value, String> {
    post("/api/cache/tee/clean", &json!({ "older_min": older_min })).await
}

pub async fn fnos_cache_list() -> Result<FnosCacheList, String> {
    get("/api/fnos/cache/list").await
}

pub async fn fnos_cache_delete(ids: &[String]) -> Result<Value, String> {
    post("/api/fnos/cache/delete", &json!({ "ids": ids })).await
}

pub async fn fnos_cache_clear() -> Result<Value, String> {
    post("/api/fnos/cache/clear", &json!({})).await
}

pub async fn users() -> Result<List<UserItem>, String> {
    get("/api/users").await
}

pub async fn create_user(
    name: &str,
    password: &str,
    admin: bool,
    perms: &[String],
) -> Result<Value, String> {
    post(
        "/api/users",
        &json!({ "name": name, "pw": password, "admin": admin, "perms": perms }),
    )
    .await
}

pub async fn set_user_pw(name: &str, password: &str) -> Result<Value, String> {
    post(
        &format!("/api/users/{}/pw", crate::util::enc(name)),
        &json!({ "pw": password }),
    )
    .await
}

pub async fn set_user_admin(name: &str, admin: bool) -> Result<Value, String> {
    post(
        &format!("/api/users/{}/admin", crate::util::enc(name)),
        &json!({ "admin": admin }),
    )
    .await
}

pub async fn set_user_perms(name: &str, perms: &[String]) -> Result<Value, String> {
    post(
        &format!("/api/users/{}/perms", crate::util::enc(name)),
        &json!({ "perms": perms }),
    )
    .await
}

pub async fn delete_user(name: &str) -> Result<Value, String> {
    del(&format!("/api/users/{}", crate::util::enc(name))).await
}

pub async fn shares() -> Result<List<ShareItem>, String> {
    get("/api/share").await
}

pub async fn share_create(
    kind: &str,
    id: &str,
    title: &str,
    ttl_hours: i64,
    access: &str,
    access_key: &str,
) -> Result<ShareItem, String> {
    post(
        "/api/share",
        &json!({
            "kind": kind,
            "id": id,
            "title": title,
            "ttlHours": ttl_hours,
            "access": access,
            "accessKey": access_key,
        }),
    )
    .await
}

pub async fn share_delete(token: &str) -> Result<Value, String> {
    del(&format!("/api/share/{}", crate::util::enc(token))).await
}

pub async fn lx_scripts() -> Result<LxScripts, String> {
    get("/api/lx/scripts").await
}

pub async fn lx_order(source: &str, ids: &[String]) -> Result<Value, String> {
    post("/api/lx/order", &json!({ "source": source, "ids": ids })).await
}

/// `/api/lx/status`：宿主是否在跑 + 脚本/源计数。服务端未实现前返回默认值。
pub async fn lx_status() -> Result<LxStatus, String> {
    get("/api/lx/status").await
}

pub async fn lx_enable(id: &str, source: &str, enabled: bool) -> Result<Value, String> {
    post(
        &format!("/api/lx/scripts/{}/enable", crate::util::enc(id)),
        &json!({ "source": source, "enabled": enabled }),
    )
    .await
}

pub async fn lx_test(id: &str, source: &str, action: &str, quality: &str) -> Result<Value, String> {
    post(
        &format!("/api/lx/scripts/{}/test", crate::util::enc(id)),
        &json!({ "source": source, "action": action, "quality": quality, "timeout": 12 }),
    )
    .await
}

pub async fn lx_delete(id: &str) -> Result<Value, String> {
    del(&format!("/api/lx/scripts/{}", crate::util::enc(id))).await
}

pub async fn lx_add(name: &str, script: &str) -> Result<Value, String> {
    post("/api/lx/scripts", &json!({ "name": name, "script": script })).await
}

/// 从 URL 导入脚本（服务端 `core_backend::lx_save` 的 `{name, url}` 分支）。
/// `name` 可空：服务端会退回脚本自身的 meta 里的名字。
pub async fn lx_add_url(name: &str, url: &str) -> Result<Value, String> {
    post("/api/lx/scripts", &json!({ "name": name, "url": url })).await
}

/// 更新单个脚本（POST /api/lx/scripts/:id/update）。只对带 url 的脚本有意义。
pub async fn lx_update(id: &str) -> Result<Value, String> {
    post_empty(&format!("/api/lx/scripts/{}/update", crate::util::enc(id))).await
}

/// 更新全部带 url 的脚本（POST /api/lx/scripts/update）。
pub async fn lx_update_all() -> Result<Value, String> {
    post_empty("/api/lx/scripts/update").await
}

/// 导出全部已安装脚本（正文 + 来源地址 + 启用平台）：GET /api/lx/scripts/export。
pub async fn lx_export() -> Result<Value, String> {
    get("/api/lx/scripts/export").await
}

/// 导入脚本包（导出文件内容原样回传）：POST /api/lx/scripts/import。
pub async fn lx_import(pack: &Value) -> Result<Value, String> {
    post("/api/lx/scripts/import", pack).await
}

/// 脚本兼容性自检（POST /api/lx/compat-check）：逐个把已安装脚本放进内嵌引擎装载，
/// 读取 inited 声明，返回每个脚本的 status（ok / needs_node / load_failed / unsupported）、
/// 原因、耗时与声明源；可选 `{offset, limit}` 分页、`{ids}` 只查指定脚本。
pub async fn lx_compat_check(body: &Value) -> Result<Value, String> {
    post("/api/lx/compat-check", body).await
}

// ---- 在线 ----

pub async fn online_health() -> Result<Value, String> {
    get("/api/online/health").await
}

/// 在线音源健康度与预热命中指标（只读、零网络探测）。
pub async fn online_metrics() -> Result<Value, String> {
    get("/api/online/metrics").await
}

pub async fn online_setup() -> Result<OnlineSetup, String> {
    get("/api/online/setup").await
}

pub async fn online_setup_install() -> Result<Value, String> {
    post_empty("/api/online/setup/install").await
}

pub async fn online_search(q: &str, sources: &str, limit: i64) -> Result<OnlineSearch, String> {
    get(&format!(
        "/api/online/search?q={}&sources={}&limit={limit}",
        crate::util::enc(q),
        crate::util::enc(sources)
    ))
    .await
}

/// 在线曲目歌词（按源内 id 精确取该版本 LRC；空串 = 该源没取到词）。
pub async fn online_lyric(
    source: &str,
    id: &str,
    name: &str,
    singer: &str,
) -> Result<String, String> {
    let path = crate::lyrics::online_lyric_path(source, id, name, singer, token().as_deref());
    let v = get::<serde_json::Value>(&path).await?;
    Ok(crate::lyrics::pick_online_lyric(&v))
}

/// 只读评论（网易云）：source 为 wy/netease 且 id 非空时直接按 id 取；
/// 否则服务端按 name + singer 搜网易云第一首匹配歌曲再取。
/// `limit` 默认 20、上限 50，`offset` 默认 0。
pub async fn online_comments(
    source: &str,
    id: &str,
    name: &str,
    singer: &str,
    limit: i64,
    offset: i64,
) -> Result<OnlineComments, String> {
    get(&format!(
        "/api/online/comments?source={}&id={}&name={}&singer={}&limit={limit}&offset={offset}",
        crate::util::enc(source),
        crate::util::enc(id),
        crate::util::enc(name),
        crate::util::enc(singer)
    ))
    .await
}

// ---------------------------------------------------------------- 流式搜索（NDJSON）

/// 一个源的结果块（流式搜索按源分组渲染用）。
#[derive(Debug, Clone, Default)]
pub struct SourceBlock {
    pub source: String,
    pub items: Vec<OnlineItem>,
    pub count: usize,
    pub ms: i64,
}

/// `/api/online/search/stream` 的一行。
///
/// 行格式由服务端 t42 冻结（`online_api.rs::search_event_line`）：只有
/// `source` / `error` / `done` 三类，**没有 meta 行**，时间字段叫 `ms`。
#[derive(Debug, Clone)]
pub enum SearchEvent {
    Source(SourceBlock),
    Error {
        source: String,
        error: String,
        kind: String,
    },
    Done {
        total: usize,
        ms: i64,
        cancelled: bool,
    },
    /// 流式不可用（fetch 失败 / 非 2xx / `body()` 为 None）——调用方走非流式。
    Fallback,
}

/// 流式搜索句柄：`abort()` 取消请求与读取循环；drop 时自动取消。
pub struct SearchStream {
    ctrl: Option<web_sys::AbortController>,
    dead: std::rc::Rc<std::cell::Cell<bool>>,
}

impl SearchStream {
    pub fn abort(&self) {
        self.dead.set(true);
        if let Some(c) = &self.ctrl {
            let _ = c.abort();
        }
    }
}

impl Drop for SearchStream {
    fn drop(&mut self) {
        self.abort();
    }
}

/// 一行 NDJSON → 事件；空行/坏行/未知类型返回 `None`（一行坏掉不能断整条流）。
fn parse_stream_line(line: &[u8]) -> Option<SearchEvent> {
    let v: Value = serde_json::from_slice(line).ok()?;
    match v.get("type").and_then(|x| x.as_str()).unwrap_or_default() {
        "source" => {
            // 逐条反序列化：某一条字段异常只丢这一条，不牵连整源结果
            let items: Vec<OnlineItem> = match v.get("items").cloned() {
                Some(Value::Array(arr)) => arr
                    .into_iter()
                    .filter_map(|it| serde_json::from_value::<OnlineItem>(it).ok())
                    .collect(),
                _ => Vec::new(),
            };
            let count = v
                .get("count")
                .and_then(|x| x.as_u64())
                .map(|n| n as usize)
                .unwrap_or(items.len());
            Some(SearchEvent::Source(SourceBlock {
                source: v
                    .get("source")
                    .and_then(|x| x.as_str())
                    .unwrap_or_default()
                    .to_string(),
                count,
                ms: v.get("ms").and_then(|x| x.as_i64()).unwrap_or(0),
                items,
            }))
        }
        "error" => Some(SearchEvent::Error {
            source: v
                .get("source")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            error: v
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            kind: v
                .get("kind")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
        }),
        "done" => Some(SearchEvent::Done {
            total: v.get("total").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
            ms: v.get("ms").and_then(|x| x.as_i64()).unwrap_or(0),
            cancelled: v.get("cancelled").and_then(|x| x.as_bool()).unwrap_or(false),
        }),
        // meta 行服务端已丢弃；未来新增的行类型忽略即可
        _ => None,
    }
}

/// 起一条流式搜索：事件在 `spawn_local` 里逐行回调，首行到达即回调。
///
/// 任何一步拿不到流（无 window、构造请求失败、fetch 报错、非 2xx、`body()` 为
/// `None`）都只发一个 [`SearchEvent::Fallback`]，由调用方回退到非流式
/// [`online_search`]，保证搜索永远可用。
pub fn search_stream<F>(q: &str, sources: &str, limit: i64, on_event: F) -> SearchStream
where
    F: Fn(SearchEvent) + 'static,
{
    use wasm_bindgen::JsCast as _;

    let ctrl = web_sys::AbortController::new().ok();
    let dead = std::rc::Rc::new(std::cell::Cell::new(false));
    let Some(ctrl) = ctrl else {
        on_event(SearchEvent::Fallback);
        return SearchStream { ctrl: None, dead };
    };
    let url = abs_url(&format!(
        "/api/online/search/stream?q={}&sources={}&limit={limit}",
        crate::util::enc(q),
        crate::util::enc(sources)
    ));
    let my_dead = dead.clone();
    let my_ctrl = ctrl.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let Some(win) = web_sys::window() else {
            on_event(SearchEvent::Fallback);
            return;
        };
        let init = web_sys::RequestInit::new();
        init.set_method("GET");
        init.set_mode(web_sys::RequestMode::SameOrigin);
        if let Some(t) = token() {
            if let Ok(h) = web_sys::Headers::new() {
                if h.set("Authorization", &format!("Bearer {t}")).is_ok() {
                    let hv: wasm_bindgen::JsValue = h.into();
                    init.set_headers(&hv);
                }
            }
        }
        init.set_signal(Some(&my_ctrl.signal()));

        let req = match web_sys::Request::new_with_str_and_init(&url, &init) {
            Ok(r) => r,
            Err(_) => {
                on_event(SearchEvent::Fallback);
                return;
            }
        };
        let resp: web_sys::Response =
            match wasm_bindgen_futures::JsFuture::from(win.fetch_with_request(&req)).await {
                Ok(v) => v.unchecked_into(),
                Err(_) => {
                    if my_dead.get() {
                        return;
                    }
                    on_event(SearchEvent::Fallback);
                    return;
                }
            };
        if my_dead.get() {
            return;
        }
        let body = match resp.body() {
            Some(b) if resp.ok() => b,
            _ => {
                on_event(SearchEvent::Fallback);
                return;
            }
        };
        // `get_reader()` 是泛型 JS 对象，按默认 reader 解释（服务端只是纯字节流）
        let reader: web_sys::ReadableStreamDefaultReader = body.get_reader().unchecked_into();
        let mut buf: Vec<u8> = Vec::new();
        let mut total = 0usize;
        let mut saw_done = false;
        loop {
            let chunk = match wasm_bindgen_futures::JsFuture::from(reader.read()).await {
                Ok(v) => v,
                // abort 后读会 reject：安静退出，不算回退
                Err(_) => return,
            };
            if my_dead.get() {
                return;
            }
            let done = js_sys::Reflect::get(&chunk, &wasm_bindgen::JsValue::from_str("done"))
                .ok()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if done {
                break;
            }
            let val = js_sys::Reflect::get(&chunk, &wasm_bindgen::JsValue::from_str("value"))
                .ok()
                .unwrap_or(wasm_bindgen::JsValue::NULL);
            let bytes = js_sys::Uint8Array::new(&val).to_vec();
            buf.extend_from_slice(&bytes);
            // 按 \n 切行；跨 chunk 的半行留在 buf 里等下一块
            while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                let mut line: Vec<u8> = buf.drain(..=pos).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.is_empty() {
                    continue;
                }
                match parse_stream_line(&line) {
                    Some(SearchEvent::Source(b)) => {
                        total += b.count;
                        on_event(SearchEvent::Source(b));
                    }
                    Some(SearchEvent::Done {
                        total: t,
                        ms,
                        cancelled,
                    }) => {
                        saw_done = true;
                        on_event(SearchEvent::Done {
                            total: if t > 0 { t } else { total },
                            ms,
                            cancelled,
                        });
                    }
                    Some(ev) => on_event(ev),
                    // 坏行/未知行型：跳过，不能断整条流
                    None => {}
                }
            }
        }
        let _ = reader.release_lock();
        // 流正常结束但没收到 done 行（服务端提前断开）：也要把 loading 收掉
        if !saw_done && !my_dead.get() {
            on_event(SearchEvent::Done {
                total,
                ms: 0,
                cancelled: true,
            });
        }
    });
    SearchStream {
        ctrl: Some(ctrl),
        dead,
    }
}

pub async fn online_artists(q: &str, sources: &str) -> Result<OnlineSearch, String> {
    get(&format!(
        "/api/online/artists?q={}&sources={}",
        crate::util::enc(q),
        crate::util::enc(sources)
    ))
    .await
}

pub async fn online_charts() -> Result<OnlineChartList, String> {
    get("/api/online/charts").await
}

/// 强制刷新榜单目录：带 `fresh=1`（服务端支持时跳过读缓存；当前旧服务端会忽略该参数）。
pub async fn online_charts_fresh() -> Result<OnlineChartList, String> {
    get("/api/online/charts?fresh=1").await
}

pub async fn online_chart(source: &str, id: &str) -> Result<OnlineChart, String> {
    get(&format!(
        "/api/online/chart?source={}&id={}",
        crate::util::enc(source),
        crate::util::enc(id)
    ))
    .await
}

/// 强制刷新榜单/歌单详情：`fresh=1` 让服务端跳过读缓存、重新向源站拉取并回填缓存。
pub async fn online_chart_fresh(source: &str, id: &str) -> Result<OnlineChart, String> {
    get(&format!(
        "/api/online/chart?source={}&id={}&fresh=1",
        crate::util::enc(source),
        crate::util::enc(id)
    ))
    .await
}

pub async fn online_playlist(source: &str, id: &str) -> Result<OnlinePlaylist, String> {
    get(&format!(
        "/api/online/playlist?id={}&source={}",
        crate::util::enc(id),
        crate::util::enc(source)
    ))
    .await
}

pub async fn online_playlist_search(q: &str, source: &str) -> Result<OnlinePlaylist, String> {
    get(&format!(
        "/api/online/playlist/search?q={}&limit=24&source={}",
        crate::util::enc(q),
        crate::util::enc(source)
    ))
    .await
}

/// 搜索在线用户（目前网易云支持；`/api/online/user/search`）。
pub async fn online_user_search(
    q: &str,
    limit: usize,
    offset: usize,
) -> Result<OnlineUserSearch, String> {
    get(&format!(
        "/api/online/user/search?q={}&limit={}&offset={}",
        crate::util::enc(q),
        limit,
        offset
    ))
    .await
}

/// 用户空间里的歌单列表（分页；`/api/online/user/playlists`）。
pub async fn online_user_playlists(
    uid: &str,
    limit: usize,
    offset: usize,
) -> Result<OnlineUserPlaylists, String> {
    get(&format!(
        "/api/online/user/playlists?uid={}&limit={}&offset={}",
        crate::util::enc(uid),
        limit,
        offset
    ))
    .await
}

/// 歌单曲目分页（突破源站 1000 首上限；`/api/online/playlist/tracks`）。
pub async fn online_playlist_tracks(
    source: &str,
    id: &str,
    limit: usize,
    offset: usize,
) -> Result<OnlinePlaylistTracksPage, String> {
    get(&format!(
        "/api/online/playlist/tracks?source={}&id={}&limit={}&offset={}",
        crate::util::enc(source),
        crate::util::enc(id),
        limit,
        offset
    ))
    .await
}

/// 强制刷新歌单曲目页：带 `fresh=1`（服务端支持时跳过读缓存）。
pub async fn online_playlist_tracks_fresh(
    source: &str,
    id: &str,
    limit: usize,
    offset: usize,
) -> Result<OnlinePlaylistTracksPage, String> {
    get(&format!(
        "/api/online/playlist/tracks?source={}&id={}&limit={}&offset={}&fresh=1",
        crate::util::enc(source),
        crate::util::enc(id),
        limit,
        offset
    ))
    .await
}

/// 在线曲目 → 服务端 `VirtualTrack` 的 JSON。
///
/// 服务端是 `#[serde(rename_all = "camelCase")]` 且 `duration_s: i64`：发
/// `duration_s` 会被静默忽略（时长成 0），发浮点会让反序列化直接失败，所以这里
/// 发整数 `durationS`。
fn online_track_json(t: &OnlineItem) -> Value {
    let dur = if t.duration > 0 {
        t.duration
    } else if t.duration_s > 0.0 {
        t.duration_s.round() as i64
    } else {
        0
    };
    json!({
        "source": t.source, "id": t.id, "name": t.name, "singer": t.singer,
        "album": t.album, "cover": t.cover, "durationS": dur,
    })
}

fn online_tracks_json(tracks: &[OnlineItem]) -> Vec<Value> {
    tracks.iter().map(online_track_json).collect()
}

/// 服务端单次 `playlist.import` / `playlist.favorite` 的曲目上限
/// （`core_backend::PLAYLIST_IMPORT_MAX = 2000`，超过会被整单拒绝）。
pub const ONLINE_IMPORT_CHUNK: usize = 2000;

/// 收藏一批在线曲目（`on: true` 幂等：重复点不会把已收藏的取消掉）。
/// 超过 [`ONLINE_IMPORT_CHUNK`] 时按批调用并汇总 `added` / `removed`。
pub async fn online_playlist_favorite(
    name: &str,
    cover: &str,
    source: &str,
    tracks: &[OnlineItem],
) -> Result<Value, String> {
    if tracks.is_empty() {
        return Err("歌单里没有曲目".to_string());
    }
    let chunks: Vec<&[OnlineItem]> = tracks.chunks(ONLINE_IMPORT_CHUNK).collect();
    let batch_total = chunks.len();
    let mut added = 0i64;
    let mut removed = 0i64;
    for (i, chunk) in chunks.iter().enumerate() {
        let list = online_tracks_json(chunk);
        let v: Value = post(
            "/api/online/playlist/favorite",
            &json!({ "name": name, "cover": cover, "source": source, "tracks": list, "on": true }),
        )
        .await
        .map_err(|e| {
            if batch_total > 1 && i > 0 {
                format!("第 {}/{} 批收藏失败（前 {i} 批已收藏）：{e}", i + 1, batch_total)
            } else {
                e
            }
        })?;
        added += v.get("added").and_then(|x| x.as_i64()).unwrap_or(0);
        removed += v.get("removed").and_then(|x| x.as_i64()).unwrap_or(0);
    }
    Ok(json!({
        "added": added,
        "removed": removed,
        "count": tracks.len(),
    }))
}

/// 把一批在线曲目加进歌单：`playlist_id` 非空时进已有歌单，否则按 `name` 新建。
///
/// 走服务端 `playlist.import`（不下载：`download` 缺省 false，曲目登记成虚拟
/// Track 后立刻在歌单里可见、可播）。
pub async fn online_add_to_playlist(
    playlist_id: &str,
    name: &str,
    cover: &str,
    tracks: &[OnlineItem],
) -> Result<ImportJob, String> {
    if tracks.is_empty() {
        return Err("歌单里没有曲目".to_string());
    }
    let chunks: Vec<&[OnlineItem]> = tracks.chunks(ONLINE_IMPORT_CHUNK).collect();
    let batch_total = chunks.len();
    let mut pid = playlist_id.trim().to_string();
    let mut last: Option<ImportJob> = None;
    for (i, chunk) in chunks.iter().enumerate() {
        let list = online_tracks_json(chunk);
        let mut body = json!({ "name": name, "cover": cover, "tracks": list });
        if !pid.is_empty() {
            body["playlistId"] = json!(pid);
        }
        let job: ImportJob = post("/api/online/playlist/import", &body)
            .await
            .map_err(|e| {
                if batch_total > 1 && i > 0 {
                    format!(
                        "第 {}/{} 批保存失败（前 {i} 批共 {} 首已入歌单）：{e}",
                        i + 1,
                        batch_total,
                        i * ONLINE_IMPORT_CHUNK
                    )
                } else {
                    e
                }
            })?;
        // 后续批次必须写进同一张歌单：新建时服务端会回传 playlistId。
        if pid.is_empty() {
            pid = job.playlist_id.clone();
            if pid.is_empty() {
                pid = job.id.clone();
            }
        }
        last = Some(job);
    }
    last.ok_or_else(|| "歌单里没有曲目".to_string())
}

pub async fn online_playlist_import(
    name: &str,
    cover: &str,
    tracks: &[OnlineItem],
) -> Result<ImportJob, String> {
    online_add_to_playlist("", name, cover, tracks).await
}

pub async fn online_import_status(id: &str) -> Result<ImportJob, String> {
    get(&format!(
        "/api/online/playlist/import/{}",
        crate::util::enc(id)
    ))
    .await
}

pub async fn online_probe(items: Vec<Value>, budget: i64) -> Result<ProbeResp, String> {
    post(
        "/api/online/probe",
        &json!({ "items": items, "budget": budget }),
    )
    .await
}

/// `/api/online/meta`：body 里的 `items` 必须是**对象数组**（`{source,id,duration?,name?,singer?}`），
/// 服务端按 `core_backend::meta` 逐条读 `source/id/key`，传字符串数组会被判「items 为空」。
pub async fn online_meta(items: &[Value]) -> Result<MetaResp, String> {
    post("/api/online/meta", &json!({ "items": items })).await
}

pub async fn online_alternatives(
    name: &str,
    singer: &str,
    limit: i64,
    exclude: &str,
) -> Result<OnlineSearch, String> {
    get(&format!(
        "/api/online/alternatives?name={}&singer={}&limit={limit}&exclude={}",
        crate::util::enc(name),
        crate::util::enc(singer),
        crate::util::enc(exclude)
    ))
    .await
}

pub async fn online_resolve(
    source: &str,
    id: &str,
    name: &str,
    singer: &str,
    album: &str,
    duration: i64,
    quality: &str,
    token: &str,
) -> Result<Value, String> {
    let interval = if duration > 0 {
        format!("&interval={duration}")
    } else {
        String::new()
    };
    get(&format!(
        "/api/online/resolve?source={}&id={}&name={}&singer={}&album={}&quality={}&token={}{interval}",
        crate::util::enc(source),
        crate::util::enc(id),
        crate::util::enc(name),
        crate::util::enc(singer),
        crate::util::enc(album),
        crate::util::enc(quality),
        crate::util::enc(token)
    ))
    .await
}

/// 预热一首在线曲目：让服务端提前解析直链并写入 play_memo，真正点击/切歌时
/// `/api/online/preview` 可以直接命中，不用再等源站解析。失败静默忽略，不影响播放。
pub async fn online_warm(
    source: &str,
    id: &str,
    name: &str,
    singer: &str,
    album: &str,
    duration: i64,
    quality: &str,
    token: &str,
) -> Result<Value, String> {
    let mut path = format!(
        "/api/online/warm?source={}&id={}&name={}&singer={}&album={}&quality={}&token={}",
        crate::util::enc(source),
        crate::util::enc(id),
        crate::util::enc(name),
        crate::util::enc(singer),
        crate::util::enc(album),
        crate::util::enc(quality),
        crate::util::enc(token)
    );
    if duration > 0 {
        path.push_str(&format!("&duration={duration}"));
    }
    get(&path).await
}

/// 在线曲目若已下载过，取对应的本地曲目（`GET /api/online/local` → `data.track`，
/// 没有则 `null`）。下载完成后用它把队列里的虚拟在线曲目原位换成本地 Track。
pub async fn online_local(source: &str, id: &str) -> Result<Option<Track>, String> {
    let v: Value = get(&format!(
        "/api/online/local?source={}&id={}",
        crate::util::enc(source),
        crate::util::enc(id)
    ))
    .await?;
    let t = v.get("track").cloned().unwrap_or(Value::Null);
    if t.is_null() {
        return Ok(None);
    }
    serde_json::from_value::<Track>(t)
        .map(Some)
        .map_err(|e| format!("响应字段不匹配：{e}"))
}

pub async fn online_enrich(name: &str, singer: &str) -> Result<Value, String> {
    get(&format!(
        "/api/online/enrich?name={}&singer={}",
        crate::util::enc(name),
        crate::util::enc(singer)
    ))
    .await
}

pub async fn online_download(
    item: &OnlineItem,
    format: &str,
    quality: &str,
    source: &str,
) -> Result<Value, String> {
    // 用户在下拉里选了具体音质档（如「无损 FLAC」）就按它取链；留在「自动」时用首选格式兜底。
    let q = if quality.is_empty() || quality == "auto" {
        format
    } else {
        quality
    };
    post(
        "/api/online/download",
        &json!({
            "source": item.source, "id": item.id, "token": item.token,
            "name": item.name, "singer": item.singer, "album": item.album,
            "cover": item.cover, "duration": item.duration,
            // 服务端（online_api::download 的 `In`）只读 `quality`；`prefer_*` 保留给
            // 旧/Go 侧实现，双写以免首选格式被静默忽略。
            "prefer_source": source, "prefer_format": format, "quality": q,
        }),
    )
    .await
}

pub async fn online_download_batch(
    items: &[OnlineItem],
    format: &str,
    quality: &str,
    source: &str,
) -> Result<Value, String> {
    let q = if quality.is_empty() || quality == "auto" {
        format
    } else {
        quality
    };
    let list: Vec<Value> = items
        .iter()
        .map(|t| {
            json!({
                "source": t.source, "id": t.id, "token": t.token, "name": t.name,
                "singer": t.singer, "album": t.album, "cover": t.cover,
                "duration": t.duration,
            })
        })
        .collect();
    post(
        "/api/online/download/batch",
        &json!({ "items": list, "prefer_source": source, "prefer_format": format, "quality": q }),
    )
    .await
}

/// 重试一条失败/已取消的下载任务。
///
/// 服务端没有 `/api/downloads/:id/retry`（下载路由只有 GET / DELETE：取消、删记录），
/// 所以这里**复用** `POST /api/online/download`：任务行自带 `source`（音源）与
/// `guid`（在线音源 id），正是该端点要的身份。不要为此新造接口。
pub async fn download_retry(
    source: &str,
    id: &str,
    name: &str,
    singer: &str,
    album: &str,
    duration: i64,
) -> Result<Value, String> {
    post(
        "/api/online/download",
        &json!({
            "source": source, "id": id, "name": name, "singer": singer,
            "album": album, "duration": duration,
            // 服务端 `In` 只读 quality；`prefer_*` 与 online_download 双写保持一致。
            "quality": "", "prefer_source": "", "prefer_format": "",
        }),
    )
    .await
}

pub async fn downloads(limit: i64) -> Result<DownloadsResp, String> {
    get(&format!("/api/downloads?limit={limit}")).await
}

pub async fn download_cancel(id: &str) -> Result<Value, String> {
    del(&format!("/api/downloads/task/{}", crate::util::enc(id))).await
}

/// 从「等待下载」列表移除一条（等待中/解析中/失败均可）。
pub async fn pending_download_remove(id: &str) -> Result<Value, String> {
    del(&format!("/api/downloads/pending/{}", crate::util::enc(id))).await
}

/// 重试「等待下载」列表里的失败条目。
pub async fn pending_download_retry(id: &str) -> Result<Value, String> {
    post_empty(&format!(
        "/api/downloads/pending/{}/retry",
        crate::util::enc(id)
    ))
    .await
}

pub async fn download_delete(id: &str, with_file: bool) -> Result<Value, String> {
    let q = if with_file { "?file=1" } else { "" };
    del(&format!("/api/downloads/{}{q}", crate::util::enc(id))).await
}

pub async fn downloads_batch_delete(ids: &[String], with_file: bool) -> Result<Value, String> {
    let q = if with_file { "?file=1" } else { "" };
    post(
        &format!("/api/downloads/batch-delete{q}"),
        &json!({ "ids": ids }),
    )
    .await
}

pub async fn downloads_clear(with_file: bool) -> Result<Value, String> {
    let q = if with_file { "?file=1" } else { "" };
    del(&format!("/api/downloads{q}")).await
}

/// t130：全局暂停下载队列（幂等，服务端回 `{changed,paused}`）。
pub async fn downloads_pause() -> Result<Value, String> {
    post_empty("/api/downloads/pause").await
}

/// t130：全局继续下载队列。
pub async fn downloads_resume() -> Result<Value, String> {
    post_empty("/api/downloads/resume").await
}

/// t131：取整库导出 JSON 的**文本**。
///
/// 刻意不用 `<a download href="/api/library/export?token=…">`：那样 token 会落进
/// 浏览器历史、`Referer` 头和服务端访问日志。这里带 Authorization 头取文本，
/// 再由前端拼 Blob 触发保存。
pub async fn library_export_text() -> Result<String, String> {
    get_text("/api/library/export").await
}

/// t131：导入整库 JSON（`mode` = merge|replace；replace 必须 `confirm=true`）。
pub async fn library_import(body: &str, mode: &str, confirm: bool) -> Result<Value, String> {
    post_json(
        &format!(
            "/api/library/import?mode={mode}&confirm={}",
            if confirm { "true" } else { "false" }
        ),
        body,
    )
    .await
}

pub async fn scrape(
    ids: &[String],
    fields: &[String],
    overwrite: bool,
    dry_run: bool,
) -> Result<ScrapeResp, String> {
    post(
        "/api/scrape",
        &json!({ "ids": ids, "fields": fields, "overwrite": overwrite, "dryRun": dry_run }),
    )
    .await
}

pub async fn fs_dirs(path: &str) -> Result<Value, String> {
    get(&format!("/api/fs/dirs?path={}", crate::util::enc(path))).await
}

pub async fn rename_user(name: &str) -> Result<Value, String> {
    post("/api/auth/username", &json!({ "name": name })).await
}

pub async fn change_password(old: &str, new: &str) -> Result<Value, String> {
    post("/api/auth/pw", &json!({ "old": old, "new": new })).await
}

pub async fn logout_all() -> Result<Value, String> {
    post_empty("/api/auth/logout-all").await
}

pub async fn logout() -> Result<Value, String> {
    post_empty("/api/auth/logout").await
}

// ---------------------------------------------------------------- 更新记录

/// 更新记录里某一天的改动分组（`GET /api/changelog` 的 `entries[]`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ChangelogEntry {
    /// `YYYY-MM-DD`
    pub date: String,
    /// 当天修改条数（服务端给；缺失时前端回退为 `changes.len()`）
    pub count: usize,
    /// 逐条改动内容
    pub changes: Vec<String>,
}

/// `GET /api/changelog` 响应：版本号、项目地址、按日期倒序的更新记录。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ChangelogResp {
    pub version: String,
    pub repo: String,
    pub entries: Vec<ChangelogEntry>,
}

/// 拉取更新记录（公开接口、无需登录）。失败由调用方静默处理，不弹 toast。
pub async fn changelog() -> Result<ChangelogResp, String> {
    get_any::<ChangelogResp>("/api/changelog").await
}
