//! 依赖工具安装：Node.js 当前平台 LTS 的下载、校验与解压。
//!
//! 目标目录固定为 `<data>/tools/node`（由调用方传入 `<data>/tools`）：
//! - Windows：官方 zip，解压后根目录是 `node.exe`；
//! - Linux/macOS：官方 tar.gz，解压后是 `bin/node`、`lib/` 等。
//!
//! 安装先落到同级的 `node.staging-*`，确认能找到 node 可执行文件后再替换
//! 旧目录（旧目录先改名成 `node.old-*`，替换失败会回滚）。
//! 归档解压只接受相对路径，并去掉官方归档的顶层 `node-v…-…/` 目录。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::{DeflateDecoder, GzDecoder};

/// Node.js 官方版本索引（数组按新到旧排列，`lts` 为 false 或代号字符串）。
pub const NODE_INDEX_URL: &str = "https://nodejs.org/dist/index.json";
/// Node.js 官方分发根地址。
pub const NODE_DIST_BASE: &str = "https://nodejs.org/dist";

/// 当前平台对应的 nodejs.org/dist 平台目录名与归档后缀。
pub fn node_platform_tag() -> Result<(String, &'static str), String> {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let (tag, ext) = match (os, arch) {
        ("windows", "x86_64") => ("win-x64", "zip"),
        ("windows", "aarch64") => ("win-arm64", "zip"),
        ("windows", "x86") => ("win-x86", "zip"),
        ("linux", "x86_64") => ("linux-x64", "tar.gz"),
        ("linux", "aarch64") => ("linux-arm64", "tar.gz"),
        ("linux", "arm") => ("linux-armv7l", "tar.gz"),
        ("macos", "x86_64") => ("darwin-x64", "tar.gz"),
        ("macos", "aarch64") => ("darwin-arm64", "tar.gz"),
        _ => return Err(format!("当前平台 {os}/{arch} 暂无 Node.js 预编译包")),
    };
    Ok((tag.to_string(), ext))
}

/// 从 `index.json` 里挑最新的 LTS 版本（形如 `v22.12.0`）。
pub fn latest_lts_version(index: &serde_json::Value) -> Option<String> {
    index.as_array()?.iter().find_map(|item| {
        let lts = item.get("lts")?;
        let is_lts = matches!(lts, serde_json::Value::String(s) if !s.is_empty());
        if !is_lts {
            return None;
        }
        let v = item.get("version")?.as_str()?.trim();
        if v.is_empty() {
            None
        } else {
            Some(v.to_string())
        }
    })
}

/// 官方归档下载地址，例如
/// `https://nodejs.org/dist/v22.12.0/node-v22.12.0-linux-x64.tar.gz`。
pub fn node_archive_url(version: &str, platform_tag: &str, ext: &str) -> String {
    format!("{NODE_DIST_BASE}/{version}/node-{version}-{platform_tag}.{ext}")
}

