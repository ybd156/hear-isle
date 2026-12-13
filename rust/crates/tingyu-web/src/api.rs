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
        if auth_redirect {
            crate::state::force_logout();
        }
        return Err("登录已过期，请重新登录".into());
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

pub async fn get<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    finish(exec(build(with_auth(Request::get(path)))?, true).await?).await
}

/// 不因 401 触发登出的读接口（轮询扫描状态等）。
pub async fn get_any<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    finish(exec(build(with_auth(Request::get(path)))?, false).await?).await
}

pub async fn get_text(path: &str) -> Result<String, String> {
    let res = build(with_auth(Request::get(path)))?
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
    let req = json_req(with_auth(Request::post(path)), &body)?;
    finish(exec(req, true).await?).await
}

pub async fn put<B: Serialize, T: DeserializeOwned>(path: &str, b: &B) -> Result<T, String> {
    let body = body_json(b)?;
    let req = json_req(with_auth(Request::put(path)), &body)?;
    finish(exec(req, true).await?).await
}

pub async fn patch<B: Serialize, T: DeserializeOwned>(path: &str, b: &B) -> Result<T, String> {
    let body = body_json(b)?;
    let b = with_auth(Request::patch(path));
    let req = json_req(b, &body)?;
    finish(exec(req, true).await?).await
}

pub async fn del<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    finish(exec(build(with_auth(Request::delete(path)))?, true).await?).await
}

pub async fn post_empty<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    let req = json_req(with_auth(Request::post(path)), "{}")?;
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
    let req = json_req(with_auth(Request::post(path)), body)?;
    finish(exec(req, true).await?).await
}

