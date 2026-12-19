//! `GET /api/system/web-meta`：**这枚二进制里的前端到底是哪一份**。
//!
//! 为什么需要它：`tools/verify` 想回答「验收跑的是不是当前源码编出来的包」，
//! 而 mtime 判不出来 —— trunk 的 `CopyFile` 会保留源文件 mtime，重建之后
//! `tingyu-web_bg.wasm` 与旧包可能逐字节相同、时间戳却不变。真正可靠的判据只有
//! 内容摘要，而「这次编进二进制的是哪份 dist」只有 `build.rs` 知道，
//! 所以它在构建期算出 sha256 编进二进制（`TY_WEB_*`），这里原样吐出。
//!
//! **能证明什么**：这个进程里内嵌（或正在服务）的前端资产，其 wasm / index / js
//! 的 sha256 与文件数就是下面这几个值 —— 拿去和 `Get-FileHash dist\…wasm` 比，
//! 一致就说明「二进制里嵌的确实是眼前这份 dist」。
//!
//! **不能证明什么**：
//! 1. 不能证明「这份 dist 是从当前 `tingyu-web/src` 编出来的」—— 那要 trunk build
//!    之后重新算摘要并比对，属于发布流程的声明式约定；
//! 2. 不能替代 SRI：`index.html` 里的 `integrity=` 才是浏览器侧的校验；
//! 3. 磁盘目录服务时算的是**当下**文件内容，与「编译期内嵌的那份」是两码事，
//!    响应里的 `embedded` / `source` 就是用来区分这两种来源的。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use serde_json::{json, Value};

use crate::api::{auth, ok, St};
use crate::envelope::ApiError;

/// 磁盘目录实时算摘要的缓存时长。
///
/// 84 MB 的 wasm 一次约百毫秒，验收脚本会连打几次；60 秒足够防抖，
/// 又不至于让「刚换了一份 dist」迟迟看不到变化。
const CACHE_TTL: Duration = Duration::from_secs(60);

/// 编译期指纹（`build.rs` 用 `cargo:rustc-env` 注入；缺 dist 时是空串）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedFingerprint {
    pub wasm_sha: String,
    pub index_sha: String,
    pub js_sha: String,
    pub built_at: u64,
    pub files: u64,
    pub bytes: u64,
}

impl EmbedFingerprint {
    /// 从构建期注入的变量读出来。空串 = 这次构建时没有 dist。
    pub fn from_env() -> Self {
        let num = |v: Option<&'static str>| -> u64 {
            v.and_then(|s| s.trim().parse().ok()).unwrap_or(0)
        };
        Self {
            wasm_sha: option_env!("TY_WEB_WASM_SHA").unwrap_or("").to_string(),
            index_sha: option_env!("TY_WEB_INDEX_SHA").unwrap_or("").to_string(),
            js_sha: option_env!("TY_WEB_JS_SHA").unwrap_or("").to_string(),
            built_at: num(option_env!("TY_WEB_BUILT_AT")),
            files: num(option_env!("TY_WEB_FILES")),
            bytes: num(option_env!("TY_WEB_BYTES")),
        }
    }

    /// 这次构建到底有没有内嵌前端。
    pub fn present(&self) -> bool {
        !self.wasm_sha.is_empty() || self.files > 0
    }
}

/// 磁盘目录的指纹：三个关键产物的 sha256 + 文件数/字节数 + 最新 mtime。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskFingerprint {
    pub wasm_sha: String,
    pub index_sha: String,
    pub js_sha: String,
    pub built_at: u64,
    pub files: u64,
    pub bytes: u64,
}

/// 递归统计目录（跳过 `.` 开头的 trunk 锁与编辑器临时文件，与 `build.rs` 同一口径）。
fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            walk(&p, out)?;
        } else if p.is_file() {
            out.push(p);
        }
    }
    Ok(())
}

/// 现算一个前端目录的指纹。**不加缓存**，供缓存层与单测直接调用。
pub fn disk_fingerprint(dir: &Path) -> std::io::Result<DiskFingerprint> {
    let mut files = Vec::new();
    walk(dir, &mut files)?;
    files.sort();

    // trunk `filehash = true` 时产物名带内容哈希（`tingyu-web-<hex>.js` /
    // `tingyu-web-<hex>_bg.wasm`），旧构建是固定名；两种形状都认，优先哈希名。
    let find = |prefix: &str, suffix: &str, fallback: &str| -> String {
        files
            .iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()))
            .find(|n| n.starts_with(prefix) && n.ends_with(suffix))
            .unwrap_or(fallback)
            .to_string()
    };
    let wasm_name = find("tingyu-web-", "_bg.wasm", "tingyu-web_bg.wasm");
    let js_name = find("tingyu-web-", ".js", "tingyu-web.js");
    let sha = |name: &str| -> String {
        crate::sha256::sha256_file_hex(&dir.join(name)).unwrap_or_default()
    };

    let mut bytes: u64 = 0;
    let mut newest: u64 = 0;
    for p in &files {
        let Ok(m) = std::fs::metadata(p) else { continue };
        bytes += m.len();
        if let Ok(t) = m.modified() {
            if let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) {
                newest = newest.max(d.as_secs());
            }
        }
    }

    Ok(DiskFingerprint {
        wasm_sha: sha(&wasm_name),
        index_sha: sha("index.html"),
        js_sha: sha(&js_name),
        built_at: newest,
        files: files.len() as u64,
        bytes,
    })
}

