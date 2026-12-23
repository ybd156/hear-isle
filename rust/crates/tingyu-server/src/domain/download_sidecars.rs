//! 下载链路的封面与歌词补全。
//!
//! 两件事：
//! 1. **下载记录的封面**（`/api/downloads` 的 `items[].cover`）。下载记录的 `id` 是
//!    **在线曲目 id**，不是本地曲目 id —— 旧实现按 `Library::track(id)` 查
//!    `cover_key` 永远查不到，列表只能显示音符占位图。这里改为按三条线索解析：
//!    在线→本地的映射（`Db::local_track_for_online`）→ 落地路径 → 同源同 id 的在线
//!    虚拟曲目（`online_cover`）；封面库 key 优先（`/api/cover/<key>`），其次源站
//!    封面地址走同源代理（`/api/proxy/image?url=...`）。
//! 2. **下载落盘后的 sidecar**：音频旁写同名 `.lrc` 与 `<音频同名>.<ext>`（每首一份，
//!    不会把同一目录下的不同歌曲共用第一张封面；规则对齐扫描器
//!    与播放器：同名 `.lrc` 大小写不敏感命中；已有歌词 / 文件夹已有封面一律不覆盖），
//!    封面同时写入共享封面库拿 `cover_key`。任何一步失败都不影响下载已成功的事实。

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::Value;
use tingyu_core::media::cover::CoverStore;
use tingyu_core::media::postprocess::lyric_path_for;
use tingyu_core::{Db, Download, Track};

use super::online::Online;

/// 文件夹里已有这些文件名（大小写不敏感）的图片视为「已有封面」，下载不再另写一张。
const FOLDER_COVER_STEMS: &[&str] = &["cover", "folder", "front", "album", "albumart"];
/// 认作封面文件的扩展名。
const FOLDER_COVER_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif"];
/// 下载到的封面字节下限：太小基本是占位图 / 错误页（与 `postprocess` 内嵌口径一致）。
const MIN_COVER_BYTES: usize = 1024;
/// 下载到的封面字节上限（与刮削同一口径）。
const MAX_COVER_BYTES: usize = 8 * 1024 * 1024;
/// 取歌词 / 封面的单次超时：下载已经成功，补全最多拖这么久，不能把收尾挂死。
const SIDECAR_FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// 下载收尾补全的结果。全部为空表示没补到任何东西（不是错误）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DownloadSidecars {
    /// 封面在共享封面库里的 key（对应 `/api/cover/<key>`）。
    pub cover_key: String,
    /// 新写出的同名 `.lrc` 绝对路径（没写为空）。
    pub lyric_path: String,
    /// 新写出的封面文件路径（没写为空）。
    pub cover_file: String,
}

/// 下载成功的收尾：在音频旁补歌词 / 封面，并把封面入封面库。
///
/// * `audio_path` —— 下载落地后的音频文件；不存在 / 为空直接返回空结果。
/// * `source` / `track_id` —— 下载请求里的在线源与曲目 id（`source:id`、`source:歌名|歌手`
///   两种形态交给后端解析）。
/// * `title` / `artist` —— 下载请求里的歌名 / 歌手，用于按名字再试一次。
///
/// 永不 panicking、永不返回错误：失败只是某个字段为空。
pub(crate) async fn save_download_sidecars(
    online: &Online,
    covers: &Arc<RwLock<Arc<CoverStore>>>,
    source: &str,
    track_id: &str,
    audio_path: &str,
    title: &str,
    artist: &str,
) -> DownloadSidecars {
    let mut out = DownloadSidecars::default();
    let audio = Path::new(audio_path.trim());
    if audio_path.trim().is_empty() || !audio.is_file() {
        return out;
    }
    let Some(dir) = audio.parent().map(|p| p.to_path_buf()) else {
        return out;
    };

    // 1) 歌词：同名 `.lrc` 已存在就不覆盖（扫描器 `DirCache::lrc_for` 大小写不敏感）。
    if !lrc_exists_for(audio) {
        if let Some(text) = fetch_lyric(online, source, track_id, title, artist).await {
            let target = lyric_path_for(audio);
            if write_atomic(&target, text.as_bytes()).is_ok() {
                out.lyric_path = target.to_string_lossy().to_string();
            }
        }
    }

    // 2) 封面：每首歌写自己的 `<音频同名>.<ext>`（不是文件夹级 `cover.jpg`，
    //    否则同一个 downloads 目录里的所有歌会共用第一首下载的封面）；
    //    目录里已有专辑级封面 / 该曲封面文件已存在时都不覆盖；字节照样入库拿 cover_key。
    let has_folder_cover = existing_folder_cover(&dir).is_some();
    if let Some(bytes) = fetch_cover(online, source, track_id, title, artist).await {
        let store = covers.read().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(key) = store.put(&bytes) {
            out.cover_key = key;
        }
        if !has_folder_cover {
            if let Some(ext) = image_ext(&bytes) {
                if let Some(stem) = audio.file_stem().and_then(|s| s.to_str()) {
                    let target = dir.join(format!("{stem}.{ext}"));
                    if !target.exists() && write_atomic(&target, &bytes).is_ok() {
                        out.cover_file = target.to_string_lossy().to_string();
                    }
                }
            }
        }
    }
    out
}

