//! 单实例锁：一个 `<data_dir>` 只允许一个听屿进程在跑（t95）。
//!
//! 为什么需要它（Go 版一直有，Rust 版没有）：端口只是「能不能 listening」的互斥，
//! 换一个 `-addr` 就完全绕过，而同一份 data 目录被两个进程同时写会互相覆盖
//! （`library.json` 后写者赢、封面索引各算各的、下载队列双跑）。
//!
//! 实现要点：
//! - 锁的是**操作系统级**的独占锁（Windows `LockFileEx` / Unix `flock`），不是
//!   「看 pid 文件猜」。进程被外部 Kill（t88 实测退出码 `-1`）时 OS 会自动释放，
//!   所以崩溃后能直接重启 —— 不需要「stale lock 强抢」这种会把「两个实例都在跑」
//!   掩盖掉的动作。
//! - 只锁 `.lock` 的**第 64 KiB 字节**（EOF 之后的越界区间，`LockFileEx` 允许）。
//!   整文件锁会让第二个实例读不到文件内容，也就报不出「占用的 pid / 监听地址」；
//!   把锁放到内容之外，`cat .lock` 就能直接看到是谁占着。
//! - 元数据（pid / 启动时间 / 监听地址 / 可执行路径）写在锁文件里，人 cat 一下就能看。
//! - **锁是唯一权威**：占用时无论对方 pid 是否还活着都不抢，只在文案里提示
//!   「若该 pid 已不存在说明上次异常退出，可删除 .lock 后重试」。

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 锁文件名（放在 `<data_dir>` 下）。
pub const LOCK_NAME: &str = ".lock";

/// 元数据从第 0 字节开始写（人可读，运维直接 `cat .lock`）。
const META_OFFSET: u64 = 0;

/// 锁的锚点：EOF 之后 64 KiB —— 与元数据不重叠，读内容不会被锁挡住。
/// 只有 Windows 分支（`LockFileEx`）需要指定偏移；Unix 用 `flock` 锁整文件，
/// 所以这里加 `cfg` 免得 Linux release 构建报 `constant is never used`。
#[cfg(windows)]
const LOCK_OFFSET: u64 = 64 * 1024;

/// 锁文件里记录的持有者信息。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Owner {
    pub pid: u32,
    pub started: String,
    pub addr: String,
    pub exe: String,
}

impl Owner {
    fn to_text(&self) -> String {
        format!(
            "pid={}\nstarted={}\naddr={}\nexe={}\n",
            self.pid, self.started, self.addr, self.exe
        )
    }

    fn parse(raw: &str) -> Self {
        let mut o = Owner::default();
        for line in raw.lines() {
            let line = line.trim_matches('\u{0}').trim();
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            match k.trim() {
                "pid" => o.pid = v.trim().parse().unwrap_or(0),
                "started" => o.started = v.trim().to_string(),
                "addr" => o.addr = v.trim().to_string(),
                "exe" => o.exe = v.trim().to_string(),
                _ => {}
            }
        }
        o
    }

    /// 占用时给运维看的一句话（pid 只是参考，锁才是权威）。
    fn busy_detail(&self, dir: &Path) -> String {
        let pid = if self.pid == 0 {
            "未知".to_string()
        } else {
            self.pid.to_string()
        };
        let mut extra = String::new();
        if !self.addr.is_empty() {
            extra.push_str(&format!("，监听 {}", self.addr));
        }
        if !self.started.is_empty() {
            extra.push_str(&format!("，启动于 {}", self.started));
        }
        format!(
            "{}（pid={pid}{extra}，若该 pid 已不存在说明上次异常退出，可删除 {} 后重试）",
            dir.display(),
            LOCK_NAME
        )
    }
}

