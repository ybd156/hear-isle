//! 内容进出：上传、分享链接、回收站、备份、下载记录。
//!
//! 这四件事都碰「文件系统 + 索引」两侧，所以放在一个服务里，由它保证
//! 「先落盘、再入库、失败回滚」的顺序。上传的 multipart 解析是手写的：
//! 离线依赖里没有 multer，而 axum 的 multipart feature 会把它拉进来。

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tingyu_core::{Db, Download, Track};


// ── multipart ─────────────────────────────────────────────────────────────

/// 一个表单分片。
#[derive(Debug, Clone, Default)]
pub struct FormPart {
    pub name: String,
    pub filename: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// 从 `Content-Type` 里取 boundary。
fn boundary_of(content_type: &str) -> Option<String> {
    for kv in content_type.split(';') {
        let kv = kv.trim();
        if let Some(v) = kv.strip_prefix("boundary=") {
            let v = v.trim().trim_matches('"');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// 解析 multipart/form-data。解析失败返回空表（调用方按「没有字段」处理）。
pub fn parse_multipart(content_type: &str, body: &[u8]) -> Vec<FormPart> {
    let Some(boundary) = boundary_of(content_type) else {
        return Vec::new();
    };
    let delim = format!("--{boundary}").into_bytes();
    let needle = format!("\r\n--{boundary}").into_bytes();
    let mut parts: Vec<FormPart> = Vec::new();
    // 第一个分隔符（可能在 `\r\n` 之后，也可能在 0 偏移）
    let mut cur = usize::MAX;
    let mut i = 0usize;
    while i + delim.len() <= body.len() {
        if &body[i..i + delim.len()] == delim.as_slice() {
            cur = i;
            break;
        }
        i += 1;
    }
    if cur == usize::MAX {
        return parts;
    }
    loop {
        let mut p = cur + delim.len();
        // 终止分隔符 `--boundary--`
        if p + 2 <= body.len() && &body[p..p + 2] == b"--" {
            break;
        }
        while p < body.len() && body[p] != b'\n' {
            p += 1;
        }
        if p >= body.len() {
            break;
        }
        p += 1;
        // 头块结束于空行：`\r\n\r\n` 或 `\n\n`
        let mut sep: Option<(usize, usize)> = None;
        let mut q = p;
        while q + 1 < body.len() {
            if q + 3 < body.len() && &body[q..q + 4] == b"\r\n\r\n" {
                sep = Some((q, q + 4));
                break;
            }
            if &body[q..q + 2] == b"\n\n" {
                sep = Some((q, q + 2));
                break;
            }
            q += 1;
        }
        let Some((head_end, data_start)) = sep else {
            break;
        };
        let head = String::from_utf8_lossy(&body[p..head_end]).to_string();
        // 数据结束于下一个 `\r\n--boundary`
        let mut end = body.len();
        let mut j = data_start;
        while j + needle.len() <= body.len() {
            if &body[j..j + needle.len()] == needle.as_slice() {
                end = j;
                break;
            }
            j += 1;
        }
        let mut part = FormPart {
            data: body[data_start..end].to_vec(),
            ..Default::default()
        };
        for raw in head.split('\n') {
            let line = raw.trim_end_matches('\r').trim();
            if line.is_empty() {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("content-disposition:") {
                let rest = &line["content-disposition:".len()..];
                for kv in rest.split(';') {
                    let kv = kv.trim();
                    let kl = kv.to_ascii_lowercase();
                    for key in ["name=", "filename="] {
                        if let Some(prefix) = kl.strip_prefix(key) {
                            let val = &kv[kv.len() - prefix.len()..];
                            let val = val.trim().trim_matches('"').to_string();
                            if key == "name=" {
                                part.name = val;
                            } else {
                                part.filename = val;
                            }
                            break;
                        }
                    }
                }
            } else if let Some(v) = lower.strip_prefix("content-type:") {
                let val = &line[line.len() - v.len()..];
                part.content_type = val.trim().to_string();
            }
        }
        if !part.name.is_empty() || !part.filename.is_empty() {
            parts.push(part);
        }
        if end >= body.len() {
            break;
        }
        // 跳过 `\r\n`，落到下一个 `--boundary` 的开头
        cur = end + 2;
    }
    parts
}

// ── 上传 ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedFile {
    pub name: String,
    pub path: String,
    pub size: i64,
    pub track_id: String,
}

#[derive(Clone)]
pub struct Uploader {
    db: Arc<Db>,
    fallback_dir: PathBuf,
}

impl Uploader {
    pub fn new(db: Arc<Db>, fallback_dir: PathBuf) -> Self {
        Self {
            db,
            fallback_dir,
        }
    }

    /// 目标目录：优先 `<第一个曲库根>/<子目录>`，没有根时落到 data/uploads。
    pub fn target_dir(&self, sub: &str) -> PathBuf {
        let sub = crate::util::normalize_sub(sub).unwrap_or_default();
        let roots = self.db.roots();
        match roots.first() {
            Some(root) => crate::util::join_under(root, &sub),
            None => {
                let mut p = self.fallback_dir.clone();
                for seg in sub.split('/').filter(|s| !s.is_empty()) {
                    p.push(seg);
                }
                p
            }
        }
    }

    /// 落盘 + 入库。同名文件自动加 `(1)` 后缀，绝不覆盖用户已有文件。
    pub fn save(&self, filename: &str, data: &[u8], sub: &str) -> Result<UploadedFile, String> {
        if data.is_empty() {
            return Err("文件为空".to_string());
        }
        let name = crate::util::sanitize_filename(&crate::util::file_name_of(filename));
        if name.trim().is_empty() {
            return Err("文件名不能为空".to_string());
        }
        let dir = self.target_dir(sub);
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败：{e}"))?;
        let path = unique_path(&dir, &name);
        let fname = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| name.clone());
        tingyu_core::infra::atomicfile::write_file_atomic(
            &dir.to_string_lossy(),
            &fname,
            data,
            0o644,
        )
        .map_err(|e| format!("写入失败：{e}"))?;
        let path_str = path.to_string_lossy().to_string();
        let track_id = self.index_file(&path_str, data.len() as i64);
        Ok(UploadedFile {
            name: path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or(name),
            path: path_str,
            size: data.len() as i64,
            track_id,
        })
    }

    /// 让扫描器认得这个新文件：能解析就立刻入库，解析不了留给下次扫描。
    fn index_file(&self, path: &str, size: i64) -> String {
        let roots = self.db.roots();
        let mut root = String::new();
        let mut rel = String::new();
        for r in roots.iter() {
            if crate::util::within(path, r) {
                root = r.clone();
                let c = crate::util::clean_path(path);
                let cr = crate::util::clean_path(r);
                rel = c
                    .trim_start_matches(&cr)
                    .trim_start_matches('/')
                    .to_string();
                break;
            }
        }
        if root.is_empty() {
            return String::new();
        }
        let Some(fmt) = tingyu_core::meta::detect_format(path) else {
            return String::new();
        };
        let mut meta = match tingyu_core::meta::parse_audio(Path::new(path), fmt) {
            Ok(m) => m,
            Err(_) => return String::new(),
        };
        let rule = self.db.settings().filename_rule;
        tingyu_core::meta::fill_from_filename(
            &mut meta,
            &crate::util::file_name_of(path),
            &rule,
        );
        let id = tingyu_core::store::track_key(&root, &rel);
        let now = crate::util::now_unix();
        let existing = self.db.track(&id);
        let t = Track {
            id: id.clone(),
            path: path.to_string(),
            root,
            rel_path: rel,
            title: meta.title,
            artist: meta.artist,
            album: meta.album,
            album_artist: meta.album_artist,
            genre: meta.genre,
            year: meta.year,
            track_no: meta.track_no,
            disc_no: meta.disc_no,
            duration: meta.duration,
            bitrate: meta.bitrate,
            sample_rate: meta.sample_rate,
            channels: meta.channels,
            bits_per_sample: meta.bits_per_sample,
            format: fmt.to_string(),
            size,
            mtime: 0,
            added_at: existing.map(|e| e.added_at).unwrap_or(now),
            ..Default::default()
        };
        self.db.upsert_track(t);
        self.db.reindex_and_save();
        id
    }
}

/// 同名不覆盖：`a.mp3` → `a (1).mp3`。
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let mut p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string());
    let ext = Path::new(name)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for i in 1..10_000 {
        p = dir.join(format!("{stem} ({i}){ext}"));
        if !p.exists() {
            return p;
        }
    }
    p
}

// ── 分享 ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Share {
    pub token: String,
    /// 归属用户：创建该分享的登录用户。旧数据为空，只对管理员可见/可删。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub owner: String,
    #[serde(default)]
    pub track_ids: Vec<String>,
    #[serde(default)]
    pub playlist_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub created_at: i64,
    /// 0 = 永久
    #[serde(default)]
    pub expires_at: i64,
    /// 访问方式：`""` / `"public"` = 公开；`"account"` = 仅分享者账号登录后可看；
    /// `"key"` = 需要链接里的访问密钥（`?key=`）。
    #[serde(default)]
    pub access: String,
    /// `access == "key"` 时使用的访问密钥。
    #[serde(default)]
    pub access_key: String,
}

