//! 曲库扫描：单飞、增量、可取消。
//!
//! 与 Go 版 `scan.go` 的关键行为一致：
//! - size/mtime 未变直接复用旧记录（10 万首重扫也是秒级）；
//! - ID = shortID(root + "\0" + relPath)，重扫/重启/搬库不变；
//! - 扫描收尾才 prune，中途停止不会误删索引；
//! - 用户手动移除过的 `root\0rel` 记在 Ignored，重扫不复活。

use crate::meta::{detect_format, fill_from_filename, parse_audio};
use crate::model::*;
use crate::store::{now_unix, track_key, Db};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use walkdir::WalkDir;

pub struct Scanner {
    db: Arc<Db>,
    lyrics_dir: PathBuf,
    state: Arc<Mutex<ScanState>>,
    stop: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    done: Arc<AtomicI32>,
}

impl Scanner {
    pub fn new(db: Arc<Db>, lyrics_dir: impl Into<PathBuf>) -> Self {
        Self {
            db,
            lyrics_dir: lyrics_dir.into(),
            state: Arc::new(Mutex::new(ScanState::default())),
            stop: Arc::new(AtomicBool::new(false)),
            running: Arc::new(AtomicBool::new(false)),
            done: Arc::new(AtomicI32::new(0)),
        }
    }

    pub fn state(&self) -> ScanState {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        s.done = self.done.load(Ordering::Relaxed);
        s.running = self.running.load(Ordering::Relaxed);
        s
    }

    /// 单飞：已经在扫就返回 false。
    pub fn start(&self, force: bool) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        self.stop.store(false, Ordering::SeqCst);
        self.done.store(0, Ordering::SeqCst);
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            *st = ScanState {
                running: true,
                started_at: now_unix(),
                ..Default::default()
            };
        }

        // 扫描是重 IO，独立线程跑，不占 async runtime。
        let db = self.db.clone();
        let lyrics = self.lyrics_dir.clone();
        let state = self.state.clone();
        let stop = self.stop.clone();
        let running = self.running.clone();
        let done = self.done.clone();
        std::thread::spawn(move || {
            let mut st = scan_once(&db, &lyrics, force, Some(&stop), Some(&done));
            st.running = false;
            *state.lock().unwrap_or_else(|e| e.into_inner()) = st;
            running.store(false, Ordering::SeqCst);
        });
        true
    }

    pub fn stop(&self) -> bool {
        if !self.running.load(Ordering::SeqCst) {
            return false;
        }
        self.stop.store(true, Ordering::SeqCst);
        true
    }
}

/// 一次同步扫描。CLI / 测试直接调它；server 里由后台任务调。
pub fn scan_once(
    db: &Db,
    lyrics_dir: &Path,
    force: bool,
    stop: Option<&AtomicBool>,
    done: Option<&AtomicI32>,
) -> ScanState {
    let mut st = ScanState {
        running: true,
        started_at: now_unix(),
        ..Default::default()
    };
    let roots = db.roots();
    let settings = db.settings();
    let mut seen: HashSet<String> = HashSet::new();

    // 先数一遍总量，给前端一个可用的进度条。
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for root in &roots {
        for entry in WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| !is_hidden(e.path()))
        {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if detect_format(&name).is_none() {
                continue;
            }
            files.push((root.clone(), entry.path().to_path_buf()));
        }
    }
    st.total = files.len() as i32;
    if let Some(d) = done {
        d.store(0, Ordering::Relaxed);
    }

    for (root, path) in files {
        if stop.map(|s| s.load(Ordering::Relaxed)).unwrap_or(false) {
            st.cancelled = true;
            st.running = false;
            st.ended_at = now_unix();
            return st;
        }
        st.done += 1;
        if let Some(d) = done {
            d.store(st.done, Ordering::Relaxed);
        }
        match scan_one(db, &settings, &root, &path, &mut seen, force) {
            ScanOutcome::Added => st.added += 1,
            ScanOutcome::Updated => st.updated += 1,
            ScanOutcome::Skipped => {}
            ScanOutcome::Failed(e) => {
                st.failed += 1;
                if st.error.is_empty() {
                    st.error = e;
                }
            }
        }
    }

    st.removed = db.prune(&seen) as i32;
    db.reindex_and_save();
    let _ = lyrics_dir;
    st.running = false;
    st.ended_at = now_unix();
    st
}