/// 拿锁失败的两类原因。
#[derive(Debug)]
pub enum AcquireError {
    /// 目录已被别的实例占用；`owner` 是尽力读到的对方信息（读不到就是默认值）。
    Busy { owner: Owner },
    /// 连锁文件都建不出来/打不开（权限、只读目录、磁盘满…）。
    Io(String),
    /// 锁文件本身不可信（符号链接 / 硬链接 / 不是普通文件）。
    ///
    /// 这不是「打不开」，而是「打开了就会写错东西」：`create(true)` 会跟随链接，
    /// 于是 `.lock` 可能指向任意文件，`write_owner()` 一 truncate 就把别人的文件毁了。
    /// 这种必须**明确失败**，不许「忽略链接继续锁」。
    Unsafe(String),
}

impl AcquireError {
    /// 给 `fatal()` 用的 (reason, detail)。
    pub fn into_message(self, dir: &Path) -> (&'static str, String) {
        match self {
            AcquireError::Busy { owner } => (
                "数据目录已被另一个听屿实例占用",
                owner.busy_detail(dir),
            ),
            AcquireError::Io(e) => ("无法建立单实例锁", e),
            AcquireError::Unsafe(e) => ("拒绝使用被劫持的锁文件", e),
        }
    }
}

/// 一个真正握着的锁（`Drop` 时解锁并删文件）。
#[derive(Debug)]
pub struct LockHandle {
    path: PathBuf,
    file: Option<File>,
}

impl LockHandle {
    /// 单测要断言「锁文件就是 `<data>/.lock`」；运行期没人读，故仅测试构建保留。
    #[cfg(test)]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for LockHandle {
    fn drop(&mut self) {
        // 先解锁再关句柄：Windows 上句柄关闭本身也会解锁，但显式解锁能让
        // 「关闭 → 删文件」之间的窗口更小。
        if let Some(f) = self.file.as_ref() {
            let _ = os::unlock_range0(f);
        }
        self.file = None;
        // 删锁文件失败不算错误（只读目录、或别的进程刚好打开着）：
        // 锁已经放开，残留的空文件下次会被覆盖。
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(
                path = %self.path.display(),
                %e,
                "删除单实例锁文件失败（锁已释放，残留文件不影响下次启动）"
            ),
        }
    }
}

/// 全局持有的那把锁 —— `fatal()` 走 `process::exit`（不跑 Drop），得手动放。
static CURRENT: Mutex<Option<LockHandle>> = Mutex::new(None);

/// 在 `dir` 上拿独占锁，并写入 pid / 启动时间 / 监听地址。
///
/// 目录不存在会先建（`-data` 指向新路径是常见用法）。
pub fn lock_dir(dir: &Path, addr: &str) -> Result<LockHandle, AcquireError> {
    let me = Owner {
        pid: std::process::id(),
        started: crate::util::rfc3339(crate::util::now_unix()),
        addr: addr.to_string(),
        exe: std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
    };
    lock_dir_with_owner(dir, &me)
}

