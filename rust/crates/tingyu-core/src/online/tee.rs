//! 边听边存（tee）：试听在线歌曲时把音频字节**同时**落盘，听完自动转正入库。
//!
//! 逐条对齐 Go `tingyu/tee.go`。三条约束决定了这里的形状，抄注释也抄约束：
//!
//! 1. `/preview` 必须继续支持浏览器拖进度条 —— 客户端自己发 `Range` 时只做**纯代理**，
//!    不落盘（`tee.rs` Go 注释 #1）。把某个区间追加进 `.part` 会让文件出现空洞，
//!    下次续传直接废掉。
//! 2. 试听随时可能被切歌/断网打断 —— `.part` 留在 `DATA_DIR/tee` 里，下次同一首
//!    **从断点续传**（向上游发 `Range: bytes=N-`），曲库目录里始终不出现半截文件。
//! 3. 源站偶尔只给试听片段（`Content-Length` 是整首、实际只有 30 秒）——
//!    **转正要求「读完整」且「≥ 预期长度 90%」两个条件同时成立**，否则宁可留着
//!    `.part`，也不把残缺文件塞进曲库。
//!
//! 这个模块只负责**字节层**：`.part` 生命周期、并发上限、过期清理、文件名清洗、
//! 不覆盖落点、跨卷搬运。至于「转正后补歌词/封面、触发扫描」是 server 层的事
//!（Go 在 `tee.go:387` 的 `go func(){ enrichDownloaded; sc.Start() }()`），
//! 放在 core 会把 `tingyu-sources` 的元数据链路硬拽进来。
//!
//! 开关口径同 Go `tee.go:57-66`：默认**关闭**，只有显式 `SY_TEE=1/true/on/yes`
//! 才落盘。早期默认开，导致「在线列表点两下就多出整首歌」——那是副作用不是功能。

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// 同时落盘上限，超出淘汰最旧的一个（Go `tee.go:37`）。
pub const MAX_CONCURRENT: usize = 3;
/// `.part` 过期时间（Go `tee.go:38`）。
pub const PART_TTL: Duration = Duration::from_secs(24 * 3600);
/// 清理扫描最小间隔（Go `tee.go:39`）。
pub const SWEEP_EVERY: Duration = Duration::from_secs(3600);
/// 转发/落盘分块（Go `tee.go:40`，64 KiB）。
pub const CHUNK_SIZE: usize = 64 << 10;
/// 文件名长度上限（Go `tee.go:41`）。
pub const NAME_MAX_CHARS: usize = 120;

/// 读 `SY_TEE` 开关：默认关闭，只有显式 `1/true/on/yes` 才开启。
///
/// 对齐 Go `tee.go:57-66`（`teeEnabled`）。空值也算关闭 —— 「忘记配」不等于「要开」。
pub fn enabled() -> bool {
    enabled_with(|k| std::env::var(k).ok())
}

fn enabled_with(get: impl Fn(&str) -> Option<String>) -> bool {
    let raw = get("SY_TEE").unwrap_or_default();
    let v = raw.trim().to_ascii_lowercase();
    !matches!(
        v.as_str(),
        "" | "0" | "false" | "off" | "no" | "disable" | "disabled"
    )
}

/// 落盘句柄的错误：同一首正在写（这次走纯代理），或磁盘/文件出错。
#[derive(Debug)]
pub enum TeeError {
    /// 同一首歌已经有 `.part` 在写（Go `errTeeBusy`）。
    Busy,
    Io(String),
}

impl std::fmt::Display for TeeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TeeError::Busy => f.write_str("tee: 同一首歌正在落盘"),
            TeeError::Io(e) => write!(f, "tee: {e}"),
        }
    }
}

impl std::error::Error for TeeError {}

/// 一个 `.part` 的独占写句柄。
///
/// 并发淘汰会从别的线程把它关掉，所以**每次写之前都要确认还没被关**
/// （Go `teeSession.write` 同样持锁检查 `dead || f == nil`）。
pub struct TeeSession {
    key: String,
    part: PathBuf,
    file: Mutex<Option<File>>,
    wrote: AtomicI64,
    dead: AtomicBool,
}