impl Share {
    /// 管理员可管理全部；普通用户只能管理自己创建的分享（旧数据 owner 为空
    /// 的同理只归管理员），避免一个用户删掉/看到别人的分享 token。
    pub fn can_manage(&self, user: &str, admin: bool) -> bool {
        admin || (!user.is_empty() && self.owner == user)
    }

    /// 归一化后的访问方式（旧数据没有该字段，按公开处理）。
    pub fn access_mode(&self) -> &str {
        match self.access.as_str() {
            "account" => "account",
            "key" => "key",
            _ => "public",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ShareFile {
    #[serde(default)]
    shares: Vec<Share>,
}

pub struct ShareStore {
    path: PathBuf,
    items: Mutex<Vec<Share>>,
}

impl ShareStore {
    pub fn open(path: PathBuf) -> Self {
        let items = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<ShareFile>(&bytes)
                .map(|f| f.shares)
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        Self {
            path,
            items: Mutex::new(items),
        }
    }

    fn persist(&self, items: &[Share]) {
        let f = ShareFile {
            shares: items.to_vec(),
        };
        if let Ok(text) = serde_json::to_vec_pretty(&f) {
            let dir = self
                .path
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let name = self
                .path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let _ = tingyu_core::infra::atomicfile::write_file_atomic(&dir, &name, &text, 0o644);
        }
    }

    pub fn list(&self) -> Vec<Share> {
        let mut v = self
            .items
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        v.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        v
    }

    /// 按用户过滤分享列表：管理员看全部，普通用户只看自己的。
    pub fn list_for(&self, user: &str, admin: bool) -> Vec<Share> {
        self.list()
            .into_iter()
            .filter(|s| s.can_manage(user, admin))
            .collect()
    }

    pub fn get(&self, token: &str) -> Option<Share> {
        let v = self.items.lock().unwrap_or_else(|e| e.into_inner());
        v.iter().find(|s| s.token == token).cloned()
    }

    pub fn create(
        &self,
        owner: String,
        track_ids: Vec<String>,
        playlist_id: String,
        title: String,
        ttl_days: i64,
        access: String,
        access_key: String,
    ) -> Share {
        let now = crate::util::now_unix();
        let access = match access.trim() {
            "account" => "account".to_string(),
            "key" => "key".to_string(),
            _ => "public".to_string(),
        };
        let access_key = if access == "key" {
            let k = access_key.trim().to_string();
            if k.is_empty() {
                crate::util::random_hex(16)
            } else {
                k
            }
        } else {
            String::new()
        };
        let s = Share {
            token: crate::util::random_hex(12),
            owner,
            track_ids,
            playlist_id,
            title,
            created_at: now,
            expires_at: if ttl_days > 0 {
                now + ttl_days * 86_400
            } else {
                0
            },
            access,
            access_key,
        };
        let mut v = self.items.lock().unwrap_or_else(|e| e.into_inner());
        v.push(s.clone());
        let snapshot = v.clone();
        drop(v);
        self.persist(&snapshot);
        s
    }

    pub fn delete(&self, token: &str) -> bool {
        let mut v = self.items.lock().unwrap_or_else(|e| e.into_inner());
        let before = v.len();
        v.retain(|s| s.token != token);
        let removed = v.len() != before;
        let snapshot = v.clone();
        drop(v);
        if removed {
            self.persist(&snapshot);
        }
        removed
    }

    pub fn expired(&self, s: &Share, now: i64) -> bool {
        s.expires_at > 0 && s.expires_at <= now
    }
}

// ── 回收站 ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashItem {
    /// 回收站批次目录名（`stamp_compact`，如 `20261215-111628`）。
    ///
    /// 兼容字段：与 `id` 同值。前端 `TrashItem` 契约里叫 `id`，旧脚本/旧调用读
    /// `batch`；保留一个版本，下个大版本删。
    pub batch: String,
    /// 条目在回收站里的绝对路径。
    ///
    /// 兼容字段：与 `original` 同值（前端契约叫 `original`）；保留一个版本。
    pub path: String,
    /// 条目标识 = 批次目录名。前端整批恢复/清空按它发。
    pub id: String,
    /// 条目在回收站里的绝对路径（`/api/trash/restore` 认这个值）。
    pub original: String,
    pub name: String,
    pub size: i64,
    /// 人类可读大小（`142.3 MB`），前端直接显示，不用再算。
    pub size_txt: String,
    /// 秒级 Unix 时间戳。**不改成字符串**：全站时间戳口径统一（顺手也用这个口径
    /// 排 `/api/backup/list` 的序）。
    pub deleted_at: i64,
}

#[derive(Clone)]
pub struct Trash {
    dir: PathBuf,
}

/// 拆出文件名主体与小写扩展名（没有扩展名时返回空串）。
fn split_name(name: &str) -> (&str, String) {
    match name.rsplit_once('.') {
        Some((s, e)) => (s, e.to_lowercase()),
        None => (name, String::new()),
    }
}

/// 与音频同源的侧车扩展名：歌词 `.lrc` 与同名封面图。
fn is_sidecar_ext(ext: &str) -> bool {
    matches!(ext, "lrc" | "jpg" | "jpeg" | "png" | "webp" | "gif")
}

impl Trash {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// 把文件搬进回收站（`<trash>/<批次>/<原名>`），保留批次便于整批恢复。
    pub fn move_in(&self, path: &Path) -> Option<PathBuf> {
        let name = path.file_name()?.to_string_lossy().to_string();
        let batch = crate::util::stamp_compact(crate::util::now_unix());
        let target_dir = self.dir.join(&batch);
        std::fs::create_dir_all(&target_dir).ok()?;
        let mut target = target_dir.join(&name);
        if target.exists() {
            let stem = Path::new(&name)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| name.clone());
            let ext = Path::new(&name)
                .extension()
                .map(|s| format!(".{}", s.to_string_lossy()))
                .unwrap_or_default();
            target = target_dir.join(format!("{stem}-{}{ext}", crate::util::random_hex(3)));
        }
        if std::fs::rename(path, &target).is_ok() {
            self.carry_sidecars(path, &target_dir);
            Some(target)
        } else {
            // 跨盘 rename 会失败，退化成拷贝 + 删除。
            std::fs::copy(path, &target).ok()?;
            let _ = std::fs::remove_file(path);
            self.carry_sidecars(path, &target_dir);
            Some(target)
        }
    }

    /// 搬音频进回收站时，把同名 `.lrc` / 同名封面也搬进同一批次目录，
    /// 并删掉标签写回留下的 `.bak-*` 备份——否则原目录里会留一堆孤儿文件。
    fn carry_sidecars(&self, audio: &Path, target_dir: &Path) {
        let Some(sp) = audio.to_str() else {
            return;
        };
        for s in crate::domain::download_sidecars::sidecar_files_for(sp) {
            let Some(n) = s.file_name() else {
                continue;
            };
            let dst = target_dir.join(n);
            if dst.exists() {
                continue;
            }
            if std::fs::rename(&s, &dst).is_err() {
                let _ = std::fs::copy(&s, &dst).and_then(|_| std::fs::remove_file(&s));
            }
        }
        crate::domain::download_sidecars::remove_tag_backups(sp);
    }

    pub fn list(&self) -> Vec<TrashItem> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return out;
        };
        for e in rd.flatten() {
            if !e.path().is_dir() {
                continue;
            }
            let batch = e.file_name().to_string_lossy().to_string();
            let Ok(inner) = std::fs::read_dir(e.path()) else {
                continue;
            };
            let entries: Vec<_> = inner.flatten().collect();
            // 侧车（同名 .lrc / 封面）跟着音频一起搬进来，不算独立的回收站条目；
            // 只有音频已经被单独恢复、留下孤儿侧车时才显示出来，方便单独清理。
            let audio_stems: std::collections::HashSet<String> = entries
                .iter()
                .filter(|f| f.path().is_file())
                .filter_map(|f| {
                    let n = f.file_name().to_string_lossy().to_string();
                    let (stem, ext) = split_name(&n);
                    (!is_sidecar_ext(&ext)).then(|| stem.to_lowercase())
                })
                .collect();
            for f in entries {
                let fname = f.file_name().to_string_lossy().to_string();
                let (stem, ext) = split_name(&fname);
                if is_sidecar_ext(&ext) && audio_stems.contains(&stem.to_lowercase()) {
                    continue;
                }
                let md = f.metadata().ok();
                let path = f.path().to_string_lossy().to_string();
                let size = md.as_ref().map(|m| m.len() as i64).unwrap_or(0);
                out.push(TrashItem {
                    // 老字段（= id / original），一个版本的兼容窗口。
                    batch: batch.clone(),
                    path: path.clone(),
                    // 前端 `TrashItem` 契约字段。
                    id: batch.clone(),
                    original: path,
                    name: fname,
                    size,
                    size_txt: crate::util::human_bytes(size),
                    deleted_at: md
                        .as_ref()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0),
                });
            }
        }
        out.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at));
        out
    }

    /// 恢复：回到指定目录（默认第一个曲库根）。
    pub fn restore(&self, path: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .ok_or_else(|| "文件名非法".to_string())?;
        std::fs::create_dir_all(dest_dir).map_err(|e| format!("创建目录失败：{e}"))?;
        let target = unique_path(dest_dir, &name);
        std::fs::rename(path, &target)
            .or_else(|_| {
                std::fs::copy(path, &target).and_then(|_| std::fs::remove_file(path))
            })
            .map_err(|e| format!("恢复失败：{e}"))?;
        // 同名侧车跟着音频一起回原目录，回收站里不留孤儿。
        if let Some(sp) = path.to_str() {
            for s in crate::domain::download_sidecars::sidecar_files_for(sp) {
                let Some(n) = s.file_name() else {
                    continue;
                };
                let dst = unique_path(dest_dir, &n.to_string_lossy());
                if std::fs::rename(&s, &dst).is_err() {
                    let _ = std::fs::copy(&s, &dst).and_then(|_| std::fs::remove_file(&s));
                }
            }
        }
        Ok(target)
    }

    /// 清空（可只清某个批次）。
    pub fn empty(&self, batch: &str) -> usize {
        let mut n = 0usize;
        let targets: Vec<PathBuf> = if batch.trim().is_empty() {
            std::fs::read_dir(&self.dir)
                .map(|rd| rd.flatten().map(|e| e.path()).collect())
                .unwrap_or_default()
        } else {
            vec![self.dir.join(batch.trim())]
        };
        for p in targets {
            if p.is_dir() {
                if std::fs::remove_dir_all(&p).is_ok() {
                    n += 1;
                }
            } else if std::fs::remove_file(&p).is_ok() {
                n += 1;
            }
        }
        n
    }

    /// 按保留天数自动清理。
    pub fn purge_expired(&self, days: i64) -> usize {
        if days <= 0 {
            return 0;
        }
        let cutoff = crate::util::now_unix() - days * 86_400;
        let mut n = 0usize;
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return 0;
        };
        for e in rd.flatten() {
            let md = match e.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            let at = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            if at < cutoff && std::fs::remove_dir_all(e.path()).is_ok() {
                n += 1;
            }
        }
        n
    }
}