/// 进程内缓存：`(目录, 算出来的时刻, 指纹)`。
///
/// 用目录做键而不是全局单槽：`-web` 指到别的目录时立刻失效，不会把上一份目录的
/// 摘要当成新的。
static CACHE: OnceLock<Mutex<Option<(PathBuf, Instant, DiskFingerprint)>>> = OnceLock::new();

fn cache() -> &'static Mutex<Option<(PathBuf, Instant, DiskFingerprint)>> {
    CACHE.get_or_init(|| Mutex::new(None))
}

/// 带 60 秒缓存的版本；`force=true` 跳过缓存（单测用）。
pub fn disk_fingerprint_cached(dir: &Path, force: bool) -> std::io::Result<DiskFingerprint> {
    {
        let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_dir, at, fp)) = guard.as_ref() {
            if !force && cached_dir == dir && at.elapsed() < CACHE_TTL {
                return Ok(fp.clone());
            }
        }
    }
    let fp = disk_fingerprint(dir)?;
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some((dir.to_path_buf(), Instant::now(), fp.clone()));
    Ok(fp)
}

/// 当前实际在服务的来源：与 `web.rs` 的四级解析顺序一致。
fn source_of(cfg: &crate::config::Config, root: &Path) -> &'static str {
    if cfg.web_dist.as_deref() == Some(root) {
        return "explicit";
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("web") == root {
                return "exe-side";
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("web") == root {
            return "cwd";
        }
    }
    "unknown"
}

fn embed_json(fp: &EmbedFingerprint) -> Value {
    json!({
        "embedded": fp.present(),
        "source": if fp.present() { "dist" } else { "none" },
        "wasmSha": fp.wasm_sha,
        "indexSha": fp.index_sha,
        "jsSha": fp.js_sha,
        "builtAt": if fp.built_at == 0 { Value::Null } else { json!(crate::util::rfc3339(fp.built_at as i64)) },
        "builtAtUnix": fp.built_at,
        "files": fp.files,
        "bytes": fp.bytes,
        "detail": if fp.present() {
            "编译期内嵌（build.rs 在构建时对 dist 算的 sha256）"
        } else {
            "本二进制构建时没有 dist：前端只能靠 -web / exe 旁 web/ 提供"
        },
    })
}

fn disk_json(fp: &DiskFingerprint, source: &str, root: &Path) -> Value {
    json!({
        "embedded": false,
        "source": source,
        "wasmSha": fp.wasm_sha,
        "indexSha": fp.index_sha,
        "jsSha": fp.js_sha,
        "builtAt": if fp.built_at == 0 { Value::Null } else { json!(crate::util::rfc3339(fp.built_at as i64)) },
        "builtAtUnix": fp.built_at,
        "files": fp.files,
        "bytes": fp.bytes,
        "root": root.to_string_lossy(),
        "detail": "磁盘目录实时计算（60 秒缓存）：与编译期内嵌的不是同一份时，这里如实反映磁盘内容",
    })
}

