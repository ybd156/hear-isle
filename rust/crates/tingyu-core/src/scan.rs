//! 曲库扫描：单飞、增量、可取消。
//!
//! 与 Go 版 `scan.go` 的关键行为一致：
//! - size/mtime 未变直接复用旧记录（10 万首重扫也是秒级）；
//! - ID = shortID(root + "\0" + relPath)，重扫/重启/搬库不变；
//! - 扫描收尾才 prune，中途停止不会误删索引；
//! - 用户手动移除过的 `root\0rel` 记在 Ignored，重扫不复活。

use crate::meta::{detect_format, fill_from_filename, parse_audio, ParsedMeta};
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
    /// 扫描到内嵌封面时把图片落进封面库并返回 cover_key（server 注入）。
    cover_sink: Option<CoverSink>,
}

/// 内嵌封面入库钩子：给一个音频文件路径，返回封面库里的 key。
pub type CoverSink = Arc<dyn Fn(&Path) -> Option<String> + Send + Sync>;

impl Scanner {
    pub fn new(db: Arc<Db>, lyrics_dir: impl Into<PathBuf>) -> Self {
        Self {
            db,
            lyrics_dir: lyrics_dir.into(),
            state: Arc::new(Mutex::new(ScanState::default())),
            stop: Arc::new(AtomicBool::new(false)),
            running: Arc::new(AtomicBool::new(false)),
            done: Arc::new(AtomicI32::new(0)),
            cover_sink: None,
        }
    }