impl TeeSession {
    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn part(&self) -> &Path {
        &self.part
    }

    /// 已写入字节数（含续传时继承的前缀长度）。
    pub fn size(&self) -> i64 {
        self.wrote.load(Ordering::Relaxed)
    }

    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if self.dead.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Other, "tee: 已停止写入"));
        }
        let Some(f) = guard.as_mut() else {
            return Err(io::Error::new(io::ErrorKind::Other, "tee: 已停止写入"));
        };
        let n = f.write(buf)?;
        self.wrote.fetch_add(n as i64, Ordering::Relaxed);
        Ok(n)
    }

    /// 关闭句柄但**保留** `.part`（留给下次续传）。
    pub fn flush(&self) {
        let mut guard = self.file.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut f) = guard.take() {
            let _ = f.flush();
        }
    }

    /// 停写并删掉 `.part`（`.part` 已失效时用）。
    pub fn discard(&self) {
        self.dead.store(true, Ordering::Relaxed);
        {
            let mut guard = self.file.lock().unwrap_or_else(|e| e.into_inner());
            guard.take();
        }
        let _ = fs::remove_file(&self.part);
    }
}

struct Inner {
    active: HashMap<String, Arc<TeeSession>>,
    /// 启动顺序，队头最旧（Go `teeManager.order`）。
    order: Vec<Arc<TeeSession>>,
    last_sweep: Option<Instant>,
}

/// `.part` 的管家：并发上限、续传、过期清理。
pub struct TeeStore {
    dir: PathBuf,
    inner: Mutex<Inner>,
}

impl TeeStore {
    /// 打开（必要时创建）`<data>/tee` 目录。对齐 Go `tee.go:270`（`os.MkdirAll`）。
    pub fn open(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(TeeStore {
            dir,
            inner: Mutex::new(Inner {
                active: HashMap::new(),
                order: Vec::new(),
                last_sweep: None,
            }),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 取某首歌的落盘句柄。
    ///
    /// - 同一首已经在写 → [`TeeError::Busy`]（调用方这次就走纯代理，Go 同）；
    /// - 并发已满 → 淘汰最旧的一个（删它的 `.part` 并停写）；
    /// - `resume=true` 时以追加方式打开，`size()` 从已有文件长度起算。
    pub fn acquire(&self, key: &str, resume: bool) -> Result<Arc<TeeSession>, TeeError> {
        let part = self.part_path(key);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.active.contains_key(key) {
            return Err(TeeError::Busy);
        }
        while inner.order.len() >= MAX_CONCURRENT {
            let old = inner.order.remove(0);
            if let Some(cur) = inner.active.get(old.key()) {
                if Arc::ptr_eq(cur, &old) {
                    inner.active.remove(old.key());
                }
            }
            old.discard();
        }
        let mut opts = OpenOptions::new();
        opts.create(true).write(true);
        if resume {
            opts.append(true);
        } else {
            opts.truncate(true);
        }
        let file = opts.open(&part).map_err(|e| TeeError::Io(e.to_string()))?;
        let mut wrote = 0i64;
        if resume {
            if let Ok(meta) = file.metadata() {
                wrote = meta.len() as i64;
            }
        }
        let sess = Arc::new(TeeSession {
            key: key.to_string(),
            part,
            file: Mutex::new(Some(file)),
            wrote: AtomicI64::new(wrote),
            dead: AtomicBool::new(false),
        });
        inner.active.insert(key.to_string(), sess.clone());
        inner.order.push(sess.clone());
        Ok(sess)
    }

    /// 释放句柄（保留 `.part`）。句柄自身已 `discard` 过也安全。
    pub fn release(&self, sess: &Arc<TeeSession>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cur) = inner.active.get(sess.key()) {
            if Arc::ptr_eq(cur, sess) {
                inner.active.remove(sess.key());
            }
        }
        inner.order.retain(|x| !Arc::ptr_eq(x, sess));
    }

    pub fn active(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .len()
    }

    pub fn part_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.part"))
    }

    /// 已有 `.part` 的长度，0 表示没有（也是续传时向上游要的起点）。
    pub fn part_size(&self, key: &str) -> i64 {
        fs::metadata(self.part_path(key))
            .map(|m| m.len() as i64)
            .unwrap_or(0)
    }

    /// 限频清理：第一次调用就扫一次，之后每小时最多一次。返回删掉的个数。
    ///
    /// 对齐 Go `tee.go:203-223`（`sweepIfDue`）：正在写的 `.part` 一律跳过。
    pub fn sweep_if_due(&self) -> usize {
        self.sweep_if_due_with(PART_TTL)
    }

    pub fn sweep_if_due_with(&self, ttl: Duration) -> usize {
        let busy: Vec<PathBuf> = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            if let Some(last) = inner.last_sweep {
                if now.duration_since(last) < SWEEP_EVERY {
                    return 0;
                }
            }
            inner.last_sweep = Some(now);
            inner.active.values().map(|s| s.part.clone()).collect()
        };
        sweep_stale(&self.dir, ttl, &busy)
    }
}