/// 把补全结果挂到扫库得到的本地曲目上（只填空缺，不覆盖已有封面 / 歌词路径）。
/// 返回是否改动了曲目（调用方决定要不要 `db.save()`）。
pub(crate) fn apply_sidecars_to_track(db: &Db, path: &str, side: &DownloadSidecars) -> bool {
    let path = path.trim();
    if path.is_empty() || (side.cover_key.is_empty() && side.lyric_path.is_empty()) {
        return false;
    }
    let mut g = db.write();
    let Some(t) = g.data.tracks.iter_mut().find(|t| t.path == path) else {
        return false;
    };
    let mut changed = false;
    if !side.cover_key.is_empty() && t.cover_key.trim().is_empty() {
        t.cover_key = side.cover_key.clone();
        t.has_cover = true;
        changed = true;
    }
    if !side.lyric_path.is_empty() && t.lyric_path.trim().is_empty() {
        t.lyric_path = side.lyric_path.clone();
        changed = true;
    }
    changed
}

// ── 封面地址解析 ──────────────────────────────────────────────────────────────

/// 单条曲目的封面地址：封面库 key 优先，其次在线封面走同源代理。
fn track_cover_url(t: &Track) -> String {
    let key = t.cover_key.trim();
    if !key.is_empty() {
        return format!("/api/cover/{key}");
    }
    let url = t.online_cover.trim();
    if url.is_empty() {
        return String::new();
    }
    format!("/api/proxy/image?url={}", crate::util::q_escape(url))
}

/// 解析下载记录的封面地址（调用方已持有 `tracks` 快照时用这个，避免每条都克隆全库）。
///
/// 顺序：记录里已存的 `cover` → 在线→本地映射命中的本地曲目 → 落地路径命中的本地
/// 曲目 → 同源同 id 的在线虚拟曲目 → 空。
pub(crate) fn download_cover_for(db: &Db, tracks: &[Track], r: &Download) -> String {
    let stored = r.cover.trim();
    if !stored.is_empty() {
        return stored.to_string();
    }
    let source = r.source.trim();
    let id = r.id.trim();
    let origin = if source.is_empty() || id.is_empty() {
        None
    } else {
        db.local_track_for_online(source, id)
    };
    resolve_download_cover_in(tracks, origin.as_ref(), source, id, &r.path)
}

/// 解析下载记录的封面地址（自己取一次曲库快照；给「单条记录」的调用方用）。
pub(crate) fn resolve_download_cover(db: &Db, source: &str, track_id: &str, path: &str) -> String {
    let source = source.trim();
    let track_id = track_id.trim();
    let tracks = db.tracks();
    let origin = if source.is_empty() || track_id.is_empty() {
        None
    } else {
        db.local_track_for_online(source, track_id)
    };
    resolve_download_cover_in(&tracks, origin.as_ref(), source, track_id, path)
}

fn resolve_download_cover_in(
    tracks: &[Track],
    origin: Option<&Track>,
    source: &str,
    track_id: &str,
    path: &str,
) -> String {
    let source = source.trim();
    let track_id = track_id.trim();
    let path = path.trim();
    // 1) 在线 → 本地映射命中的本地曲目（已经入库）。
    if let Some(t) = origin {
        let c = track_cover_url(t);
        if !c.is_empty() {
            return c;
        }
    }
    // 2) 落地路径直接命中本地曲目（映射丢了也还能按 path 找到）。
    if !path.is_empty() {
        if let Some(t) = tracks.iter().find(|t| !t.path.is_empty() && t.path == path) {
            let c = track_cover_url(t);
            if !c.is_empty() {
                return c;
            }
        }
    }
    // 3) 同源同 id 的在线虚拟曲目：`online_cover` 是下载时记下的源站封面地址。
    if !source.is_empty() && !track_id.is_empty() {
        let virt = tracks.iter().find(|t| {
            t.path.is_empty()
                && t.online_source.trim().eq_ignore_ascii_case(source)
                && t.online_id.trim() == track_id
        });
        if let Some(t) = virt {
            let c = track_cover_url(t);
            if !c.is_empty() {
                return c;
            }
        }
    }
    String::new()
}

/// 启动回填：给旧下载记录（`cover` 为空）按库里的曲目信息补上封面地址并落盘。
/// 幂等：补过的不再动；返回补了几条。
pub(crate) fn backfill_download_covers(db: &Db) -> usize {
    let items: Vec<Download> = db.read().data.downloads.clone();
    if !items.iter().any(|d| d.cover.trim().is_empty()) {
        return 0;
    }
    let tracks = db.tracks();
    let todo: Vec<(usize, String)> = items
        .iter()
        .enumerate()
        .filter(|(_, d)| d.cover.trim().is_empty())
        .filter_map(|(i, d)| {
            let c = download_cover_for(db, &tracks, d);
            (!c.is_empty()).then_some((i, c))
        })
        .collect();
    if todo.is_empty() {
        return 0;
    }
    let mut n = 0usize;
    {
        let mut g = db.write();
        for (i, c) in todo {
            if let Some(d) = g.data.downloads.get_mut(i) {
                if d.cover.trim().is_empty() {
                    d.cover = c;
                    n += 1;
                }
            }
        }
    }
    if n > 0 {
        db.save();
    }
    n
}

