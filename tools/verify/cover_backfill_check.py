# -*- coding: utf-8 -*-
"""听屿 Rust 版 · 封面补齐（cover_backfill）真机四段复核。

t46 修的是「曲目没封面 → 源站取图 → 落盘 → 写库」这条链：
`cover_backfill` 曾经落到 `call()` 的通用臂（`暂不支持的在线操作`），之后又出现
「显式 `source=` 被当过滤器、命中 0 首」的问题（`core_backend.rs` 的
`BackfillParams::parse` 注释里记了这段）。单测能覆盖语义，覆盖不了「真源站 +
真磁盘 + 真 `/api/cover`」。

四段（任务书 t47 第 3 条，**不复用 t46 的临时目录**）
----------------------------------------------------
1. `dryRun` 统计：`candidates` 必须 > 0（库里有封面缺失的曲目），`processed` > 0；
2. 实跑：`written` > 0（`items[].status == "written"` 带 `cover` key 与 `bytes`）；
3. 文件真实存在：`<data-dir>/covers/` 下能按 `cover` key 找到落盘文件（给文件名 + 字节）；
4. 再跑一遍：`candidates` 归零（幂等，不会重复补）；
5. `GET /api/cover/<key>` → 200 + `Content-Type: image/*`（黑盒证明前端能拿到图）。

任何一步不满足 → FAIL，并把 `items[].reason` 按源分组打出来（t46 那次
`written=0` 的根因就是「显式 source 当过滤器」，只看 `errors` 计数看不出来）。

用法
----
    python tools/verify/cover_backfill_check.py --base http://127.0.0.1:PORT \
        --data-dir /tmp/tingyu-e2e/data [--limit 5] [--source kugou]

嵌进 `run-e2e.py --backfill` 时由 runner 传 `--base`/`--data-dir`。
退出码：0 = 四段全 PASS（允许封面直链不可达记 SKIP）；1 = 有 FAIL；2 = 前置失败。
"""

import argparse
import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request

PASS, FAIL, SKIP = "PASS", "FAIL", "SKIP"


class Resp(object):
    def __init__(self, status, body, headers=None, err=""):
        self.status = status
        self.body = body
        self.headers = headers or {}
        self.err = err

    def json(self):
        if not self.body:
            return None
        try:
            return json.loads(self.body.decode("utf-8", "replace"))
        except Exception:
            return None

    def header(self, name):
        for k, v in self.headers.items():
            if k.lower() == name.lower():
                return v
        return ""


class Http(object):
    """标准库客户端，**绕过系统代理**（127.0.0.1 走代理会 502）。"""

    def __init__(self, base, timeout=60.0):
        self.base = base.rstrip("/")
        self.timeout = timeout
        self._opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def req(self, method, path, headers=None, body=None):
        data = None
        hdrs = dict(headers or {})
        if body is not None:
            data = json.dumps(body).encode("utf-8")
            hdrs.setdefault("Content-Type", "application/json")
        r = urllib.request.Request(self.base + path, data=data, headers=hdrs, method=method)
        try:
            with self._opener.open(r, timeout=self.timeout) as resp:
                return Resp(resp.status, resp.read(), dict(resp.headers))
        except urllib.error.HTTPError as e:
            return Resp(e.code, e.read(), dict(e.headers))
        except Exception as e:
            return Resp(0, b"", {}, str(e))

    def login(self, user, pw):
        r = self.req("POST", "/api/auth/login", body={"username": user, "pw": pw})
        d = r.json() or {}
        return (d.get("data") or {}).get("token") or ""


def auth_headers(token):
    tok = (token or "").strip()
    return {"Authorization": "Bearer " + tok, "Cookie": "music-token=" + tok}


class Report(object):
    def __init__(self):
        self.rows = []

    def add(self, name, verdict, detail, http="-"):
        self.rows.append({"name": name, "verdict": verdict, "detail": detail, "http": http})
        print("[%s] %-40s http=%-4s %s" % (verdict, name, http, detail))

    def failed(self):
        return [r for r in self.rows if r["verdict"] == FAIL]

    def summary(self):
        n_pass = len([r for r in self.rows if r["verdict"] == PASS])
        n_fail = len(self.failed())
        n_skip = len([r for r in self.rows if r["verdict"] == SKIP])
        return "BACKFILL|TOTAL=%d|PASS=%d|FAIL=%d|SKIP=%d" % (
            len(self.rows), n_pass, n_fail, n_skip)


