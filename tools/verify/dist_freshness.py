#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""dist 包完整性闸门（内容判据，不用 mtime 判 FAIL）。

背景（t77 实测，见 docs/acceptance.md §10.11 ⑥）：
`trunk build` 用 CopyFile 把 `target/wasm-bindgen/.../tingyu-web_bg.wasm` 复制到 dist，
**保留源文件 mtime**；且 `cargo clean -p tingyu-web` 只清 host target，wasm32 产物仍然
Fresh、不会重跑 bindgen。于是「重建后 dist 的 mtime 比源码旧」是**假象**——t77 重建出的
wasm 与 22:36 那个包 sha256 逐字节相同（95530822EB06C273 / 84,529,296 B）。
反过来，mtime 比源码**新**也不代表内容变过。所以 t78 把闸门改成内容判据：

硬 FAIL（包确实坏了，客户端会白屏/加载失败）
  1. dist/index.html 引用的每个本地资源都在 dist 里存在（*.js / *.css / *.wasm /
     modulepreload / manifest）——这是「包残缺 / 被换名 / 构建中断」的唯一硬信号；
  2. dist/build-stamp.json 存在时，其 wasmSha256_16 必须等于
     sha256(dist/tingyu-web_bg.wasm)[:16]（web 的 t82 落地后生效；缺失时记 SKIP）；
  3. index.html 里声明的 SRI（integrity="sha384-…"）必须与产物字节一致——
     不一致时浏览器会直接拒绝加载该资源，属真坏，不是保守判断。

