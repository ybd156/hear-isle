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

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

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
    println!("cargo:rerun-if-changed={}", dist.display());

    // 入口页是「这份 dist 是否可用」的判据：只有 wasm 没有 index.html 说明
    // trunk 跑到一半，同样按缺失处理。
    if !dist.join("index.html").is_file() {
        println!(
            "cargo:warning=web dist 缺失：先跑 trunk build（rust/crates/tingyu-web），或运行期用 -web 指定目录"
        );
        return;
    }

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if let Err(e) = collect(&dist, "", &mut files) {
        println!("cargo:warning=web dist 读取失败（{e}）：前端将只能靠 -web 或 exe 旁 web/ 提供");
        return;
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut body = String::from(
        "// 由 build.rs 生成：Leptos dist 的编译期内嵌清单，请勿手改。\n\
         #[allow(dead_code)]\n\
         pub static DIST_FILES: &[(&str, &[u8])] = &[\n",
    );
    for (rel, abs) in &files {
        body.push_str(&format!(
            "    ({:?}, include_bytes!({:?})),\n",
            rel,
            abs.to_string_lossy()
        ));
    }
    body.push_str("];\n");

    if let Err(e) = fs::write(out_dir.join("dist_manifest.rs"), body) {
        println!("cargo:warning=dist_manifest.rs 写入失败（{e}）：前端将只能靠 -web 或 exe 旁 web/ 提供");
        return;
    }

    let total: u64 = files
        .iter()
        .filter_map(|(_, p)| fs::metadata(p).ok().map(|m| m.len()))
        .sum();
    println!(
        "cargo:warning=web dist 命中：内嵌 {} 个文件 / {:.1} MB（{}）",
        files.len(),
        total as f64 / (1024.0 * 1024.0),
        dist.display()
    );
    println!("cargo:rustc-cfg=has_web_dist");
}
