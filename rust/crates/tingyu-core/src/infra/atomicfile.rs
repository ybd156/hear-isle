//! 原子写文件（对应 Go 的 atomicfile.go）。
//!
//! 三件事必须同时成立，否则 library.json 在断电/并发下会被写坏：
//! 1. 临时文件用**唯一**名字（Go 的 `CreateTemp(dir, name+".*.tmp")`），
//!    绝不用固定的 `name.tmp` —— 并发写同一个库时固定名会互相踩；
//! 2. 先 `sync_all` 再 rename，保证 rename 之后落盘的是完整内容；
//! 3. Windows 上目标文件可能被杀软/索引器短暂占用，rename 失败要重试；
//!    重试仍失败但目标大小与本次写入一致，说明「别人已经写赢了」，按成功返回。

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

/// rename 的重试间隔（毫秒），对应 Go 的 5/10/15ms。
const RENAME_BACKOFF_MS: [u64; 3] = [5, 10, 15];

/// 在 `dir` 下原子写入 `name`：`data` 完整落盘后才会出现在目标路径上。
pub fn write_file_atomic(dir: &str, name: &str, data: &[u8], perm: u32) -> io::Result<()> {
    if dir.trim().is_empty() {
        return Err(io::Error::new(ErrorKind::InvalidInput, "目录为空"));
    }
    if name.trim().is_empty() {
        return Err(io::Error::new(ErrorKind::InvalidInput, "文件名为空"));
    }
    fs::create_dir_all(dir)?;
    let dst = Path::new(dir).join(name);
    let (tmp_path, mut file) = create_temp(dir, name)?;

    let write_result = (|| -> io::Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        set_mode(&tmp_path, perm);
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    let mut last_err: Option<io::Error> = None;
    for attempt in 0..=RENAME_BACKOFF_MS.len() {
        match fs::rename(&tmp_path, &dst) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < RENAME_BACKOFF_MS.len() {
                    std::thread::sleep(std::time::Duration::from_millis(
                        RENAME_BACKOFF_MS[attempt],
                    ));
                }
            }
        }
    }

    // 目标文件已经是本次要写的大小 → 认定「别人写赢了」（内容等价）。
    if let Ok(meta) = fs::metadata(&dst) {
        if meta.len() == data.len() as u64 {
            let _ = fs::remove_file(&tmp_path);
            return Ok(());
        }
    }
    let _ = fs::remove_file(&tmp_path);
    Err(last_err.unwrap_or_else(|| io::Error::new(ErrorKind::Other, "rename 失败")))
}

/// 创建唯一临时文件（O_EXCL 语义），返回路径与句柄。
fn create_temp(dir: &str, base: &str) -> io::Result<(PathBuf, File)> {
    for _ in 0..100 {
        let n: u64 = rand::random();
        let path = Path::new(dir).join(format!("{base}.{n:016x}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "无法创建唯一临时文件",
    ))
}

#[cfg(unix)]
fn set_mode(path: &Path, perm: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(perm));
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _perm: u32) {
    // Windows 的 ACL 模型没有 POSIX mode；Go 版的 Chmod 在这里同样是空操作。
}

/// 目录里是否还留着本文件的临时残片（测试与自检用）。
pub fn temp_leftovers(dir: &str, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let prefix = format!("{name}.");
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if fname.starts_with(&prefix) && fname.ends_with(".tmp") {
                out.push(fname);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> String {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-infra-atomic-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().to_string()
    }

    #[test]
    fn writes_and_leaves_no_temp() {
        let dir = tmpdir("basic");
        write_file_atomic(&dir, "library.json", b"{\"a\":1}", 0o600).unwrap();
        let got = fs::read(Path::new(&dir).join("library.json")).unwrap();
        assert_eq!(got, b"{\"a\":1}");
        assert!(temp_leftovers(&dir, "library.json").is_empty());
    }

    #[test]
    fn overwrite_replaces_content() {
        let dir = tmpdir("overwrite");
        write_file_atomic(&dir, "x.json", b"short", 0o600).unwrap();
        write_file_atomic(&dir, "x.json", b"a much longer payload", 0o600).unwrap();
        let got = fs::read(Path::new(&dir).join("x.json")).unwrap();
        assert_eq!(got, b"a much longer payload");
        assert!(temp_leftovers(&dir, "x.json").is_empty());
    }

    #[test]
    fn creates_missing_parent_dirs() {
        let dir = tmpdir("mkdir");
        let nested = Path::new(&dir).join("a").join("b");
        write_file_atomic(&nested.to_string_lossy(), "c.txt", b"hi", 0o644).unwrap();
        assert_eq!(fs::read(nested.join("c.txt")).unwrap(), b"hi");
    }

    #[test]
    fn concurrent_writers_never_leave_partial_file() {
        let dir = tmpdir("concurrent");
        let mut handles = Vec::new();
        for i in 0..8 {
            let d = dir.clone();
            handles.push(std::thread::spawn(move || {
                let payload = vec![b'a' + i as u8; 1024 * (i as usize + 1)];
                write_file_atomic(&d, "lib.json", &payload, 0o600).unwrap();
                payload.len()
            }));
        }
        let sizes: Vec<usize> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let final_len = fs::metadata(Path::new(&dir).join("lib.json")).unwrap().len() as usize;
        assert!(
            sizes.contains(&final_len),
            "最终文件必须是某一次完整写入（{final_len} 不在 {sizes:?} 中）"
        );
        assert!(temp_leftovers(&dir, "lib.json").is_empty());
    }

    #[test]
    fn empty_dir_is_refused() {
        let err = write_file_atomic("", "a.json", b"x", 0o600).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }
}