def group_reasons(items):
    """`items[]` 里非 written 的项按 (source, reason 前 60 字) 聚合计数。"""
    agg = {}
    for it in items or []:
        st = (it.get("status") or "").strip()
        if st == "written":
            continue
        src = (it.get("source") or it.get("hint") or "<none>").strip() or "<none>"
        why = (it.get("reason") or it.get("error") or st or "?").strip()[:70]
        agg[(src, why)] = agg.get((src, why), 0) + 1
    return ["%s × %d：%s" % (k[0], v, k[1]) for k, v in sorted(agg.items())]


def covers_dirs(data_dir):
    return [os.path.join(data_dir, "covers")]


def find_cover_file(data_dir, key):
    """`CoverStore::put()` 落盘名是 `{key}{sniff_ext(bytes)}`（key 不带扩展名）。"""
    for d in covers_dirs(data_dir):
        if not os.path.isdir(d):
            continue
        try:
            names = os.listdir(d)
        except OSError:
            continue
        for n in names:
            if n.startswith(key):
                p = os.path.join(d, n)
                try:
                    return n, os.path.getsize(p)
                except OSError:
                    return n, -1
    return "", -1


def call_backfill(http, hdrs, limit, dry_run, source=""):
    body = {"limit": limit, "dryRun": dry_run}
    if source:
        body["source"] = source
    # 路由是 `/api/online/cover-backfill`（`api/mod.rs:201-202`，GET/POST 都要 admin）；
    # 写成 `/api/cover-backfill` 会拿到 axum 的 404（无信封、data=None），
    # 于是 candidates 全是 0 而看不出是「路径错」——第一次跑就栽在这。
    r = http.req("POST", "/api/online/cover-backfill", headers=hdrs, body=body)
    d = r.json() or {}
    return r, (d.get("data") or {})


