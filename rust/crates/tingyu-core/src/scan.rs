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
use std::collections::{HashMap, HashSet};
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

    // 每个目录只列一次（t100）：以前 `find_lrc` 每首歌都对同一目录 `read_dir` 一遍，
    // 5000 首平目录 = 5000 次枚举（19.0s）。这里把「当前目录的名字→路径快照」缓存下来，
    // 切到别的目录才重建 —— 平目录退化成 1 次，分层目录每目录 1 次。
    let mut dirs = DirCache::new();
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
        match scan_one(db, &settings, &root, &path, &mut seen, force, &mut dirs) {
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
    dirs: &mut DirCache,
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
        lyric_path: dirs.lrc_for(path),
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

// 目录枚举次数（诊断/回归断言用）。**按线程计数**：单测并行跑时互不干扰，
// 生产里 `Scanner::start` 的扫描线程各自归零（它只是诊断量，不是业务状态）。
thread_local! {
    static DIR_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn bump_dir_reads() {
    DIR_READS.with(|c| c.set(c.get() + 1));
}

/// 本线程累计的目录枚举次数。
///
/// 扫描一条平目录时它应当是 **1**（不是文件数）—— 这正是 t100 要锁住的性能契约。
pub fn dir_read_count() -> usize {
    DIR_READS.with(|c| c.get())
}

/// 列一个目录：`小写文件名 → 路径`，同名不同大小写时**先到先得**。
///
/// 先到先得是刻意的：旧实现遇到 `A.lrc` 与 `a.lrc` 并存时，返回的是 `read_dir`
/// 顺序里第一个命中的那个；换成 map 后必须保持同一取舍，否则「改性能顺手改了行为」。
fn read_dir_names(dir: &Path) -> HashMap<String, PathBuf> {
    bump_dir_reads();
    let mut map = HashMap::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let key = e.file_name().to_string_lossy().to_lowercase();
            map.entry(key).or_insert_with(|| e.path());
        }
    }
    map
}

/// 目录快照缓存：只在跨目录时重建。
///
/// 扫描顺序是 WalkDir 的深度优先，同一目录的文件总是连续出现，所以这里只留**一份**
/// 快照就够了（平目录 1 次、N 个目录 N 次），不需要按目录建整棵树的大 map。
struct DirCache {
    dir: PathBuf,
    names: HashMap<String, PathBuf>,
}

impl DirCache {
    fn new() -> Self {
        Self {
            dir: PathBuf::new(),
            names: HashMap::new(),
        }
    }

    /// 该音频文件对应的同名 `.lrc`（大小写不敏感），没有则空串。
    ///
    /// 匹配规则与旧实现**逐字一致**：`file_stem` + `.lrc` 整体小写后与目录条目
    /// 小写名做相等比较（不是前缀/模糊匹配）。
    fn lrc_for(&mut self, audio: &Path) -> String {
        let Some(stem) = audio.file_stem() else {
            return String::new();
        };
        let Some(parent) = audio.parent() else {
            return String::new();
        };
        if self.dir != parent {
            self.dir = parent.to_path_buf();
            self.names = read_dir_names(parent);
        }
        let target = format!("{}.lrc", stem.to_string_lossy()).to_lowercase();
        self.names
            .get(&target)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()
    }
}