    /// 注入封面入库钩子（见 [`CoverSink`]）。
    pub fn with_cover_sink(mut self, sink: CoverSink) -> Self {
        self.cover_sink = Some(sink);
        self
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
        let sink = self.cover_sink.clone();
        std::thread::spawn(move || {
            let mut st = scan_once_with(&db, &lyrics, force, Some(&stop), Some(&done), sink.as_ref());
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
    scan_once_with(db, lyrics_dir, force, stop, done, None)
}

/// 同 [`scan_once`]，额外接受内嵌封面入库钩子。
pub fn scan_once_with(
    db: &Db,
    lyrics_dir: &Path,
    force: bool,
    stop: Option<&AtomicBool>,
    done: Option<&AtomicI32>,
    cover_sink: Option<&CoverSink>,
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
        match scan_one(
            db,
            &settings,
            &root,
            &path,
            &mut seen,
            force,
            &mut dirs,
            cover_sink,
        ) {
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
    cover_sink: Option<&CoverSink>,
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

    // 增量：size/mtime 都没变就复用旧记录 —— 但旧记录里时长/码率/采样率是空的
    // （早先解析失败或下载扩展名与内容不符时落下的 0），要重读元数据修回来。
    if !force {
        if let Some(p) = &prev {
            if p.size == size && p.mtime == mtime && !meta_incomplete(p) {
                // 老记录只有 has_cover 标记、没挂 cover_key 的，顺手把内嵌封面入库。
                if p.cover_key.is_empty() && p.has_cover {
                    if let Some(sink) = cover_sink {
                        if let Some(key) = sink(path) {
                            let mut fixed = p.clone();
                            fixed.cover_key = key;
                            db.upsert_track(fixed);
                            return ScanOutcome::Updated;
                        }
                    }
                }
                return ScanOutcome::Skipped;
            }
        }
    }

    let name = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let format = detect_format(&name).unwrap_or("mp3");

    let mut m = match parse_audio(path, format) {
        Ok(m) => m,
        Err(e) => {
            tracing::debug!("[scan] 元数据解析失败，改用旧记录/文件名：{} ({e})", path.display());
            match &prev {
                // 解析失败时保留旧记录里已有的元数据，别把好数据清成 0。
                Some(p) => ParsedMeta {
                    title: p.title.clone(),
                    artist: p.artist.clone(),
                    album_artist: p.album_artist.clone(),
                    album: p.album.clone(),
                    genre: p.genre.clone(),
                    year: p.year,
                    track_no: p.track_no,
                    disc_no: p.disc_no,
                    duration: p.duration,
                    bitrate: p.bitrate,
                    sample_rate: p.sample_rate,
                    channels: p.channels,
                    bits_per_sample: p.bits_per_sample,
                    format: if p.format.is_empty() { format.to_string() } else { p.format.clone() },
                    has_cover: p.has_cover,
                },
                None => ParsedMeta {
                    format: format.to_string(),
                    ..Default::default()
                },
            }
        }
    };
    fill_from_filename(&mut m, &name, &settings.filename_rule);

    // 之前已经挂过封面的（用户上传/刮削/上次内嵌入库），重扫不要清掉。
    let mut cover_key = prev
        .as_ref()
        .map(|p| p.cover_key.clone())
        .filter(|k| !k.is_empty())
        .unwrap_or_default();
    if cover_key.is_empty() && m.has_cover {
        if let Some(sink) = cover_sink {
            if let Some(key) = sink(path) {
                cover_key = key;
            }
        }
    }
    let has_cover = m.has_cover || !cover_key.is_empty();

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
        cover_key,
        has_cover,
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

/// 旧记录元数据是否残缺（需要重读文件修复）。
fn meta_incomplete(t: &Track) -> bool {
    t.duration <= 0
        || t.sample_rate <= 0
        || t.format.trim().is_empty()
        || (t.bitrate <= 0 && t.format != "wav")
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

    // ── 下载/本地曲目元数据修复 ──────────────────────────────────────────────

    /// 合成一段 1 秒 8kHz 单声道 16bit 的 WAV。
    fn wav_1s() -> Vec<u8> {
        let sr = 8000u32;
        let data_len = sr * 2;
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data_len).to_le_bytes());
        v.extend_from_slice(b"WAVE");
        v.extend_from_slice(b"fmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&sr.to_le_bytes());
        v.extend_from_slice(&(sr * 2).to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&data_len.to_le_bytes());
        v.extend(std::iter::repeat(0u8).take(data_len as usize));
        v
    }

    /// 扩展名与内容不符（wav 存成 .mp3）也要按内容解析出时长/采样率/格式。
    #[test]
    fn mislabeled_extension_is_parsed_by_content() {
        let dir = tmpdir("mislabeled");
        fs::write(dir.join("song.mp3"), wav_1s()).unwrap();
        let db = Db::open(dir.join("data")).unwrap();
        db.ensure_roots(&[dir.to_string_lossy().to_string()]);
        let st = scan_once(&db, &dir.join("lyrics"), false, None, None);
        assert_eq!(st.added, 1);
        let t = &db.tracks()[0];
        assert_eq!(t.format, "wav", "格式应按内容识别");
        assert!(t.duration >= 1, "时长不应为 0：{}", t.duration);
        assert_eq!(t.sample_rate, 8000);
        assert_eq!(t.channels, 1);
        assert_eq!(t.bits_per_sample, 16);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 老记录里 duration/bitrate/sample_rate/format 为空：增量扫描（不 force）
    /// 也要重读文件修回来，修好后再扫则正常跳过。
    #[test]
    fn old_zero_metadata_is_repaired_without_force() {
        let dir = tmpdir("repair");
        fs::write(dir.join("song.mp3"), wav_1s()).unwrap();
        let db = Db::open(dir.join("data")).unwrap();
        db.ensure_roots(&[dir.to_string_lossy().to_string()]);
        scan_once(&db, &dir.join("lyrics"), false, None, None);
        let id = db.tracks()[0].id.clone();

        // 模拟旧版本落下的残缺记录。
        let mut broken = db.track(&id).unwrap();
        broken.duration = 0;
        broken.bitrate = 0;
        broken.sample_rate = 0;
        broken.format = String::new();
        db.upsert_track(broken);

        let st = scan_once(&db, &dir.join("lyrics"), false, None, None);
        assert_eq!(st.updated, 1, "残缺记录应被重解析修复");
        let fixed = db.track(&id).unwrap();
        assert!(fixed.duration >= 1);
        assert_eq!(fixed.sample_rate, 8000);
        assert_eq!(fixed.format, "wav");

        let st = scan_once(&db, &dir.join("lyrics"), false, None, None);
        assert_eq!(st.updated, 0, "修好后 size/mtime 未变应跳过");
        assert_eq!(st.added, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 内嵌封面在扫描时落进封面库并挂 cover_key；重扫不会把 cover_key 清掉。
    #[test]
    fn embedded_cover_is_attached_and_preserved_across_rescans() {
        use crate::media::cover::CoverStore;
        use lofty::{MimeType, Picture, PictureType, Probe, TagExt, TaggedFileExt};

        let dir = tmpdir("cover");
        let p = dir.join("song.flac");
        fs::write(&p, include_bytes!("media/testdata/tone.flac")).unwrap();
        {
            let mut tagged = Probe::open(&p).unwrap().guess_file_type().unwrap().read().unwrap();
            let tag = tagged.primary_tag_mut().expect("flac 应有 VorbisComments");
            // 封面库有最小体积限制（MIN_COVER_BYTES），用 256 字节的假 PNG。
            let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
            png.extend(std::iter::repeat(7u8).take(248));
            tag.push_picture(Picture::new_unchecked(
                PictureType::CoverFront,
                Some(MimeType::Png),
                None,
                png,
            ));
            tag.save_to_path(&p).unwrap();
        }

        let db = Db::open(dir.join("data")).unwrap();
        db.ensure_roots(&[dir.to_string_lossy().to_string()]);
        let store = Arc::new(CoverStore::open(dir.join("covers")).unwrap());
        let sink: CoverSink = {
            let store = store.clone();
            Arc::new(move |path: &Path| -> Option<String> {
                let bytes = crate::meta::extract_cover(path)?;
                store.put(&bytes)
            })
        };

        let st = scan_once_with(&db, &dir.join("lyrics"), false, None, None, Some(&sink));
        assert_eq!(st.added, 1);
        let t = &db.tracks()[0];
        assert!(t.has_cover, "has_cover 应为 true");
        assert!(!t.cover_key.is_empty(), "扫描应把内嵌封面挂成 cover_key");
        let key = t.cover_key.clone();
        assert!(
            store.path(&key).map(|p| p.exists()).unwrap_or(false),
            "封面文件应已落盘"
        );

        // force 重扫：已有 cover_key 不能被清掉。
        scan_once_with(&db, &dir.join("lyrics"), true, None, None, Some(&sink));
        let t2 = &db.tracks()[0];
        assert_eq!(t2.cover_key, key);
        let _ = fs::remove_dir_all(&dir);
    }
}