/// 把归档条目名规范成相对目标目录的路径。
///
/// 去掉官方归档的顶层 `node-v…-…/`；拒绝 `..`、盘符/冒号等可疑片段。
/// 顶层目录本身返回 `None`（调用方跳过）。
pub fn strip_archive_root(name: &str) -> Option<PathBuf> {
    let clean = name.replace('\\', "/");
    let mut parts = clean.split('/').filter(|s| !s.is_empty() && *s != ".");
    parts.next()?;
    let mut out = PathBuf::new();
    for part in parts {
        if part == ".." || part.contains(':') {
            return None;
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn now_stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// 下载并安装当前平台最新的 Node.js LTS 到 `tools_dir/node`。
///
/// `tools_dir` 是 `<data>/tools`。调用方负责按工具做并发保护与错误记录。
pub async fn install_node_into(tools_dir: &Path) -> Result<(), String> {
    let (tag, ext) = node_platform_tag()?;
    std::fs::create_dir_all(tools_dir).map_err(|e| format!("创建工具目录失败：{e}"))?;
    let client = reqwest::Client::builder()
        .user_agent(concat!("tingyu/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(900))
        .build()
        .map_err(|e| format!("创建下载客户端失败：{e}"))?;

    let index_resp = client
        .get(NODE_INDEX_URL)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("获取 Node LTS 版本列表失败：{e}"))?;
    if !index_resp.status().is_success() {
        return Err(format!(
            "获取 Node LTS 版本列表失败：HTTP {}",
            index_resp.status().as_u16()
        ));
    }
    let index: serde_json::Value = index_resp
        .json()
        .await
        .map_err(|e| format!("解析 Node LTS 版本列表失败：{e}"))?;
    let version = latest_lts_version(&index)
        .ok_or_else(|| "Node LTS 版本列表里没有可用的 LTS 条目".to_string())?;
    let url = node_archive_url(&version, &tag, ext);
    tracing::info!(%url, "开始下载 Node.js LTS");

    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("下载 Node 失败（{url}）：{e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "下载 Node 失败：HTTP {}（{url}）",
            resp.status().as_u16()
        ));
    }
    let raw = resp
        .bytes()
        .await
        .map_err(|e| format!("读取 Node 安装包失败：{e}"))?;
    if raw.is_empty() {
        return Err(format!("Node 安装包为空（{url}）"));
    }

    let stamp = now_stamp();
    let staging = tools_dir.join(format!("node.staging-{}-{stamp}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("创建临时目录失败：{e}"))?;
    let extracted = match ext {
        "zip" => extract_zip(&raw, &staging),
        "tar.gz" => extract_tar_gz(&raw, &staging),
        other => Err(format!("不支持的归档类型：{other}")),
    };
    if let Err(e) = extracted {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    if tingyu_core::online::lx::node_binary_in(&staging).is_none() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("Node 解压后未找到可执行文件（{url}）"));
    }

    let final_dir = tools_dir.join("node");
    let backup = tools_dir.join(format!("node.old-{}-{stamp}", std::process::id()));
    let had_old = final_dir.exists();
    if had_old {
        if let Err(e) = std::fs::rename(&final_dir, &backup) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!("备份旧 Node 目录失败：{e}"));
        }
    }
    if let Err(e) = std::fs::rename(&staging, &final_dir) {
        if had_old {
            let _ = std::fs::rename(&backup, &final_dir);
        }
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("安装 Node 到工具目录失败：{e}"));
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&backup);
    }
    tracing::info!(version = %version, dir = %final_dir.display(), "Node.js LTS 安装完成");
    Ok(())
}

// ---------------------------------------------------------------- zip

fn u16le(b: &[u8], off: usize) -> Result<u16, String> {
    b.get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or_else(|| "zip 数据截断".to_string())
}

fn u32le(b: &[u8], off: usize) -> Result<u32, String> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| "zip 数据截断".to_string())
}

