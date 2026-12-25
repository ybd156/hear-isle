use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::cmp::Ordering;

/// 缺失或显式 `null` 一律取默认值。
///
/// `#[serde(default)]` 只覆盖「键不存在」：库里出现 `"album": null`（手写、
/// 脚本导入、老工具降级写）时 serde 仍会报错，**一个 `null` 就让整库被判不可读**
/// ——原文另存 `.broken-*`，再退回旧 `.bak`（少几十首新曲）或空库（首次升级
/// 没有 `.bak` 时）。用户看到的是「曲库没了」，日志里只有一行 serde 错误。
///
/// 所以除了语义上必须有、缺了无法定位记录的字段（[`Track::id`]、[`Playlist::id`]），
/// 其余字段统一走这个归一化：缺失 → 默认值，`null` → 默认值。
pub(crate) fn de_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// 一首歌的完整投影。
///
/// ID 由「相对路径」稳定推导：重扫、重启、搬库（相对路径不变）都不会变，
/// 客户端可以放心缓存。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    /// 身份键，收藏 / 歌单 / 客户端缓存都按它引用；缺了无法定位一条记录，
    /// 因此这是唯一「缺了就解析失败」的字段（其余字段全部宽容加载）。
    pub id: String,
    #[serde(default, deserialize_with = "de_default")]
    pub path: String,
    #[serde(default, deserialize_with = "de_default")]
    pub root: String,
    #[serde(default, deserialize_with = "de_default")]
    pub rel_path: String,
    #[serde(default, deserialize_with = "de_default")]
    pub title: String,
    #[serde(default, deserialize_with = "de_default")]
    pub artist: String,
    #[serde(default, deserialize_with = "de_default")]
    pub album_artist: String,
    #[serde(default, deserialize_with = "de_default")]
    pub album: String,
    #[serde(default, deserialize_with = "de_default")]
    pub genre: String,
    #[serde(default, deserialize_with = "de_default")]
    pub year: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub track_no: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub disc_no: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub duration: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub bitrate: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub sample_rate: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub channels: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub bits_per_sample: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub format: String,
    #[serde(default, deserialize_with = "de_default")]
    pub size: i64,
    #[serde(default, deserialize_with = "de_default")]
    pub mtime: i64,
    #[serde(default, deserialize_with = "de_default")]
    pub cover_key: String,
    #[serde(default, deserialize_with = "de_default")]
    pub has_cover: bool,
    #[serde(default, deserialize_with = "de_default")]
    pub lyric_path: String,
    #[serde(default, deserialize_with = "de_default")]
    pub added_at: i64,

    /// 同一首歌的重复副本（同艺人 + 标题 + 近似时长），默认不展示。
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "de_default"
    )]
    pub hidden: bool,

    /// 在线虚拟曲目：没有本地文件，只记源站与那首歌的 id。
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub online_source: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub online_id: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub online_cover: String,

    /// 本地文件对应的原始在线曲目（下载来源）。与 `online_source` 分开：
    /// 本地曲目仍然走本地文件播放，只借这两个字段找回原平台的歌词、评论。
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub origin_source: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub origin_id: String,

    /// 运行时字段：每次重建索引时现算，不参与持久化语义。
    #[serde(default, deserialize_with = "de_default")]
    pub album_id: String,
    #[serde(default, deserialize_with = "de_default")]
    pub artist_id: String,
}

impl Track {
    /// 在线虚拟曲目：没有本地文件，只记着源站与那首歌的 id。
    ///
    /// 这类曲目进歌单、能播放，但**不是**曲库专辑 / 艺术家索引的成员 ——
    /// 专辑与艺术家是本地文件的派生结构，不能因为一首在线歌就在侧栏多出
    /// 一张专辑和一个歌手。
    pub fn is_virtual(&self) -> bool {
        !self.online_source.is_empty() && self.path.is_empty()
    }
}

/// 专辑是 `reindex` 现算的派生结构，任何字段都允许缺失（下次索引会覆盖）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Album {
    #[serde(default, deserialize_with = "de_default")]
    pub id: String,
    #[serde(default, deserialize_with = "de_default")]
    pub name: String,
    #[serde(default, deserialize_with = "de_default")]
    pub artist: String,
    #[serde(default, deserialize_with = "de_default")]
    pub year: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub genre: String,
    #[serde(default, deserialize_with = "de_default")]
    pub cover_key: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub cover: String,
    #[serde(default, deserialize_with = "de_default")]
    pub track_count: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub duration: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub added_at: i64,
}

