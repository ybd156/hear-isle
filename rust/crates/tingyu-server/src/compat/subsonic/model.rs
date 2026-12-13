//! Subsonic / OpenSubsonic 响应模型。
//!
//! 一条原则：**对外字节形状优先**。每个结构体的属性顺序、可空性、数值类型都
//! 对着 Subsonic 1.16.1 规范与旧版 `subsonic.go` 的 struct tag 逐字段核对过，
//! 不按「更整洁」重排。`ToXml` 手写（见 `xml.rs` 的理由），`Serialize` 只给
//! `format=json` 用，两边字段名必须一致（camelCase）。
//!
//! 旧版已有端点保持**属性集合完全一致**；旧版缺失的端点（getGenres /
//! getArtistInfo2 / getAlbumInfo2 / getRandomSongs / getNowPlaying / getUser）
//! 按规范补全。

use serde::Serialize;
use tingyu_core::{Album, Artist, Playlist, Track};

use super::xml::{Attrs, Xml};

/// 协议版本号，与旧版一致。
pub const SUB_VERSION: &str = "1.16.1";
/// `type` 属性：客户端靠它认出是本服务。
pub const SERVER_TYPE: &str = "tingyu";

/// Go `formatISO`：`2006-01-02T15:04:05.000Z`（毫秒位固定 000，UTC）。
///
/// 不能用 `util::rfc3339`：那个是秒精度、没有 `.000`。客户端会拿这个字段做
/// 「最近添加」排序，形状变了不影响排序，但会和旧版 diff 出差异。
pub fn format_iso(secs: i64) -> String {
    let secs = if secs <= 0 { crate::util::now_unix() } else { secs };
    let (y, mo, d, h, mi, s) = crate::util::civil_from_unix(secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.000Z")
}

/// 子结构统一接口。
pub trait ToXml {
    fn to_xml(&self, x: &mut Xml);
}

// ── 错误 ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct SubError {
    pub code: i32,
    pub message: String,
}

impl ToXml for SubError {
    fn to_xml(&self, x: &mut Xml) {
        x.empty(
            "error",
            &Attrs::new()
                .num("code", self.code as i64)
                .s("message", &self.message),
        );
    }
}

// ── 根信封 ───────────────────────────────────────────────────────────────

/// 根元素。`status`/`version` 永远有；`type`/`serverVersion` 只在成功响应里出现
/// （旧版 `subFail` 造的是裸信封，这里保持一致）。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    pub status: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<SubError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub music_folders: Option<SubMusicFolders>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexes: Option<SubIndexes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artists: Option<SubArtists>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<SubArtist>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_list2: Option<SubAlbumList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starred2: Option<SubStarred2>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<SubAlbum>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub song: Option<SubSong>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genres: Option<SubGenres>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_result2: Option<SubSearch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_result3: Option<SubSearch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playlists: Option<SubPlaylists>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playlist: Option<SubPlaylist>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lyrics: Option<SubLyrics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist_info2: Option<SubArtistInfo2>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_info2: Option<SubAlbumInfo2>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub random_songs: Option<SubSongList>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now_playing: Option<SubNowPlaying>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan_status: Option<SubScanStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<SubLicense>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<SubUser>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_subsonic_extensions: Option<SubOpenSubsonicExtensions>,
}

impl Envelope {
    pub fn ok() -> Self {
        Self {
            status: "ok".to_string(),
            version: SUB_VERSION.to_string(),
            r#type: Some(SERVER_TYPE.to_string()),
            server_version: Some(crate::config::VERSION.to_string()),
            ..Default::default()
        }
    }

    pub fn failed(code: i32, message: impl Into<String>) -> Self {
        Self {
            status: "failed".to_string(),
            version: SUB_VERSION.to_string(),
            error: Some(SubError {
                code,
                message: message.into(),
            }),
            ..Default::default()
        }
    }
}