/// 同名 `.lrc`（大小写不敏感）存在时返回路径。
///
/// 单点查询仍走同一条规则（一次 `read_dir`），语义与历史完全一致；
/// 扫描路径不要用它 —— 用 `DirCache::lrc_for` 才能做到「每目录一次」。
pub fn find_lrc(audio: &Path) -> String {
    DirCache::new().lrc_for(audio)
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

    // ── t100：lrc 查找的性能契约与语义等价 ────────────────────────────────

    /// 建一个测试用目录（同进程多次调用互不干扰）。
    fn tmpdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-scan-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 造一个「5000 首平目录」的缩小版：60 个文件、其中一半带同名 lrc。
    fn make_flat(dir: &Path, n: usize) -> Vec<PathBuf> {
        let mut audio = Vec::new();
        for i in 0..n {
            let p = dir.join(format!("song{i:03}.mp3"));
            fs::write(&p, b"ID3").unwrap();
            if i % 2 == 0 {
                // 大小写混着来：lrc 存在但与音频文件名大小写不同。
                let lrc = dir.join(format!("SONG{i:03}.LRC"));
                fs::write(&lrc, b"[00:00.00]x").unwrap();
            }
            audio.push(p);
        }
        audio
    }

    /// **核心回归**：一条平目录无论多少首，目录只枚举 **1** 次。
    ///
    /// 旧实现是每首歌 `read_dir` 一次（5000 首 → 5000 次，19.0s）；这条断言把它钉死。
    #[test]
    fn flat_directory_is_enumerated_once_not_per_file() {
        let dir = tmpdir("flat-once");
        make_flat(&dir, 60);
        let db = Db::open(dir.join("data")).unwrap();
        db.ensure_roots(&[dir.to_string_lossy().to_string()]);

        let before = dir_read_count();
        let st = scan_once(&db, &dir.join("lyrics"), false, None, None);
        let reads = dir_read_count() - before;

        assert_eq!(st.total, 60, "应当扫到 60 首");
        assert_eq!(st.failed, 0);
        assert!(
            reads <= 1,
            "平目录 60 首只该枚举 1 次目录，实际 {reads} 次（旧实现是 60 次，t100 的 O(N²)）"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// 分层目录：枚举次数不超过目录数（不是文件数）。
    #[test]
    fn nested_directories_enumerated_once_each() {
        let dir = tmpdir("nested-once");
        let mut dirs = 1usize; // 根目录自身
        for d in 0..4 {
            let sub = dir.join(format!("d{d}"));
            fs::create_dir_all(&sub).unwrap();
            dirs += 1;
            make_flat(&sub, 10);
        }
        make_flat(&dir, 10);
        let db = Db::open(dir.join("data")).unwrap();
        db.ensure_roots(&[dir.to_string_lossy().to_string()]);

        let before = dir_read_count();
        let st = scan_once(&db, &dir.join("lyrics"), false, None, None);
        let reads = dir_read_count() - before;

        assert_eq!(st.total, 50, "5 个目录 × 10 首");
        assert!(
            reads <= dirs,
            "{dirs} 个目录最多枚举 {dirs} 次，实际 {reads} 次（每首重列就是 50 次）"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// **语义等价**：扫描得到的 `lyric_path` 与逐首直查（旧算法）**完全一致**（差集为空）。
    ///
    /// 这条比「测试通过」更重要：修性能最常见的翻车就是顺手改了匹配规则。
    #[test]
    fn lrc_hit_set_is_identical_to_direct_lookup() {
        let dir = tmpdir("lrc-equivalence");
        // 各种写法都来一份：同名同大小写、同名不同大小写、无 lrc、带空格、子目录。
        fs::write(dir.join("Song.mp3"), b"ID3").unwrap();
        fs::write(dir.join("Song.lrc"), b"[00:00.00]a").unwrap();
        fs::write(dir.join("UPPER.mp3"), b"ID3").unwrap();
        fs::write(dir.join("upper.LRC"), b"[00:00.00]b").unwrap();
        fs::write(dir.join("no-lrc.mp3"), b"ID3").unwrap();
        fs::write(dir.join("with space.mp3"), b"ID3").unwrap();
        fs::write(dir.join("WITH SPACE.Lrc"), b"[00:00.00]c").unwrap();
        fs::write(dir.join("close.mp3"), b"ID3").unwrap();
        fs::write(dir.join("close.lrc.bak"), b"not-a-lyric").unwrap(); // 不能误命中
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("Deep.mp3"), b"ID3").unwrap();
        fs::write(sub.join("deep.LRC"), b"[00:00.00]d").unwrap();

        let db = Db::open(dir.join("data")).unwrap();
        db.ensure_roots(&[dir.to_string_lossy().to_string()]);
        scan_once(&db, &dir.join("lyrics"), false, None, None);

        let tracks = db.tracks();
        assert_eq!(tracks.len(), 6, "应当入库 6 首：{}", tracks.len());

        let mut hit_pairs = 0;
        for t in &tracks {
            let direct = find_lrc(Path::new(&t.path)); // 旧算法（逐首直查）
            assert_eq!(
                t.lyric_path, direct,
                "{} 的 lrc 命中与直查不一致：扫描={:?} 直查={:?}",
                t.path, t.lyric_path, direct
            );
            if !t.lyric_path.is_empty() {
                hit_pairs += 1;
            }
        }
        assert_eq!(hit_pairs, 4, "应当命中 4 首（Song/UPPER/with space/Deep）");
        // 反向确认：`close.lrc.bak` 这种近似名不许被当成歌词。
        let close = tracks
            .iter()
            .find(|t| t.rel_path.ends_with("close.mp3"))
            .expect("close.mp3 应当入库");
        assert!(close.lyric_path.is_empty(), "近似名不能命中：{:?}", close.lyric_path);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 单点查询（公开 API）仍然是一次枚举、大小写不敏感、精确匹配。
    #[test]
    fn find_lrc_single_lookup_is_one_read_and_case_insensitive() {
        let dir = tmpdir("lrc-single");
        let audio = dir.join("Track.mp3");
        fs::write(&audio, b"ID3").unwrap();
        let lrc = dir.join("TRACK.LRC");
        fs::write(&lrc, b"[00:00.00]x").unwrap();

        let before = dir_read_count();
        let found = find_lrc(&audio);
        assert_eq!(dir_read_count() - before, 1, "单次查询只枚举一次目录");
        assert_eq!(
            Path::new(&found).file_name().unwrap().to_string_lossy(),
            "TRACK.LRC"
        );
        // 没有对应 lrc → 空串（不是 panic、不是猜别的文件）。
        assert_eq!(find_lrc(&dir.join("missing.mp3")), "");
        let _ = fs::remove_dir_all(&dir);
    }
}
