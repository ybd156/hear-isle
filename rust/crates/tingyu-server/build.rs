//! 构建期探测 Leptos 前端产物（`rust/crates/tingyu-web/dist`）。
//!
//! 为什么是「探测」而不是「硬依赖」：`dist/` 是 trunk 产物，其中 wasm 约 80 MB，
//! 且被根 `.gitignore` 的 `dist/` 规则忽略（不进 git，也不许 `git add -f`）。
//! 全新 clone 里没有 dist，此时服务端必须仍然能编译 —— 运行期用 `-web` 或
//! exe 旁的 `web/` 依旧可以服务前端，只是少了「自带前端」这一层兜底。
//!
//! 两种情形：
//! - **命中**：`cargo:rustc-cfg=has_web_dist`，并生成 `OUT_DIR/dist_manifest.rs`
//!   （`include_bytes!` 清单，直接指向源树里的 dist，不复拷 80 MB），
//!   `src/web.rs` 用 `#[cfg(has_web_dist)]` 把这个清单编进二进制；
//! - **未命中**：只打一条 `cargo:warning`，**不 panic、不 compile_error**，
//!   `web.rs` 走「资产缺失 → 503 + 明确提示」的分支。
//!
//! 除清单外还输出一组**编译期指纹**（`TY_WEB_*`，见 `emit_fingerprint`）：
//! mtime 判不出「二进制里嵌的是哪份 dist」（trunk 用 CopyFile，重建后 wasm
//! 与旧包逐字节相同），所以把 wasm / index / js 的 sha256 与文件数直接编进去，
//! 由 `GET /api/system/web-meta` 原样吐出，供验收脚本比对。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

// 与运行时共用同一份 SHA-256 实现（不引第三方依赖）：
// 用 `#[path]` 直接把源文件包含进 build script，因此 `src/sha256.rs` 里
// 不许出现 `crate::` 路径或外部 crate。
#[path = "src/sha256.rs"]
mod sha256;

/// 与运行期 `web.rs` 的压缩窗口保持一致：小于 1 KiB 不值得压，大于 32 MiB
/// （debug wasm 等）不压，避免构建时间与二进制体积失控。
/// 32 MiB 上限是为了让 24 MB 的 `ffmpeg/ffmpeg-core.wasm` 也能预压缩：
/// 浏览器端解码器首次加载从 24 MB 降到约 8-9 MB（br/gzip）。
const COMPRESS_MIN_BYTES: u64 = 1024;
const COMPRESS_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// 这个相对路径是不是可预压缩的文本类资源（与 `web.rs::is_textual` 同口径）。
fn compressible_rel(rel: &str) -> bool {
    let ext = rel
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "html" | "htm" | "js" | "mjs" | "css" | "json" | "map" | "svg" | "wasm" | "txt" | "webmanifest"
    )
}

/// 在 dist 里找 trunk 产物：优先带内容哈希的名字（`filehash = true`），
/// 找不到再回落到固定名（旧构建 / `filehash = false`）。
fn find_asset(files: &[(String, PathBuf)], prefix: &str, suffix: &str, fallback: &str) -> String {
    files
        .iter()
        .find(|(rel, _)| {
            !rel.contains('/') && rel.starts_with(prefix) && rel.ends_with(suffix)
        })
        .map(|(rel, _)| rel.clone())
        .unwrap_or_else(|| fallback.to_string())
}

fn brotli_q11(data: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::io::Write;
    let mut w = brotli::CompressorWriter::new(Vec::new(), 4096, 11, 22);
    w.write_all(data)?;
    w.finish()
}

fn gzip_9(data: &[u8]) -> std::io::Result<Vec<u8>> {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(9));
    enc.write_all(data)?;
    enc.finish()
}

