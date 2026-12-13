//! 按大小轮转的日志文件（对应 Go 的 logfile.go）。
//!
//! 设置项：`log-rotate-mb`（单文件上限，0 表示不轮转）、`log-keep`（保留几个历史文件）。
//!
//! 两个细节来自线上事故：
//! - 轮转必须在**写入之前**判断，否则单条超长日志会把文件顶穿上限；
//! - 轮转要按 `keep` 从大到小 rename（`x.1`→`x.2`…），否则历史文件会被自己覆盖。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub const MB: u64 = 1024 * 1024;

/// 一个正在写的日志文件。持有句柄，避免每行 open/close。
#[derive(Debug)]
pub struct OpenLogFile {
    dir: PathBuf,
    name: String,
    path: PathBuf,
    max_bytes: u64,
    keep: usize,
    size: u64,
    file: Option<File>,
}

impl OpenLogFile {
    /// `max_mb <= 0` 表示不轮转；`keep <= 0` 时轮转即丢弃历史。
    pub fn open(dir: &str, name: &str, max_mb: i64, keep: i64) -> io::Result<Self> {
        let max_bytes = if max_mb <= 0 { 0 } else { max_mb as u64 * MB };
        Self::open_with_limit(dir, name, max_bytes, keep.max(0) as usize)
    }