/// 同 [`Album`]：艺术家索引也是派生结构，字段全部宽容加载。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artist {
    #[serde(default, deserialize_with = "de_default")]
    pub id: String,
    #[serde(default, deserialize_with = "de_default")]
    pub name: String,
    #[serde(default, deserialize_with = "de_default")]
    pub album_count: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub track_count: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub cover_key: String,
    /// 派生封面地址（由服务端用该艺术家的专辑封面回退填充，不是持久字段）。
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub cover: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    /// 歌单身份键（`add_tracks` / `detail` 都按它查）；缺了就是一条无法引用的
    /// 歌单，所以与 [`Track::id`] 一样允许解析失败，其余字段宽容加载。
    pub id: String,
    #[serde(default, deserialize_with = "de_default")]
    pub name: String,
    #[serde(default, deserialize_with = "de_default")]
    pub comment: String,
    #[serde(default, deserialize_with = "de_default")]
    pub owner: String,
    #[serde(default, deserialize_with = "de_default")]
    pub track_ids: Vec<String>,
    #[serde(default, deserialize_with = "de_default")]
    pub created_at: i64,
    #[serde(default, deserialize_with = "de_default")]
    pub updated_at: i64,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub cover: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    #[serde(default, deserialize_with = "de_default")]
    pub track_id: String,
    #[serde(default, deserialize_with = "de_default")]
    pub at: i64,
    #[serde(default, deserialize_with = "de_default")]
    pub source: String,
    #[serde(default, deserialize_with = "de_default")]
    pub position: i32,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub user: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub id: String,
    #[serde(default, deserialize_with = "de_default")]
    pub name: String,
    #[serde(default, deserialize_with = "de_default")]
    pub singer: String,
    #[serde(default, deserialize_with = "de_default")]
    pub album: String,
    #[serde(default, deserialize_with = "de_default")]
    pub source: String,
    #[serde(default, deserialize_with = "de_default")]
    pub path: String,
    #[serde(default, deserialize_with = "de_default")]
    pub bytes: i64,
    #[serde(default, deserialize_with = "de_default")]
    pub at: i64,
    #[serde(default, deserialize_with = "de_default")]
    pub ok: bool,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub error: String,
    /// 归属用户：下载队列按登录身份写入；旧数据为空，只对管理员可见。
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub user: String,
    /// 封面地址（`/api/cover/<key>` 或 `/api/proxy/image?url=...`）：下载成功时按
    /// 落地文件 / 在线曲目记下来，列表直接可用。旧记录为空，由服务端按曲目信息
    /// 即时解析或回填（见 `tingyu-server` 的 `domain::download_sidecars`）。
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub cover: String,
}