// ── 备份（自己拼 zip） ────────────────────────────────────────────────────

/// 已解析但尚未落库的备份内容。`library_json` 必须成功写入 SQLite 后才能丢。
pub struct RestoredBackup {
    pub files: usize,
    pub library_json: Vec<u8>,
}

pub struct Backup {
    dir: PathBuf,
}

impl Backup {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn list(&self) -> Vec<(String, i64, i64)> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return out;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x != "zip").unwrap_or(true) {
                continue;
            }
            let md = e.metadata().ok();
            out.push((
                e.file_name().to_string_lossy().to_string(),
                md.as_ref().map(|m| m.len() as i64).unwrap_or(0),
                md.and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0),
            ));
        }
        out.sort_by(|a, b| b.2.cmp(&a.2));
        out
    }

    /// 备份文件列表：`*.zip`（本项目 `Backup::create` 打的包）**加** `*.tgz`
    /// （旧 Go 版本留下的包 / 运维手工放进 `<data>/backups` 的包）。
    ///
    /// `/api/backups` 走的是上面只认 zip 的 `list()`（老契约不动）；前端的
    /// `GET /api/backup/list` 用这一个，免得「立即备份」刚打好的 `.zip` 不出现在
    /// 备份区里。返回 `(文件名, 字节数, 秒级 mtime)`，按时间倒序。
    pub fn list_all(&self) -> Vec<(String, i64, i64)> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return out;
        };
        for e in rd.flatten() {
            let p = e.path();
            let ext = p
                .extension()
                .map(|x| x.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if ext != "zip" && ext != "tgz" {
                continue;
            }
            let md = e.metadata().ok();
            out.push((
                e.file_name().to_string_lossy().to_string(),
                md.as_ref().map(|m| m.len() as i64).unwrap_or(0),
                md.and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0),
            ));
        }
        // 同一秒内多个包时按名字兜底，保证顺序稳定（前端列表不抖）。
        out.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0)));
        out
    }

    /// 打包：曲库 JSON 快照（由 SQLite 导出）+ 封面 + 歌单/收藏/设置。返回文件路径。
    pub fn create(&self, data_dir: &Path, library_json: &[u8]) -> Result<PathBuf, String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("创建目录失败：{e}"))?;
        let name = format!("backup-{}.zip", crate::util::stamp_compact(crate::util::now_unix()));
        let out = self.dir.join(name);
        let file = std::fs::File::create(&out).map_err(|e| format!("创建失败：{e}"))?;
        let mut zip = ZipWriter::new(file);
        zip.add_deflated("library.json", library_json)
            .map_err(|e| format!("写入曲库快照失败：{e}"))?;
        let covers = data_dir.join("covers");
        if let Ok(rd) = std::fs::read_dir(&covers) {
            for e in rd.flatten() {
                if e.path().is_file() {
                    let data = std::fs::read(e.path())
                        .map_err(|err| format!("读取 {} 失败：{err}", e.path().display()))?;
                    zip.add_deflated(
                        &format!("covers/{}", e.file_name().to_string_lossy()),
                        &data,
                    )
                    .map_err(|err| format!("写入 zip 失败：{err}"))?;
                }
            }
        }
        zip.finish().map_err(|e| format!("收尾失败：{e}"))?;
        Ok(out)
    }

    pub fn delete(&self, name: &str) -> bool {
        let name = crate::util::file_name_of(name);
        if name.is_empty() || !name.ends_with(".zip") {
            return false;
        }
        std::fs::remove_file(self.dir.join(name)).is_ok()
    }

    /// 读取一个备份包：解析 `library.json` 到内存，只把 `covers/*` 解回数据目录。
    ///
    /// SQLite 是唯一真源，因此这里不直接写 `library.json`——调用方必须先把快照
    /// 事务性写入 SQLite，成功后再落旧格式文件供回滚/兼容使用。缺少 `library.json`
    /// 的包（仅封面或损坏包）直接拒绝，避免拿磁盘上的陈旧文件误覆盖曲库。
    pub fn restore(&self, name: &str, data_dir: &Path) -> Result<RestoredBackup, String> {
        let name = crate::util::file_name_of(name);
        if name.is_empty() || !name.ends_with(".zip") {
            return Err("备份名不合法".to_string());
        }
        let raw = std::fs::read(self.dir.join(&name)).map_err(|e| format!("读取失败：{e}"))?;
        let entries = read_zip(&raw).map_err(|e| format!("解包失败：{e}"))?;
        if entries.is_empty() {
            return Err("备份包里没有文件".to_string());
        }
        let library_json = entries
            .iter()
            .find(|(p, _)| p.replace('\\', "/") == "library.json")
            .map(|(_, data)| data.clone())
            .ok_or_else(|| "备份包缺少 library.json，无法恢复曲库".to_string())?;
        let mut covers = Vec::new();
        for (path, data) in &entries {
            let clean = path.replace('\\', "/");
            if let Some(rest) = clean.strip_prefix("covers/") {
                if rest.is_empty() || rest.contains('/') || rest.contains("..") {
                    continue;
                }
                covers.push((rest.to_string(), data));
            }
        }
        let covers_dir = data_dir.join("covers");
        std::fs::create_dir_all(&covers_dir).map_err(|e| format!("建目录失败：{e}"))?;
        let mut written = 1usize; // library.json 计入恢复文件数（稍后由调用方落盘）
        for (name, data) in covers {
            let target = covers_dir.join(&name);
            let tmp = covers_dir.join(format!(".{name}.restore-tmp"));
            std::fs::write(&tmp, data).map_err(|e| format!("写入封面失败：{e}"))?;
            std::fs::rename(&tmp, &target).map_err(|e| format!("替换封面失败：{e}"))?;
            written += 1;
        }
        Ok(RestoredBackup { files: written, library_json })
    }

}

