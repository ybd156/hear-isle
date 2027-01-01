#!/usr/bin/env python3
"""Trunk post_build 钩子：替换 wasm/js 占位符，并把首屏 CSS 合并成单个哈希文件。

Trunk.toml 里 filehash = true 时，产物名是
  tingyu-web-<16hex>.js / tingyu-web-<16hex>_bg.wasm
而 index.html 的启动兜底脚本（rescue）需要按文件名 fetch wasm / import 胶水。
这里在 trunk build 完成后把 __TY_WASM__ / __TY_JS__ 替换成实际产物名；
若 filehash 被关掉（产物名无哈希）也照样回退到固定名，不阻塞构建。

同时按 index.html 中的引用顺序合并所有本地 `/css/*.css`：
  - 生成 `/css/app-<sha256前16位>.css`（内容变则 URL 变，服务端给 immutable 长缓存）；
  - index.html 只保留一条 stylesheet 链接（19 个阻塞请求 → 1 个）；
  - 合并成功后删除 staging 中不再被引用的旧 CSS，避免镜像里重复打包。
"""
import hashlib
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path


def dist_dir() -> Path:
    # post_build 钩子执行时 Trunk 还没把 staging 目录落到最终 dist：
    # 必须改 staging 里的 index.html，Trunk 随后会原样应用这份 staging。
    raw = os.environ.get("TRUNK_STAGING_DIR") or os.environ.get("TRUNK_DIST_DIR")
    if not raw:
        raw = sys.argv[1] if len(sys.argv) > 1 else "dist"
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


def optimize_wasm(dist: Path, wasm: str) -> None:
    """用固定版本的 wasm-opt 做体积优化（-Oz），减小首屏下载与解析体积。

    只显式启用 Rust 产物实际使用、且主流浏览器已支持的标准特性。
    不要用 ``--all-features``：Binaryen 134 会因此开启 compact imports
    等实验特性，产出的 WASM 在 Chrome 中会报 Invalid import kind 127。

    TY_WASM_OPT=1：CI 模式，必须找到 wasm-opt 且优化成功，否则构建失败；
    TY_WASM_OPT=0：显式关闭；未设置：本机没有 wasm-opt 时仅告警跳过。
    """
    mode = os.environ.get("TY_WASM_OPT", "").strip().lower()
    if mode == "0":
        print("[post_build_hash] wasm-opt skipped (TY_WASM_OPT=0)")
        return
    exe = shutil.which("wasm-opt")
    if not exe:
        msg = "[post_build_hash] wasm-opt not found; 跳过体积优化"
        if mode == "1":
            raise SystemExit(msg + "（TY_WASM_OPT=1 要求必须优化）")
        print(msg)
        return
    path = dist / wasm
    before = path.stat().st_size
    tmp = dist / (wasm + ".opt.wasm")
    cmd = [
        exe,
        "-Oz",
        # 原始 WASM 使用 bulk-memory / nontrapping-fptoint；其余为常见标准特性。
        # 不启用 GC、异常处理、tail-call、线程、memory64 等实验/较新特性。
        "--enable-bulk-memory",
        "--enable-nontrapping-float-to-int",
        "--enable-mutable-globals",
        "--enable-sign-ext",
        "--enable-reference-types",
        "--strip-debug",
        str(path),
        "-o",
        str(tmp),
    ]
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True)
    except OSError as exc:
        if mode == "1":
            raise SystemExit(f"[post_build_hash] wasm-opt 执行失败: {exc}")
        print(f"[post_build_hash] WARN wasm-opt 执行失败，跳过: {exc}")
        return
    if proc.returncode != 0 or not tmp.is_file():
        tmp.unlink(missing_ok=True)
        detail = (proc.stderr or proc.stdout or "").strip()[-2000:]
        raise SystemExit(f"[post_build_hash] wasm-opt 失败（exit {proc.returncode}）: {detail}")
    if b"compact-imports" in tmp.read_bytes():
        tmp.unlink(missing_ok=True)
        raise SystemExit(
            "[post_build_hash] wasm-opt 产物声明了实验性 compact imports，"
            "浏览器无法实例化；拒绝使用（检查是否误用了 --all-features）"
        )
    after = tmp.stat().st_size
    if after >= before:
        tmp.unlink(missing_ok=True)
        print(f"[post_build_hash] wasm-opt 无收益，保留原文件（{before} bytes）")
        return
    os.replace(tmp, path)
    saved = before - after
    pct = saved * 100.0 / before if before else 0.0
    print(
        f"[post_build_hash] wasm-opt -Oz: {before} -> {after} bytes "
        f"（-{saved}，-{pct:.1f}%）"
    )