    /// 直接指定字节上限（测试与自检用）。
    pub fn open_with_limit(dir: &str, name: &str, max_bytes: u64, keep: usize) -> io::Result<Self> {
        if dir.trim().is_empty() || name.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "日志目录/文件名为空",
            ));
        }
        fs::create_dir_all(dir)?;
        let dir_path = PathBuf::from(dir);
        let path = dir_path.join(name);
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            dir: dir_path,
            name: name.to_string(),
            path,
            max_bytes,
            keep,
            size,
            file: Some(file),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// 写一行（自动补 `\n`），写之前按需轮转。
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        let need = line.len() as u64 + 1;
        if self.max_bytes > 0 && self.size > 0 && self.size + need > self.max_bytes {
            self.rotate()?;
        }
        if let Some(f) = self.file.as_mut() {
            f.write_all(line.as_bytes())?;
            f.write_all(b"\n")?;
        }
        self.size += need;
        Ok(())
    }

    /// 轮转：`name` → `name.1` → `name.2` …，超出 `keep` 的最旧文件被删除。
    pub fn rotate(&mut self) -> io::Result<()> {
        self.file = None; // 先放句柄，Windows 上才能 rename
        let base = self.dir.join(&self.name);
        if self.keep == 0 {
            let _ = fs::remove_file(&base);
        } else {
            // 从最旧的开始腾位置
            let _ = fs::remove_file(self.hist_path(self.keep));
            for i in (1..self.keep).rev() {
                let from = self.hist_path(i);
                let to = self.hist_path(i + 1);
                if from.exists() {
                    let _ = fs::rename(&from, &to);
                }
            }
            if base.exists() {
                let _ = fs::rename(&base, self.hist_path(1));
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&base)?;
        self.size = 0;
        self.file = Some(file);
        Ok(())
    }

    fn hist_path(&self, idx: usize) -> PathBuf {
        self.dir.join(format!("{}.{idx}", self.name))
    }

    /// 读最后 `max` 行（网页「查看日志文件」用）。
    pub fn tail_lines(&self, max: usize) -> io::Result<Vec<String>> {
        let mut f = match File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut buf = String::new();
        f.read_to_string(&mut buf)?;
        let mut lines: Vec<String> = buf.lines().map(|s| s.to_string()).collect();
        if lines.len() > max {
            lines.drain(..lines.len() - max);
        }
        Ok(lines)
    }

    /// 历史文件列表（`name.1` 最新 … `name.keep` 最旧）。
    pub fn history(&self) -> Vec<PathBuf> {
        (1..=self.keep.max(1))
            .map(|i| self.hist_path(i))
            .filter(|p| p.exists())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> String {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-infra-logfile-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().to_string()
    }

    #[test]
    fn writes_lines_and_tails() {
        let dir = tmpdir("tail");
        let mut lf = OpenLogFile::open(&dir, "app.log", 0, 3).unwrap();
        lf.write_line("one").unwrap();
        lf.write_line("two").unwrap();
        lf.write_line("three").unwrap();
        let lines = lf.tail_lines(2).unwrap();
        assert_eq!(lines, vec!["two", "three"]);
        assert_eq!(lf.size(), "one\ntwo\nthree\n".len() as u64);
    }

    #[test]
    fn rotates_before_exceeding_limit() {
        let dir = tmpdir("rotate");
        let mut lf = OpenLogFile::open_with_limit(&dir, "app.log", 40, 3).unwrap();
        for i in 0..10 {
            lf.write_line(&format!("line-{i}")).unwrap();
        }
        // 主文件不超过上限
        let main_len = fs::metadata(Path::new(&dir).join("app.log")).unwrap().len();
        assert!(main_len <= 40, "主文件 {main_len} 超过上限");
        // 至少有历史文件，且内容不同
        assert!(Path::new(&dir).join("app.log.1").exists());
        let hist = fs::read_to_string(Path::new(&dir).join("app.log.1")).unwrap();
        let main = fs::read_to_string(Path::new(&dir).join("app.log")).unwrap();
        assert_ne!(hist, main);
    }

    #[test]
    fn keeps_at_most_keep_history_files() {
        let dir = tmpdir("keep");
        let mut lf = OpenLogFile::open_with_limit(&dir, "app.log", 20, 2).unwrap();
        for i in 0..20 {
            lf.write_line(&format!("l{i}")).unwrap();
        }
        assert!(Path::new(&dir).join("app.log.1").exists());
        assert!(Path::new(&dir).join("app.log.2").exists());
        assert!(!Path::new(&dir).join("app.log.3").exists());
    }

    #[test]
    fn keep_zero_discards_history() {
        let dir = tmpdir("keep0");
        let mut lf = OpenLogFile::open_with_limit(&dir, "app.log", 10, 0).unwrap();
        for i in 0..10 {
            lf.write_line(&format!("line{i}")).unwrap();
        }
        assert!(!Path::new(&dir).join("app.log.1").exists());
        let main = fs::read_to_string(Path::new(&dir).join("app.log")).unwrap();
        assert!(!main.is_empty());
    }

    #[test]
    fn appends_to_existing_file() {
        let dir = tmpdir("append");
        fs::write(Path::new(&dir).join("app.log"), b"old\n").unwrap();
        let mut lf = OpenLogFile::open(&dir, "app.log", 0, 1).unwrap();
        assert_eq!(lf.size(), 4);
        lf.write_line("new").unwrap();
        let all = fs::read_to_string(Path::new(&dir).join("app.log")).unwrap();
        assert_eq!(all, "old\nnew\n");
    }

    #[test]
    fn tail_of_missing_file_is_empty() {
        let dir = tmpdir("missing");
        let lf = OpenLogFile::open(&dir, "app.log", 0, 1).unwrap();
        fs::remove_file(lf.path()).unwrap();
        assert!(lf.tail_lines(10).unwrap().is_empty());
    }

    #[test]
    fn mb_option_converts() {
        let dir = tmpdir("mb");
        let lf = OpenLogFile::open(&dir, "app.log", 2, 3).unwrap();
        assert_eq!(lf.max_bytes(), 2 * MB);
        let lf = OpenLogFile::open(&dir, "app.log", 0, 3).unwrap();
        assert_eq!(lf.max_bytes(), 0, "0 表示不轮转");
        let lf = OpenLogFile::open(&dir, "app.log", -1, 3).unwrap();
        assert_eq!(lf.max_bytes(), 0);
    }
}
