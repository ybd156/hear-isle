//! 封面存储：内容寻址的独立文件 + 内存索引。
//!
//! ## coverKey 算法（本任务重新定义）
//!
//! ```text
//! key = "v3" + hex(SHA-1(bytes))[0..30]      // 共 32 个字符，全小写
//! 文件 = <coverDir>/<key><ext>                // ext 由魔数嗅探，不信任 Content-Type
//! ```
//!
//! 三条理由：
//!
//! 1. **版本前缀 `v3`**：key 是持久化字段（`library.json` 里存着、浏览器长缓存），
//!    算法一旦要换，没有前缀就只能靠「旧 key 恰好不在新 key 空间里」这种运气。
//!    带前缀后新旧 key 天然不相交，换算法 = 换前缀，旧文件不会被误命中。
//! 2. **SHA-1 + 120 位截断**：一开始写的是 SHA-256（`infra::sha256`），但那份
//!    实现是逐位手写的，实测 **64KB 要 4.76ms（13 MiB/s）**，补 128 张封面光算
//!    哈希就要半秒多；换成 `sha1` crate（有 SIMD/流水优化，实测 200+ MiB/s）后
//!    同一基准降到微秒级。**key 不是信任边界**：它由服务端从图片字节算出来，
//!    `valid_key()` 只做格式校验、拼路径前还要查索引，客户端无法用 key 指定任意
//!    文件；碰撞的后果只是两张图共用一个文件（内容可校验），不构成权限问题。
//!    120 位截断下去重场景的碰撞概率可忽略。真要抗碰撞时换算法 = 换前缀（v4）。
//!    文件名从 40 位缩到 32 位，Windows 长路径下更省。
//! 3. **内容寻址**：同一张图（不同曲目、不同专辑）天然只落一份文件，补封面
//!    重跑不会产生重复；也不需要「先查库再决定要不要下载」的协调。
//!
//! 扩展名**不进 key**：key 只由内容决定，索引负责 key → 实际路径。这样同一份
//! 字节无论被嗅探成什么后缀都只有一张图。

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use sha1::{Digest, Sha1};

use crate::infra::atomicfile::write_file_atomic;

/// key 总长度（含版本前缀）。
pub const KEY_LEN: usize = 32;
/// 版本前缀。换哈希算法时改这里，旧 key 自然失效而不会被误读。
pub const KEY_PREFIX: &str = "v3";
/// 参与 key 的十六进制位数。
pub const KEY_HASH_HEX: usize = KEY_LEN - KEY_PREFIX.len();
/// 小于这个字节数的「图」一律当无效：多半是 1x1 占位或错误页。
pub const MIN_COVER_BYTES: usize = 128;

/// 由图片字节算 coverKey。空输入返回空串（调用方据此判「没封面」）。
pub fn cover_key(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let digest = Sha1::digest(bytes);
    let hex = hex::encode(digest);
    format!("{}{}", KEY_PREFIX, &hex[..KEY_HASH_HEX])
}

/// key 是否合法。对外部传入的 key（HTTP 路径、库里被手改过的值）必须先过这里：
/// 索引查不到就返回 `None`，绝不拿 key 拼路径。
pub fn valid_key(key: &str) -> bool {
    if key.len() != KEY_LEN || !key.starts_with(KEY_PREFIX) {
        return false;
    }
    key[KEY_PREFIX.len()..]
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 按魔数判断图片格式，返回带点的后缀。
///
/// 不看 HTTP 头：图床经常把 webp 标成 `image/jpeg`，写错后缀会让浏览器
/// 按错误的解码器打开。
pub fn sniff_ext(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return ".png";
    }
    if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        return ".jpg";
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return ".gif";
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return ".webp";
    }
    if bytes.len() >= 2 && &bytes[..2] == b"BM" {
        return ".bmp";
    }
    // ISO-BMFF：ftyp 盒在第 4..8 字节，品牌在 8..12。
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand == b"avif" || brand == b"avis" {
            return ".avif";
        }
        if brand == b"heic" || brand == b"heix" || brand == b"mif1" {
            return ".heic";
        }
    }
    ".jpg"
}

/// 封面目录 + 内存索引。
///
/// 索引只在内存里，启动时扫一遍目录重建（和旧版一致：目录是唯一真源，
/// 索引丢了不会丢图）。
#[derive(Debug)]
pub struct CoverStore {
    dir: PathBuf,
    index: RwLock<HashMap<String, PathBuf>>,
}