/// 只处理下载目录下的音频（data/downloads 是下载落盘固定目录），不碰用户自己的音乐库。
fn is_download_path(path: &str) -> bool {
    let p = path.trim().replace('\\', "/");
    p.contains("/downloads/")
}

/// 启动后台补全：老版本下载的歌曲只有音频本体（没有 `.lrc` / 封面侧车，曲目也没有
/// `cover_key`），按在线来源（`origin_source/origin_id` → `online_refs` → 下载记录）
/// 补抓一次歌词与封面并挂进曲库。只在启动时跑一轮，串行 + 上限，失败跳过。
/// 返回补了几首。
pub(crate) async fn backfill_download_sidecars(
    online: &Online,
    covers: &Arc<RwLock<Arc<CoverStore>>>,
    db: &Db,
    limit: usize,
) -> usize {
    if limit == 0 {
        return 0;
    }
    let tracks: Vec<Track> = db
        .tracks()
        .into_iter()
        .filter(|t| is_download_path(&t.path))
        .filter(|t| t.cover_key.trim().is_empty() || t.lyric_path.trim().is_empty())
        .take(limit)
        .collect();
    if tracks.is_empty() {
        return 0;
    }
    let downloads = db.read().data.downloads.clone();
    let mut n = 0usize;
    for t in tracks {
        let origin = if !t.origin_source.trim().is_empty() && !t.origin_id.trim().is_empty() {
            Some((t.origin_source.clone(), t.origin_id.clone()))
        } else if let Some(o) = db.online_origin_for_path(&t.path) {
            Some(o)
        } else {
            downloads
                .iter()
                .find(|d| d.path == t.path)
                .map(|d| (d.source.clone(), d.id.clone()))
        };
        let Some((source, id)) = origin else { continue };
        if source.trim().is_empty() && id.trim().is_empty() {
            continue;
        }
        let side = save_download_sidecars(
            online,
            covers,
            &source,
            &id,
            &t.path,
            t.title.as_str(),
            t.artist.as_str(),
        )
        .await;
        if side.cover_key.is_empty() && side.lyric_path.is_empty() {
            continue;
        }
        if apply_sidecars_to_track(db, &t.path, &side) {
            n += 1;
        }
    }
    if n > 0 {
        db.save();
        backfill_download_covers(db);
    }
    n
}

// ── 歌词 / 封面抓取 ───────────────────────────────────────────────────────────

/// 歌词候选引用：先按歌名 + 歌手（不必先 `resolve` 取直链），再按 id；
/// 曲目自己的源失败后，退到默认源（`FALLBACK_ORDER` 首位）再试一遍。
fn lyric_refs(source: &str, track_id: &str, title: &str, artist: &str) -> Vec<String> {
    let mut refs = Vec::new();
    let mut push = |r: String| {
        if !refs.contains(&r) {
            refs.push(r);
        }
    };
    let source = source.trim().to_ascii_lowercase();
    let title = title.trim();
    let artist = artist.trim();
    let id = track_id.trim();
    let mut sources: Vec<String> = Vec::new();
    if !source.is_empty() {
        sources.push(source);
    }
    let def = super::core_backend::lyric_default_source();
    if !sources.iter().any(|s| *s == def) {
        sources.push(def);
    }
    for src in sources {
        if !title.is_empty() {
            push(format!("{src}:{title}|{artist}"));
        }
        if !id.is_empty() {
            push(format!("{src}:{id}"));
        }
    }
    refs
}

async fn fetch_lyric(
    online: &Online,
    source: &str,
    track_id: &str,
    title: &str,
    artist: &str,
) -> Option<String> {
    for r in lyric_refs(source, track_id, title, artist) {
        let Ok(Ok(v)) = tokio::time::timeout(SIDECAR_FETCH_TIMEOUT, online.lyric(&r)).await else {
            continue;
        };
        let text = v
            .get("lyric")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if super::core_backend::lyric_usable(&text) {
            return Some(text);
        }
    }
    None
}

async fn fetch_cover(
    online: &Online,
    source: &str,
    track_id: &str,
    title: &str,
    artist: &str,
) -> Option<Vec<u8>> {
    for r in lyric_refs(source, track_id, title, artist) {
        let Ok(Ok(bytes)) = tokio::time::timeout(SIDECAR_FETCH_TIMEOUT, online.cover(&r, 0)).await
        else {
            continue;
        };
        if bytes.len() >= MIN_COVER_BYTES
            && bytes.len() <= MAX_COVER_BYTES
            && image_ext(&bytes).is_some()
        {
            return Some(bytes);
        }
    }
    None
}

// ── 文件系统小工具（纯函数，单测覆盖） ───────────────────────────────────────

