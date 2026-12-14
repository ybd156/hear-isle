#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""t52 错误码语义审计：真机取证。

只做取证，不做判定（判定写进 docs/rust-e2e-acceptance.md §10.9）。
用法：
    python tools/verify/err-code-audit.py --base http://127.0.0.1:PORT

每类错误至少一条证据：
  * 上游 416（Range 越界）
  * 上游 404（直链失效）
  * 上游 403（防盗链）
  * 上游 429（语义头 retry-after）
  * 连接超时 / 慢响应
  * 本机 404（源里没有） vs 上游 404（源站没有）

输出：逐行 `CASE<TAB>上游<TAB>本机码<TAB>关键头<TAB>body 摘要`，末行 JSON 汇总。
"""
import argparse
import hashlib
import json
import os
import socket
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

PROXY = {}  # 不读系统代理，直连本机


def req(url, headers=None, timeout=25, method="GET"):
    h = {
        "Connection": "close",
        "User-Agent": "tingyu-err-audit/1",
        "Accept": "*/*",
    }
    if headers:
        h.update(headers)
    r = urllib.request.Request(url, headers=h, method=method)
    op = urllib.request.build_opener(urllib.request.ProxyHandler(PROXY))
    t0 = time.time()
    try:
        with op.open(r, timeout=timeout) as resp:
            body = resp.read(4096)
            return resp.status, dict(resp.headers), body, time.time() - t0, None
    except urllib.error.HTTPError as e:
        body = e.read(4096) if hasattr(e, "read") else b""
        return e.code, dict(e.headers or {}), body, time.time() - t0, None
    except Exception as e:  # noqa: BLE001
        return None, {}, b"", time.time() - t0, f"{type(e).__name__}: {e}"


def brief(b: bytes, n=160) -> str:
    try:
        s = b.decode("utf-8", "replace")
    except Exception:  # noqa: BLE001
        s = repr(b[:n])
    s = " ".join(s.split())
    return s[:n]


def cn_first(*d):
    for v in d:
        if v is None:
            continue
        s = str(v).strip()
        if s:
            return s
    return ""


def login(base, user="admin", pw="admin"):
    """返回 token；顺带取 uid（某些端点要）。"""
    body = json.dumps({"username": user, "pw": pw}).encode()
    status, hdrs, raw, _, err = req(
        base + "/api/auth/login",
        {"Content-Type": "application/json"},
        timeout=15,
        method="POST",
    )
    # req 不支持 body，改用下面的直接调用
    op = urllib.request.build_opener(urllib.request.ProxyHandler(PROXY))
    r = urllib.request.Request(
        base + "/api/auth/login",
        data=body,
        headers={"Content-Type": "application/json", "Connection": "close"},
        method="POST",
    )
    with op.open(r, timeout=15) as resp:
        data = json.loads(resp.read())
        cookie = resp.headers.get("Set-Cookie") or ""
    token = cn_first(data.get("token"), (data.get("data") or {}).get("token") if isinstance(data.get("data"), dict) else "")
    if not token:
        raise SystemExit(f"登录失败：{json.dumps(data, ensure_ascii=False)[:300]}")
    m = [c for c in cookie.split(";") if c.strip().lower().startswith("ty_token=")]
    return token, (m[0].strip() if m else "")


def case(name, url, headers=None, timeout=25, note=""):
    status, hdrs, body, dt, err = req(url, headers, timeout)
    keep = {}
    for k in ("content-range", "content-type", "retry-after", "accept-ranges", "content-length", "x-accel-buffering"):
        for hk, hv in hdrs.items():
            if hk.lower() == k:
                keep[k] = hv
    row = {
        "case": name,
        "local_status": status,
        "headers": keep,
        "elapsed_s": round(dt, 2),
        "body": brief(body) if status != 200 or not body[:2] == b"ID3" else f"ID3 bytes={len(body)}",
        "transport_error": err,
        "note": note,
    }
    print(
        "CASE\t{case}\t{local}\t{hdrs}\t{body}".format(
            case=name,
            local=status if status is not None else f"ERR({err})",
            hdrs=json.dumps(keep, ensure_ascii=False),
            body=brief(body),
        )
    )
    return row


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--json-out", default="")
    a = ap.parse_args()
    base = a.base.rstrip("/")

    token, cookie = login(base)
    auth = {"Authorization": f"Bearer {token}"}
    if cookie:
        auth["Cookie"] = cookie

    rows = []
    HB = "https://httpbin.org"

    # ── 1. 上游 416：Range 越界（httpbin /range/1024 认 Range，越界回 416 + content-range: bytes */1024）
    rows.append(
        case(
            "preview/upstream-416",
            f"{base}/api/online/preview?url={urllib.parse.quote(HB + '/range/1024')}",
            {**auth, "Range": "bytes=5000-"},
            note="上游 httpbin /range/1024 越界 → 期望本机 416 + content-range: bytes */1024",
        )
    )
    # 先拿到上游自己的行为作对照
    us, uh, ub, udt, ue = req(HB + "/range/1024", {"Range": "bytes=5000-"}, 20)
    print(
        "CASE\tupstream-baseline-416\t{0}\t{1}\t{2}".format(
            us,
            json.dumps({k: v for k, v in uh.items() if k.lower() in ("content-range", "content-type")}, ensure_ascii=False),
            brief(ub),
        )
    )

    # ── 2. 上游 404：直链失效
    rows.append(
        case(
            "preview/upstream-404",
            f"{base}/api/online/preview?url={urllib.parse.quote(HB + '/status/404')}",
            auth,
            note="上游 404 → 期望本机 404（源站没有），不许折 5xx",
        )
    )
    # ── 3. 上游 403：防盗链
    rows.append(
        case(
            "preview/upstream-403",
            f"{base}/api/online/preview?url={urllib.parse.quote(HB + '/status/403')}",
            auth,
            note="上游 403 → 期望本机 403（防盗链），不许折 5xx",
        )
    )
    # ── 4. 上游 429：retry-after
    rows.append(
        case(
            "preview/upstream-429",
            f"{base}/api/online/preview?url={urllib.parse.quote(HB + '/status/429')}",
            auth,
            note="上游 429 → 期望本机 429；httpbin 不带 retry-after，头透传另见 429-header 用例",
        )
    )
    # 4b. 429 + retry-after：httpbin /response-headers 只能回 200，用 503 带 retry-after 近似证明头丢失
    rows.append(
        case(
            "preview/upstream-503-with-retry-after",
            f"{base}/api/online/preview?url={urllib.parse.quote(HB + '/response-headers?Retry-After=120')}",
            auth,
            note="上游 200(带 Retry-After) 不是错误；此用例只验证成功路径不吞头",
        )
    )
    # ── 5. 超时 / 慢响应
    rows.append(
        case(
            "preview/upstream-delay",
            f"{base}/api/online/preview?url={urllib.parse.quote(HB + '/delay/45')}",
            auth,
            timeout=40,
            note="上游 45s 不回 → 期望本机 504 GATEWAY_TIMEOUT，不许无限等",
        )
    )

    # ── 6. 上游 404 via /api/online/cover（map_err → 400？）
    rows.append(
        case(
            "online-cover/upstream-404",
            f"{base}/api/online/cover?id={urllib.parse.quote(HB + '/status/404')}",
            auth,
            note="上游 404 → 期望 404；若 400 说明被 map_err 折成本机参数错",
        )
    )
    # ── 7. 上游 403 via /api/online/cover
    rows.append(
        case(
            "online-cover/upstream-403",
            f"{base}/api/online/cover?id={urllib.parse.quote(HB + '/status/403')}",
            auth,
            note="上游 403 → 期望 403",
        )
    )
    # ── 8. /api/proxy/image：上游 404
    rows.append(
        case(
            "proxy-image/upstream-404",
            f"{base}/api/proxy/image?url={urllib.parse.quote(HB + '/status/404')}",
            auth,
            note="上游 404 → 期望 404；且不许把上游错误体当图片发",
        )
    )
    # ── 9. /api/proxy/image：上游 403
    rows.append(
        case(
            "proxy-image/upstream-403",
            f"{base}/api/proxy/image?url={urllib.parse.quote(HB + '/status/403')}",
            auth,
            note="上游 403 → 期望 403",
        )
    )

    # ── 10. 本机 404 对照：/api/cover 不存在（本地），确认与上游 404 可区分
    rows.append(
        case("local-404/cover-key", f"{base}/api/cover/nonexistentkey123", auth, note="本机 404 样板")
    )
    rows.append(
        case("local-404/route", f"{base}/api/definitely-not-a-route", auth, note="本机路由不存在")
    )

    # ── 11. 本机 416 样板：/api/stream/:id（本地文件，Range 越界）
    st, hd, raw, _, _ = req(base + "/api/track/list?limit=5", auth, 15)
    track_id = ""
    try:
        d = json.loads(raw)
        items = d.get("items") or d.get("tracks") or (d.get("data") or {}).get("items") or []
        if items:
            track_id = cn_first(items[0].get("id"), items[0].get("id_hash"))
    except Exception:  # noqa: BLE001
        pass
    if track_id:
        rows.append(
            case(
                "local-416/stream",
                f"{base}/api/stream/{urllib.parse.quote(track_id)}",
                {**auth, "Range": "bytes=999999999-"},
                note="本机 416 样板（应 416 + content-range: bytes */N）",
            )
        )
    else:
        print("CASE\tlocal-416/stream\tSKIP\t{}\t没有本地曲目")

    # ── 12. FNOS track/stream 在线曲目：302 是否把上游码透传给客户端
    rows.append(
        case(
            "fnos-local-404/track",
            f"{base}/music/api/v1/track/stream?guid=nonexistent-guid",
            {"Cookie": cookie} if cookie else auth,
            note="FNOS 信封：HTTP 200 + code!=0（本地 404 语义在 code 里）",
        )
    )

    summary = {
        "base": base,
        "rows": rows,
    }
    if a.json_out:
        with open(a.json_out + ".tmp", "w", encoding="utf-8") as f:
            json.dump(summary, f, ensure_ascii=False, indent=2)
        os.replace(a.json_out + ".tmp", a.json_out)
    print("SUMMARY\t" + json.dumps({"cases": len(rows), "json_out": a.json_out}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
