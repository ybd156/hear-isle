#!/usr/bin/env python3
"""Trunk post_build 钩子：把 index.html 的兜底脚本占位符换成 filehash 后的真实文件名。

Trunk.toml 里 filehash = true 时，产物名是
  tingyu-web-<16hex>.js / tingyu-web-<16hex>_bg.wasm
而 index.html 的启动兜底脚本（rescue）需要按文件名 fetch wasm / import 胶水。
这里在 trunk build 完成后把 __TY_WASM__ / __TY_JS__ 替换成实际产物名；
若 filehash 被关掉（产物名无哈希）也照样回退到固定名，不阻塞构建。
"""
import os
import re
import sys
from pathlib import Path


def dist_dir() -> Path:
    # post_build 钩子执行时 Trunk 还没把 staging 目录落到最终 dist：
    # 必须改 staging 里的 index.html，Trunk 随后会原样应用这份 staging。
    raw = os.environ.get("TRUNK_STAGING_DIR") or os.environ.get("TRUNK_DIST_DIR")
    if not raw:
        raw = sys.argv[1] if len(sys.argv) > 1 else "dist"
    # Windows 下 Trunk 可能给出 \\?\C:\... 扩展路径
    if raw.startswith("\\\\?\\"):
        raw = raw[4:]
    return Path(raw)


def find_one(dist: Path, pattern: str, fallback: str) -> str:
    hits = sorted(p.name for p in dist.glob(pattern) if p.is_file())
    if len(hits) == 1:
        return hits[0]
    if len(hits) > 1:
        raise SystemExit(f"[post_build_hash] multiple files match {pattern}: {hits}")
    if (dist / fallback).is_file():
        return fallback
    raise SystemExit(f"[post_build_hash] no {pattern} or {fallback} in {dist}")


def main() -> int:
    dist = dist_dir()
    index = dist / "index.html"
    if not index.is_file():
        raise SystemExit(f"[post_build_hash] missing {index}")

    js = find_one(dist, "tingyu-web-*.js", "tingyu-web.js")
    wasm = find_one(dist, "tingyu-web-*_bg.wasm", "tingyu-web_bg.wasm")
    html = index.read_text(encoding="utf-8")

    for token in ("__TY_WASM__", "__TY_JS__"):
        if token not in html:
            raise SystemExit(
                f"[post_build_hash] index.html missing placeholder {token}"
            )
    html = html.replace("__TY_WASM__", f"/{wasm}").replace("__TY_JS__", f"/{js}")
    if re.search(r"__TY_[A-Z]+__", html):
        raise SystemExit("[post_build_hash] unreplaced __TY_*__ placeholder remains")
    index.write_text(html, encoding="utf-8")
    print(f"[post_build_hash] index.html -> wasm=/{wasm} js=/{js}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