/// 删掉 `dir` 下超过 `ttl` 的 `.part`，`busy` 里的跳过；返回删掉的个数。
///
/// 用**文件修改时间**而不是创建时间：续传会刷新 mtime，正在被追写的文件不会被误删。
pub fn sweep_stale(dir: &Path, ttl: Duration, busy: &[PathBuf]) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0;
    for e in entries.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("part") {
            continue;
        }
        if busy.iter().any(|b| b == &path) {
            continue;
        }
        let Ok(meta) = e.metadata() else {
            continue;
        };
        let age = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .unwrap_or_default();
        if age < ttl {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 落盘键：`sha1(source:id)` 的 hex，与 Go `tee.go:277`（`sha1hex`）同一口径。
pub fn part_key(source: &str, id: &str) -> String {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(format!("{}:{}", source.trim(), id.trim()).as_bytes());
    hex::encode(h.finalize())
}

/// 按 `Content-Type` 猜扩展名（Go `tee.go:474` `teeExtFor`）。
///
/// sidecar 不透出源文件路径，只能这样定；认不出的一律 `.mp3`（Go 同）。
pub fn ext_for_content_type(ct: &str) -> &'static str {
    let mt = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match mt.as_str() {
        "audio/mpeg" | "audio/mp3" | "audio/mpeg3" | "audio/x-mpeg-3" => ".mp3",
        "audio/flac" | "audio/x-flac" => ".flac",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => ".m4a",
        "audio/aac" | "audio/x-aac" => ".aac",
        "audio/ogg" | "audio/opus" => ".ogg",
        "audio/wav" | "audio/x-wav" | "audio/wave" => ".wav",
        _ => ".mp3",
    }
}

/// 复刻 sidecar 的命名习惯：`<歌名> - <歌手> [<专辑>]`（Go `tee.go:493`）。
pub fn file_stem(name: &str, singer: &str, album: &str, id: &str) -> String {
    let mut base = format!("{} - {}", name.trim(), singer.trim());
    base = base.trim_matches(|c: char| c == ' ' || c == '-').to_string();
    if base.is_empty() {
        base = id.trim().to_string();
    }
    let album = album.trim();
    if !album.is_empty() {
        base = format!("{base} [{album}]");
    }
    sanitize_name(&base)
}