/// 解压 zip 到 `dest`，返回写出的文件数。只支持 stored/deflate（Node 官方 zip 即此）。
fn extract_zip(bytes: &[u8], dest: &Path) -> Result<usize, String> {
    if bytes.len() < 22 {
        return Err("zip 数据过短".to_string());
    }
    // 从尾部找 EOCD（0x06054b50），最多回看 64K 注释。
    let min = bytes.len().saturating_sub(22 + 65535);
    let mut eocd = None;
    for i in (min..=bytes.len() - 22).rev() {
        if bytes.get(i..i + 4) == Some(&[0x50, 0x4b, 0x05, 0x06]) {
            eocd = Some(i);
            break;
        }
    }
    let eocd = eocd.ok_or_else(|| "zip 缺少中央目录结尾".to_string())?;
    let count = u16le(bytes, eocd + 10)? as usize;
    let cd_size = u32le(bytes, eocd + 12)? as usize;
    let cd_off = u32le(bytes, eocd + 16)? as usize;
    if cd_off.checked_add(cd_size).map(|e| e > bytes.len()).unwrap_or(true) {
        return Err("zip 中央目录越界".to_string());
    }

    let mut p = cd_off;
    let mut written = 0usize;
    for _ in 0..count {
        if bytes.get(p..p + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) {
            return Err("zip 中央目录损坏".to_string());
        }
        let method = u16le(bytes, p + 10)?;
        let csize = u32le(bytes, p + 20)? as usize;
        let usize_ = u32le(bytes, p + 24)? as usize;
        let nlen = u16le(bytes, p + 28)? as usize;
        let elen = u16le(bytes, p + 30)? as usize;
        let clen = u16le(bytes, p + 32)? as usize;
        let ext_attr = u32le(bytes, p + 38)?;
        let loff = u32le(bytes, p + 42)? as usize;
        let name_start = p + 46;
        let name_end = name_start
            .checked_add(nlen)
            .ok_or_else(|| "zip 条目名越界".to_string())?;
        let name_bytes = bytes
            .get(name_start..name_end)
            .ok_or_else(|| "zip 条目名越界".to_string())?;
        let name = String::from_utf8_lossy(name_bytes).to_string();
        let is_dir = name.ends_with('/') || name.ends_with('\\');
        let next = name_end
            .checked_add(elen)
            .and_then(|v| v.checked_add(clen))
            .ok_or_else(|| "zip 中央目录越界".to_string())?;

        if csize == 0xffff_ffff || usize_ == 0xffff_ffff || loff == 0xffff_ffff {
            return Err("zip64 归档暂不支持".to_string());
        }
        if let Some(rel) = strip_archive_root(&name) {
            let target = dest.join(&rel);
            if is_dir {
                std::fs::create_dir_all(&target).map_err(|e| format!("创建目录失败：{e}"))?;
            } else {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
                }
                if bytes.get(loff..loff + 4) != Some(&[0x50, 0x4b, 0x03, 0x04]) {
                    return Err(format!("zip 本地文件头损坏：{name}"));
                }
                let ln = u16le(bytes, loff + 26)? as usize;
                let le = u16le(bytes, loff + 28)? as usize;
                let data_start = loff
                    .checked_add(30)
                    .and_then(|v| v.checked_add(ln))
                    .and_then(|v| v.checked_add(le))
                    .ok_or_else(|| "zip 本地文件头越界".to_string())?;
                let body = bytes
                    .get(data_start..data_start + csize)
                    .ok_or_else(|| format!("zip 条目数据越界：{name}"))?;
                match method {
                    0 => {
                        if body.len() != usize_ {
                            return Err(format!("zip 条目长度不符：{name}"));
                        }
                        std::fs::write(&target, body)
                            .map_err(|e| format!("写入文件失败（{name}）：{e}"))?;
                    }
                    8 => {
                        let mut dec = DeflateDecoder::new(body);
                        let mut f = std::fs::File::create(&target)
                            .map_err(|e| format!("创建文件失败（{name}）：{e}"))?;
                        let n = std::io::copy(&mut dec, &mut f)
                            .map_err(|e| format!("解压 zip 条目失败（{name}）：{e}"))?;
                        if n as usize != usize_ {
                            return Err(format!("zip 条目解压长度不符：{name}"));
                        }
                    }
                    other => return Err(format!("zip 不支持的压缩方式 {other}：{name}")),
                }
                #[cfg(unix)]
                {
                    let mode = (ext_attr >> 16) & 0o777;
                    if mode != 0 {
                        set_mode(&target, mode);
                    }
                }
                #[cfg(not(unix))]
                let _ = ext_attr;
                written += 1;
            }
        }
        p = next;
    }
    Ok(written)
}

// ---------------------------------------------------------------- tar.gz

fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