/// 可在网页里改的服务端设置。字段名与 Go 版逐字对齐（注意 `autosave_preview`
/// 是历史遗留的下划线命名，不能跟着 camelCase 规则走，否则老库读不出来）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(rename = "scanInterval")]
    pub scan_interval: String,
    #[serde(rename = "dedupe")]
    pub dedupe: bool,
    #[serde(rename = "transcodeBitrate")]
    pub transcode_bitrate: String,
    #[serde(rename = "transcodeFormat")]
    pub transcode_format: String,
    #[serde(rename = "preferSource")]
    pub prefer_source: String,
    #[serde(rename = "preferFormat", default = "default_prefer_format")]
    pub prefer_format: String,
    #[serde(rename = "autosave_preview")]
    pub autosave_preview: bool,

    #[serde(rename = "crossOff")]
    pub cross_off: bool,
    // Go 侧 `crossOrder` / `scrapeFields` 是 nil 切片时会把 **`null`** 写进盘
    // （不是 `[]`）。只写 `#[serde(default)]` 对显式 null 不生效，一个
    // `"scrapeFields":null` 就能让整份 library.json 判成不可读 →
    // 原文另存 `.broken-*`、退回空库，歌单/收藏/历史全丢（2026-12-15 NAS 首启事故）。
    #[serde(rename = "crossOrder", default, deserialize_with = "de_default")]
    pub cross_order: Vec<String>,
    #[serde(rename = "sourceTimeout")]
    pub source_timeout: i32,
    #[serde(rename = "sourceLimit")]
    pub source_limit: i32,
    #[serde(rename = "previewQuality")]
    pub preview_quality: String,
    #[serde(rename = "lyricPrefer")]
    pub lyric_prefer: String,
    #[serde(rename = "lxOnly")]
    pub lx_only: bool,
    /// 自定义源（LX）脚本自动更新：开启后服务端每小时检查一次带 url 的脚本，
    /// 距上次检查超过 24h 的才真的去拉。默认开启。
    #[serde(rename = "lxAutoUpdate", default = "default_true")]
    pub lx_auto_update: bool,
    /// 在线源取链策略三开关（详见 `online::LxPolicy`）：
    /// 优先自定义脚本、固定脚本顺序、只用排最前的脚本。
    #[serde(rename = "lxFirst", default)]
    pub lx_first: bool,
    #[serde(rename = "lxFixedOrder", default = "default_true")]
    pub lx_fixed_order: bool,
    #[serde(rename = "lxTopOnly", default)]
    pub lx_top_only: bool,

    #[serde(rename = "deleteMode")]
    pub delete_mode: String,
    #[serde(rename = "trashOff")]
    pub trash_off: bool,
    #[serde(rename = "trashDays")]
    pub trash_days: i32,

    #[serde(rename = "filenameRule")]
    pub filename_rule: String,
    #[serde(rename = "coverEnrichOff")]
    pub cover_enrich_off: bool,
    #[serde(rename = "lyricEnrichOff")]
    pub lyric_enrich_off: bool,
    #[serde(rename = "scrapeFields", default, deserialize_with = "de_default")]
    pub scrape_fields: Vec<String>,

    /// 全局同时下载数（1..=8）。超出的一律 `pending`，不占 HTTP 连接。
    #[serde(rename = "downloadConcurrency", default = "default_download_concurrency")]
    pub download_concurrency: i32,
    /// 全局限速（KB/s），0 = 不限。
    #[serde(rename = "downloadRateKbps", default)]
    pub download_rate_kbps: i32,

    /// 飞牛（fnOS）音乐 App 兼容层开关（`/music/api/v1/*` 等）。
    /// 默认开启；启动参数 `-no-compat` / 环境变量 `SY_FNOS_COMPAT=0` 仍可强制关闭
    /// （配置层关闭时这里的值不生效，以进程配置为准）。
    #[serde(rename = "fnosCompat", default = "default_true")]
    pub fnos_compat: bool,
    /// 飞牛（fnOS）兼容层的访问码：非空时优先于环境变量 `SY_FNOS_ACCESS_CODE`。
    #[serde(rename = "fnosAccessCode", default)]
    pub fnos_access_code: String,
    /// 飞牛（fnOS）兼容层上报的 `serverVersion`（`api_version`）。
    /// 留空 = 回退环境变量 `SY_COMPAT_VERSION` / 默认 `1.9.9`。
    #[serde(rename = "fnosServerVersion", default)]
    pub fnos_server_version: String,
    /// 飞牛（fnOS）兼容层上报的 `mediasrvVersion`（`media_version`）。
    /// 留空 = 回退环境变量 `SY_COMPAT_MEDIA_VERSION` / 默认 `1.9.9`。
    #[serde(rename = "fnosMediaVersion", default)]
    pub fnos_media_version: String,
    /// 飞牛（fnOS）兼容层上报的 `systemVersion`（`system_version`）。
    /// 留空 = 回退环境变量 `SY_COMPAT_SYSTEM_VERSION` / 默认 `1.9.9`。
    #[serde(rename = "fnosSystemVersion", default)]
    pub fnos_system_version: String,
    /// 飞牛（fnOS）兼容层上报的整型版本码（`versionCode` 等字段）。
    /// 留空 = 回退环境变量 `SY_COMPAT_VERSION_CODE` / 默认 `999999999`。
    #[serde(rename = "fnosVersionCode", default)]
    pub fnos_version_code: String,
    /// 飞牛（fnOS）兼容层是否把「在线歌单」（含在线虚拟曲目的歌单）展示给客户端。
    /// 默认开启；关闭后兼容层的 playlist/list、batch-detail、detail 都会隐藏这些歌单。
    #[serde(rename = "fnosShowOnlinePlaylists", default = "default_true")]
    pub fnos_show_online_playlists: bool,
    /// 飞牛（fnOS）兼容层是否把在线榜单（各平台热歌榜/新歌榜等）以只读歌单的形式
    /// 注入 `playlist/list`、`playlist/detail`、`track/playlist-detail/list` 等接口。
    /// 默认开启。
    #[serde(rename = "fnosShowOnlineCharts", default = "default_true")]
    pub fnos_show_online_charts: bool,
    /// 服务端（网页端）歌曲库列表是否收录榜单登记的在线曲目。
    /// 控制网页端 `/api/tracks` 的 `include_online`；默认开启（与旧行为一致）。
    /// 关闭后榜单照常展示与播放，只是在线曲目不再出现在网页端歌曲库列表里。
    #[serde(rename = "chartsInLibrary", default = "default_true")]
    pub charts_in_library: bool,
    /// 飞牛（fnOS）兼容层打开在线榜单时登记的虚拟曲目是否进入飞牛客户端「歌曲库」
    /// 列表（兼容层 `track/list`）。默认开启（与旧行为一致）；关闭后榜单照常展示与
    /// 播放，只是这些在线曲目不再出现在飞牛音乐 App 的歌曲库里。网页端由
    /// `charts_in_library` 独立控制。
    #[serde(rename = "fnosChartsInLibrary", default = "default_true")]
    pub fnos_charts_in_library: bool,
    /// 飞牛（fnOS）兼容层是否在客户端播放在线歌曲时把音频文件缓存到服务器
    /// （`<data>/fnos-cache/`），缓存后回写歌曲的真实格式/码率/大小等信息。
    /// 默认关闭。
    #[serde(rename = "fnosCachePlayed", default)]
    pub fnos_cache_played: bool,
}