/// 真正的图片字节吗？返回落盘用的扩展名（不含点）；不是已知图片返回 `None`。
fn image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 {
        return None;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("jpg");
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("png");
    }
    if bytes.starts_with(b"GIF8") {
        return Some("gif");
    }
    if bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    None
}

/// 同名 `.lrc` 是否已存在（大小写不敏感，与扫描器 `DirCache::lrc_for` 同口径）。
pub(crate) fn lrc_exists_for(audio: &Path) -> bool {
    let Some(stem) = audio.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    let want = format!("{stem}.lrc").to_lowercase();
    let Some(dir) = audio.parent() else {
        return false;
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|e| {
        e.file_type().map(|t| t.is_file()).unwrap_or(false)
            && e.file_name().to_string_lossy().to_lowercase() == want
    })
}

/// 文件夹里已有的封面文件（`cover.*` / `folder.*` / `front.*` / `album.*` / `albumart.*`）。
pub(crate) fn existing_folder_cover(dir: &Path) -> Option<PathBuf> {
    let rd = std::fs::read_dir(dir).ok()?;
    for e in rd.flatten() {
        if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        let (stem, ext) = match name.rsplit_once('.') {
            Some((s, x)) => (s.to_lowercase(), x.to_lowercase()),
            None => (name.to_lowercase(), String::new()),
        };
        if FOLDER_COVER_STEMS.contains(&stem.as_str())
            && FOLDER_COVER_EXTS.contains(&ext.as_str())
        {
            return Some(e.path());
        }
    }
    None
}

/// 与音频同源的侧车文件：同名 `.lrc`（大小写不敏感）与同名封面图
/// （`<音频同名>.<jpg|jpeg|png|webp|gif>`，下载收尾写的就是这两种）。
/// 只返回同目录下真实存在的普通文件，不含音频本身。
pub(crate) fn sidecar_files_for(audio_path: &str) -> Vec<PathBuf> {
    let audio = Path::new(audio_path.trim());
    let Some(dir) = audio.parent() else {
        return Vec::new();
    };
    let Some(stem) = audio.file_stem().and_then(|s| s.to_str()) else {
        return Vec::new();
    };
    let stem_l = stem.to_lowercase();
    let lrc = format!("{stem_l}.lrc");
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let name = e.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let lower = name.to_lowercase();
        let is_lrc = lower == lrc;
        let is_cover = FOLDER_COVER_EXTS
            .iter()
            .any(|ext| lower == format!("{stem_l}.{ext}"));
        if is_lrc || is_cover {
            out.push(e.path());
        }
    }
    out
}

/// 标签写回留下的备份：`<音频文件名>.bak-*`。
fn tag_backup_files(audio_path: &str) -> Vec<PathBuf> {
    let audio = Path::new(audio_path.trim());
    let Some(dir) = audio.parent() else {
        return Vec::new();
    };
    let Some(name) = audio.file_name().and_then(|s| s.to_str()) else {
        return Vec::new();
    };
    let prefix = format!(
        "{}{}",
        name,
        tingyu_core::media::tags_write::BACKUP_PREFIX
    );
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        if e.file_name().to_string_lossy().starts_with(&prefix) {
            out.push(e.path());
        }
    }
    out
}

/// 删除音频时一并清理它的附属文件：同名歌词、同名封面、标签写回的 `.bak-*`。
/// 只扫音频所在目录、只删文件名精确匹配的普通文件；返回删掉的个数。
pub(crate) fn remove_track_sidecars(audio_path: &str) -> usize {
    let mut n = 0usize;
    for p in sidecar_files_for(audio_path)
        .into_iter()
        .chain(tag_backup_files(audio_path))
    {
        if std::fs::remove_file(&p).is_ok() {
            n += 1;
        }
    }
    n
}

/// 只删标签写回备份（搬进回收站时侧车跟着走，备份属于垃圾直接删）。
pub(crate) fn remove_tag_backups(audio_path: &str) -> usize {
    let mut n = 0usize;
    for p in tag_backup_files(audio_path) {
        if std::fs::remove_file(&p).is_ok() {
            n += 1;
        }
    }
    n
}

