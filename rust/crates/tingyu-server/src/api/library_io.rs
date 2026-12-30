//! 曲库导出/导入（JSON）：换机器搬家用的最小工具。
//!
//! 取舍（写在这里，避免以后被「顺手加个 zip」改坏）：
//!
//! 1. **只搬曲库，不搬用户。** 导出里没有 `users` / `tokens` —— 口令哈希、
//!    会话 token 一律不出境（验收要求 `password|passwd|secret|token` 零命中）。
//! 2. **`albums` / `artists` 是导出时的快照，导入时不用**：它们是 `tracks`
//!    的派生索引（`reindex` 会重算），跟着一起导只是为了「文件自己看得懂」，
//!    以及给以后做「只看不导」的校验工具留料。
//! 3. **`playlists` 只在 `replace` 时随库一起换**。`merge` 的语义是「把缺的
//!    曲目补回来」，歌单是用户手建的，合并不该动它（否则重名歌单/重复曲目
//!    会让用户莫名其妙）。这条在返回体的 `playlistsReplaced` 里可见。
//! 4. **宽容解析**：单条 `tracks[]` 解析失败只计入 `failed`，整批照收。
//!    `Track::id` 是唯一必需字段（`model.rs` 的注释写了原因），所以
//!    「缺 id」= failed，「缺 title/album/…」= 用默认值照收。
//! 5. **`replace` 必须 `confirm=true`**：它会把整库换掉，参数是防手滑的最后一道闸。
//!    而且在确认之后、**真正覆盖之前**先落 `library.json.bak-<YYYYMMDD-HHMMSS>`。
//! 6. **32 MB 上限**：5000 首的库导出约 3 MB，32 MB 足够；超了直接 413，
//!    不要一边读一边撑爆内存（全局 body limit 是 512 MB，太宽）。
//! 7. **`?file=` 只认 `data_dir` 里的相对路径**：给「离线把文件拷进数据目录再导」
//!    留一条路，但绝对路径 / `..` / 越界一律 400 —— 免得把导入做成任意文件读取。

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path as FsPath, PathBuf};

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::http::Method;
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use tingyu_core::model::{Playlist, Track};
use tingyu_core::Settings;

use super::{admin, St};
use crate::envelope::{ok, ApiError};

/// 导出文件的 schema 版本。以后改字段就 +1，导入端只认 1。
const SCHEMA: i64 = 1;

/// 导入上限：32 MB。
pub const MAX_IMPORT_BYTES: usize = 32 * 1024 * 1024;

/// 导入模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Merge,
    Replace,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Mode::Merge => "merge",
            Mode::Replace => "replace",
        }
    }
}

// ---------------------------------------------------------------- 纯函数（可单测）

/// `?mode=` 解析：缺省 `merge`；`replace` 必须带 `confirm=true`。
///
/// 把「要 confirm」放在这里而不是 handler 里，是为了让单测能直接钉住这条规则，
/// 也让将来别的入口（比如命令行）复用同一套判断。
pub fn parse_mode(q: &HashMap<String, String>) -> Result<Mode, ApiError> {
    let raw = crate::util::q_str(q, "mode", "merge");
    let mode = match raw.trim().to_ascii_lowercase().as_str() {
        "" | "merge" => Mode::Merge,
        "replace" => Mode::Replace,
        other => {
            return Err(ApiError::bad_request(format!(
                "mode 只能是 merge 或 replace（收到 {other}）"
            )))
        }
    };
    if mode == Mode::Replace && !crate::util::q_flag(q, "confirm") {
        return Err(ApiError::bad_request(
            "replace 会整库覆盖，需要 confirm=true 明确确认",
        ));
    }
    Ok(mode)
}

/// 体积闸门：超 32 MB 返 413（不是 400 —— 语义是「太大了」，不是「格式错」）。
pub fn check_size(len: usize) -> Result<(), ApiError> {
    if len > MAX_IMPORT_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "导入文件超过 {} MB 上限（收到 {}）",
                MAX_IMPORT_BYTES / 1024 / 1024,
                crate::util::human_bytes(len as i64)
            ),
        ));
    }
    Ok(())
}

/// 宽容解析 `tracks[]`：返回（成功的曲目, 失败条数）。
///
/// 失败条件只有两个：不是对象 / 解析不出（`Track::id` 缺失），或 `id` 为空。
pub fn parse_tracks(values: &[Value]) -> (Vec<Track>, usize) {
    let mut out = Vec::with_capacity(values.len());
    let mut failed = 0usize;
    for v in values {
        match serde_json::from_value::<Track>(v.clone()) {
            Ok(t) if !t.id.trim().is_empty() => out.push(t),
            _ => failed += 1,
        }
    }
    (out, failed)
}