软 WARN（只提示，不进 RESULT: FAIL）
  4. rust/crates/tingyu-web/src/** 的最新 mtime 比 dist 产物新 → 「dist 可能过期
     （内容相同则无害）」；
5. 被测 exe 与 dist 的新旧对比 → **恒定输出一行**，只读参考、永不参与判定（t91）。
   exe 早于 dist 打 WARN，晚于则 PASS(exe newer)，未传 --exe 记 SKIP；都是为了
   `TOTAL` 与「谁先构建」无关。t77 实证 mtime 会被 trunk 的 CopyFile 保留源 mtime
   污染（重建后 wasm 逐字节相同），所以这一行从来不是判据。

只能证明「包自身一致 / 齐全」，不能证明「exe 里嵌的就是这份 dist」——那要等 t82 的
`GET /api/system/web-meta`（source=dist|exe-side|explicit|embedded）。

用法：
  python tools/verify/dist_freshness.py                # 默认仓库内路径
  python tools/verify/dist_freshness.py --dist D --src S --exe E --json-out J
  打印 DIST|... 与 DIST_RESULT: PASS|FAIL（有硬 FAIL 才 exit 1）
"""

from __future__ import annotations

import argparse
import base64
import glob
import hashlib
import json
import os
import re
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.dirname(os.path.dirname(HERE))

DIST_DEFAULT = os.path.join(REPO_ROOT, "rust", "crates", "tingyu-web", "dist")
SRC_DEFAULT = os.path.join(REPO_ROOT, "rust", "crates", "tingyu-web", "src")

# index.html 里会真正被浏览器拉取的本地资源
_REF_RE = re.compile(
    r"<(link|script)\b[^>]*?>",
    re.IGNORECASE | re.DOTALL,
)
_ATTR_RE = re.compile(r'([a-zA-Z:-]+)\s*=\s*"([^"]*)"')

# 只关心这些 rel / 扩展名；font/img 之类由前端运行时按需取，不算「包残缺」的硬信号
_KEEP_RELS = {"stylesheet", "modulepreload", "preload", "manifest", "icon"}
_KEEP_EXT = (".js", ".mjs", ".css", ".wasm", ".json", ".svg", ".woff2", ".woff")


def _attrs(tag: str) -> dict:
    return {m.group(1).lower(): m.group(2) for m in _ATTR_RE.finditer(tag)}


def parse_index_refs(html: str):
    """从 index.html 提取需要存在的本地资源。

    返回 [{kind, ref, integrity, exists}]，ref 是去掉前导 / 的相对路径。
    """
    out = []
    seen = set()
    for m in _REF_RE.finditer(html):
        tag, a = m.group(1).lower(), _attrs(m.group(0))
        ref = a.get("href") or a.get("src") or ""
        if not ref or ref.startswith(("http://", "https://", "//", "data:", "#")):
            continue
        rel = a.get("rel", "").lower()
        kind = ""
        if tag == "script":
            kind = "script"
        elif "modulepreload" in rel:
            kind = "modulepreload"
        elif "stylesheet" in rel:
            kind = "stylesheet"
        elif rel == "manifest" or rel.endswith("icon"):
            kind = "manifest" if rel == "manifest" else "icon"
        elif "preload" in rel:
            kind = "preload"
        if not kind:
            continue
        # preload 里 as=font/image 的不作为硬信号（运行时可缺）
        if kind == "preload" and a.get("as", "").lower() in ("font", "image", "audio", "video"):
            continue
        if kind not in ("script", "modulepreload", "stylesheet", "manifest", "icon", "preload"):
            continue
        low = ref.lower().split("?")[0]
        if not low.endswith(_KEEP_EXT) and kind not in ("stylesheet", "modulepreload", "manifest"):
            continue
        relpath = ref.lstrip("/").replace("/", os.sep)
        if relpath in seen:
            continue
        seen.add(relpath)
        out.append(
            {
                "kind": kind,
                "ref": ref,
                "relpath": relpath,
                "integrity": a.get("integrity", ""),
            }
        )
    return out


def sha256_16(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()[:16].upper()


def sha384_b64(path: str) -> str:
    h = hashlib.sha384()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return base64.b64encode(h.digest()).decode()


def _newest(paths):
    best, best_p = 0.0, ""
    for p in paths:
        try:
            m = os.path.getmtime(p)
        except OSError:
            continue
        if m > best:
            best, best_p = m, p
    return best, best_p


def _walk_files(root: str, exts=None):
    out = []
    for dirpath, _dirs, files in os.walk(root):
        for f in files:
            p = os.path.join(dirpath, f)
            if exts and not f.lower().endswith(exts):
                continue
            out.append(p)
    return out


def resolve_wasm(dist_dir: str) -> str:
    """Trunk filehash 后 wasm 叫 tingyu-web-<hex>_bg.wasm；兼容旧的固定名。"""
    hits = sorted(glob.glob(os.path.join(dist_dir, "tingyu-web-*_bg.wasm")))
    if hits:
        return hits[0]
    return os.path.join(dist_dir, "tingyu-web_bg.wasm")


def _fmt_ts(ts: float) -> str:
    import time as _t

    return _t.strftime("%Y-%m-%d %H:%M:%S", _t.localtime(ts)) if ts else "-"


def check(dist_dir: str, src_dir: str = "", exe: str = ""):
    """返回 {rows:[{name,status,detail}], warns:[str], counts:{}}。"""
    rows, warns = [], []
    dist_dir = os.path.abspath(dist_dir)
    index = os.path.join(dist_dir, "index.html")
    wasm = resolve_wasm(dist_dir)

    if not os.path.isfile(index):
        rows.append(
            {
                "name": "dist/index.html 存在",
                "status": "FAIL",
                "detail": "缺 %s（dist 未构建或路径不对）" % index,
            }
        )
        return {"rows": rows, "warns": warns, "counts": {"fail": 1}}

    rows.append({"name": "dist/index.html 存在", "status": "PASS", "detail": os.path.basename(index)})

    # ---- 1) 引用资源齐全（硬 FAIL）
    html = open(index, encoding="utf-8", errors="replace").read()
    refs = parse_index_refs(html)
    missing = [r for r in refs if not os.path.isfile(os.path.join(dist_dir, r["relpath"]))]
    if not refs:
        rows.append(
            {
                "name": "index.html 引用资源齐全",
                "status": "FAIL",
                "detail": "没有解析到任何本地资源引用（index.html 格式变了？）",
            }
        )
    elif missing:
        rows.append(
            {
                "name": "index.html 引用资源齐全 (%d 个)" % len(refs),
                "status": "FAIL",
                "detail": "缺 %d 个：%s"
                % (len(missing), "，".join("%s(%s)" % (m["ref"], m["kind"]) for m in missing)),
            }
        )
    else:
        kinds = {}
        for r in refs:
            kinds[r["kind"]] = kinds.get(r["kind"], 0) + 1
        rows.append(
            {
                "name": "index.html 引用资源齐全 (%d 个)" % len(refs),
                "status": "PASS",
                "detail": "css=%d js=%d wasm=%d manifest=%d"
                % (
                    kinds.get("stylesheet", 0),
                    kinds.get("modulepreload", 0) + kinds.get("script", 0),
                    kinds.get("preload", 0),
                    kinds.get("manifest", 0),
                ),
            }
        )

    # ---- 2) build-stamp.json 哈希一致（存在才判，缺失 SKIP）
    stamp_p = os.path.join(dist_dir, "build-stamp.json")
    if not os.path.isfile(stamp_p):
        rows.append(
            {
                "name": "build-stamp.json 哈希一致",
                "status": "SKIP",
                "detail": "dist 无 build-stamp.json（web t82 尚未落地）→ 先由引用齐全 + SRI 兜底",
            }
        )
    else:
        try:
            stamp = json.loads(open(stamp_p, encoding="utf-8").read())
        except Exception as exc:  # noqa: BLE001
            rows.append(
                {
                    "name": "build-stamp.json 哈希一致",
                    "status": "FAIL",
                    "detail": "build-stamp.json 解析失败：%s" % exc,
                }
            )
            stamp = None
        if stamp is not None:
            want = str(stamp.get("wasmSha256_16") or "").upper()
            if not os.path.isfile(wasm):
                rows.append(
                    {
                        "name": "build-stamp.json 哈希一致",
                        "status": "FAIL",
                        "detail": "stamp 存在但 dist 里缺 tingyu-web*_bg.wasm",
                    }
                )
            else:
                got = sha256_16(wasm)
                ok = bool(want) and want == got
                rows.append(
                    {
                        "name": "build-stamp.json 哈希一致",
                        "status": "PASS" if ok else "FAIL",
                        "detail": "stamp=%s 实际=%s bytes=%d"
                        % (want or "(空)", got, os.path.getsize(wasm)),
                    }
                )

    # ---- 3) SRI 与产物字节一致（声明了 integrity 才判）
    sri_refs = [r for r in refs if r["integrity"].startswith("sha384-")]
    if not sri_refs:
        rows.append(
            {
                "name": "index.html SRI 与产物一致",
                "status": "SKIP",
                "detail": "index.html 未声明 integrity",
            }
        )
    else:
        bad = []
        for r in sri_refs:
            p = os.path.join(dist_dir, r["relpath"])
            if not os.path.isfile(p):
                bad.append("%s(文件缺失)" % r["ref"])
                continue
            want = r["integrity"].split("sha384-", 1)[1]
            got = sha384_b64(p)
            if want != got:
                bad.append("%s(声明 %s… ≠ 实际 %s…)" % (r["ref"], want[:12], got[:12]))
        rows.append(
            {
                "name": "index.html SRI 与产物一致 (%d 个)" % len(sri_refs),
                "status": "PASS" if not bad else "FAIL",
                "detail": "全部匹配" if not bad else "；".join(bad),
            }
        )

    # ---- 4) WARN：src 比 dist 新
    if src_dir and os.path.isdir(src_dir):
        src_new, src_p = _newest(_walk_files(src_dir))
        dist_files = _walk_files(dist_dir, exts=(".js", ".css", ".wasm", ".html", ".json", ".svg"))
        dist_new, dist_p = _newest(dist_files)
        newest_src_from_stamp = 0.0
        if os.path.isfile(stamp_p):
            try:
                stamp = json.loads(open(stamp_p, encoding="utf-8").read())
                newest_src_from_stamp = float(stamp.get("newestSrcMtime") or 0)
                if newest_src_from_stamp > 1e12:  # 毫秒时间戳
                    newest_src_from_stamp /= 1000.0
            except Exception:  # noqa: BLE001
                pass
        if src_new and dist_new and src_new > dist_new + 1:
            gap_min = (src_new - dist_new) / 60.0
            msg = (
                "dist 可能过期（内容相同则无害）：src=%s(%s) dist=%s(%s) 差 %.1f 分钟"
                % (_rel(src_p), _fmt_ts(src_new), _rel(dist_p), _fmt_ts(dist_new), gap_min)
            )
            warns.append(msg)
            rows.append(
                {
                    "name": "src/** vs dist 时间戳（只 WARN）",
                    "status": "PASS",
                    "detail": "WARN| " + msg,
                }
            )
        else:
            rows.append(
                {
                    "name": "src/** vs dist 时间戳（只 WARN）",
                    "status": "PASS",
                    "detail": "src 不新于 dist（src=%s dist=%s）"
                    % (_fmt_ts(src_new), _fmt_ts(dist_new)),
                }
            )
        if newest_src_from_stamp and src_new > newest_src_from_stamp + 60:
            warns.append(
                "stamp.newestSrcMtime 落后于 src（差 %.1f 分钟）——stamp 可能是上一轮构建写的"
                % ((src_new - newest_src_from_stamp) / 60.0)
            )

    # ---- 5) 只读参考：exe 与 dist 的新旧对比
    #     这一行**恒定输出**（t91）：它曾经是条件行，导致同一条命令在不同构建态势下
    #     dist 组少一行，TOTAL 于是 128/129 之间跳，读者分不清「掉断言」还是「自然少一行」。
    #     方向永远不影响退出码与 DIST_RESULT —— 只是给人看的一行。
    #     t77 实证：`trunk build` 用 CopyFile 复制 wasm 并保留源 mtime，且
    #     `cargo clean -p tingyu-web` 不重跑 bindgen → 重建后的 wasm 可能**逐字节相同**
    #     却 mtime 更旧。mtime 因此不能当判据（包是否当前看 build-stamp.json 与
    #     index.html 引用齐全度，即上面 1)-3) 那几条）。
    exe_row = "exe vs dist 新旧（只读参考，不进 RESULT）"
    mtime_caveat = (
        "只读参考，不作判据：mtime 会被 trunk 的 CopyFile 保留源 mtime 污染"
        "（t77 实证：重建后 wasm 与旧包逐字节相同）"
    )
    if exe and os.path.isfile(exe) and os.path.isdir(dist_dir):
        exe_m = os.path.getmtime(exe)
        dist_new, dist_p = _newest(
            _walk_files(dist_dir, exts=(".js", ".css", ".wasm", ".html", ".json", ".svg"))
        )
        if not dist_new:
            rows.append(
                {"name": exe_row, "status": "SKIP", "detail": "dist 里没有可比对的产物文件；" + mtime_caveat}
            )
        elif exe_m < dist_new - 1:
            msg = (
                "exe 早于 dist（%s < %s，差 %.1f 分钟）——-%s"
                % (_fmt_ts(exe_m), _fmt_ts(dist_new), (dist_new - exe_m) / 60.0, mtime_caveat)
            )
            warns.append(msg)
            rows.append({"name": exe_row, "status": "PASS", "detail": "WARN| " + msg})
        else:
            rows.append(
                {
                    "name": exe_row,
                    "status": "PASS",
                    "detail": "PASS(exe newer)| exe 不早于 dist（exe=%s ≥ dist=%s）；%s"
                    % (_fmt_ts(exe_m), _fmt_ts(dist_new), mtime_caveat),
                }
            )
    else:
        why = "未传 --exe" if not exe else "exe 不存在：%s" % _rel(exe)
        rows.append(
            {
                "name": exe_row,
                "status": "SKIP",
                "detail": "SKIP| %s（该行只为让 dist 组行数恒定，不参与判定）" % why,
            }
        )

    counts = {"pass": 0, "fail": 0, "skip": 0, "warn": len(warns)}
    for r in rows:
        counts[r["status"].lower()] = counts.get(r["status"].lower(), 0) + 1
    return {"rows": rows, "warns": warns, "counts": counts}


def _rel(p: str) -> str:
    try:
        return os.path.relpath(p, REPO_ROOT)
    except Exception:  # noqa: BLE001
        return p


def _rows_text(res) -> str:
    return " / ".join("%s:%s" % (r["name"], r["status"]) for r in res["rows"] if r["status"] != "PASS")


def selftest(dist_dir: str) -> int:
    """三条分开证：删资源→FAIL、改 stamp→FAIL、只改 mtime→WARN 且 RESULT 仍 PASS。

    全部在 dist 的**临时副本**上做（不动仓库里的 dist），证明闸门本身能红能绿。
    """
    import shutil
    import tempfile

    src_dist = os.path.abspath(dist_dir)
    if not os.path.isfile(os.path.join(src_dist, "index.html")):
        print("[FAIL] selftest 前置  dist/index.html 不存在：%s" % src_dist)
        print("SELFTEST_DIST_RESULT: FAIL")
        return 1
    tmp = tempfile.mkdtemp(prefix="tingyu-dist-selftest-")
    dst = os.path.join(tmp, "dist")
    shutil.copytree(src_dist, dst)
    bad = 0
    try:
        # A 基线：副本自身应当 PASS（stamp 缺失算 SKIP，不算 FAIL）
        res = check(dst)
        ok = res["counts"].get("fail", 0) == 0
        print("[%s] A 基线（干净副本）  %s" % ("PASS" if ok else "FAIL", _rows_text(res) or "无 FAIL/SKIP"))
        bad += 0 if ok else 1

        html = open(os.path.join(dst, "index.html"), encoding="utf-8", errors="replace").read()
        refs = [r for r in parse_index_refs(html) if r["kind"] in ("modulepreload", "script", "stylesheet")]
        victim = refs[0] if refs else None

        # B 删掉被引用的 js/css → 引用齐全必须 FAIL
        if victim:
            vp = os.path.join(dst, victim["relpath"])
            keep = vp + ".keep"
            shutil.copy2(vp, keep)
            os.remove(vp)
            res = check(dst)
            hit = [r for r in res["rows"] if r["status"] == "FAIL" and "引用资源齐全" in r["name"]]
            ok = bool(hit) and victim["ref"] in hit[0]["detail"]
            print(
                "[%s] B 删掉 %s → 引用齐全 FAIL  %s"
                % ("PASS" if ok else "FAIL", victim["ref"], (hit[0]["detail"][:120] if hit else _rows_text(res)))
            )
            bad += 0 if ok else 1
            shutil.move(keep, vp)
            res = check(dst)
            ok = res["counts"].get("fail", 0) == 0
            print("[%s] B 恢复后 → 再次 PASS" % ("PASS" if ok else "FAIL"))
            bad += 0 if ok else 1
        else:
            print("[SKIP] B 删资源  index.html 里没有可删的本地资源引用")

        # C stamp：正确 → PASS；改一位 → FAIL；删掉 → SKIP
        wasm = resolve_wasm(dst)
        stamp_p = os.path.join(dst, "build-stamp.json")
        if os.path.isfile(wasm):
            good = sha256_16(wasm)
            with open(stamp_p, "w", encoding="utf-8") as fh:
                json.dump(
                    {
                        "wasmSha256_16": good,
                        "wasmBytes": os.path.getsize(wasm),
                        "builtAt": "selftest",
                        "files": {},
                        "bytes": os.path.getsize(wasm),
                    },
                    fh,
                )
            res = check(dst)
            row = [r for r in res["rows"] if r["name"].startswith("build-stamp")]
            ok = bool(row) and row[0]["status"] == "PASS"
            print("[%s] C stamp 写正确哈希 → PASS  %s" % ("PASS" if ok else "FAIL", row[0]["detail"] if row else "-"))
            bad += 0 if ok else 1

            flipped = ("0" if good[0] != "0" else "1") + good[1:]
            with open(stamp_p, "w", encoding="utf-8") as fh:
                json.dump({"wasmSha256_16": flipped, "wasmBytes": os.path.getsize(wasm)}, fh)
            res = check(dst)
            row = [r for r in res["rows"] if r["name"].startswith("build-stamp")]
            ok = bool(row) and row[0]["status"] == "FAIL"
            print(
                "[%s] C stamp 改一位（%s→%s）→ FAIL  %s"
                % ("PASS" if ok else "FAIL", good[:8], flipped[:8], row[0]["detail"] if row else "-")
            )
            bad += 0 if ok else 1
            os.remove(stamp_p)
        else:
            print("[SKIP] C stamp  dist 里没有 tingyu-web*_bg.wasm，跳过哈希用例")

        # D 只把「源码」弄新（mtime）→ 只 WARN，零 FAIL
        fake_src = os.path.join(tmp, "src")
        os.makedirs(fake_src, exist_ok=True)
        newer = os.path.join(fake_src, "newer.js")
        with open(newer, "w", encoding="utf-8") as fh:
            fh.write("// selftest\n")
        future = time.time() + 600
        os.utime(newer, (future, future))
        res = check(dst, fake_src)
        row = [r for r in res["rows"] if r["name"].startswith("src/** vs dist")]
        ok = res["counts"].get("fail", 0) == 0 and bool(res["warns"]) and bool(row) and "WARN|" in row[0]["detail"]
        print(
            "[%s] D 源码 mtime 更新 → 只 WARN、RESULT 仍 PASS  fail=%d warn=%d  %s"
            % (
                "PASS" if ok else "FAIL",
                res["counts"].get("fail", 0),
                res["counts"].get("warn", 0),
                res["warns"][0] if res["warns"] else "-",
            )
        )
        bad += 0 if ok else 1
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

    print("SELFTEST_DIST_RESULT: %s" % ("PASS" if not bad else "FAIL"))
    return 0 if not bad else 1


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description="dist 包完整性闸门（内容判据）")
    ap.add_argument("--dist", default=DIST_DEFAULT)
    ap.add_argument("--src", default=SRC_DEFAULT)
    ap.add_argument("--exe", default="")
    ap.add_argument("--json-out", default="")
    ap.add_argument("--selftest", action="store_true", help="三条分开证（在临时副本上做，不动仓库 dist）")
    a = ap.parse_args(argv)

    if a.selftest:
        return selftest(a.dist)

    res = check(a.dist, a.src, a.exe)
    for r in res["rows"]:
        print("[%s] dist %s  %s" % (r["status"], r["name"], r["detail"]))
    for w in res["warns"]:
        print("WARN dist %s" % w)
    c = res["counts"]
    print("DIST|dist=%s|files=%d|pass=%d|fail=%d|skip=%d|warn=%d"
          % (_rel(os.path.abspath(a.dist)), len(res["rows"]), c.get("pass", 0), c.get("fail", 0),
             c.get("skip", 0), c.get("warn", 0)))
    print("DIST_RESULT: %s" % ("PASS" if not c.get("fail") else "FAIL"))
    if a.json_out:
        with open(a.json_out, "w", encoding="utf-8") as fh:
            json.dump({"dist": os.path.abspath(a.dist), "rows": res["rows"], "warns": res["warns"],
                       "counts": c}, fh, ensure_ascii=False, indent=2)
    return 0 if not c.get("fail") else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(2)