pub async fn put_json<T: DeserializeOwned>(path: &str, body: &str) -> Result<T, String> {
    let req = json_req(with_auth(Request::put(path)), body)?;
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
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub owner: String,
    #[serde(rename = "trackIds")]
    pub track_ids: Vec<String>,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
    #[serde(rename = "updatedAt")]
    pub updated_at: i64,
    pub cover: String,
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
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Me {
    pub user: String,
    #[serde(rename = "weakPw")]
    pub weak_pw: bool,
    pub admin: bool,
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
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OnlineState {
    pub configured: bool,
    pub healthy: bool,
    pub musicdl: String,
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
    pub lines: Vec<String>,
    pub enabled: bool,
    pub path: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ToolsResp {
    pub ffmpeg: ToolInfo,
    pub node: ToolInfo,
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
    #[serde(rename = "createdAt")]
    pub created_at: i64,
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
    pub id: String,
    pub original: String,
    pub name: String,
    pub size: i64,
    #[serde(rename = "sizeTxt")]
    pub size_txt: String,
    #[serde(rename = "deletedAt")]
    pub deleted_at: String,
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
    #[serde(rename = "modTime")]
    pub mod_time: String,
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

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ShareItem {
    pub token: String,
    pub kind: String,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "expiresAt")]
    pub expires_at: String,
    pub hits: i64,
    pub url: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UserItem {
    pub name: String,
    pub admin: bool,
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
    pub duration: i64,
    #[serde(rename = "duration_s")]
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
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ScrapeResp {
    pub items: Vec<Value>,
    pub changed: i64,
    pub dryRun: bool,
    #[serde(flatten)]
    pub rest: std::collections::HashMap<String, Value>,
}

// ---------------------------------------------------------------- 便捷封装

pub async fn me() -> Result<Me, String> {
    get("/api/auth/me").await
}

pub async fn login(user: &str, password: &str) -> Result<Value, String> {
    let v: Value = post(
        "/api/auth/login",
        &json!({ "user": user, "password": password }),
    )
    .await?;
    Ok(v)
}

pub async fn stats() -> Result<Stats, String> {
    get("/api/stats").await
}

pub async fn albums(query: &str) -> Result<List<Album>, String> {
    get(&format!("/api/albums{query}")).await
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
    get(&format!("/api/tracks{query}")).await
}

pub async fn track(id: &str) -> Result<Track, String> {
    get(&format!("/api/track/{}", crate::util::enc(id))).await
}

pub async fn favorites() -> Result<List<Track>, String> {
    get("/api/favorites").await
}

pub async fn history(limit: usize) -> Result<List<HistoryEntry>, String> {
    get(&format!("/api/history?limit={limit}")).await
}

pub async fn add_history(track_id: &str, source: &str, position: i64) -> Result<Value, String> {
    post(
        "/api/history",
        &json!({ "trackId": track_id, "source": source, "position": position }),
    )
    .await
}

pub async fn set_favorite(track_id: &str, on: bool) -> Result<Value, String> {
    post("/api/favorite", &json!({ "trackId": track_id, "on": on })).await
}

pub async fn playlists() -> Result<List<Playlist>, String> {
    get("/api/playlists").await
}

pub async fn playlist(id: &str) -> Result<PlaylistDetail, String> {
    get(&format!("/api/playlist/{}", crate::util::enc(id))).await
}

pub async fn create_playlist(name: &str, ids: &[String]) -> Result<Playlist, String> {
    post(
        "/api/playlists",
        &json!({ "name": name, "trackIds": ids }),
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
        &json!({ "trackId": track_id }),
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
        &json!({ "ids": ids }),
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
    get(&format!("/api/logs?tail={tail}")).await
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
        &json!({ "maxMB": max_mb, "minAgeMin": min_age_min }),
    )
    .await
}

pub async fn cache_tee_clean(older_min: i64) -> Result<Value, String> {
    post("/api/cache/tee/clean", &json!({ "olderMin": older_min })).await
}

pub async fn users() -> Result<List<UserItem>, String> {
    get("/api/users").await
}

pub async fn create_user(name: &str, password: &str, admin: bool) -> Result<Value, String> {
    post(
        "/api/users",
        &json!({ "name": name, "password": password, "admin": admin }),
    )
    .await
}

pub async fn set_user_pw(name: &str, password: &str) -> Result<Value, String> {
    post(
        &format!("/api/users/{}/pw", crate::util::enc(name)),
        &json!({ "password": password }),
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

pub async fn delete_user(name: &str) -> Result<Value, String> {
    del(&format!("/api/users/{}", crate::util::enc(name))).await
}

pub async fn shares() -> Result<List<ShareItem>, String> {
    get("/api/share").await
}

pub async fn share_create(kind: &str, id: &str, ttl_hours: i64) -> Result<ShareItem, String> {
    post(
        "/api/share",
        &json!({ "kind": kind, "id": id, "ttlHours": ttl_hours }),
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

pub async fn lx_host_start() -> Result<Value, String> {
    post_empty("/api/lx/host/start").await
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

// ---- 在线 ----

pub async fn online_health() -> Result<Value, String> {
    get("/api/online/health").await
}

pub async fn online_setup() -> Result<Value, String> {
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

pub async fn online_chart(source: &str, id: &str) -> Result<OnlineChart, String> {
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

pub async fn online_playlist_favorite(
    name: &str,
    cover: &str,
    source: &str,
    tracks: &[OnlineItem],
) -> Result<Value, String> {
    let list: Vec<Value> = tracks
        .iter()
        .map(|t| {
            json!({
                "source": t.source, "id": t.id, "name": t.name, "singer": t.singer,
                "album": t.album, "duration_s": t.duration as f64, "cover": t.cover,
            })
        })
        .collect();
    post(
        "/api/online/playlist/favorite",
        &json!({ "name": name, "cover": cover, "source": source, "tracks": list }),
    )
    .await
}

pub async fn online_playlist_import(
    name: &str,
    cover: &str,
    tracks: &[OnlineItem],
) -> Result<ImportJob, String> {
    let list: Vec<Value> = tracks
        .iter()
        .map(|t| {
            json!({
                "source": t.source, "id": t.id, "name": t.name, "singer": t.singer,
                "album": t.album, "duration_s": t.duration as f64, "cover": t.cover,
            })
        })
        .collect();
    post(
        "/api/online/playlist/import",
        &json!({ "name": name, "cover": cover, "tracks": list }),
    )
    .await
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

pub async fn online_meta(items: Vec<String>) -> Result<MetaResp, String> {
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
    quality: &str,
    token: &str,
) -> Result<Value, String> {
    get(&format!(
        "/api/online/resolve?source={}&id={}&name={}&singer={}&album={}&quality={}&token={}",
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

pub async fn online_enrich(name: &str, singer: &str) -> Result<Value, String> {
    get(&format!(
        "/api/online/enrich?name={}&singer={}",
        crate::util::enc(name),
        crate::util::enc(singer)
    ))
    .await
}

pub async fn online_download(item: &OnlineItem, format: &str, source: &str) -> Result<Value, String> {
    post(
        "/api/online/download",
        &json!({
            "source": item.source, "id": item.id, "token": item.token,
            "name": item.name, "singer": item.singer, "album": item.album,
            "cover": item.cover, "duration": item.duration,
            "prefer_source": source, "prefer_format": format,
        }),
    )
    .await
}

pub async fn online_download_batch(
    items: &[OnlineItem],
    format: &str,
    source: &str,
) -> Result<Value, String> {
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
        &json!({ "items": list, "prefer_source": source, "prefer_format": format }),
    )
    .await
}

pub async fn downloads(limit: i64) -> Result<DownloadsResp, String> {
    get(&format!("/api/downloads?limit={limit}")).await
}

pub async fn download_cancel(id: &str) -> Result<Value, String> {
    del(&format!("/api/downloads/task/{}", crate::util::enc(id))).await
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