pub enum ScanOutcome {
    Added,
    Updated,
    Skipped,
    Failed(String),
}

fn scan_one(
    db: &Db,
    settings: &Settings,
    root: &str,
    path: &Path,
    seen: &mut HashSet<String>,
    force: bool,
) -> ScanOutcome {
    let rel = match path.strip_prefix(root) {
        Ok(r) => r.to_string_lossy().replace('\\', "/"),
        Err(_) => return ScanOutcome::Failed(format!("路径不在根目录下: {}", path.display())),
    };
    let key = track_key(root, &rel);
    seen.insert(key.clone());

    if db.is_ignored(root, &rel) {
        return ScanOutcome::Skipped;
    }

    let fi = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return ScanOutcome::Failed(format!("{}: {e}", path.display())),
    };
    let size = fi.len() as i64;
    let mtime = fi
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let id = short_id(&key);
    let prev = db.track(&id);

    // 增量：size/mtime 都没变就复用旧记录。
    if !force {
        if let Some(p) = &prev {
            if p.size == size && p.mtime == mtime {
                return ScanOutcome::Skipped;
            }
        }
    }

    let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let format = detect_format(&name).unwrap_or("mp3");

    let mut m = parse_audio(path, format).unwrap_or_else(|e| {
        tracing::debug!("[scan] 元数据解析失败，改用文件名：{} ({e})", path.display());
        Default::default()
    });
    m.format = format.to_string();
    fill_from_filename(&mut m, &name, &settings.filename_rule);

    let added_at = prev.as_ref().map(|p| p.added_at).filter(|&v| v > 0).unwrap_or_else(now_unix);
    let t = Track {
        id,
        path: path.to_string_lossy().to_string(),
        root: root.to_string(),
        rel_path: rel,
        title: m.title,
        artist: m.artist,
        album_artist: m.album_artist,
        album: m.album,
        genre: m.genre,
        year: m.year,
        track_no: m.track_no,
        disc_no: m.disc_no,
        duration: m.duration,
        bitrate: m.bitrate,
        sample_rate: m.sample_rate,
        channels: m.channels,
        bits_per_sample: m.bits_per_sample,
        format: m.format,
        size,
        mtime,
        cover_key: String::new(),
        has_cover: m.has_cover,
        lyric_path: find_lrc(path),
        added_at,
        ..Default::default()
    };

    let inserted = db.upsert_track(t);
    if inserted {
        ScanOutcome::Added
    } else {
        ScanOutcome::Updated
    }
}

/// 同名 `.lrc`（大小写不敏感）存在时返回路径。
pub fn find_lrc(audio: &Path) -> String {
    let stem = match audio.file_stem() {
        Some(s) => s.to_string_lossy().to_string(),
        None => return String::new(),
    };
    let dir = match audio.parent() {
        Some(d) => d,
        None => return String::new(),
    };
    let target = format!("{stem}.lrc").to_lowercase();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().to_lowercase() == target {
                return e.path().to_string_lossy().to_string();
            }
        }
    }
    String::new()
}

fn is_hidden(p: &Path) -> bool {
    p.file_name()
        .map(|n| {
            let n = n.to_string_lossy();
            n.starts_with('.') || n == "@eaDir" || n == "#recycle" || n == "$RECYCLE.BIN"
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn scan_empty_dir_is_noop() {
        let dir = std::env::temp_dir().join(format!("tingyu-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let db = Db::open(dir.join("data")).unwrap();
        db.ensure_roots(&[dir.to_string_lossy().to_string()]);
        let st = scan_once(&db, &dir.join("lyrics"), false, None, None);
        assert_eq!(st.total, 0);
        assert_eq!(st.failed, 0);
        assert!(!st.running);
    }
}