/// Go 侧 `applySettingsDefaults` 对缺失的 `preferFormat` 补的是 `"flac"`。
/// serde 的默认值必须与之一致，否则老库（没有该键）读盘会得到 `"any"`，
/// 表现为「升级后音质偏好被重置」。
fn default_prefer_format() -> String {
    "flac".into()
}

fn default_true() -> bool {
    true
}

/// 与 `tingyu_core::online::downloads::DEFAULT_CONCURRENCY` 对齐（3）。
/// 这里写死常数而不是引用，是因为 `Settings` 的 serde 默认值必须能在
/// 「老库没有该键」时独立生效。
fn default_download_concurrency() -> i32 {
    3
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scan_interval: "0".into(),
            dedupe: true,
            transcode_bitrate: "192k".into(),
            transcode_format: "mp3".into(),
            prefer_source: "netease".into(),
            prefer_format: "flac".into(),
            autosave_preview: false,
            cross_off: false,
            cross_order: Vec::new(),
            source_timeout: 8,
            source_limit: 50,
            preview_quality: "auto".into(),
            lyric_prefer: "auto".into(),
            lx_only: false,
            lx_auto_update: true,
        lx_first: false,
            lx_fixed_order: true,
            lx_top_only: false,
            delete_mode: "ask".into(),
            trash_off: false,
            trash_days: 30,
            filename_rule: "auto".into(),
            cover_enrich_off: false,
            lyric_enrich_off: false,
            scrape_fields: Vec::new(),
            download_concurrency: default_download_concurrency(),
            download_rate_kbps: 0,
            fnos_compat: true,
            fnos_access_code: String::new(),
            fnos_server_version: String::new(),
            fnos_media_version: String::new(),
            fnos_system_version: String::new(),
            fnos_version_code: String::new(),
            fnos_show_online_playlists: true,
            fnos_show_online_charts: true,
            charts_in_library: true,
            fnos_charts_in_library: true,
            fnos_cache_played: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    /// 与 `users` 映射的键一致；键才是权威，这里缺失时 `Db::open` 会用键补回。
    #[serde(default, deserialize_with = "de_default")]
    pub name: String,
    #[serde(default, deserialize_with = "de_default")]
    pub salt: String,
    #[serde(default, deserialize_with = "de_default")]
    pub hash: String,
    #[serde(default, deserialize_with = "de_default")]
    pub enc: String,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "de_default"
    )]
    pub weak_password: bool,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "de_default"
    )]
    pub admin: bool,
    /// 可管理的设置分组（general/storage/sources/fnos/playback/appearance/network）。
    /// 空 = 仅基础使用；管理员始终拥有全部权限。
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "de_default"
    )]
    pub perms: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i64",
        deserialize_with = "de_default"
    )]
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Token {
    #[serde(default, deserialize_with = "de_default")]
    pub user: String,
    #[serde(default, deserialize_with = "de_default")]
    pub expires_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanState {
    #[serde(default, deserialize_with = "de_default")]
    pub running: bool,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "de_default"
    )]
    pub stopping: bool,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "de_default"
    )]
    pub cancelled: bool,
    #[serde(default, deserialize_with = "de_default")]
    pub started_at: i64,
    #[serde(default, deserialize_with = "de_default")]
    pub ended_at: i64,
    #[serde(default, deserialize_with = "de_default")]
    pub total: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub done: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub added: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub updated: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub removed: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub failed: i32,
    #[serde(default, deserialize_with = "de_default")]
    pub error: String,
}