impl ToXml for Envelope {
    fn to_xml(&self, x: &mut Xml) {
        let mut attrs = Attrs::new()
            .s("xmlns", "http://subsonic.org/restapi")
            .s("status", &self.status)
            .s("version", &self.version);
        if let Some(t) = &self.r#type {
            attrs = attrs.s("type", t);
        }
        if let Some(v) = &self.server_version {
            attrs = attrs.s("serverVersion", v);
        }
        x.open("subsonic-response", &attrs);
        if let Some(v) = &self.error {
            v.to_xml(x);
        }
        if let Some(v) = &self.music_folders {
            v.to_xml(x);
        }
        if let Some(v) = &self.indexes {
            v.to_xml(x);
        }
        if let Some(v) = &self.artists {
            v.to_xml(x);
        }
        if let Some(v) = &self.artist {
            v.to_xml(x);
        }
        if let Some(v) = &self.album_list2 {
            v.to_xml(x);
        }
        if let Some(v) = &self.starred2 {
            v.to_xml(x);
        }
        if let Some(v) = &self.album {
            v.to_xml(x);
        }
        if let Some(v) = &self.song {
            v.to_xml(x);
        }
        if let Some(v) = &self.genres {
            v.to_xml(x);
        }
        if let Some(v) = &self.search_result2 {
            x.open("searchResult2", &Attrs::new());
            v.to_xml_body(x);
            x.close("searchResult2");
        }
        if let Some(v) = &self.search_result3 {
            x.open("searchResult3", &Attrs::new());
            v.to_xml_body(x);
            x.close("searchResult3");
        }
        if let Some(v) = &self.playlists {
            v.to_xml(x);
        }
        if let Some(v) = &self.playlist {
            v.to_xml(x);
        }
        if let Some(v) = &self.lyrics {
            v.to_xml(x);
        }
        if let Some(v) = &self.artist_info2 {
            x.open("artistInfo2", &Attrs::new());
            v.to_xml_body(x);
            x.close("artistInfo2");
        }
        if let Some(v) = &self.album_info2 {
            x.open("albumInfo2", &Attrs::new());
            v.to_xml_body(x);
            x.close("albumInfo2");
        }
        if let Some(v) = &self.random_songs {
            x.open("randomSongs", &Attrs::new());
            v.to_xml_body(x);
            x.close("randomSongs");
        }
        if let Some(v) = &self.now_playing {
            v.to_xml(x);
        }
        if let Some(v) = &self.scan_status {
            v.to_xml(x);
        }
        if let Some(v) = &self.license {
            v.to_xml(x);
        }
        if let Some(v) = &self.user {
            v.to_xml(x);
        }
        if let Some(v) = &self.open_subsonic_extensions {
            v.to_xml(x);
        }
        x.close("subsonic-response");
    }
}

// ── 音乐文件夹 ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubMusicFolders {
    pub music_folder: Vec<SubMusicFolder>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubMusicFolder {
    pub id: i32,
    pub name: String,
}

impl ToXml for SubMusicFolders {
    fn to_xml(&self, x: &mut Xml) {
        x.open("musicFolders", &Attrs::new());
        for f in &self.music_folder {
            f.to_xml(x);
        }
        x.close("musicFolders");
    }
}

impl ToXml for SubMusicFolder {
    fn to_xml(&self, x: &mut Xml) {
        x.empty(
            "musicFolder",
            &Attrs::new().num("id", self.id as i64).s("name", &self.name),
        );
    }
}

// ── 艺术家 / 索引 ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubArtist {
    pub id: String,
    pub name: String,
    pub album_count: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cover_art: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub album: Vec<SubAlbum>,
}

impl SubArtist {
    pub fn attrs(&self) -> Attrs {
        Attrs::new()
            .s("id", &self.id)
            .s("name", &self.name)
            .num("albumCount", self.album_count as i64)
            .opt("coverArt", &self.cover_art)
    }
}