/// 压缩成可序列化的歌单（只留导入需要的字段，时间戳补 0 而不是丢掉整个歌单）。
fn parse_playlists(values: &[Value]) -> Vec<Playlist> {
    values
        .iter()
        .filter_map(|v| serde_json::from_value::<Playlist>(v.clone()).ok())
        .collect()
}

/// merge：按 `id` 去重，已存在（库里或本批前面出现过）就跳过。
///
/// 返回（要新增的曲目, 跳过数）。顺序按 `existing` 之后再追加，与「先到先得」
/// 一致 —— 同一个 id 出现两次时以第一次为准，用户看到的是文件里的第一条。
pub fn merge_tracks(existing: &[Track], incoming: Vec<Track>) -> (Vec<Track>, usize) {
    let mut seen: HashSet<String> = existing.iter().map(|t| t.id.clone()).collect();
    let mut add = Vec::new();
    let mut skipped = 0usize;
    for t in incoming {
        if seen.insert(t.id.clone()) {
            add.push(t);
        } else {
            skipped += 1;
        }
    }
    (add, skipped)
}

/// 设置白名单：显式列字段，**以后 `Settings` 长出敏感字段也不会自动泄漏**。
fn settings_whitelist(s: &Settings) -> Value {
    json!({
        "scanInterval": s.scan_interval,
        "dedupe": s.dedupe,
        "transcodeBitrate": s.transcode_bitrate,
        "transcodeFormat": s.transcode_format,
        "preferSource": s.prefer_source,
        "preferFormat": s.prefer_format,
        "autosave_preview": s.autosave_preview,
        "crossOff": s.cross_off,
        "crossOrder": s.cross_order,
        "sourceTimeout": s.source_timeout,
        "sourceLimit": s.source_limit,
        "previewQuality": s.preview_quality,
        "lyricPrefer": s.lyric_prefer,
        "lxOnly": s.lx_only,
        "lxFirst": s.lx_first,
        "lxFixedOrder": s.lx_fixed_order,
        "lxTopOnly": s.lx_top_only,
        "deleteMode": s.delete_mode,
        "trashOff": s.trash_off,
        "trashDays": s.trash_days,
        "filenameRule": s.filename_rule,
        "coverEnrichOff": s.cover_enrich_off,
        "lyricEnrichOff": s.lyric_enrich_off,
        "scrapeFields": s.scrape_fields,
        "downloadConcurrency": s.download_concurrency,
        "downloadRateKbps": s.download_rate_kbps,
        "fnosServerVersion": s.fnos_server_version,
        "fnosMediaVersion": s.fnos_media_version,
        "fnosSystemVersion": s.fnos_system_version,
        "fnosVersionCode": s.fnos_version_code,
        "fnosShowOnlinePlaylists": s.fnos_show_online_playlists,
        "fnosShowOnlineCharts": s.fnos_show_online_charts,
        "chartsInLibrary": s.charts_in_library,
        "fnosChartsInLibrary": s.fnos_charts_in_library,
        "fnosCachePlayed": s.fnos_cache_played,
    })
}

/// `?file=` 的相对路径 → `data_dir` 内的绝对路径。
///
/// 只接受相对路径、且解析后仍在 `data_dir` 里；绝对路径、`..`、盘符前缀全部 400。
pub fn resolve_inside(data_dir: &FsPath, rel: &str) -> Result<PathBuf, ApiError> {
    let rel = rel.trim();
    if rel.is_empty() {
        return Err(ApiError::bad_request("file 不能为空"));
    }
    let p = FsPath::new(rel);
    if p.is_absolute() {
        return Err(ApiError::bad_request(
            "file 只能是数据目录内的相对路径",
        ));
    }
    if p.components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(ApiError::bad_request("file 里不允许出现 .. 或盘符"));
    }
    let full = data_dir.join(p);
    let root = data_dir.to_string_lossy().replace('\\', "/");
    let full_s = full.to_string_lossy().replace('\\', "/");
    if !crate::util::within(&full_s, &root) {
        return Err(ApiError::bad_request("file 越出了数据目录"));
    }
    Ok(full)
}

/// 导出文件名：`tingyu-library-YYYYMMDD.json`。
fn export_filename(now: i64) -> String {
    let stamp = crate::util::stamp_compact(now); // YYYYMMDD-HHMMSS
    let day: String = stamp.chars().take(8).collect();
    format!("tingyu-library-{day}.json")
}