fn parse_octal(bytes: &[u8]) -> Option<u64> {
    // GNU base-256 编码（首字节最高位为 1）。
    if bytes.first().map(|b| b & 0x80 != 0).unwrap_or(false) {
        let mut v: u64 = 0;
        for b in bytes.iter().skip(1) {
            v = (v << 8) | u64::from(*b);
        }
        return Some(v);
    }
    let s = cstr(bytes);
    if s.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(s.trim(), 8).ok()
}

/// 读满一个 512 字节块；流开头就 EOF 返回 false，半块算截断错误。
fn read_block<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<bool, String> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Ok(false);
                }
                return Err("tar 数据截断".to_string());
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("tar 解压失败：{e}")),
        }
    }
    Ok(true)
}

fn read_data<R: Read>(r: &mut R, len: usize) -> Result<Vec<u8>, String> {
    let mut data = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        match r.read(&mut data[filled..]) {
            Ok(0) => return Err("tar 数据截断".to_string()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("tar 解压失败：{e}")),
        }
    }
    skip_pad(r, len)?;
    Ok(data)
}

fn copy_exact<R: Read, W: Write>(r: &mut R, w: &mut W, len: usize) -> Result<(), String> {
    let mut buf = [0u8; 64 * 1024];
    let mut remaining = len;
    while remaining > 0 {
        let take = remaining.min(buf.len());
        let mut got = 0;
        while got < take {
            match r.read(&mut buf[got..take]) {
                Ok(0) => return Err("tar 数据截断".to_string()),
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("tar 解压失败：{e}")),
            }
        }
        w.write_all(&buf[..take])
            .map_err(|e| format!("写入文件失败：{e}"))?;
        remaining -= take;
    }
    Ok(())
}

fn skip_bytes<R: Read>(r: &mut R, mut n: usize) -> Result<(), String> {
    let mut buf = [0u8; 8192];
    while n > 0 {
        let take = n.min(buf.len());
        if !read_block(r, &mut buf[..take])? {
            return Err("tar 数据截断".to_string());
        }
        n -= take;
    }
    Ok(())
}

fn skip_pad<R: Read>(r: &mut R, len: usize) -> Result<(), String> {
    let pad = (512 - (len % 512)) % 512;
    if pad > 0 {
        skip_bytes(r, pad)?;
    }
    Ok(())
}

/// 解析 PAX 扩展头里的 `path=` 记录。
fn pax_path(data: &[u8]) -> Option<String> {
    let mut rest = data;
    while !rest.is_empty() {
        let sp = rest.iter().position(|b| *b == b' ')?;
        let len: usize = std::str::from_utf8(&rest[..sp]).ok()?.trim().parse().ok()?;
        if len <= sp + 1 || len > rest.len() {
            return None;
        }
        let record = &rest[sp + 1..len];
        let record = record.strip_suffix(b"\n").unwrap_or(record);
        if let Some(val) = record.strip_prefix(&b"path="[..]) {
            return Some(String::from_utf8_lossy(val).to_string());
        }
        rest = &rest[len..];
    }
    None
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o777));
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

/// 校验 tar 里的符号链接目标：按链接所在目录解析后必须仍落在解压目录内。
///
/// 只用于安全校验；真正创建链接时保留原始相对目标，保证 staging 改名后仍有效。
fn safe_symlink_target(rel: &Path, link: &str) -> Option<PathBuf> {
    let clean = link.replace('\\', "/");
    if clean.is_empty() || clean.starts_with('/') || clean.contains(':') {
        return None;
    }
    let mut stack: Vec<std::ffi::OsString> = Vec::new();
    if let Some(parent) = rel.parent() {
        for c in parent.components() {
            if let std::path::Component::Normal(s) = c {
                stack.push(s.to_os_string());
            }
        }
    }
    for part in clean.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                stack.pop()?;
            }
            p => stack.push(p.into()),
        }
    }
    let mut out = PathBuf::new();
    for s in stack {
        out.push(s);
    }
    Some(out)
}