/// 最小 zip 读取器：只支持 stored(0) 与 deflate(8)，够读自己打的包。
fn read_zip(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    use std::io::Read;

    let u16at = |p: usize| -> Result<u16, String> {
        data.get(p..p + 2)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
            .ok_or_else(|| "包被截断".to_string())
    };
    let u32at = |p: usize| -> Result<u32, String> {
        data.get(p..p + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
            .ok_or_else(|| "包被截断".to_string())
    };

    // 从尾部往前找 EOCD（0x06054b50），最多回退 64KB。
    let mut eocd: Option<usize> = None;
    let start = data.len().saturating_sub(65557);
    let mut i = data.len().saturating_sub(22);
    loop {
        if u32at(i).ok() == Some(0x0605_4b50) {
            eocd = Some(i);
            break;
        }
        if i == 0 || i <= start {
            break;
        }
        i -= 1;
    }
    let eocd = eocd.ok_or_else(|| "找不到 zip 结尾记录".to_string())?;
    let count = u16at(eocd + 10)? as usize;
    let mut p = u32at(eocd + 16)? as usize;
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    for _ in 0..count {
        if u32at(p)? != 0x0201_4b50 {
            break;
        }
        let method = u16at(p + 10)?;
        let csize = u32at(p + 20)? as usize;
        let name_len = u16at(p + 28)? as usize;
        let extra_len = u16at(p + 30)? as usize;
        let comment_len = u16at(p + 32)? as usize;
        let local_off = u32at(p + 42)? as usize;
        let name = String::from_utf8_lossy(
            data.get(p + 46..p + 46 + name_len)
                .ok_or_else(|| "包被截断".to_string())?,
        )
        .to_string();
        // 本地头里的 name/extra 长度才是数据真正的起点。
        let lname = u16at(local_off + 26)? as usize;
        let lextra = u16at(local_off + 28)? as usize;
        let data_start = local_off + 30 + lname + lextra;
        let body = data
            .get(data_start..data_start + csize)
            .ok_or_else(|| "包被截断".to_string())?;
        let bytes = match method {
            0 => body.to_vec(),
            8 => {
                let mut d = flate2::read::DeflateDecoder::new(body);
                let mut buf = Vec::new();
                d.read_to_end(&mut buf)
                    .map_err(|e| format!("解压 {name} 失败：{e}"))?;
                buf
            }
            other => return Err(format!("不支持的压缩方式 {other}（{name}）")),
        };
        out.push((name, bytes));
        p += 46 + name_len + extra_len + comment_len;
    }
    Ok(out)
}

/// 最小 zip 写入器（deflate + crc32），只够备份用。
struct ZipWriter<W: Write> {
    w: W,
    entries: Vec<(String, u32, u32, u32, u32)>, // name, crc, csize, usize, offset
    offset: u32,
}

impl<W: Write> ZipWriter<W> {
    fn new(w: W) -> Self {
        Self {
            w,
            entries: Vec::new(),
            offset: 0,
        }
    }

    fn add_deflated(&mut self, name: &str, data: &[u8]) -> std::io::Result<()> {
        use flate2::write::DeflateEncoder;
        use flate2::Compression;
        let crc = crc32fast::hash(data);
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data)?;
        let compressed = enc.finish()?;
        let offset = self.offset;
        let mut local: Vec<u8> = Vec::new();
        local.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        local.extend_from_slice(&20u16.to_le_bytes()); // version needed
        local.extend_from_slice(&0x0800u16.to_le_bytes()); // utf8 flag
        local.extend_from_slice(&8u16.to_le_bytes()); // deflate
        local.extend_from_slice(&0u16.to_le_bytes()); // time
        local.extend_from_slice(&0u16.to_le_bytes()); // date
        local.extend_from_slice(&crc.to_le_bytes());
        local.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        local.extend_from_slice(&(data.len() as u32).to_le_bytes());
        local.extend_from_slice(&(name.len() as u16).to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes());
        local.extend_from_slice(name.as_bytes());
        self.w.write_all(&local)?;
        self.w.write_all(&compressed)?;
        self.offset += (local.len() + compressed.len()) as u32;
        self.entries.push((
            name.to_string(),
            crc,
            compressed.len() as u32,
            data.len() as u32,
            offset,
        ));
        Ok(())
    }

    fn finish(mut self) -> std::io::Result<()> {
        let start = self.offset;
        let entries = std::mem::take(&mut self.entries);
        for (name, crc, csize, usize_, offset) in entries.iter() {
            let mut c: Vec<u8> = Vec::new();
            c.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            c.extend_from_slice(&20u16.to_le_bytes());
            c.extend_from_slice(&20u16.to_le_bytes());
            c.extend_from_slice(&0x0800u16.to_le_bytes());
            c.extend_from_slice(&8u16.to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes());
            c.extend_from_slice(&crc.to_le_bytes());
            c.extend_from_slice(&csize.to_le_bytes());
            c.extend_from_slice(&usize_.to_le_bytes());
            c.extend_from_slice(&(name.len() as u16).to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes());
            c.extend_from_slice(&0u32.to_le_bytes());
            c.extend_from_slice(&offset.to_le_bytes());
            c.extend_from_slice(name.as_bytes());
            self.w.write_all(&c)?;
            self.offset += c.len() as u32;
        }
        let count = entries.len() as u16;
        let mut end: Vec<u8> = Vec::new();
        end.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        end.extend_from_slice(&count.to_le_bytes());
        end.extend_from_slice(&count.to_le_bytes());
        end.extend_from_slice(&(self.offset - start).to_le_bytes());
        end.extend_from_slice(&start.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        self.w.write_all(&end)?;
        self.w.flush()
    }
}

// ── 下载记录 ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadItem {
    #[serde(flatten)]
    pub record: Download,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cover: String,
}