/// 同 [`lock_dir`]，但元数据由调用方给（单测用它模拟「上次异常退出留下的旧 pid」）。
fn lock_dir_with_owner(dir: &Path, me: &Owner) -> Result<LockHandle, AcquireError> {
    std::fs::create_dir_all(dir).map_err(|e| {
        AcquireError::Io(format!("创建数据目录 {} 失败：{e}", dir.display()))
    })?;
    let path = dir.join(LOCK_NAME);
    // 开文件之前先按「路径本身」看一眼：`.lock` 若是符号链接，`create(true)` 会
    // 跟着它去写目标文件（那条路径连 nlink 检查都救不了，因为目标可能是普通文件）。
    if let Some(reason) = suspicious_lock_path(&path) {
        return Err(AcquireError::Unsafe(reason));
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| {
            AcquireError::Io(format!("打开锁文件 {} 失败：{e}", path.display()))
        })?;

    // 再按**句柄**看一眼：硬链接是「同一份内容有多个名字」，`symlink_metadata`
    // 看不出区别（它就是个普通文件）。只有句柄级的链接计数能发现：
    // `.lock` 被 `mklink /H` 指向了受害者文件时，nlink 会是 2 ⇒ 拒绝。
    // 这一步必须在 `try_lock_range0` / `write_owner` **之前**：写元数据会 truncate。
    match os::link_count(&file) {
        Ok(1) => {}
        Ok(n) => {
            return Err(AcquireError::Unsafe(format!(
                "锁文件 {} 的链接数为 {n}（>1），说明它被硬链接到了别处；为免覆写那个文件，本次启动中止。请确认 {} 的来源后删除它再重试",
                path.display(),
                path.display()
            )))
        }
        Err(e) => {
            return Err(AcquireError::Io(format!(
                "无法读取锁文件 {} 的链接数：{e}",
                path.display()
            )))
        }
    }

    match os::try_lock_range0(&file) {
        Ok(true) => {}
        Ok(false) => {
            // 读不到对方信息不是错误：整文件锁的场景下读会失败，照样要给出提示。
            let owner = read_owner_from(&mut file).unwrap_or_default();
            return Err(AcquireError::Busy { owner });
        }
        Err(e) => {
            return Err(AcquireError::Io(format!(
                "在 {} 上加锁失败：{e}",
                path.display()
            )))
        }
    }

    // 拿到了锁：覆盖元数据（清掉上次残留的 pid/addr，避免误导）。
    if let Err(e) = write_owner(&mut file, me) {
        // 元数据写不进去不影响互斥（锁已经在手），但要留痕。
        tracing::warn!(path = %path.display(), %e, "写入单实例锁元数据失败（互斥仍然有效）");
    }
    Ok(LockHandle {
        path,
        file: Some(file),
    })
}

/// 拿锁并登记为「当前进程的锁」，直到 [`release_current`]（或进程结束）。
///
/// 为什么用全局而不是把 `LockHandle` 交给 `main` 保存：`fatal()` 走的是
/// `std::process::exit`，**不跑任何 Drop**；锁必须能在那条路径上被显式释放，
/// 否则每次「端口占用」都会留下一个 `.lock`。所以锁由本模块持有，`main` 在
/// 正常收尾处和 `fatal()` 里各调一次释放。
pub fn acquire(dir: &Path, addr: &str) -> Result<(), AcquireError> {
    let handle = lock_dir(dir, addr)?;
    let mut slot = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    // 同一进程重复拿锁（理论上不会发生）时先把旧的放掉，避免句柄泄漏。
    if let Some(old) = slot.take() {
        drop(old);
    }
    *slot = Some(handle);
    Ok(())
}

/// 释放「当前进程的锁」并删文件。给 `fatal()`（`process::exit` 不跑 Drop）用。
pub fn release_current() {
    if let Ok(mut slot) = CURRENT.lock() {
        if let Some(h) = slot.take() {
            drop(h);
        }
    }
}

/// 按「路径」做一次可疑性检查（符号链接 / 非普通文件）。
///
/// 和 [`os::link_count`] 分工：这里查的是**名字**（符号链接只有名字层面才看得出），
/// 那边查的是**句柄**（硬链接只有句柄层面的 nlink 才看得出）。
fn suspicious_lock_path(path: &Path) -> Option<String> {
    let md = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        // 不存在是常态：第一次启动就是在这里「准备创建」。
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => return Some(format!("无法检查锁文件 {}：{e}", path.display())),
    };
    let ft = md.file_type();
    if ft.is_symlink() {
        let target = std::fs::read_link(path)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "（读不出目标）".to_string());
        return Some(format!(
            "锁文件 {} 是一个符号链接（→ {target}），拒绝使用：写元数据会改到链接目标",
            path.display()
        ));
    }
    if !ft.is_file() {
        return Some(format!(
            "锁文件 {} 不是普通文件（目录/设备/其它特殊文件），拒绝使用",
            path.display()
        ));
    }
    None
}

fn write_owner(file: &mut File, owner: &Owner) -> io::Result<()> {
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(owner.to_text().as_bytes())?;
    file.flush()?;
    Ok(())
}

fn read_owner_from(file: &mut File) -> Option<Owner> {
    file.seek(SeekFrom::Start(META_OFFSET)).ok()?;
    let mut buf = String::new();
    file.read_to_string(&mut buf).ok()?;
    if buf.trim_matches('\u{0}').trim().is_empty() {
        return None;
    }
    Some(Owner::parse(&buf))
}