/// 同目录临时文件 + rename 的原子写。
fn write_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut tmp = target.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes)?;
    match std::fs::rename(&tmp, target) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use super::super::online::{BackendFuture, BoxFuture, OnlineBackend, NOT_CONFIGURED};

    fn temp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        p.push(format!(
            "tingyu-dlsidecars-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&p).expect("建临时目录");
        p
    }

    fn jpeg_bytes() -> Vec<u8> {
        let mut b = vec![0xFF, 0xD8, 0xFF, 0xE0];
        b.extend(std::iter::repeat(0x5Au8).take(2048));
        b
    }

    fn cover_store(dir: &Path) -> Arc<RwLock<Arc<CoverStore>>> {
        Arc::new(RwLock::new(Arc::new(
            CoverStore::open(dir).expect("封面库"),
        )))
    }

    /// 假在线后端：按引用命中歌词 / 封面；记录被问过的引用。
    struct FakeBackend {
        lyrics: Vec<(String, String)>,
        covers: Vec<(String, Vec<u8>)>,
        asked: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl FakeBackend {
        fn new() -> Self {
            Self {
                lyrics: Vec::new(),
                covers: Vec::new(),
                asked: Arc::new(std::sync::Mutex::new(Vec::new())),
            }
        }
        fn online(&self) -> Online {
            let mut o = Online::new(Duration::from_secs(1), 5);
            o.install(Arc::new(FakeBackend {
                lyrics: self.lyrics.clone(),
                covers: self.covers.clone(),
                asked: self.asked.clone(),
            }));
            o
        }
    }

    impl OnlineBackend for FakeBackend {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn lyric<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Value, String>> {
            let hit = self.lyrics.iter().find(|(k, _)| k == id).cloned();
            self.asked.lock().unwrap().push(format!("lyric:{id}"));
            Box::pin(async move {
                match hit {
                    Some((_, text)) => Ok(json!({ "lyric": text })),
                    None => Err("没有歌词".to_string()),
                }
            })
        }
        fn cover<'a>(&'a self, id: &'a str, _size: i64) -> BoxFuture<'a, Result<Vec<u8>, String>> {
            let hit = self.covers.iter().find(|(k, _)| k == id).cloned();
            self.asked.lock().unwrap().push(format!("cover:{id}"));
            Box::pin(async move {
                match hit {
                    Some((_, bytes)) => Ok(bytes),
                    None => Err("没有封面".to_string()),
                }
            })
        }
        fn call<'a>(&'a self, _op: &'a str, _req: &'a Value) -> BackendFuture<'a> {
            Box::pin(async { Err(NOT_CONFIGURED.to_string()) })
        }
    }

    const LYRIC: &str = "[00:00.00]晴天 - 周杰伦\n[00:30.00]故事的小黄花\n[01:00.00]从出生那年就飘着";

    #[test]
    fn folder_cover_detection_is_case_insensitive() {
        let dir = temp_dir("folder-cover");
        assert!(existing_folder_cover(&dir).is_none());
        std::fs::write(dir.join("Folder.JPG"), b"x").unwrap();
        let got = existing_folder_cover(&dir).expect("认得 Folder.JPG");
        assert_eq!(got.file_name().unwrap().to_string_lossy(), "Folder.JPG");
        // 普通音频 / 歌词不算封面。
        let dir2 = temp_dir("folder-cover-none");
        std::fs::write(dir2.join("cover.lrc"), b"x").unwrap();
        std::fs::write(dir2.join("song.flac"), b"x").unwrap();
        std::fs::write(dir2.join("readme.txt"), b"x").unwrap();
        assert!(existing_folder_cover(&dir2).is_none());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn lrc_exists_is_case_insensitive_and_stem_scoped() {
        let dir = temp_dir("lrc-exists");
        let audio = dir.join("Song.flac");
        std::fs::write(&audio, b"fake").unwrap();
        assert!(!lrc_exists_for(&audio));
        // 别的歌的 .lrc 不算。
        std::fs::write(dir.join("Other.lrc"), "x").unwrap();
        assert!(!lrc_exists_for(&audio));
        std::fs::write(dir.join("song.LRC"), "x").unwrap();
        assert!(lrc_exists_for(&audio));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_ext_rejects_non_images() {
        assert_eq!(image_ext(&jpeg_bytes()), Some("jpg"));
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
        png.extend_from_slice(&[1, 2, 3]);
        assert_eq!(image_ext(&png), Some("png"));
        assert_eq!(image_ext(b"<html>not an image at all</html>"), None);
        assert_eq!(image_ext(b"short"), None);
    }

    #[tokio::test]
    async fn lyric_and_cover_are_written_beside_audio() {
        let dir = temp_dir("write");
        let audio = dir.join("晴天.flac");
        std::fs::write(&audio, b"fake audio").unwrap();
        let covers = cover_store(&dir.join("covers-db"));
        let back = FakeBackend {
            lyrics: vec![("wy:晴天|周杰伦".to_string(), LYRIC.to_string())],
            covers: vec![("wy:晴天|周杰伦".to_string(), jpeg_bytes())],
            asked: Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let online = back.online();
        let side = save_download_sidecars(
            &online,
            &covers,
            "wy",
            "186016",
            audio.to_str().unwrap(),
            "晴天",
            "周杰伦",
        )
        .await;

        let lrc = dir.join("晴天.lrc");
        assert_eq!(std::fs::read_to_string(&lrc).unwrap(), LYRIC);
        assert_eq!(side.lyric_path, lrc.to_string_lossy());
        let cover_file = dir.join("晴天.jpg");
        assert_eq!(std::fs::read(&cover_file).unwrap(), jpeg_bytes());
        assert_eq!(side.cover_file, cover_file.to_string_lossy());
        assert!(!dir.join("cover.jpg").exists(), "不再写文件夹级 cover.jpg");
        assert!(!side.cover_key.is_empty());
        let store = covers.read().unwrap().clone();
        assert_eq!(store.read(&side.cover_key).as_deref(), Some(jpeg_bytes().as_slice()));
        // 音频本身没被动过。
        assert_eq!(std::fs::read(&audio).unwrap(), b"fake audio");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn existing_lyric_and_folder_cover_are_not_overwritten() {
        let dir = temp_dir("keep");
        let audio = dir.join("Song.mp3");
        std::fs::write(&audio, b"fake audio").unwrap();
        std::fs::write(dir.join("song.LRC"), "旧歌词（别覆盖）").unwrap();
        std::fs::write(dir.join("folder.jpg"), "旧封面（别覆盖）").unwrap();
        let covers = cover_store(&dir.join("covers-db"));
        let back = FakeBackend {
            lyrics: vec![("wy:歌|手".to_string(), LYRIC.to_string())],
            covers: vec![("wy:歌|手".to_string(), jpeg_bytes())],
            asked: Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let online = back.online();
        let side = save_download_sidecars(
            &online,
            &covers,
            "wy",
            "9",
            audio.to_str().unwrap(),
            "歌",
            "手",
        )
        .await;

        // 歌词：已有同名（大小写不敏感）就不写、不覆盖。
        assert_eq!(side.lyric_path, "");
        assert_eq!(
            std::fs::read_to_string(dir.join("song.LRC")).unwrap(),
            "旧歌词（别覆盖）"
        );
        let lrc_count = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .to_lowercase()
                    .ends_with(".lrc")
            })
            .count();
        assert_eq!(lrc_count, 1, "不该多出第二份歌词");
        // 封面：文件夹已有 folder.jpg → 不写 cover.jpg；但字节照样入库拿 key 供下载记录显示。
        assert_eq!(side.cover_file, "");
        assert!(!dir.join("cover.jpg").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("folder.jpg")).unwrap(),
            "旧封面（别覆盖）"
        );
        assert!(!side.cover_key.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn lyric_falls_back_to_name_then_default_source() {
        // 1) 自己的源按名字查不到 → 用 id 再试也失败 → 退默认源（wy）按名字命中。
        let dir = temp_dir("fallback");
        let audio = dir.join("track.mp3");
        std::fs::write(&audio, b"fake").unwrap();
        let covers = cover_store(&dir.join("covers-db"));
        let back = FakeBackend {
            lyrics: vec![("wy:同花顺|某某".to_string(), LYRIC.to_string())],
            covers: vec![],
            asked: Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let online = back.online();
        let side = save_download_sidecars(
            &online,
            &covers,
            "kg",
            "42",
            audio.to_str().unwrap(),
            "同花顺",
            "某某",
        )
        .await;
        assert_eq!(side.lyric_path, dir.join("track.lrc").to_string_lossy());
        assert_eq!(
            std::fs::read_to_string(dir.join("track.lrc")).unwrap(),
            LYRIC
        );
        let asked = back.asked.lock().unwrap().clone();
                        let lyrics: Vec<String> = asked
                            .into_iter()
                            .filter(|a| a.starts_with("lyric:"))
                            .collect();
                        assert_eq!(
                            lyrics,
                            vec![
                                "lyric:kg:同花顺|某某".to_string(),
                                "lyric:kg:42".to_string(),
                                "lyric:wy:同花顺|某某".to_string(),
                            ],
                            "先按名字（自己的源）→ 再按 id（自己的源）→ 最后退默认源"
                        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn failures_leave_no_files_and_do_not_panic() {
        let dir = temp_dir("fail");
        let audio = dir.join("x.flac");
        std::fs::write(&audio, b"fake").unwrap();
        let covers = cover_store(&dir.join("covers-db"));
        // 后端什么都没：全空。
        let online = FakeBackend::new().online();
        let side = save_download_sidecars(
            &online,
            &covers,
            "wy",
            "1",
            audio.to_str().unwrap(),
            "",
            "",
        )
        .await;
        assert_eq!(side, DownloadSidecars::default());
        assert!(!dir.join("x.lrc").exists());

        // 后台返回的不是图片（错误页）→ 不落封面文件、不入库。
        let junk = b"<html>403 forbidden</html>".to_vec();
        let mut junk_big = junk.clone();
        junk_big.extend(std::iter::repeat(b' ').take(2048));
        let back = FakeBackend {
            lyrics: vec![("wy:1".to_string(), "<html>error</html>".to_string())],
            covers: vec![("wy:1".to_string(), junk_big)],
            asked: Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let side = save_download_sidecars(
            &back.online(),
            &covers,
            "wy",
            "1",
            audio.to_str().unwrap(),
            "",
            "",
        )
        .await;
        assert_eq!(side, DownloadSidecars::default());
        assert!(!dir.join("cover.jpg").exists());
        assert!(existing_folder_cover(&dir).is_none());

        // 音频不存在 / 路径为空：直接空结果，不发请求。
        let side = save_download_sidecars(&online, &covers, "wy", "1", "", "歌", "手").await;
        assert_eq!(side, DownloadSidecars::default());
        let side = save_download_sidecars(
            &online,
            &covers,
            "wy",
            "1",
            dir.join("missing.flac").to_str().unwrap(),
            "歌",
            "手",
        )
        .await;
        assert_eq!(side, DownloadSidecars::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_sidecars_only_fills_empty_fields() {
        let dir = temp_dir("apply");
        let db = Db::open(&dir).unwrap();
        let audio = dir.join("a.flac");
        let path = audio.to_string_lossy().to_string();
        db.upsert_track(Track {
            id: "t1".into(),
            path: path.clone(),
            ..Default::default()
        });
        let side = DownloadSidecars {
            cover_key: "k-new".into(),
            lyric_path: "/m/a.lrc".into(),
            cover_file: String::new(),
        };
        assert!(apply_sidecars_to_track(&db, &path, &side));
        let t = db.track("t1").unwrap();
        assert_eq!(t.cover_key, "k-new");
        assert!(t.has_cover);
        assert_eq!(t.lyric_path, "/m/a.lrc");

        // 已有封面 / 歌词路径的老曲目不覆盖。
        db.upsert_track(Track {
            id: "t2".into(),
            path: dir.join("b.flac").to_string_lossy().to_string(),
            cover_key: "k-old".into(),
            lyric_path: "/m/old.lrc".into(),
            ..Default::default()
        });
        let side2 = DownloadSidecars {
            cover_key: "k-new".into(),
            lyric_path: "/m/new.lrc".into(),
            cover_file: String::new(),
        };
        assert!(!apply_sidecars_to_track(
            &db,
            &dir.join("b.flac").to_string_lossy().to_string(),
            &side2
        ));
        let t2 = db.track("t2").unwrap();
        assert_eq!(t2.cover_key, "k-old");
        assert_eq!(t2.lyric_path, "/m/old.lrc");

        // 路径不在库里：不 panic，返回 false。
        assert!(!apply_sidecars_to_track(&db, "/nope/x.flac", &side));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn seed_online_db(dir: &Path) -> (Arc<Db>, String) {
        let db = Arc::new(Db::open(dir).unwrap());
        db.upsert_track(Track {
            id: "onvirt".into(),
            title: "晴天".into(),
            artist: "周杰伦".into(),
            online_source: "wy".into(),
            online_id: "186016".into(),
            online_cover: "http://p1.music.126.net/abc.jpg?param=300y300".into(),
            ..Default::default()
        });
        (db, "onvirt".to_string())
    }

    #[test]
    fn reserve_cover_resolves_from_local_cover_key_or_virtual_track() {
        let dir = temp_dir("resolve");
        let db = Db::open(&dir).unwrap();
        db.upsert_track(Track {
            id: "virt".into(),
            online_source: "wy".into(),
            online_id: "42".into(),
            online_cover: "http://p1.music.126.net/a.jpg".into(),
            ..Default::default()
        });
        // 1) 只有虚拟曲目 → 源站封面走同源代理（且做过转义）。
        let got = resolve_download_cover(&db, "wy", "42", "");
        assert_eq!(
            got,
            "/api/proxy/image?url=http%3A%2F%2Fp1.music.126.net%2Fa.jpg"
        );
        // 2) 本地曲目已入库且挂了 cover_key（有在线→本地映射）→ 封面库地址优先。
        let path = dir.join("晴天.flac").to_string_lossy().to_string();
        db.upsert_track(Track {
            id: "local1".into(),
            path: path.clone(),
            cover_key: "v3abc".into(),
            has_cover: true,
            ..Default::default()
        });
        db.set_online_ref("wy", "42", &path);
        assert_eq!(
            resolve_download_cover(&db, "wy", "42", &path),
            "/api/cover/v3abc"
        );
        // 3) 映射丢了：落地路径仍能命中本地曲目。
        assert_eq!(
            resolve_download_cover(&db, "wy", "999", &path),
            "/api/cover/v3abc"
        );
        // 4) 本地曲目没 cover_key 但有 online_cover → 代理地址。
        let path2 = dir.join("b.flac").to_string_lossy().to_string();
        db.upsert_track(Track {
            id: "local2".into(),
            path: path2.clone(),
            online_cover: "http://p1.music.126.net/b.jpg".into(),
            ..Default::default()
        });
        assert_eq!(
            resolve_download_cover(&db, "wy", "7", &path2),
            "/api/proxy/image?url=http%3A%2F%2Fp1.music.126.net%2Fb.jpg"
        );
        // 5) 什么都没命中 → 空。
        assert_eq!(resolve_download_cover(&db, "wy", "404", "/nope/x.flac"), "");
        assert_eq!(resolve_download_cover(&db, "", "", ""), "");
        // 6) 记了 cover 的记录直接用存的值。
        let rec = Download {
            id: "42".into(),
            source: "wy".into(),
            cover: "/api/cover/stored".into(),
            ..Default::default()
        };
        let tracks = db.tracks();
        assert_eq!(download_cover_for(&db, &tracks, &rec), "/api/cover/stored");
        let empty = Download {
            id: "42".into(),
            source: "wy".into(),
            ..Default::default()
        };
                        // 记录没存 cover 且没落地路径：靠在线→本地映射找到本地曲目的 cover_key，
                        // 比虚拟曲目的源站封面更稳（同源、可离线）。
                        assert_eq!(
                            download_cover_for(&db, &tracks, &empty),
                            "/api/cover/v3abc"
                        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backfill_download_covers_fills_old_records_once() {
        let dir = temp_dir("backfill");
        let (db, _) = seed_online_db(&dir);
        let old = Download {
            id: "186016".into(),
            source: "wy".into(),
            user: "alice".into(),
            ok: true,
            ..Default::default()
        };
        let kept = Download {
            id: "kept".into(),
            source: "wy".into(),
            cover: "/api/cover/manual".into(),
            ..Default::default()
        };
        let unknown = Download {
            id: "999".into(),
            source: "wy".into(),
            ..Default::default()
        };
        {
            let mut g = db.write();
            g.data.downloads = vec![old, kept, unknown];
        }
        assert_eq!(backfill_download_covers(&db), 1);
        let recs = db.read().data.downloads.clone();
        assert!(recs[0].cover.starts_with("/api/proxy/image?url="));
        assert_eq!(recs[1].cover, "/api/cover/manual");
        assert_eq!(recs[2].cover, "");
        // 幂等：第二次没有可补的。
        assert_eq!(backfill_download_covers(&db), 0);
        // 落盘了：重新打开还在。
        drop(db);
        let reopened = Db::open(&dir).unwrap();
        assert!(reopened.read().data.downloads[0].cover.starts_with("/api/proxy/image?url="));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_list_backfills_cover_and_keeps_single_json_field() {
        let dir = temp_dir("list");
        let (db, _) = seed_online_db(&dir);
        let dl = super::super::sharing::Downloads::new(db.clone());
        // 旧记录：cover 为空。
        dl.record(Download {
            id: "186016".into(),
            source: "wy".into(),
            user: "alice".into(),
            ok: true,
            at: 10,
            ..Default::default()
        });
        let page = dl.list_for("alice", false, 50, 0);
        assert_eq!(page.items.len(), 1);
        let want = "/api/proxy/image?url=http%3A%2F%2Fp1.music.126.net%2Fabc.jpg%3Fparam%3D300y300";
        assert_eq!(page.items[0].cover, want);
        // flatten + 同名 cover：JSON 里只能有一个 `cover` 键，值是解析后的地址。
        let v = serde_json::to_value(&page.items[0]).unwrap();
        let obj = v.as_object().unwrap();
        assert_eq!(obj.get("cover").and_then(Value::as_str), Some(want));
        assert_eq!(
            obj.keys().filter(|k| k.as_str() == "cover").count(),
            1,
            "Download 自带的空 cover 必须被跳过，否则出现重复键"
        );
        // 新记录（下载收尾已写入封面地址）：原样返回，不被库里的旧值顶掉。
        dl.record(Download {
            id: "186016".into(),
            source: "wy".into(),
            user: "alice".into(),
            ok: true,
            at: 20,
            cover: "/api/cover/v3stored".into(),
            ..Default::default()
        });
        let page = dl.list_for("alice", false, 50, 0);
        assert_eq!(page.items[0].cover, "/api/cover/v3stored");
        let v = serde_json::to_value(&page.items[0]).unwrap();
        assert_eq!(
            v.get("cover").and_then(Value::as_str),
            Some("/api/cover/v3stored")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_track_sidecars_cleans_lrc_cover_and_tag_backups_only() {
        let dir = temp_dir("cleanup");
        let audio = dir.join("晴天.flac");
        std::fs::write(&audio, b"audio").unwrap();
        std::fs::write(dir.join("晴天.lrc"), "lyric").unwrap();
        std::fs::write(dir.join("晴天.JPG"), "cover").unwrap();
        std::fs::write(dir.join("晴天.flac.bak-1797947361"), "bak").unwrap();
        // 别的歌、文件夹封面、无关文件都不能动。
        std::fs::write(dir.join("另一首.flac"), "other audio").unwrap();
        std::fs::write(dir.join("另一首.lrc"), "other lyric").unwrap();
        std::fs::write(dir.join("另一首.jpg"), "other cover").unwrap();
        std::fs::write(dir.join("cover.jpg"), "folder cover").unwrap();
        std::fs::write(dir.join("readme.txt"), "keep").unwrap();

        assert_eq!(remove_track_sidecars(audio.to_str().unwrap()), 3);
        assert!(audio.is_file(), "音频本体由调用方删，helper 不碰");
        assert!(!dir.join("晴天.lrc").exists());
        assert!(!dir.join("晴天.JPG").exists());
        assert!(!dir.join("晴天.flac.bak-1797947361").exists());
        assert!(dir.join("另一首.flac").is_file());
        assert!(dir.join("另一首.lrc").is_file());
        assert!(dir.join("另一首.jpg").is_file());
        assert!(dir.join("cover.jpg").is_file());
        assert!(dir.join("readme.txt").is_file());
        // 幂等：再清一次是 0。
        assert_eq!(remove_track_sidecars(audio.to_str().unwrap()), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

}
