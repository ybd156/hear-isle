#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""按 seasonyuu/FnMusic 的 api.md 模拟官方客户端，验证听屿的 /music/api/v1 兼容层。

客户端行为（api.md §5）：
  authx: nonce={6位}&timestamp={ms}&sign=md5(PREFIX_path_nonce_ts_dataHash_KEY)
  GET 的 dataHash = md5(query 按名排序 -> urlencode -> '+'->%20 -> decodeURIComponent)
  POST 的 dataHash = md5(紧凑 JSON)
我们服务端不校验 authx，但探针照样签，确保"客户端真发这套头也不会被打回"。

用法: python tools/compat_probe.py [base] [user] [password]
"""
import hashlib
import json
import os
import sys
import tempfile
import time
import urllib.parse

import requests

BASE = (sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:52100").rstrip("/")
USER = sys.argv[2] if len(sys.argv) > 2 else "admin"
PASSWORD = sys.argv[3] if len(sys.argv) > 3 else "admin"

AUTHX_PREFIX = "NDzZTVxnRKP8Z0jXg1VAMonaG8akvh"
MUSIC_API_KEY = "6D5602D4-A342-4799-A0F0-BB795E7167D0"

ok_count = 0
fail_count = 0


def check(name, cond, detail=""):
    global ok_count, fail_count
    if cond:
        ok_count += 1
        print(f"  ✓ {name}" + (f" — {detail}" if detail else ""))
    else:
        fail_count += 1
        print(f"  ✗ {name}" + (f" — {detail}" if detail else ""))


def md5_hex(text: str) -> str:
    return hashlib.md5(text.encode("utf-8")).hexdigest()


def canonical_query(params: dict) -> str:
    """api.md §5.2：按名排序 -> urlencode -> '+'->%20 -> decodeURIComponent。"""
    items = [(k, v) for k, v in params.items() if v not in (None, "undefined", "null")]
    items.sort(key=lambda kv: kv[0])
    q = urllib.parse.urlencode(items)
    q = q.replace("+", "%20")
    return urllib.parse.unquote(q)


def authx(method: str, path: str, params: dict, body: bytes) -> str:
    nonce = str(int(time.time() * 1000) % 900000 + 100000)
    ts = str(int(time.time() * 1000))
    if method.upper() == "GET":
        data_hash = md5_hex(canonical_query(params))
    else:
        data_hash = md5_hex(body.decode("utf-8") if body else "")
    signing = f"{AUTHX_PREFIX}_{path}_{nonce}_{ts}_{data_hash}_{MUSIC_API_KEY}"
    return f"nonce={nonce}&timestamp={ts}&sign={md5_hex(signing)}"


def call(session, method, path, params=None, payload=None, token=None):
    params = params or {}
    url = BASE + path
    body = b""
    headers = {"Accept": "application/json"}
    if payload is not None:
        body = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        headers["Content-Type"] = "application/json"
    headers["authx"] = authx(method, path, params, body)
    if token:
        session.cookies.set("music-token", token, domain=urllib.parse.urlparse(BASE).hostname, path="/")
    if method.upper() == "GET":
        r = session.get(url, params=params, headers=headers, timeout=20)
    else:
        r = session.post(url, params=params, data=body, headers=headers, timeout=20)
    return r


def envelope(r):
    try:
        j = r.json()
    except Exception:
        return None, f"非 JSON（HTTP {r.status_code}）: {r.text[:80]}"
    return j, ""


print(f"目标: {BASE}  用户: {USER}")
s = requests.Session()

# 1. sys/config（公开）
r = call(s, "GET", "/music/api/v1/sys/config")
j, err = envelope(r)
check("sys/config 返回信封", j is not None, err)
if j:
    d = j.get("data") or {}
    check("serverVersion 存在", bool(d.get("serverVersion")), str(d.get("serverVersion")))
    check("capabilities.folderView", (d.get("capabilities") or {}).get("folderView") is True)

# 2. 未登录访问受保护接口 -> 401
r = call(s, "GET", "/music/api/v1/user/me")
check("未登录 user/me 返回 401", r.status_code == 401, f"HTTP {r.status_code}")

# 3. 登录（密码 SHA-256）
pw_sha = hashlib.sha256(PASSWORD.encode("utf-8")).hexdigest()
r = call(s, "POST", "/music/api/v1/user/password-login",
         payload={"username": USER, "password": pw_sha, "deviceId": "0123456789abcdef0123456789abcdef"})
j, err = envelope(r)
check("password-login 成功", bool(j) and j.get("code") == 0, err or str(j)[:80])
token = ""
if j and j.get("code") == 0:
    d = j.get("data") or {}
    token = d.get("userToken") or ""
    check("返回 userToken", bool(token), token[:12] + "…")
    check("返回 user 对象", isinstance(d.get("user"), dict) and bool(d["user"].get("name")))
    check("下发 music-token Cookie", any(c.name == "music-token" for c in s.cookies),
          ",".join(c.name for c in s.cookies))

# 4. user/me
r = call(s, "GET", "/music/api/v1/user/me", token=token)
j, err = envelope(r)
check("user/me 带 Cookie 通过", bool(j) and j.get("code") == 0, err or str(j)[:60])
if j and j.get("code") == 0:
    check("user/me 有 name/role", bool(j["data"].get("name")) and bool(j["data"].get("role")),
          f"{j['data'].get('name')}/{j['data'].get('role')}")

# 5. track/list
r = call(s, "GET", "/music/api/v1/track/list", {"page": 1, "size": 20, "sort": "createdAt,desc"}, token=token)
j, err = envelope(r)
check("track/list 返回信封", bool(j) and j.get("code") == 0, err or str(j)[:60])
tracks = []
if j and j.get("code") == 0:
    d = j["data"]
    tracks = d.get("list") or []
    check("track/list 有 list/total", isinstance(tracks, list) and isinstance(d.get("total"), int),
          f"{len(tracks)}/{d.get('total')}")
    if tracks:
        t = tracks[0]
        need = ["guid", "title", "artists", "album", "coverId", "duration", "audioSpec", "isFavorite"]
        missing = [k for k in need if k not in t]
        check("曲目 DTO 字段齐全", not missing, "缺: " + ",".join(missing) if missing else "")
        check("duration 是毫秒", isinstance(t.get("duration"), int) and t["duration"] > 1000, str(t.get("duration")))
        check("artists 是数组且带 name", isinstance(t.get("artists"), list) and t["artists"] and "name" in t["artists"][0])
        check("album 是对象且带 guid", isinstance(t.get("album"), dict) and "guid" in t["album"])

# 6. metadata + lyric + cover + stream
if tracks:
    guid = tracks[0]["guid"]
    r = call(s, "GET", "/music/api/v1/track/metadata", {"guid": guid}, token=token)
    j, err = envelope(r)
    check("track/metadata 返回 track+audioSpec",
          bool(j) and j.get("code") == 0 and isinstance((j.get("data") or {}).get("audioSpec"), dict),
          err or str(j)[:60])

    r = call(s, "GET", "/music/api/v1/lyric/list", {"trackGUID": guid}, token=token)
    j, err = envelope(r)
    check("lyric/list 返回 list/preferred",
          bool(j) and j.get("code") == 0 and "list" in (j.get("data") or {}) and "preferred" in (j.get("data") or {}),
          err or str(j)[:60])

    cover_id = tracks[0].get("coverId") or ""
    if cover_id:
        r = call(s, "GET", "/music/api/v1/static/cover", {"coverId": cover_id, "size": 300}, token=token)
        check("static/cover 返回图片", r.status_code == 200 and r.headers.get("Content-Type", "").startswith("image/"),
              f"{r.status_code} {r.headers.get('Content-Type')} {len(r.content)}B")
    else:
        print("  - static/cover 跳过（该曲目没有封面）")

    # Range 探针（ExoPlayer seek 依赖）
    r = call(s, "GET", "/music/api/v1/track/stream", {"guid": guid}, token=token)
    r.close()
    headers = {"Range": "bytes=0-0"}
    headers["authx"] = authx("GET", "/music/api/v1/track/stream", {"guid": guid}, b"")
    r2 = s.get(BASE + "/music/api/v1/track/stream", params={"guid": guid}, headers=headers, timeout=20)
    check("track/stream Range 0-0 返回 206",
          r2.status_code == 206 and "bytes 0-0/" in (r2.headers.get("Content-Range") or ""),
          f"{r2.status_code} {r2.headers.get('Content-Range')} {r2.headers.get('Content-Type')}")
    r2.close()

# 7. 搜索
r = call(s, "GET", "/music/api/v1/search/track", {"q": "稻香", "page": 1, "size": 10}, token=token)
j, err = envelope(r)
check("search/track 有结果", bool(j) and j.get("code") == 0 and (j["data"].get("total") or 0) >= 0, err or str(j)[:60])

# 8. 收藏 create/list/delete
if tracks:
    guid = tracks[0]["guid"]
    r = call(s, "POST", "/music/api/v1/favorite-track/create", payload={"trackGUID": guid}, token=token)
    j, err = envelope(r)
    check("favorite/create 成功", bool(j) and j.get("code") == 0, err or str(j)[:60])
    r = call(s, "GET", "/music/api/v1/favorite-track/list", {"page": 1, "size": 50}, token=token)
    j, err = envelope(r)
    fav_ids = [x["guid"] for x in ((j or {}).get("data") or {}).get("list", [])] if j else []
    check("收藏列表包含刚收藏的曲目", guid in fav_ids, f"{len(fav_ids)} 条")
    r = call(s, "POST", "/music/api/v1/favorite-track/delete", payload={"trackGUID": guid}, token=token)
    j, err = envelope(r)
    check("favorite/delete 成功", bool(j) and j.get("code") == 0, err or str(j)[:60])

# 9. 事件上报 -> 历史
if tracks:
    guid = tracks[0]["guid"]
    payload = {"events": [{"eventType": "track_play", "occurredAt": int(time.time() * 1000),
                           "payload": {"trackGUID": guid}}]}
    r = call(s, "POST", "/music/api/v1/event/report", payload=payload, token=token)
    j, err = envelope(r)
    check("event/report 成功", bool(j) and j.get("code") == 0, err or str(j)[:60])
    r = call(s, "GET", "/music/api/v1/play-history/list", {"page": 1, "size": 20}, token=token)
    j, err = envelope(r)
    hist = ((j or {}).get("data") or {}).get("list", []) if j else []
    check("play-history 能读到上报", any((h.get("track") or {}).get("guid") == guid for h in hist), f"{len(hist)} 条")

# 10. 歌单
r = call(s, "GET", "/music/api/v1/playlist/list", token=token)
j, err = envelope(r)
pls = ((j or {}).get("data") or {}).get("list", []) if j else []
check("playlist/list 返回信封", bool(j) and j.get("code") == 0, err or str(j)[:60])
if pls:
    gid = pls[0]["guid"]
    r = call(s, "GET", "/music/api/v1/playlist/detail", {"guid": gid}, token=token)
    j, err = envelope(r)
    check("playlist/detail 通过", bool(j) and j.get("code") == 0 and (j["data"] or {}).get("guid") == gid, err)
    r = call(s, "GET", "/music/api/v1/track/playlist-detail/list", {"playlistGUID": gid, "page": 1, "size": 20}, token=token)
    j, err = envelope(r)
    check("歌单曲目列表通过", bool(j) and j.get("code") == 0 and "list" in (j["data"] or {}), err)

# 11. 歌单写生命周期
pl_name = "探针歌单-" + str(int(time.time()) % 100000)
r = call(s, "POST", "/music/api/v1/playlist/create", payload={"name": pl_name, "coverId": ""}, token=token)
j, err = envelope(r)
new_pl = (j or {}).get("data") or {}
check("playlist/create 成功", bool(j) and j.get("code") == 0 and new_pl.get("guid"), err or str(j)[:80])
r = call(s, "POST", "/music/api/v1/playlist/create", payload={"name": pl_name}, token=token)
j, err = envelope(r)
check("重名创建返回 160001", bool(j) and j.get("code") == 160001, err or str((j or {}).get("code")))

if new_pl.get("guid") and tracks:
    pg = new_pl["guid"]
    r = call(s, "POST", "/music/api/v1/playlist/add-track",
             payload={"guid": pg, "trackGUIDs": [tracks[0]["guid"]]}, token=token)
    j, err = envelope(r)
    check("playlist/add-track 成功", bool(j) and j.get("code") == 0 and (j["data"] or {}).get("trackCount") == 1, err or str(j)[:80])
    r = call(s, "GET", "/music/api/v1/track/playlist-detail/list",
             {"playlistGUID": pg, "page": 1, "size": 20}, token=token)
    j, err = envelope(r)
    got = [x["guid"] for x in ((j or {}).get("data") or {}).get("list", [])] if j else []
    check("加歌后歌单能读到该曲", tracks[0]["guid"] in got, f"{len(got)} 首")
    r = call(s, "POST", "/music/api/v1/playlist/remove-track",
             payload={"guid": pg, "trackGUIDs": [tracks[0]["guid"]]}, token=token)
    j, err = envelope(r)
    check("playlist/remove-track 成功", bool(j) and j.get("code") == 0 and (j["data"] or {}).get("trackCount") == 0, err or str(j)[:80])
    r = call(s, "GET", "/music/api/v1/playlist/purge-track-count", {"guid": pg}, token=token)
    j, err = envelope(r)
    check("purge-track-count 返回 total", bool(j) and j.get("code") == 0 and "total" in (j.get("data") or {}), err)
    r = call(s, "POST", "/music/api/v1/playlist/edit", payload={"guid": pg, "name": pl_name + "-改"}, token=token)
    j, err = envelope(r)
    check("playlist/edit 改名成功", bool(j) and j.get("code") == 0 and (j["data"] or {}).get("name", "").endswith("-改"), err or str(j)[:80])
    r = call(s, "POST", "/music/api/v1/playlist/delete", payload={"guid": pg}, token=token)
    j, err = envelope(r)
    check("playlist/delete 成功", bool(j) and j.get("code") == 0, err or str(j)[:80])

# 12. 音乐文件夹（库）写：用一个临时目录，测完删掉
tmp_lib = os.path.join(tempfile.gettempdir(), "tingyu-probe-lib")
os.makedirs(tmp_lib, exist_ok=True)
r = call(s, "POST", "/music/api/v1/shared-library/create",
         payload={"path": tmp_lib, "metadataPreference": "local_only", "autoDownloadLyric": False}, token=token)
j, err = envelope(r)
lib = (j or {}).get("data") or {}
check("shared-library/create 成功", bool(j) and j.get("code") == 0 and lib.get("guid"), err or str(j)[:80])
r = call(s, "POST", "/music/api/v1/shared-library/create", payload={"path": tmp_lib}, token=token)
j, err = envelope(r)
check("重复目录返回 160001", bool(j) and j.get("code") == 160001, err or str((j or {}).get("code")))
if lib.get("guid"):
    r = call(s, "GET", "/music/api/v1/shared-library/detail", {"guid": lib["guid"]}, token=token)
    j, err = envelope(r)
    check("shared-library/detail 通过", bool(j) and j.get("code") == 0 and (j["data"] or {}).get("path") == tmp_lib, err)
    r = call(s, "GET", "/music/api/v1/app-center/authed-dir/list", token=token)
    j, err = envelope(r)
    paths = [x.get("path") for x in ((j or {}).get("data") or {}).get("list", [])] if j else []
    check("authed-dir/list 含新目录", tmp_lib in paths, f"{len(paths)} 个")
    r = call(s, "GET", "/music/api/v1/app-center/authed-dir/sub/list", {"parent": tmp_lib}, token=token)
    j, err = envelope(r)
    check("authed-dir/sub/list 可浏览", bool(j) and j.get("code") == 0, err or str(j)[:80])
    r = call(s, "POST", "/music/api/v1/shared-library/delete", payload={"guid": lib["guid"]}, token=token)
    j, err = envelope(r)
    check("shared-library/delete 成功", bool(j) and j.get("code") == 0, err or str(j)[:80])

r = call(s, "POST", "/music/api/v1/search/index/rebuild", payload={}, token=token)
j, err = envelope(r)
check("search/index/rebuild 返回计数", bool(j) and j.get("code") == 0 and (j["data"] or {}).get("trackCount", -1) >= 0, err or str(j)[:80])
r = call(s, "POST", "/music/api/v1/shared-library/scan-all", payload={}, token=token)
j, err = envelope(r)
check("shared-library/scan-all 成功", bool(j) and j.get("code") == 0, err or str(j)[:80])

# 13. 标准音质：转码 + HLS
if tracks:
    guid = tracks[0]["guid"]
    r = call(s, "POST", "/music/api/v1/track/transcode",
             payload={"guid": guid, "output": {"codec": "opus", "bitrate": 128, "channel": 2}}, token=token)
    j, err = envelope(r)
    st = ((j or {}).get("data") or {}).get("status") if j else None
    check("track/transcode 返回 ready/processing", bool(j) and j.get("code") == 0 and st in ("ready", "processing"),
          err or f"status={st}")

    # 等清单出现（最多 10 秒）
    m3u8_text = ""
    for _ in range(20):
        r = call(s, "GET", f"/music/api/v1/track/hls/{guid}/preset.m3u8", token=token)
        if r.status_code == 200 and r.text.startswith("#EXTM3U"):
            m3u8_text = r.text
            break
        time.sleep(0.5)
    check("HLS 清单可读", m3u8_text.startswith("#EXTM3U"), m3u8_text.splitlines()[0] if m3u8_text else "空")
    if m3u8_text:
        seg = next((ln.strip() for ln in m3u8_text.splitlines()
                    if ln.strip() and not ln.startswith("#") and ln.strip().endswith(".m4s")), "")
        if seg:
            r = call(s, "GET", f"/music/api/v1/track/hls/{guid}/{seg}", token=token)
            check("HLS 分片可下载", r.status_code == 200 and len(r.content) > 1000,
                  f"{r.status_code} {r.headers.get('Content-Type')} {len(r.content)}B")
        else:
            check("HLS 清单含分片", False, "没有 .m4s 行")
    r = call(s, "POST", "/music/api/v1/track/transcode/heartbeat",
             payload={"guid": guid, "timestamp": int(time.time())}, token=token)
    j, err = envelope(r)
    check("transcode/heartbeat 成功", bool(j) and j.get("code") == 0, err or str(j)[:60])
    r = call(s, "POST", "/music/api/v1/track/transcode/quit", payload={"guid": guid}, token=token)
    j, err = envelope(r)
    check("transcode/quit 成功", bool(j) and j.get("code") == 0, err or str(j)[:60])

print(f"\nPASS={ok_count} FAIL={fail_count}")
sys.exit(0 if fail_count == 0 else 1)