/// 一条「在线曲目 → 本地曲目」的绑定任务。
///
/// 用户收藏/加入歌单的在线歌此时还没有本地文件，先记意图，
/// 下载入库后再补 `local_track_id` 并绑定到收藏或歌单。
/// `target` 只有两种形态：`fav` 或 `playlist:<id>`。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    #[serde(default, deserialize_with = "de_default")]
    pub id: String,
    #[serde(default, deserialize_with = "de_default")]
    pub source: String,
    #[serde(default, deserialize_with = "de_default")]
    pub track_id: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub token: String,
    #[serde(default, deserialize_with = "de_default")]
    pub name: String,
    #[serde(default, deserialize_with = "de_default")]
    pub singer: String,
    #[serde(default, deserialize_with = "de_default")]
    pub album: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub cover: String,
    #[serde(default, deserialize_with = "de_default")]
    pub target: String,
    #[serde(default, deserialize_with = "de_default")]
    pub status: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub error: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "de_default"
    )]
    pub local_track_id: String,
    #[serde(default, deserialize_with = "de_default")]
    pub created_at: i64,
    #[serde(default, deserialize_with = "de_default")]
    pub updated_at: i64,
}

impl Pending {
    pub const STATUS_PENDING: &'static str = "pending";
    pub const STATUS_RUNNING: &'static str = "running";
    pub const STATUS_DONE: &'static str = "done";
    pub const STATUS_FAILED: &'static str = "failed";

    pub fn is_fav(&self) -> bool {
        self.target == "fav"
    }