#[derive(Clone)]
pub struct Downloads {
    db: Arc<Db>,
}

impl Downloads {
    pub fn new(db: Arc<Db>) -> Self {
        Self { db }
    }

    #[allow(dead_code)]
    pub fn list(&self, limit: usize, offset: usize) -> super::Page<DownloadItem> {
        self.list_for("", true, limit, offset)
    }

    /// 按用户过滤下载记录：管理员看全部，普通用户只看自己的记录
    /// （`user` 为空的旧记录只对管理员可见，避免跨用户串数据）。
    pub fn list_for(
        &self,
        user: &str,
        admin: bool,
        limit: usize,
        offset: usize,
    ) -> super::Page<DownloadItem> {
        let mut items: Vec<Download> = self.db.read().data.downloads.clone();
        items.retain(|d| admin || (!user.is_empty() && d.user == user));
        items.sort_by(|a, b| b.at.cmp(&a.at));
        let total = items.len();
        let page = super::paginate(&items, limit, offset);
        // 下载记录的 id 是**在线曲目 id**，不能按本地曲目 id 查封面：统一交给
        // `download_sidecars`（已存 cover → 在线→本地映射 → 落地路径 → 在线虚拟曲目）。
        let tracks = self.db.tracks();
        let out = page
            .into_iter()
            .map(|mut r| {
                let cover = super::download_sidecars::download_cover_for(&self.db, &tracks, &r);
                // 封面只从 `DownloadItem.cover` 出一个键；`Download` 自带的同名字段清空后
                // 被 `skip_serializing_if` 跳过，不会在 JSON 里出现两个 `cover`。
                r.cover.clear();
                DownloadItem { record: r, cover }
            })
            .collect();
        super::Page::new(total, out)
    }