/// 清洗文件名：非法字符、控制字符、前后空白点、Windows 保留名、超长。
///
/// 对齐 Go `tee.go:517`（`sanitizeTeeName`）。Windows 上 `CON/PRN/AUX/NUL/COM1-9/LPT1-9`
/// 是设备名，落盘会直接失败，所以加下划线前缀保留可读性。
pub fn sanitize_name(raw: &str) -> String {
    let mut text: String = raw
        .chars()
        .map(|c| match c {
            '\r' | '\n' | '\t' => ' ',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    for bad in ['\\', '/', ':', '*', '?', '"', '<', '>', '|'] {
        text = text.replace(bad, "_");
    }
    text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text = text.trim_matches(|c: char| c == '.' || c == ' ').to_string();
    if text.is_empty() {
        text = "track".into();
    }
    let head = text.split('.').next().unwrap_or("").to_ascii_uppercase();
    if is_reserved_name(&head) {
        text = format!("_{text}");
    }
    if text.chars().count() > NAME_MAX_CHARS {
        text = text.chars().take(NAME_MAX_CHARS).collect();
        text = text.trim_matches(|c: char| c == '.' || c == ' ').to_string();
    }
    if text.is_empty() {
        text = "track".into();
    }
    text
}

fn is_reserved_name(upper: &str) -> bool {
    matches!(upper, "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit()
            && upper.as_bytes()[3] != b'0')
}

/// 取一个不冲突的落点：重名加 ` (n)`，**绝不覆盖**已有曲目（Go `tee.go:548`）。
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut candidate = dir.join(format!("{stem}{ext}"));
    for i in 1..=1000 {
        if !candidate.exists() {
            return candidate;
        }
        candidate = dir.join(format!("{stem} ({i}){ext}"));
    }
    candidate
}

/// 把 `.part` 搬到曲库。`DATA_DIR` 与曲库可能不在同一挂载点，
/// 跨卷 `rename` 会失败，退回「复制到临时文件再改名」，保证不留半截文件
/// （Go `tee.go:556` `teeMoveFile`）。
pub fn move_file(src: &Path, dst: &Path) -> io::Result<()> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let mut input = File::open(src)?;
    let tmp = PathBuf::from(format!("{}.ty-tmp", dst.display()));
    let mut out = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&tmp)?;
    if let Err(e) = io::copy(&mut input, &mut out) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = out.sync_all() {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    drop(out);
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::remove_file(src)
}

/// 把 `.part` 里已有的前缀回放给客户端。返回回放的字节数。
pub fn replay_part(out: &mut dyn Write, path: &Path, size: i64) -> i64 {
    let Ok(mut f) = File::open(path) else {
        return 0;
    };
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut total = 0i64;
    while total < size {
        let want = std::cmp::min(buf.len() as i64, size - total) as usize;
        match f.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => {
                if out.write_all(&buf[..n]).is_err() {
                    break;
                }
                total += n as i64;
            }
            Err(_) => break,
        }
    }
    total
}

/// 客户端发的是不是「从头开始」的 Range（等价于没发）。
pub fn is_zero_range(h: &str) -> bool {
    h.trim().eq_ignore_ascii_case("bytes=0-")
}

/// 取 `bytes=12345-` 里的起始偏移；解析不出来返回 `None`（Go 返回 -1）。
pub fn parse_range_start(h: &str) -> Option<u64> {
    let t = h.trim();
    let rest = t.strip_prefix("bytes=").or_else(|| {
        // 大小写不敏感（Go 也 toLower 后比前缀）
        if t.len() >= 6 && t[..6].eq_ignore_ascii_case("bytes=") {
            Some(&t[6..])
        } else {
            None
        }
    })?;
    let spec = rest.split(',').next().unwrap_or("").trim();
    let head = spec.split('-').next().unwrap_or("").trim();
    head.parse::<u64>().ok()
}

/// 从 `Content-Range: bytes 100-199/1234` 里取本次响应实际从哪个字节开始。
pub fn parse_content_range_start(h: &str) -> Option<u64> {
    let mut parts = h.trim().splitn(2, ' ');
    let _unit = parts.next()?;
    let spec = parts.next()?.trim();
    let head = spec.split('-').next()?.trim();
    head.parse::<u64>().ok()
}