LINK_RE = re.compile(r"[ \t]*<link\b[^>]*>\s*\n?", re.IGNORECASE)
REL_CSS_RE = re.compile(r"""\brel\s*=\s*["']stylesheet["']""", re.IGNORECASE)
HREF_RE = re.compile(r"""\bhref\s*=\s*["']([^"']+)["']""", re.IGNORECASE)


def bundle_css(dist: Path, html: str) -> tuple[str, str]:
    """合并 index.html 引用的本地 CSS，返回 (新 html, 合并后相对路径)。"""
    matches = []
    hrefs = []
    for m in LINK_RE.finditer(html):
        tag = m.group(0)
        if not REL_CSS_RE.search(tag):
            continue
        hm = HREF_RE.search(tag)
        if not hm:
            continue
        href = hm.group(1)
        if not (href.startswith("/css/") and href.endswith(".css")):
            continue
        if href.startswith("/css/app-"):
            # 已是构建后的单文件（例如重复运行钩子），保持幂等。
            return html, href.lstrip("/")
        matches.append((m, href))
        hrefs.append(href)
    if not matches:
        return html, ""

    parts = []
    for href in hrefs:
        path = dist / href.lstrip("/")
        if not path.is_file():
            # staging 布局变化时不让构建失败：保留原链接，交给 Trunk 正常复制。
            print(f"[post_build_hash] WARN css bundle skipped: missing {path}")
            return html, ""
        css = path.read_text(encoding="utf-8")
        parts.append(f"/* {Path(href).name} */\n{css}\n")

    data = "".join(parts).encode("utf-8")
    digest = hashlib.sha256(data).hexdigest()[:16]
    out_rel = f"css/app-{digest}.css"
    out_path = dist / out_rel
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(data)

    pieces = []
    last = 0
    inserted = False
    for m, _href in matches:
        pieces.append(html[last:m.start()])
        if not inserted:
            pieces.append(f'<link rel="stylesheet" href="/{out_rel}" />\n')
            inserted = True
        last = m.end()
    pieces.append(html[last:])
    new_html = "".join(pieces)

    # 只删除确实被合并的 /css/*.css；其它资源（图标、ffmpeg）不动。
    for href in set(hrefs):
        p = dist / href.lstrip("/")
        try:
            if p.resolve().parent == (dist / "css").resolve():
                p.unlink()
        except OSError:
            pass
    print(f"[post_build_hash] css bundle: {len(hrefs)} -> 1 ({out_rel}, {len(data)} bytes)")
    return new_html, out_rel


def main() -> int:
    dist = dist_dir()
    index = dist / "index.html"
    if not index.is_file():
        raise SystemExit(f"[post_build_hash] missing {index}")

    js = find_one(dist, "tingyu-web-*.js", "tingyu-web.js")
    wasm = find_one(dist, "tingyu-web-*_bg.wasm", "tingyu-web_bg.wasm")
    optimize_wasm(dist, wasm)
    html = index.read_text(encoding="utf-8")

    for token in ("__TY_WASM__", "__TY_JS__"):
        if token not in html:
            raise SystemExit(
                f"[post_build_hash] index.html missing placeholder {token}"
            )
    # 相对路径：独立部署解析到站点根，飞牛网关下由服务端注入的 <base href="/app/tingyu/"> 解析到子路径。
    html = html.replace("__TY_WASM__", f"./{wasm}").replace("__TY_JS__", f"./{js}")
    if re.search(r"__TY_[A-Z]+__", html):
        raise SystemExit("[post_build_hash] unreplaced __TY_*__ placeholder remains")
    html, css_rel = bundle_css(dist, html)
    if css_rel:
        sw = dist / "sw.js"
        if sw.is_file():
            sw_text = sw.read_text(encoding="utf-8")
            marker = "const SHELL = [\n"
            entry = f"  '/{css_rel}',\n"
            if marker in sw_text and entry not in sw_text:
                sw_text = sw_text.replace(marker, marker + entry, 1)
                sw.write_text(sw_text, encoding="utf-8")
                print(f"[post_build_hash] sw.js precache += /{css_rel}")
    index.write_text(html, encoding="utf-8")
    print(f"[post_build_hash] index.html -> wasm=/{wasm} js=/{js}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