/// 读锁文件的持有者信息（只读；单测用，运行期的占用提示走 `acquire` 内部的句柄）。
#[cfg(test)]
pub fn read_owner(dir: &Path) -> Option<Owner> {
    let path = dir.join(LOCK_NAME);
    let mut f = File::open(path).ok()?;
    read_owner_from(&mut f)
}

#[cfg(windows)]
mod os {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;

    /// `OVERLAPPED` 的 C 布局（前 5 个字段，够 `LockFileEx` 用）。
    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    /// 目标区间已被别人锁住（`ERROR_LOCK_VIOLATION`）。
    const ERROR_LOCK_VIOLATION: i32 = 33;

    #[link(name = "kernel32")]
    extern "system" {
        fn LockFileEx(
            file: *mut c_void,
            flags: u32,
            reserved: u32,
            bytes_low: u32,
            bytes_high: u32,
            overlapped: *mut Overlapped,
        ) -> i32;
        fn UnlockFile(
            file: *mut c_void,
            offset_low: u32,
            offset_high: u32,
            bytes_low: u32,
            bytes_high: u32,
        ) -> i32;
        fn GetFileInformationByHandle(
            file: *mut c_void,
            info: *mut ByHandleFileInformation,
        ) -> i32;
    }

    /// `BY_HANDLE_FILE_INFORMATION`（winbase.h）。字段顺序/宽度必须一致 ——
    /// 结构体对不上时 `nNumberOfLinks` 会读到偏移错位的内存。
    #[repr(C)]
    struct ByHandleFileInformation {
        dw_file_attributes: u32,
        ft_creation_time: [u32; 2],
        ft_last_access_time: [u32; 2],
        ft_last_write_time: [u32; 2],
        dw_volume_serial_number: u32,
        n_file_size_high: u32,
        n_file_size_low: u32,
        n_number_of_links: u32,
        n_file_index_high: u32,
        n_file_index_low: u32,
    }

    /// 打开句柄的链接数（硬链接会让它 >1）。
    ///
    /// 为什么要走句柄而不是 `symlink_metadata`：硬链接在路径层面**就是**普通文件，
    /// 只有句柄信息里的 `nNumberOfLinks` 能看出「这份内容还有别的名字」。
    pub fn link_count(f: &File) -> io::Result<u32> {
        let mut info = ByHandleFileInformation {
            dw_file_attributes: 0,
            ft_creation_time: [0; 2],
            ft_last_access_time: [0; 2],
            ft_last_write_time: [0; 2],
            dw_volume_serial_number: 0,
            n_file_size_high: 0,
            n_file_size_low: 0,
            n_number_of_links: 0,
            n_file_index_high: 0,
            n_file_index_low: 0,
        };
        let ok = unsafe {
            GetFileInformationByHandle(f.as_raw_handle() as *mut c_void, &mut info)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.n_number_of_links)
    }