def main(argv=None):
    ap = argparse.ArgumentParser(description="cover_backfill 四段真机复核")
    ap.add_argument("--base", required=True)
    ap.add_argument("--data-dir", required=True, help="服务 -data 目录（找 covers/）")
    ap.add_argument("--admin-token", default="")
    ap.add_argument("--admin-user", default="admin")
    ap.add_argument("--admin-pw", default="admin")
    ap.add_argument("--limit", type=int, default=5)
    ap.add_argument("--source", default="", help="显式源（覆盖语义，不传=按曲目自带源/顺序）")
    ap.add_argument("--json-out", default="")
    args = ap.parse_args(argv)

    rep = Report()
    http = Http(args.base)

    token = args.admin_token or http.login(args.admin_user, args.admin_pw)
    if not token:
        print("前置失败：admin 登录失败")
        return 2
    hdrs = auth_headers(token)

    # 曲库规模（只为报告里能对上 candidates 的分母）
    r = http.req("GET", "/api/track/list?limit=1", headers=hdrs)
    d = r.json() or {}
    total = ((d.get("data") or {}).get("total")) or 0
    rep.add("曲库规模", PASS if total > 0 else SKIP, "total=%s" % total, r.status)

    # ── ① dryRun：待办必须 > 0 ────────────────────────────────────────────
    r, b1 = call_backfill(http, hdrs, args.limit, True, args.source)
    cand = b1.get("candidates") or 0
    proc = b1.get("processed") or 0
    rep.add(
        "① dryRun 统计",
        PASS if (r.status == 200 and cand > 0 and proc > 0) else FAIL,
        "candidates=%s processed=%s wouldWrite=%s scanned=%s errors=%s sourceMode=%s"
        % (cand, proc, b1.get("written"), b1.get("scanned"), b1.get("errors"),
           b1.get("sourceMode")),
        r.status,
    )
    if cand == 0:
        # 两种可能：①全部已有封面（幂等正确，PASS）；②端点根本没打通（必须 FAIL，
        # 否则「404 当空待办」会把真实问题洗成绿的）。
        reachable = r.status == 200 and isinstance(b1, dict) and b1.get("scanned") is not None
        rep.add(
            "① 待办为空的原因",
            PASS if reachable else FAIL,
            "端点未打通（非 200 或无信封 data，candidates 不可信）"
            if not reachable
            else "库里没有缺封面的曲目（全都有封面）",
            r.status,
        )
        reasons = group_reasons(b1.get("items"))
        for ln in reasons:
            rep.add("① 待办明细", SKIP, ln, "-")
        rep.add("② 实跑写入", SKIP, "无待办可写", "-")
        rep.add("③ 落盘文件", SKIP, "无待办可写", "-")
        rep.add("④ 幂等复跑", PASS if cand == 0 else FAIL, "candidates=%s" % cand, r.status)
        rep.add("⑤ /api/cover 黑盒", SKIP, "本批没有写入的 key", "-")
        print("")
        print(rep.summary())
        return 0 if not rep.failed() else 1

    # ── ② 实跑 ───────────────────────────────────────────────────────────
    r, b2 = call_backfill(http, hdrs, args.limit, False, args.source)
    written = b2.get("written") or 0
    items = b2.get("items") or []
    keys = [(it.get("cover"), it.get("bytes"), it.get("status")) for it in items
            if (it.get("status") == "written" and it.get("cover"))]
    rep.add(
        "② 实跑写入",
        PASS if (r.status == 200 and written > 0) else FAIL,
        "written=%s processed=%s skipped=%s missed=%s errors=%s elapsedMs=%s"
        % (written, b2.get("processed"), b2.get("skipped"), b2.get("missed"),
           b2.get("errors"), b2.get("elapsedMs")),
        r.status,
    )
    if written == 0:
        for ln in group_reasons(items):
            rep.add("② 失败原因（按源）", FAIL, ln, "-")

    # ── ③ 落盘文件真实存在 ────────────────────────────────────────────────
    if keys:
        found = []
        for key, nbytes, _ in keys[:5]:
            name, size = find_cover_file(args.data_dir, key)
            found.append((key, name, size, nbytes))
        bad = [f for f in found if not f[1]]
        detail = "；".join(
            "%s → %s (%s B，接口报 %s B)" % (k, n or "<缺失>", s, nb)
            for k, n, s, nb in found
        )
        rep.add("③ 落盘文件", PASS if not bad else FAIL, detail, r.status)
    else:
        rep.add("③ 落盘文件", SKIP, "本批没有 written 项", r.status)

    # ── ④ 幂等复跑：补过的曲目不得再进待办 ───────────────────────────────
    # 注意口径：`candidates` 未必归零 —— 上一批「取图失败」的曲目仍然缺封面，
    # 本来就该留在待办里（t37 那批 `errors=1` 就是这种）。真正的幂等判据是
    # **刚写过的那几首不再出现**，且剩余待办 ≤ 上一批的失败数。
    errs2 = b2.get("errors") or 0
    written_ids = {it.get("id") for it in items if it.get("status") == "written"}
    r, b4 = call_backfill(http, hdrs, args.limit, True, args.source)
    cand4 = b4.get("candidates") or 0
    again = {it.get("id") for it in (b4.get("items") or [])}
    overlap = sorted(written_ids & again)
    ok4 = r.status == 200 and not overlap and cand4 <= errs2
    rep.add(
        "④ 幂等复跑",
        PASS if ok4 else FAIL,
        "candidates=%s processed=%s（上一批 errors=%s）重复待办=%d %s"
        % (cand4, b4.get("processed"), errs2, len(overlap),
           ("redo ids=" + ",".join(overlap)) if overlap else "补过的曲目未再进待办"),
        r.status,
    )

    # ── ⑤ 黑盒取图 ───────────────────────────────────────────────────────
    if keys:
        key = keys[0][0]
        r = http.req("GET", "/api/cover/" + urllib.parse.quote(key), headers=hdrs)
        ctype = r.header("content-type")
        ok = r.status == 200 and ctype.lower().startswith("image/") and len(r.body) > 0
        hint = ""
        if not ok and r.status == 404:
            # 实测根因（2026-12-14）：`AppState` 的 `CoverStore` 索引在 `open()` 时
            # 由 `scan_dir()` 建一次（`tingyu-core/src/media/cover.rs:143-149`），
            # 而补齐走的是 `core_backend.rs:3084` 自己 `CoverStore::open` 的**另一个
            # 实例**，增量只落它自己的内存索引 → 同进程 `/api/cover/<key>` 查不到
            # （`cover.rs:197 resolve()` 索引 miss 后只做 `dir.join(key)` 精确名，
            # 不带扩展名就必然 miss）→ 404，重启后才 200（实测两个 key 重启后
            # 200 + image/jpeg，34862 B / 6620 B）。
            hint = "；同进程封面索引未刷新（cover.rs:143-149 + core_backend.rs:3084），重启后应 200"
        rep.add(
            "⑤ GET /api/cover/<key>",
            PASS if ok else FAIL,
            "key=%s len=%d content-type=%s%s" % (key, len(r.body), ctype or "<无>", hint),
            r.status,
        )
    else:
        rep.add("⑤ GET /api/cover/<key>", SKIP, "本批没有写入的 key", "-")

    # ── ⑥ 写入方与读取方必须共用同一份封面索引 ────────────────────────────
    # captain 追加的验收线（2026-12-14 21:19）：`domain/core_backend.rs:3091`
    # （cover_backfill / scrape 落盘）用的是自己 `CoverStore::open` 出来的临时实例，
    # 索引只活在它内存里；而 `/api/cover` 走 `state.rs` 的共享实例。所以
    # 「刚补好的封面立刻 GET」应当是 404 —— 这组现在是**预期红**，等 t60 转绿。
    #
    # 与 ⑤ 的区别必须说清：⑤ 是 cover-backfill 这条路径（独立实例）；
    # ⑥ 是 /api/scrape 这条路径（同样独立实例）。而 `POST /api/cover` 上传走的是
    # 共享实例（server 已验 200 / 248 B），**不得拿 upload 顶替这两条**。
    # 判定一律单次、不 sleep、不重试：重试会把「索引没刷新」洗成「偶发超时」。
    def _track_list():
        rr = http.req("GET", "/api/track/list?limit=200", headers=hdrs)
        dd = rr.json() or {}
        data = dd.get("data") or {}
        if isinstance(data, list):
            return rr, data, (dd.get("total") or len(data))
        items = data.get("items") or data.get("tracks") or []
        return rr, items, (data.get("total") or len(items))

    def _ckey(it):
        for k in ("cover_key", "cover", "coverKey"):
            v = it.get(k)
            if isinstance(v, str) and v.strip():
                return v.strip()
        return ""

    r_tl, tl, tl_total = _track_list()
    if r_tl.status != 200 or not tl:
        rep.add("⑥ 共享索引：刮削路径", SKIP,
                "取不到曲目列表（status=%s）" % r_tl.status, r_tl.status)
    else:
        bare = [it for it in tl if not _ckey(it)]
        if not bare:
            rep.add("⑥ 共享索引：刮削路径", SKIP,
                    "库内 %s 首曲目都有封面，无可刮削样本" % len(tl), r_tl.status)
        else:
            target = bare[0]
            tid = target.get("id") or ""
            r = http.req(
                "POST", "/api/scrape", headers=hdrs,
                body={"ids": [tid], "fields": ["cover"], "dryRun": False},
            )
            d = r.json() or {}
            data = d.get("data") or {}
            rows = data.get("items") or data.get("results") or []
            row = rows[0] if rows else {}
            applied = row.get("applied") or []
            skipped = row.get("skipped") or []
            errs = row.get("error") or "；".join(row.get("errors") or [])
            wrote = ("cover" in applied) or ((row.get("changed") or 0) > 0)
            why = errs or ("；".join(":".join(map(str, x)) if isinstance(x, list) else str(x)
                                    for x in skipped) or "-")
            if not wrote and why == "-":
                # 无候选时 `scrape_one` 的 applied/skipped/errors 三者全空
                # （`core_backend.rs:1866-1876` 把搜索失败吞成空候选列表，
                # `:1943-1954` 的 item 原样回空），前端无法区分「无候选」
                # 与「已是最新」——记进 detail，别让 SKIP 看起来像通过。
                why = ("无候选（源搜索不可用）：applied/skipped/error 全空，"
                       "属刮削回执可观测性缺陷（core_backend.rs:1866-1876）")
            rep.add(
                "⑥ 共享索引：刮削写入",
                PASS if wrote else SKIP,
                "id=%s changed=%s applied=%s reason=%s"
                % (tid, row.get("changed"), ",".join(map(str, applied)) or "-", why),
                r.status,
            )
            if wrote:
                r2, tl2, _ = _track_list()
                key = ""
                for it in tl2:
                    if (it.get("id") or "") == tid:
                        key = _ckey(it)
                        break
                if not key:
                    rep.add("⑥ 立刻 GET /api/cover/<key>", FAIL,
                            "刮削报 cover 已写但曲目仍无 cover_key（db 未提交？）", r2.status)
                else:
                    r3 = http.req("GET", "/api/cover/" + urllib.parse.quote(key),
                                  headers=hdrs)
                    ct = (r3.header("content-type") or "").lower()
                    ok6 = r3.status == 200 and ct.startswith("image/") and len(r3.body) > 0
                    rep.add(
                        "⑥ 立刻 GET /api/cover/<key>",
                        PASS if ok6 else FAIL,
                        "key=%s status=%s len=%d content-type=%s%s"
                        % (key, r3.status, len(r3.body), ct or "<无>",
                           "" if ok6 else
                           "；刮削与 /api/cover 不共用索引（core_backend.rs:3091 独立 CoverStore）"),
                        r3.status,
                    )
            else:
                rep.add("⑥ 立刻 GET /api/cover/<key>", SKIP,
                        "刮削未写入封面（无候选/网络不可用），本段无从判定", r.status)

    print("")
    print(rep.summary())
    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as f:
            json.dump({"summary": rep.summary(), "rows": rep.rows}, f, ensure_ascii=False, indent=2)
    return 0 if not rep.failed() else 1


if __name__ == "__main__":
    sys.exit(main())