impl ToXml for SubArtist {
    fn to_xml(&self, x: &mut Xml) {
        if self.album.is_empty() {
            x.empty("artist", &self.attrs());
            return;
        }
        x.open("artist", &self.attrs());
        for a in &self.album {
            a.to_xml(x);
        }
        x.close("artist");
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubIndex {
    pub name: String,
    pub artist: Vec<SubArtist>,
}

impl ToXml for SubIndex {
    fn to_xml(&self, x: &mut Xml) {
        x.open("index", &Attrs::new().s("name", &self.name));
        for a in &self.artist {
            a.to_xml(x);
        }
        x.close("index");
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubArtists {
    pub ignored_articles: String,
    pub index: Vec<SubIndex>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubIndexes {
    pub index: Vec<SubIndex>,
}

impl ToXml for SubArtists {
    fn to_xml(&self, x: &mut Xml) {
        x.open(
            "artists",
            &Attrs::new().s("ignoredArticles", &self.ignored_articles),
        );
        for i in &self.index {
            i.to_xml(x);
        }
        x.close("artists");
    }
}

impl ToXml for SubIndexes {
    fn to_xml(&self, x: &mut Xml) {
        x.open("indexes", &Attrs::new());
        for i in &self.index {
            i.to_xml(x);
        }
        x.close("indexes");
    }
}

/// `getIndexes` / `getArtists` 共用的分桶逻辑（旧版 `buildIndex`）。
///
/// 首字符 A-Z 或非 ASCII 直接当桶名，其余（数字、空名、标点）落 `#`。
pub fn build_index(artists: &[Artist]) -> Vec<SubIndex> {
    use std::collections::BTreeMap;
    let mut buckets: BTreeMap<String, Vec<SubArtist>> = BTreeMap::new();
    for ar in artists {
        let letter = {
            let n = ar.name.trim();
            match n.chars().next() {
                Some(c) => {
                    let up = c.to_uppercase().next().unwrap_or(c);
                    if up.is_ascii_uppercase() || (up as u32) > 127 {
                        up.to_string()
                    } else {
                        "#".to_string()
                    }
                }
                None => "#".to_string(),
            }
        };
        buckets.entry(letter).or_default().push(SubArtist {
            id: ar.id.clone(),
            name: ar.name.clone(),
            album_count: ar.album_count,
            cover_art: ar.cover_key.clone(),
            album: Vec::new(),
        });
    }
    buckets
        .into_iter()
        .map(|(name, mut artist)| {
            artist.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            SubIndex { name, artist }
        })
        .collect()
}

// ── 专辑 ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubAlbum {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artist_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cover_art: String,
    pub song_count: i32,
    pub duration: i32,
    pub created: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub year: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub genre: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub song: Vec<SubSong>,
}

fn is_zero(v: &i32) -> bool {
    *v == 0
}

impl SubAlbum {
    pub fn attrs(&self) -> Attrs {
        Attrs::new()
            .s("id", &self.id)
            .s("name", &self.name)
            .opt("artist", &self.artist)
            .opt("artistId", &self.artist_id)
            .opt("coverArt", &self.cover_art)
            .num("songCount", self.song_count as i64)
            .num("duration", self.duration as i64)
            .s("created", &self.created)
            .opt_num("year", self.year as i64)
            .opt("genre", &self.genre)
    }
}

impl ToXml for SubAlbum {
    fn to_xml(&self, x: &mut Xml) {
        if self.song.is_empty() {
            x.empty("album", &self.attrs());
            return;
        }
        x.open("album", &self.attrs());
        for s in &self.song {
            s.to_xml(x);
        }
        x.close("album");
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SubAlbumList {
    pub album: Vec<SubAlbum>,
}

impl ToXml for SubAlbumList {
    fn to_xml(&self, x: &mut Xml) {
        x.open("albumList2", &Attrs::new());
        for a in &self.album {
            a.to_xml(x);
        }
        x.close("albumList2");
    }
}

// ── 曲目 ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubSong {
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub parent: String,
    pub is_dir: bool,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub track: i32,
    #[serde(skip_serializing_if = "is_zero")]
    pub year: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub genre: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cover_art: String,
    pub size: i64,
    pub content_type: String,
    pub suffix: String,
    pub duration: i32,
    pub bit_rate: i32,
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub album_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artist_id: String,
    pub r#type: String,
    pub created: String,
}

impl SubSong {
    pub fn attrs(&self) -> Attrs {
        Attrs::new()
            .s("id", &self.id)
            .opt("parent", &self.parent)
            .boolean("isDir", self.is_dir)
            .s("title", &self.title)
            .opt("album", &self.album)
            .opt("artist", &self.artist)
            .opt_num("track", self.track as i64)
            .opt_num("year", self.year as i64)
            .opt("genre", &self.genre)
            .opt("coverArt", &self.cover_art)
            .num("size", self.size)
            .s("contentType", &self.content_type)
            .s("suffix", &self.suffix)
            .num("duration", self.duration as i64)
            .num("bitRate", self.bit_rate as i64)
            .s("path", &self.path)
            .opt("albumId", &self.album_id)
            .opt("artistId", &self.artist_id)
            .s("type", &self.r#type)
            .s("created", &self.created)
    }
}

impl ToXml for SubSong {
    fn to_xml(&self, x: &mut Xml) {
        x.empty("song", &self.attrs());
    }
}

/// `getRandomSongs` 的容器。
#[derive(Debug, Clone, Serialize)]
pub struct SubSongList {
    pub song: Vec<SubSong>,
}

impl SubSongList {
    pub fn to_xml_body(&self, x: &mut Xml) {
        for s in &self.song {
            s.to_xml(x);
        }
    }
}

// ── 搜索结果 ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Default)]
pub struct SubSearch {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artist: Vec<SubArtist>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub album: Vec<SubAlbum>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub song: Vec<SubSong>,
}

impl SubSearch {
    /// `searchResult2` / `searchResult3` 的子元素（顺序照规范：artist, album, song）。
    pub fn to_xml_body(&self, x: &mut Xml) {
        for a in &self.artist {
            a.to_xml(x);
        }
        for a in &self.album {
            a.to_xml(x);
        }
        for s in &self.song {
            s.to_xml(x);
        }
    }
}

// ── 流派 ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubGenre {
    pub song_count: i32,
    pub album_count: i32,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubGenres {
    pub genre: Vec<SubGenre>,
}

impl ToXml for SubGenres {
    fn to_xml(&self, x: &mut Xml) {
        x.open("genres", &Attrs::new());
        for g in &self.genre {
            x.text_elem(
                "genre",
                &g.name,
                &Attrs::new()
                    .num("songCount", g.song_count as i64)
                    .num("albumCount", g.album_count as i64),
            );
        }
        x.close("genres");
    }
}

// ── 收藏（星标） ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Default)]
pub struct SubStarred2 {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artist: Vec<SubArtist>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub album: Vec<SubAlbum>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub song: Vec<SubSong>,
}

impl ToXml for SubStarred2 {
    fn to_xml(&self, x: &mut Xml) {
        x.open("starred2", &Attrs::new());
        for a in &self.artist {
            a.to_xml(x);
        }
        for a in &self.album {
            a.to_xml(x);
        }
        for s in &self.song {
            s.to_xml(x);
        }
        x.close("starred2");
    }
}

// ── 歌单 ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubPlaylist {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub comment: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub owner: String,
    pub song_count: i32,
    pub duration: i32,
    pub created: String,
    pub changed: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub entry: Vec<SubSong>,
}

impl SubPlaylist {
    fn attrs(&self) -> Attrs {
        Attrs::new()
            .s("id", &self.id)
            .s("name", &self.name)
            .opt("comment", &self.comment)
            .opt("owner", &self.owner)
            .num("songCount", self.song_count as i64)
            .num("duration", self.duration as i64)
            .s("created", &self.created)
            .s("changed", &self.changed)
    }
}

impl ToXml for SubPlaylist {
    fn to_xml(&self, x: &mut Xml) {
        if self.entry.is_empty() {
            x.empty("playlist", &self.attrs());
            return;
        }
        x.open("playlist", &self.attrs());
        for s in &self.entry {
            x.empty("entry", &s.attrs());
        }
        x.close("playlist");
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SubPlaylists {
    pub playlist: Vec<SubPlaylist>,
}

impl ToXml for SubPlaylists {
    fn to_xml(&self, x: &mut Xml) {
        x.open("playlists", &Attrs::new());
        for p in &self.playlist {
            p.to_xml(x);
        }
        x.close("playlists");
    }
}

// ── 歌词 ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubLyrics {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub artist: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub value: String,
}

impl ToXml for SubLyrics {
    fn to_xml(&self, x: &mut Xml) {
        x.text_elem(
            "lyrics",
            &self.value,
            &Attrs::new().opt("artist", &self.artist).opt("title", &self.title),
        );
    }
}

// ── 扫描 / 许可 / 用户 ───────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct SubScanStatus {
    pub scanning: bool,
    pub count: i32,
}

impl ToXml for SubScanStatus {
    fn to_xml(&self, x: &mut Xml) {
        x.empty(
            "scanStatus",
            &Attrs::new()
                .boolean("scanning", self.scanning)
                .num("count", self.count as i64),
        );
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SubLicense {
    pub valid: bool,
}

impl ToXml for SubLicense {
    fn to_xml(&self, x: &mut Xml) {
        x.empty("license", &Attrs::new().boolean("valid", self.valid));
    }
}

/// `getUser`。规范里所有 role 都是布尔属性，缺一个客户端就可能按「无权限」处理，
/// 所以全给上，只有 adminRole / settingsRole 跟着账号走。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubUser {
    pub username: String,
    pub email: String,
    pub scrobbling_enabled: bool,
    pub admin_role: bool,
    pub settings_role: bool,
    pub share_role: bool,
    pub stream_role: bool,
    pub upload_role: bool,
    pub playlist_role: bool,
    pub cover_art_role: bool,
    pub comment_role: bool,
    pub podcast_role: bool,
    pub jukebox_role: bool,
    pub download_role: bool,
}

impl ToXml for SubUser {
    fn to_xml(&self, x: &mut Xml) {
        x.empty(
            "user",
            &Attrs::new()
                .s("username", &self.username)
                .s("email", &self.email)
                .boolean("scrobblingEnabled", self.scrobbling_enabled)
                .boolean("adminRole", self.admin_role)
                .boolean("settingsRole", self.settings_role)
                .boolean("shareRole", self.share_role)
                .boolean("streamRole", self.stream_role)
                .boolean("uploadRole", self.upload_role)
                .boolean("playlistRole", self.playlist_role)
                .boolean("coverArtRole", self.cover_art_role)
                .boolean("commentRole", self.comment_role)
                .boolean("podcastRole", self.podcast_role)
                .boolean("jukeboxRole", self.jukebox_role)
                .boolean("downloadRole", self.download_role),
        );
    }
}

// ── 艺术家 / 专辑简介 ────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubArtistInfo2 {
    pub biography: String,
    pub music_brainz_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub small_image_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub medium_image_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub large_image_url: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub similar_artist: Vec<SubArtistRef>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubArtistRef {
    pub id: String,
    pub name: String,
}

impl SubArtistInfo2 {
    pub fn to_xml_body(&self, x: &mut Xml) {
        if !self.biography.is_empty() {
            x.text_elem("biography", &self.biography, &Attrs::new());
        }
        if !self.music_brainz_id.is_empty() {
            x.text_elem("musicBrainzId", &self.music_brainz_id, &Attrs::new());
        }
        for (name, url) in [
            ("smallImageUrl", &self.small_image_url),
            ("mediumImageUrl", &self.medium_image_url),
            ("largeImageUrl", &self.large_image_url),
        ] {
            if !url.is_empty() {
                x.text_elem(name, url, &Attrs::new());
            }
        }
        for a in &self.similar_artist {
            x.empty(
                "similarArtist",
                &Attrs::new().s("id", &a.id).s("name", &a.name),
            );
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubAlbumInfo2 {
    pub notes: String,
    pub music_brainz_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub small_image_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub medium_image_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub large_image_url: String,
}

impl SubAlbumInfo2 {
    pub fn to_xml_body(&self, x: &mut Xml) {
        if !self.notes.is_empty() {
            x.text_elem("notes", &self.notes, &Attrs::new());
        }
        if !self.music_brainz_id.is_empty() {
            x.text_elem("musicBrainzId", &self.music_brainz_id, &Attrs::new());
        }
        for (name, url) in [
            ("smallImageUrl", &self.small_image_url),
            ("mediumImageUrl", &self.medium_image_url),
            ("largeImageUrl", &self.large_image_url),
        ] {
            if !url.is_empty() {
                x.text_elem(name, url, &Attrs::new());
            }
        }
    }
}

// ── 正在播放 ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubNowPlayingEntry {
    #[serde(flatten)]
    pub song: SubSong,
    pub username: String,
    pub minutes_ago: i32,
    pub player_id: i32,
    pub player_name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubNowPlaying {
    pub entry: Vec<SubNowPlayingEntry>,
}

impl ToXml for SubNowPlaying {
    fn to_xml(&self, x: &mut Xml) {
        x.open("nowPlaying", &Attrs::new());
        for e in &self.entry {
            x.empty(
                "entry",
                &e.song.attrs().append(
                    Attrs::new()
                        .s("username", &e.username)
                        .num("minutesAgo", e.minutes_ago as i64)
                        .num("playerId", e.player_id as i64)
                        .s("playerName", &e.player_name),
                ),
            );
        }
        x.close("nowPlaying");
    }
}

// ── OpenSubsonic 扩展声明 ────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubOpenSubsonicExtension {
    pub name: String,
    pub versions: Vec<i32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubOpenSubsonicExtensions {
    pub open_subsonic_extension: Vec<SubOpenSubsonicExtension>,
}

impl ToXml for SubOpenSubsonicExtensions {
    fn to_xml(&self, x: &mut Xml) {
        x.open("openSubsonicExtensions", &Attrs::new());
        for e in &self.open_subsonic_extension {
            // versions 在规范里是逗号分隔的整数列表。
            let versions: Vec<String> = e.versions.iter().map(|v| v.to_string()).collect();
            x.empty(
                "openSubsonicExtension",
                &Attrs::new()
                    .s("name", &e.name)
                    .s("versions", &versions.join(",")),
            );
        }
        x.close("openSubsonicExtensions");
    }
}

// ── 领域模型 → 协议模型 ──────────────────────────────────────────────────

/// `toSubSong`：曲目投影。
///
/// `suffix` 用曲目的归一格式（`Track::format`），不是文件扩展名——在线虚拟曲目
/// 没有路径，靠扩展名会得到空串，客户端会当成「未知格式」拒绝播放。
pub fn song_of(t: &Track) -> SubSong {
    let suffix = if !t.format.trim().is_empty() {
        t.format.trim().to_ascii_lowercase()
    } else {
        crate::util::ext_of(&t.path).trim_start_matches('.').to_ascii_lowercase()
    };
    SubSong {
        id: t.id.clone(),
        parent: t.album_id.clone(),
        is_dir: false,
        title: t.title.clone(),
        album: t.album.clone(),
        artist: t.artist.clone(),
        track: t.track_no,
        year: t.year,
        genre: t.genre.clone(),
        cover_art: t.cover_key.clone(),
        size: t.size,
        content_type: crate::util::mime_for_ext(&suffix).to_string(),
        suffix,
        duration: t.duration,
        bit_rate: t.bitrate,
        path: t.rel_path.clone(),
        album_id: t.album_id.clone(),
        artist_id: t.artist_id.clone(),
        r#type: "music".to_string(),
        created: format_iso(t.added_at),
    }
}

/// `toSubAlbum`。
///
/// `artistId` 用 `Album.artist` 的归一 key 推导，与旧版 `shortID(normKey(...))`
/// 完全一致（`tingyu_core::short_id` / `norm_key`）。
pub fn album_of(al: &Album, tracks: &[Track]) -> SubAlbum {
    let artist_id = if al.artist.trim().is_empty() {
        String::new()
    } else {
        tingyu_core::short_id(&tingyu_core::norm_key(&al.artist, ""))
    };
    SubAlbum {
        id: al.id.clone(),
        name: al.name.clone(),
        artist: al.artist.clone(),
        artist_id,
        cover_art: al.cover_key.clone(),
        song_count: al.track_count,
        duration: al.duration,
        created: format_iso(al.added_at),
        year: al.year,
        genre: al.genre.clone(),
        song: tracks.iter().map(song_of).collect(),
    }
}

/// `artist_of`：`getIndexes` / `getArtists` / `getArtist` 里的艺术家投影。
pub fn artist_of(ar: &Artist) -> SubArtist {
    SubArtist {
        id: ar.id.clone(),
        name: ar.name.clone(),
        album_count: ar.album_count,
        cover_art: ar.cover_key.clone(),
        album: Vec::new(),
    }
}

/// `playlist_of`：`created` / `changed` 用歌单时间戳，规范要求这两个字段。
pub fn playlist_of(p: &Playlist, tracks: &[Track]) -> SubPlaylist {
    let duration: i32 = tracks.iter().map(|t| t.duration).sum();
    SubPlaylist {
        id: p.id.clone(),
        name: p.name.clone(),
        comment: p.comment.clone(),
        owner: p.owner.clone(),
        song_count: tracks.len() as i32,
        duration,
        created: format_iso(p.created_at),
        changed: format_iso(p.updated_at),
        entry: tracks.iter().map(song_of).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track() -> Track {
        Track {
            id: "t1".to_string(),
            title: "歌".to_string(),
            artist: "A".to_string(),
            album: "B".to_string(),
            album_id: "al1".to_string(),
            artist_id: "ar1".to_string(),
            track_no: 3,
            year: 2020,
            duration: 200,
            bitrate: 320,
            format: "mp3".to_string(),
            size: 1024,
            rel_path: "A/B/03.mp3".to_string(),
            added_at: 1_700_000_000,
            ..Default::default()
        }
    }

    #[test]
    fn format_iso_matches_go_millis_shape() {
        assert_eq!(format_iso(1_700_000_000), "2023-11-14T22:13:20.000Z");
    }

    #[test]
    fn song_attr_set_matches_go() {
        let mut x = Xml::new();
        song_of(&track()).to_xml(&mut x);
        let s = x.into_string();
        // 旧版属性集合，一个不多一个不少（顺序也照结构体声明）。
        assert_eq!(
            s,
            r#"<song id="t1" parent="al1" isDir="false" title="歌" album="B" artist="A" track="3" year="2020" size="1024" contentType="audio/mpeg" suffix="mp3" duration="200" bitRate="320" path="A/B/03.mp3" albumId="al1" artistId="ar1" type="music" created="2023-11-14T22:13:20.000Z"></song>"#
        );
    }

    #[test]
    fn envelope_ok_has_type_and_version() {
        let mut x = Xml::new();
        Envelope::ok().to_xml(&mut x);
        let s = x.into_string();
        assert!(s.starts_with(r#"<subsonic-response xmlns="http://subsonic.org/restapi" status="ok" version="1.16.1" type="tingyu" serverVersion=""#));
        assert!(s.ends_with("</subsonic-response>"));
    }

    #[test]
    fn envelope_failed_omits_type() {
        let mut x = Xml::new();
        Envelope::failed(40, "Wrong username or credential").to_xml(&mut x);
        assert_eq!(
            x.into_string(),
            r#"<subsonic-response xmlns="http://subsonic.org/restapi" status="failed" version="1.16.1"><error code="40" message="Wrong username or credential"></error></subsonic-response>"#
        );
    }

    #[test]
    fn album_list2_wraps_albums() {
        let al = Album {
            id: "al1".to_string(),
            name: "B".to_string(),
            artist: "A".to_string(),
            track_count: 1,
            duration: 200,
            added_at: 1_700_000_000,
            ..Default::default()
        };
        let mut x = Xml::new();
        SubAlbumList {
            album: vec![album_of(&al, &[])],
        }
        .to_xml(&mut x);
        let s = x.into_string();
        assert!(s.starts_with("<albumList2><album id=\"al1\" name=\"B\" artist=\"A\" artistId="));
        assert!(s.contains(r#"songCount="1""#));
    }

    #[test]
    fn starred2_keeps_three_buckets() {
        let mut x = Xml::new();
        SubStarred2 {
            artist: Vec::new(),
            album: Vec::new(),
            song: vec![song_of(&track())],
        }
        .to_xml(&mut x);
        let s = x.into_string();
        assert!(s.starts_with("<starred2><song "));
        assert!(s.ends_with("</starred2>"));
    }

    #[test]
    fn now_playing_entry_merges_song_and_player_attrs() {
        let e = SubNowPlayingEntry {
            song: song_of(&track()),
            username: "u".to_string(),
            minutes_ago: 1,
            player_id: 0,
            player_name: "p".to_string(),
        };
        let mut x = Xml::new();
        SubNowPlaying { entry: vec![e] }.to_xml(&mut x);
        let s = x.into_string();
        assert!(s.contains(r#"username="u""#));
        assert!(s.contains(r#"minutesAgo="1""#));
        assert!(s.contains(r#"<entry id="t1""#));
    }

    #[test]
    fn index_bucket_puts_digits_under_hash() {
        let artists = vec![
            Artist { id: "1".into(), name: "beatles".into(), ..Default::default() },
            Artist { id: "2".into(), name: "2pac".into(), ..Default::default() },
            Artist { id: "3".into(), name: "周杰伦".into(), ..Default::default() },
        ];
        let idx = build_index(&artists);
        let names: Vec<&str> = idx.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, vec!["#", "B", "周"]);
    }

    #[test]
    fn playlist_emits_created_and_changed() {
        let p = Playlist {
            id: "pl1".into(),
            name: "n".into(),
            created_at: 1_700_000_000,
            updated_at: 1_700_000_100,
            ..Default::default()
        };
        let mut x = Xml::new();
        playlist_of(&p, &[track()]).to_xml(&mut x);
        let s = x.into_string();
        assert!(s.contains(r#"created="2023-11-14T22:13:20.000Z""#));
        assert!(s.contains(r#"changed="2023-11-14T22:15:00.000Z""#));
        assert!(s.contains("<entry "));
    }
}