    /// 独占锁住 [`LOCK_OFFSET`] 处的 1 个字节（非阻塞）。返回 `Ok(false)` 表示被别人占着。
    ///
    /// 只锁 1 字节、且锁在 EOF 之外是刻意的：文件内容（pid/addr）留给第二个实例，
    /// 否则它只能报「数据目录被占用」而说不出是谁占的。
    pub fn try_lock_range0(f: &File) -> io::Result<bool> {
        let mut ov = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: super::LOCK_OFFSET as u32,
            offset_high: 0,
            h_event: std::ptr::null_mut(),
        };
        let ok = unsafe {
            LockFileEx(
                f.as_raw_handle() as *mut c_void,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut ov,
            )
        };
        if ok != 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_LOCK_VIOLATION) {
            Ok(false)
        } else {
            Err(err)
        }
    }

    pub fn unlock_range0(f: &File) -> io::Result<()> {
        let ok = unsafe {
            UnlockFile(
                f.as_raw_handle() as *mut c_void,
                super::LOCK_OFFSET as u32,
                0,
                1,
                0,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(unix)]
mod os {
    use std::fs::File;
    use std::io;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::io::AsRawFd;

    extern "C" {
        fn flock(fd: i32, op: i32) -> i32;
    }
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    const LOCK_UN: i32 = 8;
    /// `EAGAIN`（Linux）与 `EWOULDBLOCK`（BSD/macOS，值恰好都是 35）。
    const WOULD_BLOCK: [i32; 2] = [11, 35];

    /// 打开句柄的链接数（`fstat` 的 `st_nlink`；硬链接会让它 >1）。
    pub fn link_count(f: &File) -> io::Result<u32> {
        Ok(f.metadata()?.nlink() as u32)
    }

    /// `flock` 是建议性锁：占着锁的进程也不会挡住别人读文件，元数据照样能读。
    pub fn try_lock_range0(f: &File) -> io::Result<bool> {
        let rc = unsafe { flock(f.as_raw_fd(), LOCK_EX | LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(code) if WOULD_BLOCK.contains(&code) => Ok(false),
            _ => Err(err),
        }
    }

    pub fn unlock_range0(f: &File) -> io::Result<()> {
        unsafe { flock(f.as_raw_fd(), LOCK_UN) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-instlock-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// 同一目录的第二个锁必须失败 —— 这就是「第二实例起不来」的根。
    #[test]
    fn second_lock_on_same_dir_is_busy() {
        let dir = tmp("busy");
        let first = lock_dir(&dir, "127.0.0.1:1000").expect("第一次应当拿到锁");
        let err = lock_dir(&dir, "127.0.0.1:1001").expect_err("第二个锁必须失败");
        match err {
            AcquireError::Busy { owner } => {
                assert_eq!(owner.pid, std::process::id(), "应当报出持有者 pid");
                assert_eq!(owner.addr, "127.0.0.1:1000");
            }
            other => panic!("应当是 Busy，实际 {other:?}"),
        }
        drop(first);
        // 放掉之后同一个目录又能拿到了（进程被 Kill 后重启走的正是这条路）。
        let again = lock_dir(&dir, "127.0.0.1:1002").expect("释放后应能重新拿锁");
        drop(again);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 不同 data 目录互不影响（多套实例/多用户场景）。
    #[test]
    fn different_dirs_do_not_conflict() {
        let a = tmp("dir-a");
        let b = tmp("dir-b");
        let la = lock_dir(&a, "127.0.0.1:1000").expect("a 应拿到锁");
        let lb = lock_dir(&b, "127.0.0.1:1001").expect("b 应拿到锁");
        assert_eq!(read_owner(&a).map(|o| o.addr), Some("127.0.0.1:1000".into()));
        assert_eq!(read_owner(&b).map(|o| o.addr), Some("127.0.0.1:1001".into()));
        drop(la);
        drop(lb);
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// 释放后锁文件消失（不然下次启动会被残留文件吓到）。
    #[test]
    fn drop_releases_and_removes_the_lock_file() {
        let dir = tmp("drop");
        let lock = lock_dir(&dir, "127.0.0.1:1000").expect("应拿到锁");
        let path = lock.path().to_path_buf();
        assert!(path.is_file(), "锁文件应当真的存在");
        drop(lock);
        assert!(!path.exists(), "Drop 之后锁文件应当被删掉");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 占用时的文案必须给出 pid/addr，并提示「可删除 .lock」。
    #[test]
    fn busy_message_tells_how_to_recover() {
        let dir = tmp("msg");
        let _held = lock_dir(&dir, "127.0.0.1:1000").expect("应拿到锁");
        let err = lock_dir(&dir, "127.0.0.1:1001").expect_err("应失败");
        let (reason, detail) = err.into_message(&dir);
        assert_eq!(reason, "数据目录已被另一个听屿实例占用");
        assert!(detail.contains(&dir.display().to_string()), "{detail}");
        assert!(detail.contains(&format!("pid={}", std::process::id())), "{detail}");
        assert!(detail.contains("127.0.0.1:1000"), "要报出对方的监听地址：{detail}");
        assert!(detail.contains("可删除 .lock 后重试"), "{detail}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// stale 锁：元数据写着「已经不存在的 pid」，但**锁还被别人握着** → 绝不抢。
    ///
    /// 这正是 t88 的教训：外部 Kill 会把进程打成 `-1`，若按 pid 存活就抢锁，
    /// 「两个实例都在跑」这种情况会被悄悄掩盖。锁才是唯一权威。
    #[test]
    fn stale_pid_in_metadata_is_never_stolen_while_lock_is_held() {
        let dir = tmp("stale");
        // 用「元数据里是一个不存在的 pid」的方式持锁，模拟上次异常退出留下的文件
        // （锁仍被握着 —— 这正是「不许按 pid 存活自动抢」要覆盖的场景）。
        let held = lock_dir_with_owner(
            &dir,
            &Owner {
                pid: 999_999,
                started: "2026-01-01T00:00:00+08:00".into(),
                addr: "127.0.0.1:7000".into(),
                exe: "C:\\old\\tingyu.exe".into(),
            },
        )
        .expect("应拿到锁");
        // 锁仍在 held 手里 → 仍然拒绝，并且报的是元数据里的 pid（供人排查）。
        let err = lock_dir(&dir, "127.0.0.1:1001").expect_err("锁被占时不许抢");
        match err {
            AcquireError::Busy { owner } => {
                assert_eq!(owner.pid, 999_999, "要如实回显旧 pid，让运维去判断");
                let (_, detail) = AcquireError::Busy { owner }.into_message(&dir);
                assert!(detail.contains("可删除 .lock 后重试"), "{detail}");
            }
            other => panic!("应当是 Busy，实际 {other:?}"),
        }
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 元数据往返：写进去的 pid/addr/时间/路径要能原样读出来。
    #[test]
    fn metadata_roundtrips() {
        let dir = tmp("meta");
        let lock = lock_dir(&dir, "127.0.0.1:8735").expect("应拿到锁");
        let o = read_owner(&dir).expect("应当能读到元数据");
        assert_eq!(o.pid, std::process::id());
        assert_eq!(o.addr, "127.0.0.1:8735");
        assert!(!o.started.is_empty(), "启动时间不能空");
        assert!(o.started.contains('T'), "时间应当是 rfc3339：{}", o.started);
        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------ 真·第二实例（子进程）

    /// 子进程专用入口：父测试设 `TINGYU_T103_CHILD_DIR` 后把它拉起来。
    ///
    /// 走的是 `main` 用的同一条 `acquire()`，失败时用 `into_message()` 生成
    /// 与 `fatal()` 相同的 (reason, detail) 并以 **退出码 2** 结束 —— 于是
    /// 「第二实例会不会明确失败、失败有没有原因」被钉进自动化测试，
    /// 而不是只靠一次手工真机记录。没设环境变量时它是个空测试（正常跑不受影响）。
    #[test]
    fn child_helper_exits_2_when_dir_is_held() {
        let Ok(dir) = std::env::var("TINGYU_T103_CHILD_DIR") else {
            return;
        };
        let path = Path::new(&dir);
        match acquire(path, "127.0.0.1:9") {
            Ok(()) => {
                println!("CHILD_ACQUIRED");
                release_current();
                std::process::exit(0);
            }
            Err(e) => {
                let (reason, detail) = e.into_message(path);
                println!("CHILD_BUSY {reason}：{detail}");
                std::process::exit(2);
            }
        }
    }

    /// 父进程握着锁 → 起一个**真子进程**去拿同一目录 → 必须非 0 退出且说清原因。
    #[test]
    fn second_instance_as_child_process_exits_nonzero_with_reason() {
        let dir = tmp("child");
        let held = lock_dir(&dir, "127.0.0.1:1000").expect("父进程应先拿到锁");

        let exe = std::env::current_exe().expect("current_exe");
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "instlock::tests::child_helper_exits_2_when_dir_is_held",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("TINGYU_T103_CHILD_DIR", &dir)
            .output()
            .expect("应当能起子进程");

        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "第二个实例必须以退出码 2 结束（与 fatal() 一致）：stdout={stdout} stderr={stderr}"
        );
        assert!(
            stdout.contains("数据目录已被另一个听屿实例占用"),
            "失败原因必须写清楚：{stdout}"
        );
        assert!(
            stdout.contains(&format!("pid={}", std::process::id())),
            "要报出占用者 pid（父进程就是持有者）：{stdout}"
        );
        assert!(
            stdout.contains("127.0.0.1:1000"),
            "要报出占用者监听地址：{stdout}"
        );
        assert!(!stdout.contains("CHILD_ACQUIRED"), "子进程不该拿到锁：{stdout}");

        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── 硬链接/符号链接劫持（t139）─────────────────────────────────────────

    /// `.lock` 被预置成指向受害者文件的硬链接时，必须**明确失败**且不写一个字节。
    ///
    /// 复现同 sec 报告（`mklink /H a\.lock victim.txt`）：`create(true)` 会跟随硬链接，
    /// 后续 `set_len(0)` 就把受害者清空了。修法是**句柄级** nlink 校验 ——
    /// 硬链接在路径层面就是普通文件，只有 `GetFileInformationByHandle` / `fstat`
    /// 能看出「这份内容还有第二个名字」。
    #[test]
    fn hardlinked_lock_file_is_rejected_without_touching_the_victim() {
        let dir = tmp("hardlink");
        std::fs::create_dir_all(&dir).expect("建目录");
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, b"private-bytes").expect("写受害者文件");
        let lock = dir.join(LOCK_NAME);
        if let Err(e) = std::fs::hard_link(&victim, &lock) {
            // 非 NTFS / 受限账户建不了硬链接：这是「本机测不了」，不是通过。
            eprintln!("SKIP hardlinked_lock_file_is_rejected：本机建不了硬链接（{e}）");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        let err = lock_dir(&dir, "127.0.0.1:1000").expect_err("硬链接的锁文件必须被拒");
        match err {
            AcquireError::Unsafe(msg) => {
                assert!(msg.contains("链接"), "原因要说清楚是链接问题：{msg}");
            }
            other => panic!("应当是 Unsafe，实际 {other:?}"),
        }
        assert_eq!(
            std::fs::read(&victim).expect("读受害者文件"),
            b"private-bytes",
            "被拒绝时受害者文件一个字节都不许变"
        );

        // 清掉劫持的 .lock 之后，正常启动必须还能拿锁（不能把目录永久锁死）。
        std::fs::remove_file(&lock).expect("删掉劫持的锁文件");
        let ok = lock_dir(&dir, "127.0.0.1:1001").expect("清掉劫持后应能正常拿锁");
        drop(ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `.lock` 是符号链接时同样要拒：这条只有「按路径看」才能发现（nlink 是 1）。
    #[test]
    fn symlinked_lock_file_is_rejected() {
        let dir = tmp("symlink");
        std::fs::create_dir_all(&dir).expect("建目录");
        let target = dir.join("target.txt");
        std::fs::write(&target, b"target-bytes").expect("写目标文件");
        let lock = dir.join(LOCK_NAME);

        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&target, &lock);
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&target, &lock);
        #[cfg(not(any(windows, unix)))]
        let made: std::io::Result<()> = Err(std::io::Error::other("unsupported platform"));

        if let Err(e) = made {
            // Windows 默认要开发者模式/管理员才能建符号链接 ⇒ SKIP 并说明。
            eprintln!("SKIP symlinked_lock_file_is_rejected：建不了符号链接（{e}）");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        let err = lock_dir(&dir, "127.0.0.1:1000").expect_err("符号链接的锁文件必须被拒");
        assert!(
            matches!(err, AcquireError::Unsafe(_)),
            "应当是 Unsafe，实际 {err:?}"
        );
        assert_eq!(
            std::fs::read(&target).expect("读目标文件"),
            b"target-bytes",
            "链接目标不许被改写"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