    pub fn playlist_id(&self) -> String {
        self.target
            .strip_prefix("playlist:")
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

pub fn sha1hex(s: &str) -> String {
    let mut h = Sha1::new();
    h.update(s.as_bytes());
    hex::encode(h.finalize())
}

/// 曲目 / 专辑 / 艺术家的短 ID：sha1 前 16 位。
pub fn short_id(s: &str) -> String {
    sha1hex(s)[..16].to_string()
}

/// 专辑归并键：艺人 + 专辑，空值各自落到 unknown。
pub fn norm_key(artist: &str, album: &str) -> String {
    let a = artist.trim().to_lowercase();
    let b = album.trim().to_lowercase();
    let a = if a.is_empty() { "unknown artist".to_string() } else { a };
    let b = if b.is_empty() { "unknown album".to_string() } else { b };
    format!("{a}\0{b}")
}

/// 专辑内顺序：碟号 → 轨号 → 标题（大小写不敏感）。
pub fn sort_tracks(ts: &mut [&mut Track]) {
    ts.sort_by(|a, b| {
        a.disc_no
            .cmp(&b.disc_no)
            .then(a.track_no.cmp(&b.track_no))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
}

/// 同名的两份文件谁更值得保留：码率优先，其次格式，最后文件大小。
pub fn better_quality(a: &Track, b: &Track) -> bool {
    if a.bitrate != b.bitrate {
        return a.bitrate > b.bitrate;
    }
    if a.format != b.format {
        return matches!(a.format.as_str(), "flac" | "wav");
    }
    a.size > b.size
}

/// 判定「默认或常见弱口令」：长度不足 8 位，或命中常见口令表。
pub fn is_weak_password(pw: &str) -> bool {
    let pw = pw.trim().to_lowercase();
    if pw.chars().count() < 8 {
        return true;
    }
    matches!(
        pw.as_str(),
        "admin"
            | "admin123"
            | "administrator"
            | "password"
            | "password1"
            | "12345678"
            | "123456789"
            | "1234567890"
            | "qwertyui"
            | "tingyu"
            | "feiniu"
            | "music"
    )
}

/// 音频扩展名 → 规范格式名（与 Go 版 `isAudioExt` 一致）。
pub fn audio_format(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "mp3" => "mp3",
        "flac" => "flac",
        "m4a" | "mp4" | "aac" | "m4b" => "m4a",
        "wav" => "wav",
        "ogg" | "oga" => "ogg",
        "opus" => "opus",
        "ape" => "ape",
        "wma" => "wma",
        "dsf" | "dff" => "dsf",
        "aif" | "aiff" => "aiff",
        _ => return None,
    })
}

impl Track {
    /// 排序比较器，供外部按需复用。
    pub fn order(a: &Track, b: &Track) -> Ordering {
        a.disc_no
            .cmp(&b.disc_no)
            .then(a.track_no.cmp(&b.track_no))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_is_stable_and_16_hex() {
        let a = short_id("Music/Album/01.flac");
        assert_eq!(a.len(), 16);
        assert_eq!(a, short_id("Music/Album/01.flac"));
        assert_ne!(a, short_id("Music/Album/02.flac"));
    }

    #[test]
    fn norm_key_falls_back_to_unknown() {
        assert_eq!(norm_key("  ", ""), "unknown artist\0unknown album");
        assert_eq!(norm_key("A", "B"), "a\0b");
    }

    #[test]
    fn weak_password_rules() {
        assert!(is_weak_password("admin"));
        assert!(is_weak_password("1234567"));
        assert!(!is_weak_password("Str0ng-Passphrase"));
    }

    #[test]
    fn settings_roundtrip_keeps_legacy_key() {
        let s = Settings::default();
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains("\"autosave_preview\":false"));
        assert!(j.contains("\"scanInterval\":\"0\""));
        assert!(j.contains("\"fnosCompat\":true"), "飞牛兼容模式默认开启：{j}");
        let back: Settings = serde_json::from_str(&j).unwrap();
        assert_eq!(back.trash_days, 30);
        assert!(back.fnos_compat);
    }

    #[test]
    fn settings_without_fnos_compat_defaults_to_true() {
        // 老库 / 老客户端不带该键时按默认开启处理，升级后行为不变。
        let back: Settings = serde_json::from_str("{\"trashDays\":7}").unwrap();
        assert!(back.fnos_compat);
        assert_eq!(back.trash_days, 7);
        let off: Settings = serde_json::from_str("{\"fnosCompat\":false}").unwrap();
        assert!(!off.fnos_compat);
    }

    #[test]
    fn charts_in_library_defaults_true_and_independent_from_fnos() {
        let s = Settings::default();
        assert!(s.charts_in_library);
        assert!(s.fnos_charts_in_library);
        let j = serde_json::to_string(&s).unwrap();
        assert!(
            j.contains("\"chartsInLibrary\":true"),
            "服务端歌曲库开关默认开启：{j}"
        );
        // 老库没有 chartsInLibrary 键：按默认开启处理，旧配置升级后行为不变。
        let old: Settings = serde_json::from_str("{\"trashDays\":7}").unwrap();
        assert!(old.charts_in_library);
        assert!(old.fnos_charts_in_library);
        // 两个开关互不影响。
        let off: Settings = serde_json::from_str("{\"chartsInLibrary\":false}").unwrap();
        assert!(!off.charts_in_library);
        assert!(off.fnos_charts_in_library);
    }

    #[test]
    fn track_json_uses_go_field_names() {
        let t = Track::default();
        let j = serde_json::to_string(&t).unwrap();
        for k in ["\"relPath\"", "\"trackNo\"", "\"albumArtist\"", "\"coverKey\"", "\"addedAt\""] {
            assert!(j.contains(k), "missing {k} in {j}");
        }
        assert!(!j.contains("\"hidden\""), "omitempty semantics broken: {j}");
    }

    #[test]
    fn download_cover_field_roundtrips_and_old_records_default_empty() {
        // 旧记录（没有 cover 键）读进来封面为空，不能反序列化失败。
        let old: Download =
            serde_json::from_str("{\"id\":\"186016\",\"name\":\"晴天\",\"source\":\"wy\",\"ok\":true}")
                .unwrap();
        assert_eq!(old.cover, "");
        assert_eq!(old.id, "186016");
        // 空封面不写进 JSON（omitempty），非空封面往返一致。
        let j = serde_json::to_string(&old).unwrap();
        assert!(!j.contains("\"cover\""), "空封面应省略：{j}");
        let rec = Download {
            id: "186016".into(),
            source: "wy".into(),
            cover: "/api/cover/abc".into(),
            ..Default::default()
        };
        let j = serde_json::to_string(&rec).unwrap();
        assert!(j.contains("\"cover\":\"/api/cover/abc\""), "{j}");
        let back: Download = serde_json::from_str(&j).unwrap();
        assert_eq!(back.cover, "/api/cover/abc");
        // null 也按空串处理（Go 版 nil 切片/空串写出来的形态）。
        let nul: Download = serde_json::from_str("{\"id\":\"1\",\"cover\":null}").unwrap();
        assert_eq!(nul.cover, "");
    }
}
