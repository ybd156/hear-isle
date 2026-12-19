#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""「exe 内嵌的 dist == 仓库磁盘 dist」闸门（t107）。

背景（t105 审计抓到的 P0，t82 已查清机理）：
`build.rs` 在**编译期**对 `tingyu-web/dist` 算 sha256 并用 `include_bytes!` 嵌进
二进制；之后 `trunk build` 只更新 dist，**不会**触发 `tingyu-server` 重编，于是
发出去的 exe 里永远是旧前端。t105 实测：服务 `/` 13,964 B、`/tingyu-web.js`
53,055 B，磁盘 14,099 / 55,551 B；旧包的登录页发 `{"password","user"}` →
`POST /api/auth/login` 400 —— 二进制根本登不进去。

`GET /api/system/web-meta`（`api/web_meta.rs:215`）只报「我嵌的是什么」，不报
「和磁盘差多少」。本脚本把两边的 sha256 逐项对齐：

* `embedded:true`  → 读磁盘 `tingyu-web_bg.wasm` / `index.html` / `tingyu-web.js`
  的 sha256，与 `data.wasmSha` / `indexSha` / `jsSha` 比对；任一不等 = FAIL，
  detail 逐行写「磁盘 X vs 内嵌 Y」，并给出重建命令；
* `embedded:false` → SKIP（服务的是磁盘包/`-web`/exe 旁 `web/`，内嵌一致性无从判断）。

用法：
    python tools/verify/webmeta_check.py --base http://127.0.0.1:53917 \
        --dist rust/crates/tingyu-web/dist
    python tools/verify/webmeta_check.py --base ... --json-out %TEMP%\\webmeta.json
退出码：0 = PASS/SKIP；1 = FAIL；2 = 用法/网络错误。
"""

from __future__ import annotations

import argparse
import glob
import hashlib
import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request

DIST_FILES = {
    "wasm": "tingyu-web_bg.wasm",
    "index": "index.html",
    "js": "tingyu-web.js",
}

REBUILD_HINT = "重建：cargo build -p tingyu-server（先 trunk build 更新 dist，顺序不能反）"


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def disk_shas(dist_dir: str) -> dict:
    out = {}
    resolved = resolve_dist_files(dist_dir)
    for key, name in resolved.items():
        p = os.path.join(dist_dir, name)
        out[key] = sha256_file(p) if os.path.isfile(p) else ""
    return out


def resolve_dist_files(dist_dir: str) -> dict:
    """Trunk filehash 后 js/wasm 带内容哈希；优先匹配哈希名，回退固定名。"""
    out = dict(DIST_FILES)
    wasm_hits = sorted(glob.glob(os.path.join(dist_dir, "tingyu-web-*_bg.wasm")))
    js_hits = sorted(
        p
        for p in glob.glob(os.path.join(dist_dir, "tingyu-web-*.js"))
        if not p.endswith("_bg.js")
    )
    if wasm_hits:
        out["wasm"] = os.path.basename(wasm_hits[0])
    if js_hits:
        out["js"] = os.path.basename(js_hits[0])
    return out


def login(base: str, user: str, pw: str, timeout: float = 15.0) -> str:
    body = json.dumps({"username": user, "pw": pw}).encode()
    req = urllib.request.Request(
        base.rstrip("/") + "/api/auth/login",
        data=body,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        j = json.loads(resp.read().decode("utf-8", "replace") or "{}")
    tok = ((j.get("data") or {}).get("token")) or ""
    if not tok:
        raise RuntimeError("登录失败：/api/auth/login 没给 data.token（body=%s）" % (j,))
    return tok


def fetch_meta(base: str, token: str, timeout: float = 30.0) -> dict:
    req = urllib.request.Request(
        base.rstrip("/") + "/api/system/web-meta",
        headers={"Authorization": "Bearer " + token},
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        j = json.loads(resp.read().decode("utf-8", "replace") or "{}")
    return j.get("data") or {}


def judge(meta: dict, disk: dict) -> dict:
    """纯函数，便于单测/自测：meta + 磁盘 sha 列表 → {status, detail}。"""
    if not meta.get("embedded"):
        return {
            "status": "SKIP",
            "detail": "SKIP| 服务的是磁盘包（source=%s），内嵌一致性无从判断"
            % (meta.get("source") or "?"),
        }
    pairs = [
        ("wasm", meta.get("wasmSha") or "", disk.get("wasm") or ""),
        ("index", meta.get("indexSha") or "", disk.get("index") or ""),
        ("js", meta.get("jsSha") or "", disk.get("jsSha") or disk.get("js") or ""),
    ]
    lines, bad = [], []
    for key, emb, dsk in pairs:
        if not dsk:
            bad.append("%s: 磁盘缺文件（%s）" % (key, DIST_FILES.get(key, key)))
            lines.append("%s: 磁盘缺失 vs 内嵌 %s" % (key, (emb or "-")[:12]))
            continue
        same = emb == dsk
        lines.append(
            "%s: 磁盘 %s vs 内嵌 %s%s"
            % (key, dsk[:12], (emb or "-")[:12], "" if same else "  <-- 不一致")
        )
        if not same:
            bad.append(key)
    if bad:
        return {
            "status": "FAIL",
            "detail": "内嵌 dist 与磁盘不一致（%s）；%s；%s"
            % (",".join(bad), " / ".join(lines), REBUILD_HINT),
        }
    return {"status": "PASS", "detail": "; ".join(lines)}


def probe(base: str, token: str, dist_dir: str) -> dict:
    meta = fetch_meta(base, token)
    disk = disk_shas(dist_dir)
    res = judge(meta, disk)
    res["meta"] = meta
    res["disk"] = disk
    return res


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description="exe 内嵌 dist 与磁盘 dist 一致性闸门")
    ap.add_argument("--base", required=True)
    ap.add_argument("--dist", required=True)
    ap.add_argument("--user", default="admin")
    ap.add_argument("--pw", default="admin")
    ap.add_argument("--json-out", default="")
    a = ap.parse_args(argv)

    if not os.path.isdir(a.dist):
        print("[FAIL] 磁盘 dist 不存在：%s" % a.dist)
        print("WEBMETA_RESULT: FAIL")
        return 1
    try:
        tok = login(a.base, a.user, a.pw)
        res = probe(a.base, tok, a.dist)
    except Exception as exc:  # noqa: BLE001
        print("[FAIL] 探测失败：%s" % exc)
        print("WEBMETA_RESULT: FAIL")
        return 2

    print("[%s] 内嵌 dist 与磁盘一致  %s" % (res["status"], res["detail"]))
    print(
        "WEBMETA|%s|embedded=%s|source=%s|files=%s|bytes=%s"
        % (
            res["status"],
            res["meta"].get("embedded"),
            res["meta"].get("source"),
            res["meta"].get("files"),
            res["meta"].get("bytes"),
        )
    )
    print("WEBMETA_RESULT: %s" % res["status"])
    if a.json_out:
        with open(a.json_out, "w", encoding="utf-8") as fh:
            json.dump(res, fh, ensure_ascii=False, indent=2)
    return 0 if res["status"] in ("PASS", "SKIP") else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