    #[allow(dead_code)]
    pub fn stats(&self) -> HashMap<String, i64> {
        self.stats_for("", true)
    }

    pub fn stats_for(&self, user: &str, admin: bool) -> HashMap<String, i64> {
        let items = self.db.read().data.downloads.clone();
        let items: Vec<Download> = items
            .into_iter()
            .filter(|d| admin || (!user.is_empty() && d.user == user))
            .collect();
        let mut map = HashMap::new();
        map.insert("total".to_string(), items.len() as i64);
        map.insert(
            "ok".to_string(),
            items.iter().filter(|d| d.ok).count() as i64,
        );
        map.insert(
            "failed".to_string(),
            items.iter().filter(|d| !d.ok).count() as i64,
        );
        map.insert(
            "bytes".to_string(),
            items.iter().map(|d| d.bytes).sum::<i64>(),
        );
        map
    }

    pub fn clear(&self) -> usize {
        let mut g = self.db.write();
        let n = g.data.downloads.len();
        g.data.downloads.clear();
        drop(g);
        self.db.save();
        n
    }

    /// 删单条记录，返回被删的那条（调用方要拿它的 path 决定要不要删文件）。
    pub fn delete(&self, id: &str) -> Option<Download> {
        let mut removed: Option<Download> = None;
        {
            let mut g = self.db.write();
            if let Some(pos) = g.data.downloads.iter().position(|d| d.id == id) {
                removed = Some(g.data.downloads.remove(pos));
            }
        }
        if removed.is_some() {
            self.db.save();
        }
        removed
    }

    /// 按 id 查记录（归属校验用，不动数据）。
    pub fn get(&self, id: &str) -> Option<Download> {
        let g = self.db.read();
        g.data.downloads.iter().find(|d| d.id == id).cloned()
    }

    /// 全部记录的原样快照（`?file=1` 清空前要先收集落盘路径）。
    pub fn raw(&self) -> Vec<Download> {
        self.db.read().data.downloads.clone()
    }

