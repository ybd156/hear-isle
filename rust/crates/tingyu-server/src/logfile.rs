//! 日志落盘：追加写 + 按大小轮转 + 同时写 stderr。
//!
//! 对齐 Go `tingyu/logfile.go` 的两个约定（也是旧 `.env` 里 `SY_LOG_FILE` /
//! `SY_LOG_ROTATE_MB` / `SY_LOG_KEEP` 的语义）：
//! 1. 文件是**追加**写，重启不截断；
//! 2. 单文件超过上限就轮转成 `<name>.1` … `<name>.N`，只保留 `keep` 个（含当前）。
//!
//! 控制台同时写 stderr：容器里 `docker logs` 仍然能看到，文件是给「设置页 → 日志」
//! 和事后取证用的（Go 的 GUI 构建没有控制台，全靠这个文件）。

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::writer::MakeWriter;

/// 带轮转的日志文件。
pub struct LogFile {
    /// 当前句柄；轮转时要先置 `None` 关掉它，Windows 才允许 rename。
    file: Option<File>,
    path: PathBuf,
    written: u64,
    rotate_bytes: u64,
    keep: usize,
}

impl LogFile {
    /// 打开（或创建）日志文件。`rotate_mb = 0` 表示不轮转。
    pub fn open(path: &Path, rotate_mb: u64, keep: usize) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mut lf = Self {
            file: Some(file),
            path: path.to_path_buf(),
            written,
            rotate_bytes: rotate_mb.saturating_mul(1024 * 1024),
            keep: keep.max(1),
        };
        // 启动时已经超限（上次进程被 kill，没来得及轮转）：先转一次，别继续往满文件里灌。
        if lf.rotate_bytes > 0 && lf.written > lf.rotate_bytes {
            let _ = lf.rotate();
        }
        Ok(lf)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `<name>.<n>`
    fn rotated(&self, n: usize) -> PathBuf {
        PathBuf::from(format!("{}.{n}", self.path.display()))
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file = None;
        let base = self.path.clone();
        if self.keep <= 1 {
            let _ = std::fs::remove_file(&base);
        } else {
            // .N 先删，再 (N-1) → N … 1 → 2，最后当前 → .1
            let _ = std::fs::remove_file(self.rotated(self.keep));
            for i in (1..self.keep).rev() {
                let src = self.rotated(i);
                if src.is_file() {
                    let _ = std::fs::rename(&src, self.rotated(i + 1));
                }
            }
            if base.is_file() {
                let _ = std::fs::rename(&base, self.rotated(1));
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&base)?;
        self.file = Some(file);
        self.written = 0;
        Ok(())
    }

    fn write_bytes(&mut self, buf: &[u8]) -> io::Result<()> {
        if self.rotate_bytes > 0 && self.written + buf.len() as u64 > self.rotate_bytes {
            self.rotate()?;
        }
        let Some(file) = self.file.as_mut() else {
            return Err(io::Error::new(io::ErrorKind::Other, "日志文件未打开"));
        };
        file.write_all(buf)?;
        // 每条都 flush：运维/v2「日志」面板 tail 时不该看到滞后几 KB 的内容。
        file.flush()?;
        self.written += buf.len() as u64;
        Ok(())
    }
}

/// 可以交给 `tracing_subscriber` 的写入器：文件（带轮转）+ stderr。
#[derive(Clone)]
pub struct SharedLog(Arc<Mutex<LogFile>>);

impl SharedLog {
    pub fn new(lf: LogFile) -> Self {
        Self(Arc::new(Mutex::new(lf)))
    }

    pub fn path(&self) -> PathBuf {
        self.0
            .lock()
            .map(|g| g.path().to_path_buf())
            .unwrap_or_default()
    }

    /// 绕过 `tracing` 直接写一段字节。
    ///
    /// 专给「subscriber 可能已经不在了」的两条路径用：panic hook 与致命退出
    /// （`main::fatal`）。它们必须落到同一个文件、共享同一份轮转计数，否则
    /// 进程死掉时那句话会散到另一个句柄里、轮转阈值也算错。
    pub fn write_raw(&self, buf: &[u8]) {
        if let Ok(mut g) = self.0.lock() {
            let _ = g.write_bytes(buf);
        }
    }
}

/// 每次 `make_writer` 拿到的一次性写入器。
pub struct TeeWriter<'a> {
    file: &'a Mutex<LogFile>,
}

impl Write for TeeWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // stderr 失败不影响文件落盘（容器里 stderr 可能已经关了）。
        let _ = io::stderr().write_all(buf);
        if let Ok(mut g) = self.file.lock() {
            let _ = g.write_bytes(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let _ = io::stderr().flush();
        if let Ok(mut g) = self.file.lock() {
            if let Some(f) = g.file.as_mut() {
                let _ = f.flush();
            }
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for SharedLog {
    type Writer = TeeWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        TeeWriter { file: &self.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tingyu-log-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 追加写：重启不截断（Go 的 `OpenLogFile` 同为 append）。
    #[test]
    fn append_does_not_truncate_on_reopen() {
        let dir = tmp("append");
        let p = dir.join("t.log");
        {
            let mut lf = LogFile::open(&p, 0, 5).expect("打开");
            lf.write_bytes(b"first\n").expect("写");
        }
        {
            let mut lf = LogFile::open(&p, 0, 5).expect("重开");
            lf.write_bytes(b"second\n").expect("写");
        }
        let got = std::fs::read_to_string(&p).expect("读");
        assert_eq!(got, "first\nsecond\n", "重开必须继续追加，不能清空");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 超限轮转成 `.1`，且只保留 keep 份。
    #[test]
    fn rotation_keeps_numbered_files_and_honours_keep() {
        let dir = tmp("rotate");
        let p = dir.join("t.log");
        // 1 MiB 上限，逐块写 300 KiB 共 8 次 → 触发多次轮转
        let mut lf = LogFile::open(&p, 1, 3).expect("打开");
        let chunk = vec![b'x'; 300 * 1024];
        for _ in 0..8 {
            lf.write_bytes(&chunk).expect("写");
        }
        assert!(p.is_file(), "当前文件必须存在");
        assert!(PathBuf::from(format!("{}.1", p.display())).is_file(), "必须生成 .1");
        assert!(
            !PathBuf::from(format!("{}.3", p.display())).is_file(),
            "keep=3（含当前）时不该有 .3"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 打不开时返回 Err（调用方退化成只写 stderr，不 panic）。
    #[test]
    fn open_reports_error_for_bad_path() {
        let dir = tmp("bad");
        // 用一个「父路径是文件」的位置制造失败
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"x").expect("写 blocker");
        let bad = blocker.join("nested").join("t.log");
        assert!(LogFile::open(&bad, 0, 5).is_err(), "父路径不是目录时必须报错");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