/// 构建期把文本资源压成 `.br`（q11）与 `.gz`（9），写到 `OUT_DIR/precompressed/`。
/// 返回 `rel -> (br 路径, gz 路径)`；不可压或压缩失败时该文件回落到运行时原始字节。
fn precompress(
    out_dir: &Path,
    files: &[(String, PathBuf)],
) -> std::collections::HashMap<String, (PathBuf, PathBuf)> {
    let dir = out_dir.join("precompressed");
    let mut map = std::collections::HashMap::new();
    if fs::create_dir_all(&dir).is_err() {
        return map;
    }
    for (rel, abs) in files {
        if !compressible_rel(rel) {
            continue;
        }
        let Ok(meta) = fs::metadata(abs) else { continue };
        let len = meta.len();
        if !(COMPRESS_MIN_BYTES..=COMPRESS_MAX_BYTES).contains(&len) {
            continue;
        }
        let Ok(raw) = fs::read(abs) else { continue };
        let Ok(br) = brotli_q11(&raw) else { continue };
        let Ok(gz) = gzip_9(&raw) else { continue };
        let stem = rel.replace(['/', '\\'], "__");
        let br_path = dir.join(format!("{stem}.br"));
        let gz_path = dir.join(format!("{stem}.gz"));
        if fs::write(&br_path, &br).is_err() || fs::write(&gz_path, &gz).is_err() {
            continue;
        }
        map.insert(rel.clone(), (br_path, gz_path));
    }
    map
}

/// 递归收集 `dir` 下的普通文件，相对路径用 `/` 分隔。
fn collect(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        // trunk 的锁文件与编辑器临时文件不参与内嵌。
        if name.starts_with('.') {
            continue;
        }
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if path.is_dir() {
            collect(&path, &rel, out)?;
        } else if path.is_file() {
            out.push((rel, path));
        }
    }
    Ok(())
}

/// 缺 dist（或读不出来）时：把所有指纹变量置成空串。
///
/// 必须**定义**而不是不定义：`env!("TY_WEB_WASM_SHA")` 在未定义时是编译错误，
/// 置空串后运行时用 `option_env!(..).unwrap_or("")` 一视同仁，代码里不必分叉。
fn emit_empty_fingerprint() {
    for key in [
        "TY_WEB_WASM_SHA",
        "TY_WEB_INDEX_SHA",
        "TY_WEB_JS_SHA",
        "TY_WEB_BUILT_AT",
        "TY_WEB_FILES",
        "TY_WEB_BYTES",
    ] {
        println!("cargo:rustc-env={key}=");
    }
}

/// 把「这次真正编进去的是哪份 dist」写死进二进制。
///
/// `TY_WEB_BUILT_AT` 取 dist 里**最新文件**的 mtime，单位是 epoch 秒（UTC）。
/// 它只说明「这份 dist 最后一次被改是什么时候」，**不**说明它是从哪份源码编的；
/// 判断后者只能看 `TY_WEB_WASM_SHA` 与 trunk build 后重新算出的摘要是否一致。
fn emit_fingerprint(dist: &Path, files: &[(String, PathBuf)]) {
    let one = |name: &str| -> String {
        sha256::sha256_file_hex(&dist.join(name)).unwrap_or_default()
    };
    let wasm_name = find_asset(files, "tingyu-web-", "_bg.wasm", "tingyu-web_bg.wasm");
    let js_name = find_asset(files, "tingyu-web-", ".js", "tingyu-web.js");
    let wasm_sha = one(&wasm_name);
    let index_sha = one("index.html");
    let js_sha = one(&js_name);

    let mut bytes: u64 = 0;
    let mut newest: Option<std::time::SystemTime> = None;
    for (_, p) in files {
        if let Ok(m) = fs::metadata(p) {
            bytes += m.len();
            if let Ok(t) = m.modified() {
                newest = Some(match newest {
                    Some(prev) if prev > t => prev,
                    _ => t,
                });
            }
        }
    }
    let built_at = newest
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);

    println!("cargo:rustc-env=TY_WEB_WASM_SHA={wasm_sha}");
    println!("cargo:rustc-env=TY_WEB_INDEX_SHA={index_sha}");
    println!("cargo:rustc-env=TY_WEB_JS_SHA={js_sha}");
    println!("cargo:rustc-env=TY_WEB_BUILT_AT={built_at}");
    println!("cargo:rustc-env=TY_WEB_FILES={}", files.len());
    println!("cargo:rustc-env=TY_WEB_BYTES={bytes}");
}