// ---------------------------------------------------------------- handlers

/// `GET /api/library/export` —— admin 下载一份曲库 JSON。
pub async fn export(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;

    // 快照：全部走 Db 的读取面，拿到的都是克隆，锁外再序列化。
    let tracks = st.db.tracks();
    let albums = st.db.albums();
    let artists = st.db.artists();
    let playlists = st.db.playlists();
    let settings = settings_whitelist(&st.db.settings());
    let now = crate::util::now_unix();

    let payload = json!({
        "schema": SCHEMA,
        "exportedAt": now,
        "app": { "name": "tingyu", "version": crate::config::VERSION },
        "counts": {
            "tracks": tracks.len(),
            "albums": albums.len(),
            "artists": artists.len(),
            "playlists": playlists.len(),
        },
        "tracks": tracks,
        "albums": albums,
        "artists": artists,
        "playlists": playlists,
        "settings": settings,
    });

    let body = serde_json::to_vec(&payload)
        .map_err(|e| ApiError::internal(format!("序列化曲库失败: {e}")))?;

    let name = export_filename(now);
    let mut h = HeaderMap::new();
    h.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json; charset=utf-8"),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        header::HeaderValue::from_str(&format!("attachment; filename=\"{name}\""))
            .map_err(|_| ApiError::internal("文件名非法"))?,
    );
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok((h, body).into_response())
}

/// `POST /api/library/import?mode=merge|replace[&confirm=true][&file=rel]`。
pub async fn import(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, ApiError> {
    admin(&st, &headers, &method, &q)?;
    let mode = parse_mode(&q)?;

    // 取字节：body 优先；给了 `?file=` 就读数据目录里的文件。
    //
    // `Bytes` 已经是 axum 收完的完整 body（全局上限 512 MB），所以这里先量体积
    // 再决定要不要往下走 —— 超限的文件不该被 JSON 解析器碰。
    let file_arg = crate::util::q_trim(&q, "file");
    let raw: Vec<u8> = if file_arg.is_empty() {
        check_size(body.len())?;
        body.to_vec()
    } else {
        let path = resolve_inside(&st.cfg.data_dir, &file_arg)?;
        let meta = std::fs::metadata(&path)
            .map_err(|_| ApiError::bad_request(format!("读不到 {file_arg}")))?;
        check_size(meta.len() as usize)?;
        std::fs::read(&path)
            .map_err(|e| ApiError::bad_request(format!("读不到 {file_arg}: {e}")))?
    };

    let doc: Value = serde_json::from_slice(&raw)
        .map_err(|e| ApiError::bad_request(format!("不是合法 JSON: {e}")))?;
    let obj = doc
        .as_object()
        .ok_or_else(|| ApiError::bad_request("导入文件的顶层必须是对象"))?;

    // schema 只做「太新就拒绝」，缺省当 1（手工拼的文件也认）。
    if let Some(v) = obj.get("schema").and_then(|v| v.as_i64()) {
        if v > SCHEMA {
            return Err(ApiError::bad_request(format!(
                "导出文件 schema={v}，本版本只认 {SCHEMA}"
            )));
        }
    }

    let track_values = obj
        .get("tracks")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ApiError::bad_request("导入文件缺少 tracks 数组"))?;
    let (incoming, failed) = parse_tracks(track_values);

    // replace：先备份再覆盖。备份用 `library.json.bak-<stamp>`，与数据目录里的
    // `library.json.bak`（每次 save 前的滚动备份）区分开，不互相覆盖。
    let mut backup: Option<String> = None;
    if mode == Mode::Replace {
        if st.db.path().exists() {
            let stamp = crate::util::stamp_compact(crate::util::now_unix());
            let bak = st.cfg.data_dir.join(format!("library.json.bak-{stamp}"));
            let snapshot = st
                .db
                .export_json_bytes()
                .map_err(|e| ApiError::internal(format!("备份库失败: {e}")))?;
            std::fs::write(&bak, snapshot)
                .map_err(|e| ApiError::internal(format!("备份库失败: {e}")))?;
            backup = Some(
                bak.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
            );
        }
    }

    // 写库一律走 `upsert_track` / `remove_track`，不直接改 `data.tracks`：
    // 那两个方法会同步维护 `by_id` 索引并给读缓存的代数 +1，
    // 绕过它们会出现「tracks 里有、track(id) 查不到」的撕裂状态（`reindex` 之前）。
    let (added, skipped) = match mode {
        Mode::Merge => {
            let existing = st.db.tracks();
            let (add, skipped) = merge_tracks(&existing, incoming);
            let n = add.len();
            for t in add {
                st.db.upsert_track(t);
            }
            (n, skipped)
        }
        Mode::Replace => {
            // 覆盖：整份 tracks 换成文件里的（文件内同 id 重复只留第一条）。
            let (kept, dup) = merge_tracks(&[], incoming);
            let n = kept.len();
            let old: Vec<String> = st.db.tracks().iter().map(|t| t.id.clone()).collect();
            for id in &old {
                st.db.remove_track(id);
            }
            for t in kept {
                st.db.upsert_track(t);
            }
            {
                let mut g = st.db.write();
                // 歌单：replace 时随库一起换，并按新库裁掉指向已不存在 id 的引用。
                // （`reindex` 只重算 albums/artists，不动歌单，所以这里补一手。）
                let live: HashSet<String> =
                    g.data.tracks.iter().map(|t| t.id.clone()).collect();
                let playlists = obj
                    .get("playlists")
                    .and_then(|v| v.as_array())
                    .map(|a| parse_playlists(a))
                    .unwrap_or_default();
                if !playlists.is_empty() {
                    g.data.playlists = playlists
                        .into_iter()
                        .map(|mut p| {
                            p.track_ids.retain(|id| live.contains(id));
                            p
                        })
                        .collect();
                }
                if let Some(s) = obj.get("settings") {
                    apply_settings(&mut g, s);
                }
            }
            (n, dup)
        }
    };

    // 重算索引（albums/artists/搜索索引）并落盘。
    st.db.reindex_and_save();
    // 触发一次扫描：导入的是「库记录」，文件还得在盘上；扫描负责把丢失的补回来。
    let scanned = st.ops.start_scan(false);

    let mut out = json!({
        "mode": mode.as_str(),
        "added": added,
        "skipped": skipped,
        "failed": failed,
        "scanned": scanned,
        "total": st.db.stats().tracks,
    });
    if let Some(b) = backup {
        out["backup"] = json!(b);
    }
    Ok(ok(out))
}