/// 流式解压 tar.gz 到 `dest`，返回写出的文件数。
fn extract_tar_gz(bytes: &[u8], dest: &Path) -> Result<usize, String> {
    let mut dec = GzDecoder::new(bytes);
    let mut written = 0usize;
    let mut pending_path: Option<String> = None;

    loop {
        let mut hdr = [0u8; 512];
        if !read_block(&mut dec, &mut hdr)? {
            break;
        }
        if hdr.iter().all(|b| *b == 0) {
            break;
        }
        let typeflag = hdr[156];
        let size = parse_octal(&hdr[124..136])
            .ok_or_else(|| "tar 头 size 非法".to_string())? as usize;
        let raw_mode = parse_octal(&hdr[100..108]).unwrap_or(0o644) as u32;
        let mode = if raw_mode == 0 { 0o644 } else { raw_mode };
        let mut name = cstr(&hdr[0..100]);
        let prefix = cstr(&hdr[345..500]);
        if !prefix.is_empty() {
            name = format!("{prefix}/{name}");
        }
        if let Some(p) = pending_path.take() {
            name = p;
        }

        match typeflag {
            b'x' | b'X' | b'g' => {
                let data = read_data(&mut dec, size)?;
                if typeflag != b'g' {
                    if let Some(p) = pax_path(&data) {
                        pending_path = Some(p);
                    }
                }
            }
            b'L' => {
                let data = read_data(&mut dec, size)?;
                let long = cstr(&data);
                if !long.is_empty() {
                    pending_path = Some(long);
                }
            }
            b'0' | 0 => {
                if name.ends_with('/') {
                    if let Some(rel) = strip_archive_root(&name) {
                        std::fs::create_dir_all(dest.join(rel))
                            .map_err(|e| format!("创建目录失败：{e}"))?;
                    }
                    skip_bytes(&mut dec, size)?;
                } else if let Some(rel) = strip_archive_root(&name) {
                    let target = dest.join(&rel);
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("创建目录失败：{e}"))?;
                    }
                    let mut f = std::fs::File::create(&target)
                        .map_err(|e| format!("创建文件失败（{name}）：{e}"))?;
                    copy_exact(&mut dec, &mut f, size)?;
                    drop(f);
                    set_mode(&target, mode);
                    written += 1;
                } else {
                    skip_bytes(&mut dec, size)?;
                }
                skip_pad(&mut dec, size)?;
            }
            b'5' => {
                if let Some(rel) = strip_archive_root(&name) {
                    std::fs::create_dir_all(dest.join(rel))
                        .map_err(|e| format!("创建目录失败：{e}"))?;
                }
                skip_bytes(&mut dec, size)?;
                skip_pad(&mut dec, size)?;
            }
            b'2' => {
                let link = cstr(&hdr[157..257]);
                let _ = &link;
                #[cfg(unix)]
                {
                    if let Some(rel) = strip_archive_root(&name) {
                        if safe_symlink_target(&rel, &link).is_some() {
                            let target = dest.join(rel);
                            if let Some(parent) = target.parent() {
                                std::fs::create_dir_all(parent)
                                    .map_err(|e| format!("创建目录失败：{e}"))?;
                            }
                            let _ = std::fs::remove_file(&target);
                            std::os::unix::fs::symlink(&link, &target)
                                .map_err(|e| format!("创建符号链接失败（{name}）：{e}"))?;
                        }
                    }
                }
                skip_bytes(&mut dec, size)?;
                skip_pad(&mut dec, size)?;
            }
            _ => {
                // 硬链、设备文件等一律跳过（node 运行不需要）。
                skip_bytes(&mut dec, size)?;
                skip_pad(&mut dec, size)?;
            }
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn tmp_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tingyu-tool-install-{tag}-{}-{}-{}",
            std::process::id(),
            n,
            now_stamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn strip_archive_root_drops_top_and_rejects_escape() {
        assert_eq!(
            strip_archive_root("node-v22.12.0-linux-x64/bin/node"),
            Some(PathBuf::from("bin/node"))
        );
        assert_eq!(
            strip_archive_root("node-v22.12.0-win-x64/node.exe"),
            Some(PathBuf::from("node.exe"))
        );
        assert_eq!(strip_archive_root("node-v22.12.0-linux-x64/"), None);
        assert_eq!(strip_archive_root("node-v22.12.0-linux-x64/../evil"), None);
        assert_eq!(strip_archive_root("../../etc/passwd"), None);
        assert_eq!(strip_archive_root("node-v22/C:/windows/evil"), None);
    }

    #[test]
    fn symlink_targets_must_stay_inside_dest() {
        assert_eq!(
            safe_symlink_target(
                Path::new("bin/npm"),
                "../lib/node_modules/npm/bin/npm-cli.js"
            ),
            Some(PathBuf::from("lib/node_modules/npm/bin/npm-cli.js"))
        );
        assert_eq!(
            safe_symlink_target(Path::new("bin/x"), "../../etc/passwd"),
            None
        );
        assert_eq!(
            safe_symlink_target(Path::new("x"), "/etc/passwd"),
            None
        );
        assert_eq!(
            safe_symlink_target(Path::new("a/b/x"), ".."),
            Some(PathBuf::from("a"))
        );
    }

    #[test]
    fn latest_lts_version_skips_non_lts() {
        let idx = serde_json::json!([
            {"version": "v25.1.0", "lts": false},
            {"version": "v24.2.0", "lts": "Krypton"},
            {"version": "v22.11.0", "lts": "Jod"}
        ]);
        assert_eq!(latest_lts_version(&idx).as_deref(), Some("v24.2.0"));
        assert_eq!(latest_lts_version(&serde_json::json!([])), None);
        assert_eq!(latest_lts_version(&serde_json::json!({"a": 1})), None);
    }

    #[test]
    fn platform_tag_and_url_shape() {
        let (tag, ext) = node_platform_tag().unwrap();
        assert!(!tag.is_empty());
        assert!(ext == "zip" || ext == "tar.gz");
        assert_eq!(
            node_archive_url("v22.12.0", "linux-x64", "tar.gz"),
            "https://nodejs.org/dist/v22.12.0/node-v22.12.0-linux-x64.tar.gz"
        );
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let off = out.len() as u32;
            let mut enc = flate2::write::DeflateEncoder::new(
                Vec::new(),
                flate2::Compression::default(),
            );
            enc.write_all(data).unwrap();
            let comp = enc.finish().unwrap();
            let nb = name.as_bytes();
            // local header
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&8u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes()); // crc（解压器不校验）
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);
            out.extend_from_slice(&comp);
            // central header
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&8u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&off.to_le_bytes());
            central.extend_from_slice(nb);
        }
        let cd_off = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn extract_zip_strips_top_and_blocks_traversal() {
        let zip = make_zip(&[
            ("node-v22.12.0-win-x64/node.exe", b"fake-node-binary"),
            ("node-v22.12.0-win-x64/README.md", b"hello"),
            ("node-v22.12.0-win-x64/../evil.txt", b"bad"),
        ]);
        let dest = tmp_dir("zip");
        let n = extract_zip(&zip, &dest).unwrap();
        assert_eq!(n, 2);
        assert_eq!(
            std::fs::read(dest.join("node.exe")).unwrap(),
            b"fake-node-binary"
        );
        assert_eq!(std::fs::read(dest.join("README.md")).unwrap(), b"hello");
        assert!(!dest.join("node-v22.12.0-win-x64").exists());
        assert!(!dest.parent().unwrap().join("evil.txt").exists());
        let _ = std::fs::remove_dir_all(&dest);
    }

    fn tar_header(name: &str, size: usize, mode: u32, typeflag: u8) -> [u8; 512] {
        let mut h = [0u8; 512];
        let nb = name.as_bytes();
        h[..nb.len().min(100)].copy_from_slice(&nb[..nb.len().min(100)]);
        let m = format!("{mode:07o}\0");
        h[100..108].copy_from_slice(m.as_bytes());
        let uid = b"0000000\0";
        h[108..116].copy_from_slice(uid);
        h[116..124].copy_from_slice(uid);
        let s = format!("{size:011o}\0");
        h[124..136].copy_from_slice(s.as_bytes());
        let mt = b"00000000000\0";
        h[136..148].copy_from_slice(mt);
        h[148..156].copy_from_slice(b"        ");
        h[156] = typeflag;
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
        let ck = format!("{sum:06o}\0 ");
        h[148..156].copy_from_slice(ck.as_bytes());
        h
    }

    fn make_tar_gz(entries: &[(&str, &[u8], u32, u8)]) -> Vec<u8> {
        let mut tar = Vec::new();
        for (name, data, mode, tf) in entries {
            tar.extend_from_slice(&tar_header(name, data.len(), *mode, *tf));
            tar.extend_from_slice(data);
            let pad = (512 - (data.len() % 512)) % 512;
            tar.extend(std::iter::repeat(0u8).take(pad));
        }
        tar.extend(std::iter::repeat(0u8).take(1024));
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&tar).unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn extract_tar_gz_finds_node_binary() {
        let tgz = make_tar_gz(&[
            ("node-v22.12.0-linux-x64/", b"", 0o755, b'5'),
            (
                "node-v22.12.0-linux-x64/bin/node",
                b"#!/bin/sh\necho v22.12.0\n",
                0o755,
                b'0',
            ),
            ("node-v22.12.0-linux-x64/README.md", b"hello", 0o644, b'0'),
        ]);
        let dest = tmp_dir("tgz");
        let n = extract_tar_gz(&tgz, &dest).unwrap();
        assert_eq!(n, 2);
        assert_eq!(
            std::fs::read(dest.join("bin").join("node")).unwrap(),
            b"#!/bin/sh\necho v22.12.0\n"
        );
        assert_eq!(std::fs::read(dest.join("README.md")).unwrap(), b"hello");
        assert!(tingyu_core::online::lx::node_binary_in(&dest).is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dest.join("bin").join("node"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        let _ = std::fs::remove_dir_all(&dest);
    }

    #[test]
    fn node_binary_in_prefers_platform_layout() {
        let dir = tmp_dir("locate");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin").join("node"), b"unix").unwrap();
        std::fs::write(dir.join("node.exe"), b"win").unwrap();
        let found = tingyu_core::online::lx::node_binary_in(&dir).unwrap();
        if cfg!(windows) {
            assert_eq!(found, dir.join("node.exe"));
        } else {
            assert_eq!(found, dir.join("bin").join("node"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 手工验收用：真实联网下载当前平台 Node LTS、解压并用它跑 `-v`。
    /// `cargo test -p tingyu-server install_real_node_lts -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "需要联网下载 Node.js 压缩包"]
    async fn install_real_node_lts() {
        let tools = tmp_dir("real-node");
        install_node_into(&tools).await.expect("真实安装 Node LTS");
        let exe = tingyu_core::online::lx::local_node_path(&tools)
            .or_else(|| tingyu_core::online::lx::node_binary_in(&tools.join("node")))
            .expect("安装后应能定位 node 可执行文件");
        let out = std::process::Command::new(&exe)
            .arg("-v")
            .output()
            .expect("执行 node -v");
        let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
        eprintln!("installed node = {} ({})", exe.display(), version);
        assert!(out.status.success(), "node -v 失败：{version}");
        assert!(version.starts_with('v'), "版本号异常：{version}");
        assert!(tools.join("node").is_dir());
        let _ = std::fs::remove_dir_all(&tools);
    }
}