/// `GET /api/system/web-meta`（需登录，只读）。
pub async fn web_meta(
    State(st): State<St>,
    headers: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    auth(&st, &headers, &method, &q)?;

    let Some(root) = crate::web::web_root(&st.cfg) else {
        // 磁盘没有可用前端：只能说清楚「内嵌了没有」，绝不当成 500。
        return Ok(ok(embed_json(&EmbedFingerprint::from_env())));
    };

    let source = source_of(&st.cfg, &root);
    let dir = root.clone();
    // 84 MB 的 wasm 不让它跑在 async worker 上。
    let fp = tokio::task::spawn_blocking(move || disk_fingerprint_cached(&dir, false))
        .await
        .map_err(|e| ApiError::internal(format!("计算前端指纹失败：{e}")))?
        .map_err(|e| ApiError::internal(format!("读取前端目录失败：{e}")))?;

    Ok(ok(disk_json(&fp, source, &root)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tingyu-webmeta-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("建临时目录");
        d
    }

    /// 造一份最小 dist：入口页 + 固定名 js + 假 wasm。
    fn fake_dist(dir: &Path, wasm_body: &[u8]) {
        std::fs::write(dir.join("index.html"), b"<html>hi</html>").expect("index");
        std::fs::write(dir.join("tingyu-web.js"), b"console.log(1)").expect("js");
        std::fs::write(dir.join("tingyu-web_bg.wasm"), wasm_body).expect("wasm");
    }

    /// 编译期戳：有 dist 时必须是 64 hex 且 files>0；没有时为「不存在」而不是 panic。
    #[test]
    fn embed_fingerprint_matches_build() {
        let fp = EmbedFingerprint::from_env();
        if fp.present() {
            assert_eq!(fp.wasm_sha.len(), 64, "wasm sha 必须是完整 64 位 hex");
            assert_eq!(fp.index_sha.len(), 64);
            assert_eq!(fp.js_sha.len(), 64);
            assert!(fp.files > 0, "内嵌了 dist 就必须有文件");
            assert!(fp.bytes > fp.files, "总字节数应当大于文件数");
            assert!(fp.built_at > 1_600_000_000, "builtAt 应当是合理的 epoch 秒");
            let j = embed_json(&fp);
            assert_eq!(j["embedded"], json!(true));
            assert_eq!(j["source"], json!("dist"));
        } else {
            let j = embed_json(&fp);
            assert_eq!(j["embedded"], json!(false), "没有 dist 时不能声称内嵌");
            assert_eq!(j["source"], json!("none"));
            assert_eq!(j["wasmSha"], json!(""));
        }
    }

    /// 磁盘指纹：三个 sha 都算出来、字节数对得上；改一个字节摘要必须变。
    #[test]
    fn disk_fingerprint_reacts_to_content() {
        let dir = tmpdir("disk");
        fake_dist(&dir, b"wasm-v1");
        let a = disk_fingerprint(&dir).expect("算指纹");
        assert_eq!(a.files, 3, "只统计有内容的 3 个文件");
        let expect_bytes =
            (b"<html>hi</html>".len() + b"console.log(1)".len() + b"wasm-v1".len()) as u64;
        assert_eq!(a.bytes, expect_bytes, "字节数必须是三个文件之和");
        assert_eq!(a.wasm_sha.len(), 64);
        assert_eq!(a.index_sha, crate::sha256::sha256_hex(b"<html>hi</html>"));
        assert!(a.built_at > 0, "看得到 mtime");

        // 只改 wasm 一个字节：wasm sha 变，其它不变。
        std::fs::write(dir.join("tingyu-web_bg.wasm"), b"wasm-v2").expect("改 wasm");
        let b = disk_fingerprint(&dir).expect("再算指纹");
        assert_ne!(a.wasm_sha, b.wasm_sha, "内容变了摘要是必须变");
        assert_eq!(a.index_sha, b.index_sha);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// trunk `filehash = true`：哈希名产物也能被指纹识别（旧固定名仍兼容）。
    #[test]
    fn disk_fingerprint_finds_hashed_assets() {
        let dir = tmpdir("hashed");
        std::fs::write(dir.join("index.html"), b"<html>hashed</html>").unwrap();
        std::fs::write(dir.join("tingyu-web-1d417e8078f1e933.js"), b"hashed-js").unwrap();
        std::fs::write(
            dir.join("tingyu-web-c2ad91ad8ef8f031_bg.wasm"),
            b"hashed-wasm",
        )
        .unwrap();
        let fp = disk_fingerprint(&dir).expect("算指纹");
        assert_eq!(fp.js_sha, crate::sha256::sha256_hex(b"hashed-js"));
        assert_eq!(fp.wasm_sha, crate::sha256::sha256_hex(b"hashed-wasm"));
        assert_eq!(fp.files, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 缓存：同目录 60 秒内复用（改内容也读旧值），`force` 立刻反映新内容，
    /// 换目录则不复用别人的摘要。
    #[test]
    fn cache_is_per_directory_and_forceable() {
        let d1 = tmpdir("cache-a");
        let d2 = tmpdir("cache-b");
        fake_dist(&d1, b"wasm-a");
        fake_dist(&d2, b"wasm-b");

        let first = disk_fingerprint_cached(&d1, true).expect("首次");
        std::fs::write(d1.join("tingyu-web_bg.wasm"), b"wasm-a2").expect("改内容");
        let cached = disk_fingerprint_cached(&d1, false).expect("命中缓存");
        assert_eq!(cached.wasm_sha, first.wasm_sha, "60 秒内应当复用缓存");
        let forced = disk_fingerprint_cached(&d1, true).expect("强制重算");
        assert_ne!(forced.wasm_sha, first.wasm_sha, "force 必须反映新内容");

        // 换目录：不能把 d1 的摘要当成 d2 的。
        let other = disk_fingerprint_cached(&d2, false).expect("换目录");
        assert_ne!(other.wasm_sha, forced.wasm_sha);

        let _ = std::fs::remove_dir_all(&d1);
        let _ = std::fs::remove_dir_all(&d2);
    }

    /// 磁盘指纹缺文件时给空串（不是 panic），上层据此回 `embedded:false`。
    #[test]
    fn missing_files_degrade_to_empty_sha() {
        let dir = tmpdir("empty");
        let fp = disk_fingerprint(&dir).expect("空目录也能算");
        assert_eq!(fp.files, 0);
        assert_eq!(fp.wasm_sha, "");
        assert_eq!(fp.bytes, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