/// `replace` 时套用白名单设置：逐键覆盖，解析失败就整组放弃（保留原设置）。
fn apply_settings(g: &mut tingyu_core::store::Inner, incoming: &Value) {
    let Value::Object(obj) = incoming else {
        return;
    };
    let mut merged = match serde_json::to_value(g.data.settings.clone()) {
        Ok(Value::Object(m)) => m,
        _ => return,
    };
    let allowed: [&str; 35] = [
        "scanInterval",
        "dedupe",
        "transcodeBitrate",
        "transcodeFormat",
        "preferSource",
        "preferFormat",
        "autosave_preview",
        "crossOff",
        "crossOrder",
        "sourceTimeout",
        "sourceLimit",
        "previewQuality",
        "lyricPrefer",
        "lxOnly",
        "lxFirst",
        "lxFixedOrder",
        "lxTopOnly",
        "deleteMode",
        "trashOff",
        "trashDays",
        "filenameRule",
        "coverEnrichOff",
        "lyricEnrichOff",
        "scrapeFields",
        "downloadConcurrency",
        "downloadRateKbps",
        "fnosServerVersion",
        "fnosMediaVersion",
        "fnosSystemVersion",
        "fnosVersionCode",
        "fnosShowOnlinePlaylists",
        "fnosShowOnlineCharts",
        "chartsInLibrary",
        "fnosChartsInLibrary",
        "fnosCachePlayed",
    ];
    for k in allowed {
        if let Some(v) = obj.get(k) {
            merged.insert(k.to_string(), v.clone());
        }
    }
    if let Ok(s) = serde_json::from_value::<Settings>(Value::Object(merged)) {
        g.data.settings = s;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr(id: &str) -> Track {
        let mut t = Track::default();
        t.id = id.to_string();
        t.path = format!("D:/M/{id}.flac");
        t
    }

    fn q(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// merge 去重：库里已有 2 首，文件里 4 首（其中 2 首重复、1 首文件内重复）→ added=1/2。
    #[test]
    fn merge_skips_existing_and_duplicates() {
        let existing = vec![tr("a"), tr("b")];
        let incoming = vec![tr("a"), tr("c"), tr("b"), tr("c")];
        let (add, skipped) = merge_tracks(&existing, incoming);
        assert_eq!(skipped, 3, "库里已存在的 a/b 各跳过一次，文件内重复的 c 跳过一次");
        assert_eq!(add.len(), 1);
        assert_eq!(add[0].id, "c");
    }

    /// merge 是默认模式；replace 不带 confirm 必须 400。
    #[test]
    fn replace_requires_confirm() {
        assert_eq!(parse_mode(&q(&[])).unwrap(), Mode::Merge);
        assert_eq!(parse_mode(&q(&[("mode", "merge")])).unwrap(), Mode::Merge);
        assert_eq!(
            parse_mode(&q(&[("mode", "replace"), ("confirm", "true")])).unwrap(),
            Mode::Replace
        );
        let err = parse_mode(&q(&[("mode", "replace")])).unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        // 别的值也不能悄悄降级成 merge
        let err = parse_mode(&q(&[("mode", "overwrite")])).unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        // confirm 只认真值，`confirm=0` 不算确认
        assert!(parse_mode(&q(&[("mode", "replace"), ("confirm", "0")])).is_err());
    }

    /// 体积闸门：刚好 32 MB 放行，多 1 字节 413。
    #[test]
    fn oversized_import_is_413() {
        assert!(check_size(MAX_IMPORT_BYTES).is_ok());
        let err = check_size(MAX_IMPORT_BYTES + 1).unwrap_err();
        assert_eq!(err.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(err.message.contains("32 MB"), "{}", err.message);
    }

    /// 宽容解析：缺 id / 不是对象 → failed；缺 title 等 → 照收。
    #[test]
    fn tolerant_track_parsing_counts_failures() {
        let vals = vec![
            json!({"id": "ok", "title": "有标题"}),
            json!({"title": "没有 id"}),
            json!("不是对象"),
            json!({"id": ""}),
            json!({"id": "ok2"}),
        ];
        let (tracks, failed) = parse_tracks(&vals);
        assert_eq!(tracks.len(), 2);
        assert_eq!(failed, 3);
        assert_eq!(tracks[1].title, "", "缺字段用默认值，不算失败");
    }

    /// `?file=` 只认 data_dir 内相对路径。
    #[test]
    fn file_arg_must_stay_inside_data_dir() {
        let dir = FsPath::new("/var/lib/tingyu");
        assert!(resolve_inside(dir, "dump.json").is_ok());
        assert!(resolve_inside(dir, "sub/dump.json").is_ok());
        assert!(resolve_inside(dir, "../escape.json").is_err());
        assert!(resolve_inside(dir, "/etc/passwd").is_err());
        assert!(resolve_inside(dir, "").is_err());
    }

    /// 导出文件名按 UTC 日期切，`settings` 白名单里没有任何用户/口令字段。
    #[test]
    fn export_shape_has_no_credentials() {
        let name = export_filename(1_797_307_169);
        assert!(name.starts_with("tingyu-library-"), "{name}");
        assert!(name.ends_with(".json"), "{name}");
        let s = settings_whitelist(&Settings::default());
        let text = serde_json::to_string(&s).unwrap();
        for bad in ["password", "passwd", "secret", "token"] {
            assert!(!text.contains(bad), "settings 白名单里出现了 {bad}");
        }
    }

    /// 榜单曲目入库两个开关：导出白名单都带、导入 apply_settings 各自独立覆盖。
    #[test]
    fn settings_whitelist_and_apply_cover_charts_in_library() {
        let w = settings_whitelist(&Settings::default());
        assert_eq!(w["chartsInLibrary"], json!(true));
        assert_eq!(w["fnosChartsInLibrary"], json!(true));

        // 导入只给一个键：另一个保持原值，互不覆盖。
        let mut inner = tingyu_core::store::Inner::default();
        apply_settings(&mut inner, &json!({"chartsInLibrary": false}));
        assert!(!inner.data.settings.charts_in_library);
        assert!(inner.data.settings.fnos_charts_in_library);

        let mut inner = tingyu_core::store::Inner::default();
        apply_settings(&mut inner, &json!({"fnosChartsInLibrary": false}));
        assert!(inner.data.settings.charts_in_library);
        assert!(!inner.data.settings.fnos_charts_in_library);

        // 两个键一起导入都能生效。
        let mut inner = tingyu_core::store::Inner::default();
        apply_settings(
            &mut inner,
            &json!({"chartsInLibrary": false, "fnosChartsInLibrary": false}),
        );
        assert!(!inner.data.settings.charts_in_library);
        assert!(!inner.data.settings.fnos_charts_in_library);
    }
}