fn main() {
    // 声明自定义 cfg，避免 `unexpected_cfgs` 警告。
    println!("cargo:rustc-check-cfg=cfg(has_web_dist)");
    println!("cargo:rerun-if-changed=build.rs");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    // CARGO_MANIFEST_DIR = rust/crates/tingyu-server，dist 在兄弟 crate 里。
    let dist = manifest_dir
        .parent()
        .map(|p| p.join("tingyu-web").join("dist"))
        .unwrap_or_else(|| PathBuf::from("tingyu-web/dist"));
    // 先声明「要盯哪些路径」，再谈探测结果 —— 这一组必须在**所有分支**都发出。
    //
    // 为什么不能只依赖下面那句目录声明：`rerun-if-changed` 只在**发出它的那次运行**
    // 里被 cargo 记进指纹；如果某个分支（比如缺 dist 的 early-return）少发，那次
    // 运行之后 cargo 就不再盯 dist 了，于是「先无 dist、后有 dist」这种切换永远
    // 不会触发重跑，二进制一直停在 `has_web_dist` 的旧状态。
    // 同理，逐文件声明是为了让「只是某个产物被替换」也能精确触发（目录扫的是
    // 递归 mtime，逐文件是同一批路径的显式版本，两者不冲突）。
    println!("cargo:rerun-if-changed={}", dist.display());
    for name in [
        "index.html",
        "tingyu-web_bg.wasm",
        "tingyu-web.js",
        "manifest.json",
        "favicon.svg",
    ] {
        println!("cargo:rerun-if-changed={}", dist.join(name).display());
    }

    // 入口页是「这份 dist 是否可用」的判据：只有 wasm 没有 index.html 说明
    // trunk 跑到一半，同样按缺失处理。
    if !dist.join("index.html").is_file() {
        emit_empty_fingerprint();
        println!(
            "cargo:warning=web dist 缺失：先跑 trunk build（rust/crates/tingyu-web），或运行期用 -web 指定目录"
        );
        return;
    }

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if let Err(e) = collect(&dist, "", &mut files) {
        emit_empty_fingerprint();
        println!("cargo:warning=web dist 读取失败（{e}）：前端将只能靠 -web 或 exe 旁 web/ 提供");
        return;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    // 清单里每个真被 `include_bytes!` 的文件都单独声明一次：断言「dist 变了必重嵌」
    // 要盯的就是这批路径（上面那组固定名只是兜底，保证缺 dist 的分支也扫得到）。
    for (_, abs) in &files {
        println!("cargo:rerun-if-changed={}", abs.display());
    }

    // 构建期预压缩：文本资源各生成 br(q11) / gz(9)，清单里直接 include_bytes!。
    // 运行期按 Accept-Encoding 零拷贝吐预压缩字节，不再每次请求现压。
    let pre = precompress(&out_dir, &files);

    let mut body = String::from(
        "// 由 build.rs 生成：Leptos dist 的编译期内嵌清单，请勿手改。\n\
         #[allow(dead_code)]\n\
         pub static DIST_FILES: &[(&str, &[u8], Option<&[u8]>, Option<&[u8]>)] = &[\n",
    );
    for (rel, abs) in &files {
        match pre.get(rel) {
            Some((br, gz)) => body.push_str(&format!(
                "    ({:?}, include_bytes!({:?}), Some(include_bytes!({:?})), Some(include_bytes!({:?}))),\n",
                rel,
                abs.to_string_lossy(),
                br.to_string_lossy(),
                gz.to_string_lossy()
            )),
            None => body.push_str(&format!(
                "    ({:?}, include_bytes!({:?}), None, None),\n",
                rel,
                abs.to_string_lossy()
            )),
        }
    }
    body.push_str("];\n");

    if let Err(e) = fs::write(out_dir.join("dist_manifest.rs"), body) {
        emit_empty_fingerprint();
        println!("cargo:warning=dist_manifest.rs 写入失败（{e}）：前端将只能靠 -web 或 exe 旁 web/ 提供");
        return;
    }

    // 清单写成了才输出指纹：两者必须描述同一批文件。
    emit_fingerprint(&dist, &files);

    let total: u64 = files
        .iter()
        .filter_map(|(_, p)| fs::metadata(p).ok().map(|m| m.len()))
        .sum();
    // 命中是正常路径：不刷 cargo:warning（那会让每次干净构建都多一条警告，
    // 掩盖真正的警告）。需要看命中详情时设 `TINGYU_BUILD_VERBOSE=1`。
    if std::env::var_os("TINGYU_BUILD_VERBOSE").is_some() {
        println!(
            "cargo:warning=web dist 命中：内嵌 {} 个文件 / {:.1} MB（{}）",
            files.len(),
            total as f64 / (1024.0 * 1024.0),
            dist.display()
        );
    }
    println!("cargo:rustc-cfg=has_web_dist");
}