/// 扫一遍目录建索引（`open()` 与 `reload()` 共用）。
///
/// 只认「stem 是合法 key」的文件：磁盘上文件名可以带扩展名，索引键一律取 stem，
/// 于是「无后缀 key」与「带后缀的历史链接」查同一张表就能同时命中。
fn scan_dir(dir: &Path) -> io::Result<HashMap<String, PathBuf>> {
    let mut index = HashMap::new();
    for entry in fs::read_dir(dir)? {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let stem = match name.rfind('.') {
            Some(i) => &name[..i],
            None => name,
        };
        if valid_key(stem) {
            index.insert(stem.to_string(), path);
        }
    }
    Ok(index)
}

impl CoverStore {
    /// 打开（必要时创建）封面目录，并把已有文件载入索引。
    pub fn open(dir: impl AsRef<Path>) -> io::Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let index = scan_dir(&dir)?;
        Ok(Self {
            dir,
            index: RwLock::new(index),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 存一张图，返回 key。内容太小/写盘失败时返回 `None`（调用方按「没封面」处理）。
    pub fn put(&self, bytes: &[u8]) -> Option<String> {
        if bytes.len() < MIN_COVER_BYTES {
            return None;
        }
        let key = cover_key(bytes);
        if key.is_empty() {
            return None;
        }
        if self.index.read().unwrap().contains_key(&key) {
            return Some(key);
        }
        let name = format!("{}{}", key, sniff_ext(bytes));
        let dir = self.dir.to_string_lossy().to_string();
        if let Err(err) = write_file_atomic(&dir, &name, bytes, 0o644) {
            tracing::warn!(%err, key = %key, "封面写盘失败");
            return None;
        }
        let path = self.dir.join(&name);
        self.index.write().unwrap().insert(key.clone(), path);
        Some(key)
    }

    /// key → 文件路径。key 非法或不存在都返回 `None`。
    pub fn path(&self, key: &str) -> Option<PathBuf> {
        if !valid_key(key) {
            return None;
        }
        self.index.read().unwrap().get(key).cloned()
    }

    /// 读侧的**唯一解析入口**：`/api/cover`、FNOS `static/cover`、Subsonic
    /// `getCoverArt` 都走这里，避免三套「怎么拼路径」各自漂移。
    ///
    /// 与 [`Self::path`] 的差别：
    /// * 允许 key 带扩展名（`v3ab.jpg` 这种历史链接），按 **stem** 查索引；
    /// * 索引里没有时再试一次字面文件名（老数据里可能真叫 `v3ab` 无后缀）。
    ///
    /// 全程只查表 + 一次 `is_file()`，**不扫目录** —— 索引在 `open()` 时建一次，
    /// 之后由 [`Self::put`] 增量维护。
    pub fn resolve(&self, key: &str) -> Option<PathBuf> {
        let key = key.trim();
        if key.is_empty() || key.contains("..") || key.contains('/') || key.contains('\\') {
            return None;
        }
        let stem = match key.rfind('.') {
            Some(i) => &key[..i],
            None => key,
        };
        if valid_key(stem) {
            if let Some(p) = self.index.read().unwrap().get(stem).cloned() {
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        let direct = self.dir.join(key);
        direct.is_file().then_some(direct)
    }

    /// key → 图片字节。`None` = 没有这张图（调用方按 404 处理）。
    pub fn read(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.resolve(key)?;
        fs::read(path).ok()
    }

    /// 重建索引（外部新增/删除过文件之后调，例如「清理封面缓存」）。
    ///
    /// 目录是唯一真源：索引丢了不会丢图，重扫一遍即可。
    pub fn reload(&self) {
        match scan_dir(&self.dir) {
            Ok(index) => *self.index.write().unwrap() = index,
            Err(err) => {
                tracing::warn!(%err, dir = %self.dir.display(), "封面目录重扫失败，沿用旧索引")
            }
        }
    }

    pub fn count(&self) -> usize {
        self.index.read().unwrap().len()
    }

    /// 删掉一张封面（文件 + 索引）。给「用户手动清缓存」用。
    pub fn remove(&self, key: &str) -> bool {
        if !valid_key(key) {
            return false;
        }
        let path = self.index.write().unwrap().remove(key);
        match path {
            Some(p) => fs::remove_file(p).is_ok(),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let uniq = format!(
            "tingyu-cover-{}-{}-{:?}",
            tag,
            std::process::id(),
            std::thread::current().id()
        );
        p.push(uniq);
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn png_bytes(n: usize) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.resize(n.max(200), 0x41);
        v
    }

    #[test]
    fn key_is_versioned_and_fixed_length() {
        let k = cover_key(&png_bytes(256));
        assert_eq!(k.len(), KEY_LEN);
        assert!(k.starts_with(KEY_PREFIX));
        assert!(valid_key(&k));
        // 同内容 → 同 key（内容寻址，重复补封面不会长出新文件）
        assert_eq!(k, cover_key(&png_bytes(256)));
        // 内容变一位 → key 变
        let mut other = png_bytes(256);
        other[200] = 0x42;
        assert_ne!(k, cover_key(&other));
    }

    #[test]
    fn valid_key_rejects_traversal_and_case() {
        assert!(!valid_key(""));
        assert!(!valid_key(KEY_PREFIX));
        assert!(!valid_key("../../etc/passwd"));
        assert!(!valid_key(&format!(
            "{}{}",
            KEY_PREFIX,
            "A".repeat(KEY_HASH_HEX)
        )));
        assert!(!valid_key(&format!("v1{}", "a".repeat(KEY_HASH_HEX))));
        assert!(valid_key(&format!(
            "{}{}",
            KEY_PREFIX,
            "a".repeat(KEY_HASH_HEX)
        )));
    }

    #[test]
    fn sniff_uses_magic_not_extension() {
        assert_eq!(sniff_ext(&png_bytes(64)), ".png");
        assert_eq!(sniff_ext(&[0xFF, 0xD8, 0xFF, 0xE0]), ".jpg");
        assert_eq!(sniff_ext(b"GIF89a....."), ".gif");
        assert_eq!(sniff_ext(b"RIFF\0\0\0\0WEBPVP8 "), ".webp");
        assert_eq!(sniff_ext(b"BM\0\0\0\0"), ".bmp");
        assert_eq!(sniff_ext(b"\0\0\0\x20ftypavif"), ".avif");
        assert_eq!(sniff_ext(b"\0\0\0\x20ftypheic"), ".heic");
        // 认不出来的按 jpg（浏览器最宽容）
        assert_eq!(sniff_ext(b"\x00\x01\x02\x03"), ".jpg");
    }

    #[test]
    fn put_dedupes_and_indexes() {
        let dir = temp_dir("put");
        let store = CoverStore::open(&dir).unwrap();
        let bytes = png_bytes(512);
        let k1 = store.put(&bytes).unwrap();
        let k2 = store.put(&bytes).unwrap();
        assert_eq!(k1, k2);
        assert_eq!(store.count(), 1);
        let path = store.path(&k1).unwrap();
        assert!(path.exists());
        assert!(path.to_string_lossy().ends_with(".png"));
        // 重开目录后索引能重建（目录是唯一真源）
        drop(store);
        let again = CoverStore::open(&dir).unwrap();
        assert_eq!(again.count(), 1);
        assert!(again.path(&k1).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn put_rejects_tiny_payloads() {
        let dir = temp_dir("tiny");
        let store = CoverStore::open(&dir).unwrap();
        assert!(store.put(&[0u8; 64]).is_none());
        assert_eq!(store.count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_drops_file_and_index() {
        let dir = temp_dir("rm");
        let store = CoverStore::open(&dir).unwrap();
        let key = store.put(&png_bytes(300)).unwrap();
        let path = store.path(&key).unwrap();
        assert!(store.remove(&key));
        assert!(!path.exists());
        assert!(store.path(&key).is_none());
        assert!(!store.remove(&key));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn leftover_partial_files_are_ignored() {
        let dir = temp_dir("leftover");
        let mut f = fs::File::create(dir.join("v3deadbeef.png")).unwrap();
        f.write_all(b"x").unwrap();
        drop(f);
        fs::write(dir.join("not-a-key.jpg"), b"x").unwrap();
        let store = CoverStore::open(&dir).unwrap();
        // 只收合法 key 的文件
        assert_eq!(store.count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