/// 从 `Content-Range` 里取整首长度；`*` / 缺失返回 0。
pub fn parse_content_range_total(h: &str) -> u64 {
    let Some((_, tail)) = h.rsplit_once('/') else {
        return 0;
    };
    let t = tail.trim();
    if t.is_empty() || t == "*" {
        return 0;
    }
    t.parse::<u64>().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("tingyu-tee-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn switch_defaults_off_and_only_explicit_truthy_turns_on() {
        assert!(!enabled_with(|_| None));
        for off in ["", "0", "false", "off", "no", "disabled", " 0 "] {
            assert!(!enabled_with(|_| Some(off.to_string())), "{off:?} 必须关闭");
        }
        for on in ["1", "true", "on", "yes", " TRUE "] {
            assert!(enabled_with(|_| Some(on.to_string())), "{on:?} 必须开启");
        }
    }

    #[test]
    fn session_appends_and_reports_size() {
        let dir = tmpdir("append");
        let store = TeeStore::open(&dir).unwrap();
        let key = part_key("netease", "1005");
        let s = store.acquire(&key, false).unwrap();
        s.write(&[1u8; 100]).unwrap();
        s.write(&[2u8; 50]).unwrap();
        assert_eq!(s.size(), 150);
        s.flush();
        store.release(&s);

        // 续传：以追加方式打开，size 从已有长度起算
        let s2 = store.acquire(&key, true).unwrap();
        assert_eq!(s2.size(), 150, "续传必须继承已有前缀长度");
        s2.write(&[3u8; 10]).unwrap();
        s2.flush();
        assert_eq!(store.part_size(&key), 160);
        store.release(&s2);
    }

    #[test]
    fn second_acquire_of_same_track_is_busy() {
        let dir = tmpdir("busy");
        let store = TeeStore::open(&dir).unwrap();
        let key = part_key("kuwo", "42");
        let _held = store.acquire(&key, false).unwrap();
        match store.acquire(&key, false) {
            Err(TeeError::Busy) => {}
            other => panic!("同一首必须 Busy，实际 {:?}", other.map(|s| s.key().to_string())),
        }
    }

    #[test]
    fn concurrency_cap_evicts_oldest_and_removes_its_part() {
        let dir = tmpdir("cap");
        let store = TeeStore::open(&dir).unwrap();
        let mut keys = Vec::new();
        for i in 0..MAX_CONCURRENT {
            let k = part_key("netease", &i.to_string());
            let s = store.acquire(&k, false).unwrap();
            s.write(b"abc").unwrap();
            s.flush();
            keys.push(k);
        }
        assert_eq!(store.active(), MAX_CONCURRENT);
        let newest = part_key("netease", "new");
        let _s = store.acquire(&newest, false).unwrap();
        assert_eq!(store.active(), MAX_CONCURRENT, "上限恒定，不允许超");
        assert!(!store.part_path(&keys[0]).exists(), "最旧的 .part 必须被删掉");
        assert!(store.part_path(&keys[1]).exists(), "次旧的还在");
    }

    #[test]
    fn sweep_removes_only_stale_parts_and_skips_active() {
        let dir = tmpdir("sweep");
        let store = TeeStore::open(&dir).unwrap();
        let stale = dir.join("stale.part");
        fs::write(&stale, b"x").unwrap();
        let busy = dir.join("busy.part");
        fs::write(&busy, b"x").unwrap();
        // 用一个已存在的活跃会话把 busy.part 占住
        let held = store.acquire("busy", false).unwrap();
        assert_eq!(held.size(), 0, "非续传是截断打开");

        assert_eq!(store.sweep_if_due_with(Duration::ZERO), 1, "只删非活跃的过期 .part");
        assert!(!stale.exists());
        assert!(busy.exists(), "正在写的 .part 不能被清理");
        // 同一小时内再调不重复扫
        fs::write(dir.join("again.part"), b"x").unwrap();
        assert_eq!(store.sweep_if_due_with(Duration::ZERO), 0, "限频：一小时内只扫一次");
        store.release(&held);
    }

    #[test]
    fn name_is_sanitized_like_go() {
        assert_eq!(sanitize_name("a/b:c*d?e\"f<g>h|i"), "a_b_c_d_e_f_g_h_i");
        assert_eq!(sanitize_name("  歌名  -  歌手  "), "歌名 - 歌手");
        assert_eq!(sanitize_name("   "), "track");
        assert_eq!(sanitize_name("..."), "track", "只有点也作废");
        assert_eq!(sanitize_name("CON"), "_CON", "Windows 设备名要躲开");
        assert_eq!(sanitize_name("com1.txt"), "_com1.txt");
        assert_eq!(sanitize_name("com0"), "com0", "COM0 不是设备名");
        let long = "字".repeat(200);
        assert_eq!(sanitize_name(&long).chars().count(), NAME_MAX_CHARS);
        // 换行/控制字符
        assert_eq!(sanitize_name("a\nb\tc\u{7f}d"), "a b c_d");
    }

    #[test]
    fn stem_follows_sidecar_habit() {
        assert_eq!(
            file_stem("晴天", "周杰伦", "叶惠美", "186016"),
            "晴天 - 周杰伦 [叶惠美]"
        );
        assert_eq!(file_stem("", "", "", "186016"), "186016", "空名回落到 id");
        assert_eq!(file_stem("歌", "", "", ""), "歌");
    }

    #[test]
    fn unique_path_never_overwrites() {
        let dir = tmpdir("unique");
        let first = unique_path(&dir, "晴天 - 周杰伦", ".mp3");
        assert_eq!(first.file_name().unwrap(), "晴天 - 周杰伦.mp3");
        fs::write(&first, b"x").unwrap();
        let second = unique_path(&dir, "晴天 - 周杰伦", ".mp3");
        assert_eq!(second.file_name().unwrap(), "晴天 - 周杰伦 (1).mp3");
    }

    #[test]
    fn move_file_works_and_removes_source() {
        let dir = tmpdir("move");
        let src = dir.join("a.part");
        fs::write(&src, b"12345").unwrap();
        let sub = dir.join("在线");
        fs::create_dir_all(&sub).unwrap();
        let dst = sub.join("a.mp3");
        move_file(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(fs::read(&dst).unwrap(), b"12345");
    }

    #[test]
    fn range_helpers_match_go() {
        assert!(is_zero_range("bytes=0-"));
        assert!(is_zero_range(" BYTES=0- "));
        assert!(!is_zero_range("bytes=0-100"));
        assert_eq!(parse_range_start("bytes=12345-"), Some(12345));
        assert_eq!(parse_range_start("Bytes=7-99"), Some(7));
        assert_eq!(parse_range_start("bytes=0-10,20-30"), Some(0), "多段只认第一段");
        assert_eq!(parse_range_start("bytes=-500"), None, "后缀语法不是起点");
        assert_eq!(parse_range_start("items=1-2"), None);
        assert_eq!(
            parse_content_range_start("bytes 100-199/1234"),
            Some(100)
        );
        assert_eq!(parse_content_range_total("bytes 100-199/1234"), 1234);
        assert_eq!(parse_content_range_total("bytes 0-0/*"), 0);
        assert_eq!(parse_content_range_total("garbage"), 0);
    }

    #[test]
    fn ext_mapping_matches_go_table() {
        assert_eq!(ext_for_content_type("audio/mpeg"), ".mp3");
        assert_eq!(ext_for_content_type("audio/mpeg; charset=binary"), ".mp3");
        assert_eq!(ext_for_content_type("audio/flac"), ".flac");
        assert_eq!(ext_for_content_type("audio/mp4"), ".m4a");
        assert_eq!(ext_for_content_type("audio/aac"), ".aac");
        assert_eq!(ext_for_content_type("audio/ogg"), ".ogg");
        assert_eq!(ext_for_content_type("audio/wav"), ".wav");
        assert_eq!(ext_for_content_type("application/octet-stream"), ".mp3");
        assert_eq!(ext_for_content_type(""), ".mp3");
    }

    #[test]
    fn replay_part_writes_exact_prefix() {
        let dir = tmpdir("replay");
        let p = dir.join("x.part");
        fs::write(&p, b"0123456789").unwrap();
        let mut out = Vec::new();
        assert_eq!(replay_part(&mut out, &p, 4), 4);
        assert_eq!(out, b"0123");
        let mut out2 = Vec::new();
        assert_eq!(replay_part(&mut out2, &p, 100), 10, "要的比有的多就只给有的");
        assert_eq!(out2, b"0123456789");
    }
}