    /// 删除一批落盘路径对应的下载记录（一次落盘）。曲目被删（删文件/移入
    /// 回收站）后，下载历史里不应再留下一条指向已不存在文件的「完成」记录。
    pub fn remove_by_paths(&self, paths: &[String]) -> usize {
        let targets: Vec<&str> = paths
            .iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .collect();
        if targets.is_empty() {
            return 0;
        }
        let removed = {
            let mut g = self.db.write();
            let before = g.data.downloads.len();
            g.data.downloads
                .retain(|d| !targets.contains(&d.path.trim()));
            before - g.data.downloads.len()
        };
        if removed > 0 {
            self.db.save();
        }
        removed
    }

    /// 队列任务落库。同 id 覆盖：重试/重下不该在历史里留多条。
    pub fn record(&self, item: Download) {
        let mut g = self.db.write();
        if let Some(pos) = g.data.downloads.iter().position(|d| d.id == item.id) {
            g.data.downloads[pos] = item;
        } else {
            g.data.downloads.push(item);
        }
        drop(g);
        self.db.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "tingyu-sharing-{tag}-{}-{}",
            std::process::id(),
            crate::util::random_hex(6)
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// 工单 t149 ③：`/api/trash` 的条目要同时满足前端契约（`id`/`original`/
    /// `sizeTxt`/`deletedAt` 数字）与一个版本的旧字段（`batch`/`path`）。
    #[test]
    fn trash_item_carries_frontend_contract_and_legacy_aliases() {
        let root = tmpdir("trash");
        let batch = "20261215-111628";
        let dir = root.join(batch);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("某首歌.flac");
        std::fs::write(&file, vec![0u8; 1536]).unwrap();

        let items = Trash::new(root.clone()).list();
        assert_eq!(items.len(), 1);
        let it = &items[0];
        assert_eq!(it.id, batch, "id 必须等于批次目录名");
        assert_eq!(it.batch, it.id, "batch 是 id 的兼容别名");
        assert_eq!(it.original, it.path, "original 是 path 的兼容别名");
        assert_eq!(
            it.original,
            file.to_string_lossy().to_string(),
            "original 是回收站里的绝对路径"
        );
        assert_eq!(it.name, "某首歌.flac");
        assert_eq!(it.size, 1536);
        // `util::human_bytes` 的格式：<10 保留两位小数（`1.50KB`），≥10 一位。
        assert_eq!(it.size_txt, "1.50KB", "人类可读大小走 util::human_bytes");
        assert!(it.deleted_at > 0, "deletedAt 是秒级时间戳");

        // 真实 JSON 形状（前端按这个取字段）。
        let v = serde_json::to_value(it).unwrap();
        assert_eq!(v["id"], serde_json::json!(batch));
        assert_eq!(v["batch"], serde_json::json!(batch));
        assert_eq!(v["original"], v["path"]);
        assert_eq!(v["sizeTxt"], serde_json::json!("1.50KB"));
        assert!(v["deletedAt"].is_i64(), "deletedAt 保持数字，不改字符串");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 工单 t149 ②：备份列表要能看见「立即备份」打的 `.zip`，也认旧 `.tgz`；
    /// 无关文件（`.txt`）不列，按时间倒序。
    #[test]
    fn backup_list_all_sees_zip_and_tgz_sorted_desc() {
        let root = tmpdir("backups");
        std::fs::write(root.join("backup-20261215-100000.zip"), b"zip").unwrap();
        std::fs::write(root.join("backup-20261215-110000.tgz"), b"tgz!").unwrap();
        std::fs::write(root.join("note.txt"), b"x").unwrap();

        // mtime 显式设定，别依赖同一秒内的写入顺序。
        let set_at = |name: &str, secs: u64| {
            let f = std::fs::OpenOptions::new()
                .write(true)
                .open(root.join(name))
                .unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                .unwrap();
        };
        set_at("backup-20261215-100000.zip", 1_000);
        set_at("backup-20261215-110000.tgz", 2_000);

        let got = Backup::new(root.clone()).list_all();
        let names: Vec<&str> = got.iter().map(|(n, _, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec!["backup-20261215-110000.tgz", "backup-20261215-100000.zip"],
            "按 mtime 倒序，且不列未知识扩展名"
        );
        assert_eq!(got[0].1, 4, "tgz 4 字节");

        // `/api/backups` 老契约仍是「只认 zip」，别被这次改动带跑。
        let old: Vec<String> = Backup::new(root.clone())
            .list()
            .into_iter()
            .map(|(n, _, _)| n)
            .collect();
        assert_eq!(old, vec!["backup-20261215-100000.zip"]);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 空目录/不存在的目录都回空表（handler 会包成 `{"items":[],"total":0}`）。
    #[test]
    fn backup_list_all_empty_dir_is_empty() {
        let root = tmpdir("backups-empty");
        assert!(Backup::new(root.clone()).list_all().is_empty());
        let _ = std::fs::remove_dir_all(&root);
        assert!(Backup::new(root.join("不存在")).list_all().is_empty());
    }

    /// 备份恢复只解析 library.json 到内存并原子替换封面，不能直接覆盖磁盘旧快照；
    /// 这样调用方可以先事务性写 SQLite，失败时不会留下半恢复状态。
    #[test]
    fn backup_restore_returns_snapshot_without_overwriting_legacy_library() {
        let root = tmpdir("backup-restore-root");
        let data = tmpdir("backup-restore-data");
        std::fs::create_dir_all(data.join("covers")).unwrap();
        std::fs::write(data.join("covers/a.jpg"), b"cover-bytes").unwrap();
        std::fs::write(data.join("library.json"), b"old-legacy").unwrap();
        let backup = Backup::new(root.clone());
        let path = backup.create(&data, br#"{"version":1}"#).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().to_string();

        std::fs::remove_dir_all(data.join("covers")).unwrap();
        std::fs::write(data.join("library.json"), b"stale-legacy").unwrap();
        let restored = backup.restore(&name, &data).unwrap();
        assert_eq!(restored.library_json, br#"{"version":1}"#);
        assert_eq!(restored.files, 2, "library.json + 一张封面");
        assert_eq!(std::fs::read(data.join("covers/a.jpg")).unwrap(), b"cover-bytes");
        assert_eq!(
            std::fs::read(data.join("library.json")).unwrap(),
            b"stale-legacy",
            "restore 本身不得写 library.json，必须由调用方在 SQLite 提交后处理"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// t17：分享按 owner 隔离——普通用户只看到/管理自己的，旧数据（owner 空）
    /// 只归管理员；owner 字段要能落盘并读回。
    #[test]
    fn shares_are_scoped_to_owner() {
        let root = tmpdir("share-owner");
        let path = root.join("shares.json");
        let store = ShareStore::open(path.clone());
        let a = store.create(
            "alice".into(),
            vec!["t1".into()],
            String::new(),
            "A 的分享".into(),
            0,
            "public".into(),
            String::new(),
        );
        let b = store.create(
            "bob".into(),
            vec!["t2".into()],
            String::new(),
            "B 的分享".into(),
            0,
            "public".into(),
            String::new(),
        );
        let legacy = store.create(
            String::new(),
            vec!["t3".into()],
            String::new(),
            "旧分享".into(),
            0,
            "public".into(),
            String::new(),
        );

        let alice: Vec<String> = store
            .list_for("alice", false)
            .into_iter()
            .map(|s| s.token)
            .collect();
        assert_eq!(alice, vec![a.token.clone()]);
        let bob: Vec<String> = store
            .list_for("bob", false)
            .into_iter()
            .map(|s| s.token)
            .collect();
        assert_eq!(bob, vec![b.token.clone()]);
        assert!(store.list_for("", false).is_empty(), "空身份看不到旧数据");
        assert_eq!(store.list_for("alice", true).len(), 3, "管理员看全部");
        assert_eq!(store.list().len(), 3, "底层 list 保持全量");

        assert!(a.can_manage("alice", false));
        assert!(!a.can_manage("bob", false));
        assert!(!a.can_manage("", false));
        assert!(a.can_manage("bob", true));
        assert!(!legacy.can_manage("alice", false));
        assert!(legacy.can_manage("admin", true));

        // 落盘后 owner 读回不丢。
        let reopened = ShareStore::open(path);
        assert_eq!(reopened.get(&a.token).unwrap().owner, "alice");
        assert_eq!(reopened.get(&legacy.token).unwrap().owner, "");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// t17：下载记录按 user 隔离；旧数据（user 空）只有管理员能看到/统计。
    #[test]
    fn downloads_are_scoped_to_user() {
        let root = tmpdir("downloads-owner");
        let db = std::sync::Arc::new(tingyu_core::Db::open(&root).unwrap());
        let dl = Downloads::new(db);
        let mk = |id: &str, user: &str, at: i64| Download {
            id: id.into(),
            name: format!("歌-{id}"),
            user: user.into(),
            ok: true,
            at,
            ..Default::default()
        };
        dl.record(mk("a1", "alice", 100));
        dl.record(mk("a2", "alice", 200));
        dl.record(mk("b1", "bob", 300));
        dl.record(mk("old", "", 400));

        let ids = |user: &str, admin: bool| -> Vec<String> {
            dl.list_for(user, admin, 50, 0)
                .items
                .into_iter()
                .map(|d| d.record.id)
                .collect()
        };
        assert_eq!(ids("alice", false), vec!["a2", "a1"]);
        assert_eq!(ids("bob", false), vec!["b1"]);
        assert!(ids("", false).is_empty());
        assert_eq!(ids("alice", true).len(), 4);
        assert_eq!(dl.list(50, 0).items.len(), 4, "管理员包装仍看全量");

        let stats = dl.stats_for("alice", false);
        assert_eq!(stats.get("total").copied().unwrap_or(0), 2);
        assert_eq!(stats.get("ok").copied().unwrap_or(0), 2);
        assert_eq!(dl.stats_for("bob", false).get("total").copied().unwrap_or(0), 1);
        assert_eq!(dl.stats_for("admin", true).get("total").copied().unwrap_or(0), 4);
        assert_eq!(dl.stats().get("total").copied().unwrap_or(0), 4);

        // 分页按过滤后的集合计算。
        let page = dl.list_for("alice", false, 1, 1);
        assert_eq!(page.total, 2);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].record.id, "a1");

        assert_eq!(dl.get("b1").map(|d| d.user), Some("bob".to_string()));
        assert!(dl.get("missing").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 删曲目后清理同路径下载记录：只删命中路径的，且落盘后不复活。
    #[test]
    fn remove_download_records_by_path() {
        let root = tmpdir("downloads-remove-path");
        let db = std::sync::Arc::new(tingyu_core::Db::open(&root).unwrap());
        let dl = Downloads::new(db.clone());
        let mk = |id: &str, path: &str| Download {
            id: id.into(),
            name: id.into(),
            path: path.into(),
            ok: true,
            ..Default::default()
        };
        dl.record(mk("a", "/music/在线/甲.flac"));
        dl.record(mk("b", "/music/在线/乙.flac"));
        dl.record(mk("c", ""));

        let n = dl.remove_by_paths(&[
            "/music/在线/甲.flac".to_string(),
            "/music/在线/不存在.flac".to_string(),
            "".to_string(),
        ]);
        assert_eq!(n, 1);
        let left: Vec<String> = dl.raw().into_iter().map(|d| d.id).collect();
        assert_eq!(left, vec!["b", "c"]);

        // 重新打开仍保持删除结果。
        let reopened = Downloads::new(db);
        assert_eq!(reopened.raw().len(), 2);
        assert!(reopened.get("a").is_none());
        assert!(reopened.get("b").is_some());
        let _ = std::fs::remove_dir_all(&root);
    }
}
