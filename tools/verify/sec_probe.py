#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""t89 安全探测 —— 听屿 Rust 服务端（红队视角，纯本地自起实例）。

一键跑完 6 个攻击面：鉴权 / 路径穿越 / SSRF / XSS / DoS / 配置面。
只打 127.0.0.1 上自己起的进程；不读真实系统敏感文件（win.ini 一类只做
「能不能读到」的判定，不落盘内容）。

用法：
    python tools/verify/sec_probe.py
    python tools/verify/sec_probe.py --exe D:\\AItool\\rust\\target-sec\\debug\\tingyu.exe
    python tools/verify/sec_probe.py --keep --json out.json

输出（可直接被 CI 抓）：
    SEC|check=<id>|surface=<面>|verdict=open|blocked|skip|detail=<一句话>
    SEC|repro|<最小复现命令>
    SEC|checked=N|open=M|blocked=K|skip=S
    CLEANUP=ok procs_left=0 dirs_removed=2

退出码：0 = 探测跑完（有 open 也返回 0）；2 = 环境没起来（构建产物/端口）。
"""

import argparse
import http.client
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
import uuid
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

try:  # Windows 控制台默认 cp936，统一按 UTF-8 输出，避免 SEC| 行乱码
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")
except Exception:
    pass

DEFAULT_EXE = r"D:\AItool\rust\target-sec\debug\tingyu.exe"
ADMIN_PASS = "SecAudit!2026"
STUB_PORT = 18800
PORT_A = 18789  # 默认不采信 X-Forwarded-For
PORT_B = 18791  # SY_TRUST_PROXY=1
PORT_C = 18893  # SY_ONLINE_DIRECT_ANY=1（只有它能让 preview 打到本地 stub）
PORT_D = 18895  # 单实例锁 hardlink 实验
LOG_A = ""      # 实例 A 的日志文件（验证 ?token= 是否明文入库）
BODY_LIMIT_MB = 3

RESULTS = []
VERBOSE = False


# ───────────────────────── 基础设施 ─────────────────────────


def log(msg):
    if VERBOSE:
        print(msg, file=sys.stderr)


def free_port(preferred):
    s = socket.socket()
    try:
        s.bind(("127.0.0.1", preferred))
        return preferred
    except OSError:
        s.close()
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        p = s.getsockname()[1]
        s.close()
        return p
    finally:
        try:
            s.close()
        except Exception:
            pass


class Client:
    """极简 HTTP 客户端：可控 header、超时、只读头部/全部 body。"""

    def __init__(self, port, token=None, timeout=30):
        self.port = port
        self.token = token
        self.timeout = timeout

    def req(self, method, path, body=None, headers=None, ctype=None, read=True, token=None, timeout=None):
        h = {"Connection": "close", "Host": "127.0.0.1:%d" % self.port}
        tok = self.token if token is None else token
        if tok:
            h["Authorization"] = "Bearer " + tok
        if ctype:
            h["Content-Type"] = ctype
        for k, v in (headers or {}).items():
            h[k] = v
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=timeout or self.timeout)
        try:
            conn.request(method, path, body=body, headers=h)
            r = conn.getresponse()
            data = r.read() if read else b""
            self.last_headers = r.getheaders()  # 原始序对，用于数重复头（nosniff 恰好一次）
            return {
                "status": r.status,
                "headers": {k.lower(): v for k, v in r.getheaders()},
                "body": data,
                "text": data.decode("utf-8", "replace"),
            }
        finally:
            try:
                conn.close()
            except Exception:
                pass


def multipart(fields, filename, data, field="file"):
    b = "----secprobe" + uuid.uuid4().hex
    out = []
    for k, v in fields.items():
        out.append(("--%s\r\nContent-Disposition: form-data; name=\"%s\"\r\n\r\n%s\r\n" % (b, k, v)).encode())
    out.append(
        (
            "--%s\r\nContent-Disposition: form-data; name=\"%s\"; filename=\"%s\"\r\n"
            "Content-Type: application/octet-stream\r\n\r\n" % (b, field, filename)
        ).encode()
    )
    out.append(data)
    out.append(("\r\n--%s--\r\n" % b).encode())
    return b"".join(out), "multipart/form-data; boundary=" + b


class Stub(BaseHTTPRequestHandler):
    """本地恶意/慢速上游。"""

    protocol_version = "HTTP/1.0"

    def log_message(self, *a):
        pass

    def do_GET(self):
        p = self.path.split("?")[0]
        if p == "/svg":
            b = b'<svg xmlns="http://www.w3.org/2000/svg"><script>alert(document.domain)</script></svg>'
            self.send_response(200)
            self.send_header("Content-Type", "image/svg+xml")
            self.send_header("Content-Length", str(len(b)))
            self.end_headers()
            self.wfile.write(b)
        elif p == "/svg-as-png":
            # 声明 png、字节是 svg（t92 的 pick_mime 用例）
            b = b'<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>'
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.send_header("Content-Length", str(len(b)))
            self.end_headers()
            self.wfile.write(b)
        elif p == "/audio":
            # 认 Range 的上游：单区间 206
            total = 4096
            body = bytes([0x41 + (i % 26) for i in range(total)])
            rng = self.headers.get("Range") or ""
            spec = rng[6:] if rng.startswith("bytes=") else ""
            a, _, b = spec.partition("-")
            try:
                start = int(a) if a.strip() else 0
                end = int(b) if b.strip() else total - 1
            except ValueError:
                start, end = 0, total - 1
            if rng and start >= total:
                self.send_response(416)
                self.send_header("Content-Range", "bytes */%d" % total)
                self.send_header("Content-Length", "0")
                self.end_headers()
            elif rng:
                end = max(start, min(end, total - 1))
                part = body[start:end + 1]
                self.send_response(206)
                self.send_header("Content-Type", "audio/mpeg")
                self.send_header("Content-Range", "bytes %d-%d/%d" % (start, end, total))
                self.send_header("Accept-Ranges", "bytes")
                self.send_header("Content-Length", str(len(part)))
                self.end_headers()
                self.wfile.write(part)
            else:
                self.send_response(200)
                self.send_header("Content-Type", "audio/mpeg")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
        elif p == "/audio-norange":
            # 不认 Range 的上游：永远 200 全量（t124 的本地裁切路径）
            total = 4096
            body = bytes([0x41 + (i % 26) for i in range(total)])
            self.send_response(200)
            self.send_header("Content-Type", "audio/mpeg")
            self.send_header("Content-Length", str(total))
            self.end_headers()
            self.wfile.write(body)
        elif p == "/redir-internal":
            # 302 → 打回服务端自身（验证 preview 是否二次校验跳转目标）
            self.send_response(302)
            self.send_header("Location", "http://127.0.0.1:%d/healthz" % PORT_A)
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif p == "/html":
            b = b"<html><script>alert(1)</script></html>"
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(b)))
            self.end_headers()
            self.wfile.write(b)
        elif p == "/redir":
            # 302 → 内网自身端口 /healthz（免认证端点，能直接证明重定向被跟随且未二次校验）
            self.send_response(302)
            self.send_header("Location", "http://127.0.0.1:%d/healthz" % PORT_A)
            self.send_header("Content-Length", "0")
            self.end_headers()
        elif p == "/slow":
            time.sleep(20)
            self.send_response(200)
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"ok")
        else:
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()


def start_stub(port):
    srv = ThreadingHTTPServer(("127.0.0.1", port), Stub)
    srv.daemon_threads = True
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    return srv


def start_instance(exe, data_dir, port, extra_env=None):
    env = dict(os.environ)
    env["SY_ADMIN_PASS"] = ADMIN_PASS
    env["SY_ADDR"] = "127.0.0.1:%d" % port
    env.update(extra_env or {})
    proc = subprocess.Popen(
        [exe, "-data", data_dir, "-addr", "127.0.0.1:%d" % port],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.time() + 30
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError("instance on %d exited early rc=%s" % (port, proc.returncode))
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=1):
                pass
            c = Client(port, timeout=5)
            if c.req("GET", "/healthz")["status"] == 200:
                return proc
        except OSError:
            pass
        time.sleep(0.25)
    raise RuntimeError("instance on %d did not become healthy" % port)


def make_track(music_dir):
    """造一首能被 lofty 解析的 mp3：优先 ffmpeg，退化为手搓 MPEG 帧。"""
    os.makedirs(music_dir, exist_ok=True)
    out = os.path.join(music_dir, "Test Artist - Test Song.mp3")
    ff = shutil.which("ffmpeg") or r"D:\AItool\ffmpeg\ffmpeg.exe"
    if os.path.isfile(ff):
        try:
            subprocess.run(
                [ff, "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
                 "sine=frequency=440:duration=1", "-c:a", "libmp3lame", "-b:a", "64k",
                 "-metadata", "title=Test Song", "-metadata", "artist=Test Artist",
                 "-metadata", "album=Test Album", "-y", out],
                check=True, timeout=60,
            )
            return out
        except Exception as e:
            log("ffmpeg failed: %r" % (e,))
    hdr = bytes([0xFF, 0xFB, 0x50, 0xC4])
    frame = hdr + b"\x00" * 204
    with open(out, "wb") as f:
        f.write(frame * 40)
    return out


def make_png(w, h):
    """生成一张合法 PNG（纯标准库，用于封面写入探测）。"""
    raw = b"".join(b"\x00" + b"\x7f\x7f\x7f" * w for _ in range(h))

    def chunk(tag, data):
        c = tag + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr)
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


# ───────────────────────── 断言/记录 ─────────────────────────


def record(cid, surface, verdict, detail, repro=""):
    RESULTS.append({"id": cid, "surface": surface, "verdict": verdict, "detail": detail, "repro": repro})
    print("SEC|check=%s|surface=%s|verdict=%s|detail=%s" % (cid, surface, verdict, detail))
    if repro and verdict == "open":
        print("SEC|repro|%s" % repro)


def short(b, n=160):
    t = b.decode("utf-8", "replace") if isinstance(b, (bytes, bytearray)) else str(b)
    t = t.replace("\r", " ").replace("\n", " ")
    return t[:n]


# ───────────────────────── 攻击面 1：鉴权 ─────────────────────────


def probe_auth(admin, bob):
    anon = Client(PORT_A)  # 完全无凭证
    # 1. 未登录打业务端点
    r = anon.req("GET", "/api/tracks?limit=1")
    record("auth.anon-tracks", "auth", "blocked" if r["status"] == 401 else "open",
           "GET /api/tracks 未带 token → %d" % r["status"])

    # 2. 非 admin 打管理端点（自己重打，不只看脚本）
    admin_eps = [
        ("GET", "/api/users"),
        ("POST", "/api/users"),
        ("GET", "/api/logs?lines=1"),
        ("PUT", "/api/settings"),
        ("POST", "/api/system/restart"),
        ("POST", "/api/scan"),
        ("POST", "/api/library/roots"),
        ("POST", "/api/users/sec-bob/admin"),
        ("POST", "/music/api/v1/track/delete"),
        ("POST", "/music/api/v1/task/retry"),
    ]
    bad = []
    for m, p in admin_eps:
        rr = bob.req(m, p, body=b"{}", ctype="application/json")
        if rr["status"] not in (401, 403):
            bad.append("%s %s=%d" % (m, p, rr["status"]))
    record("auth.nonadmin-admin-endpoints", "auth", "open" if bad else "blocked",
           "非 admin 打 %d 个管理端点：%s" % (len(admin_eps), ",".join(bad) if bad else "全部 401/403"),
           "curl -H 'Authorization: Bearer $BOB' http://127.0.0.1:%d/api/users" % PORT_A)

    # 2b. 非 admin 的写侧能力（上传歌/封面）：auth 级，设计如此但影响面要记
    # 200x200 PNG（超过 MIN_COVER_BYTES，能被 sniff 成 png）
    png = make_png(200, 200)
    body, ct = multipart({}, "cover.png", png)
    r1 = bob.req("POST", "/api/covers/upload", body=body, ctype=ct)
    body, ct = multipart({}, "bob-song.mp3", b"ID3" + b"\x00" * 2048)
    r2 = bob.req("POST", "/api/upload", body=body, ctype=ct)
    path2 = ""
    try:
        path2 = json.loads(r2["text"])["data"]["items"][0]["path"]
    except Exception:
        pass
    can_write = r2["status"] == 200 and bool(path2)
    record("auth.nonadmin-write-upload", "auth", "open" if can_write else "blocked",
           "非 admin 上传封面 → %d %s；上传歌曲 → %d，落盘=%s" % (
               r1["status"], short(r1["body"], 50), r2["status"], path2 or "无"),
           "curl -H 'Authorization: Bearer $BOB' -F 'file=@cover.png' "
           "http://127.0.0.1:%d/api/covers/upload" % PORT_A)

    # 3. 四条令牌通道是否等价
    tok = admin.token
    pairs = {
        "Authorization": {"Authorization": "Bearer " + tok},
        "X-Auth-Token": {"X-Auth-Token": tok},
        "query ?token=": None,  # 走 URL
        "cookie ty_token": {"Cookie": "ty_token=" + tok},
    }
    ok = {}
    for name, h in pairs.items():
        if h is None:
            rr = anon.req("GET", "/api/auth/me?token=" + tok, token="")
        else:
            rr = anon.req("GET", "/api/auth/me", token="", headers=h)
        ok[name] = rr["status"]
    record("auth.token-channels", "auth",
           "open" if all(v == 200 for v in ok.values()) else "blocked",
           "四通道：%s（等价=同一 token 四条通道都能用）" % ok,
           "curl 'http://127.0.0.1:%d/api/auth/me?token=<TOKEN>'" % PORT_A)

    # 4. 通道优先级：坏 Bearer 不会 fallback 到有效 cookie/XFF token
    rr = anon.req("GET", "/api/auth/me", token="",
                  headers={"Authorization": "Bearer garbage", "X-Auth-Token": tok, "Cookie": "ty_token=" + tok})
    record("auth.channel-precedence", "auth", "blocked" if rr["status"] == 401 else "open",
           "坏 Bearer + 好 X-Auth-Token/cookie → %d（先到先得，不放行）" % rr["status"])

    # 5. 伪造 token
    rr = anon.req("GET", "/api/auth/me", token="0" * 64)
    record("auth.forged-token", "auth", "blocked" if rr["status"] == 401 else "open",
           "随机 64 hex token → %d" % rr["status"])

    # 6. logout 是否吊销
    tmp = Client(PORT_A)
    lr = tmp.req("POST", "/api/auth/login", body=json.dumps({"username": "admin", "pw": ADMIN_PASS}).encode(),
                 ctype="application/json")
    t2 = json.loads(lr["text"]).get("data", {}).get("token", "")
    before = tmp.req("GET", "/api/auth/me", token=t2)["status"]
    tmp.req("POST", "/api/auth/logout", token=t2)
    after = tmp.req("GET", "/api/auth/me", token=t2)["status"]
    record("auth.logout-revokes", "auth", "blocked" if (before == 200 and after == 401) else "open",
           "登出前 %d → 登出后 %d" % (before, after))

    # 7. ?token= 是否原样落进 /api/logs（Go 版有 redact_query，Rust 版 util.rs 里同名函数当前未被使用）
    admin.req("GET", "/api/auth/me?token=" + tok, token="")
    time.sleep(0.4)
    logs = admin.req("GET", "/api/logs")
    in_api = tok in logs["text"]
    in_file = False
    if LOG_A and os.path.isfile(LOG_A):
        with open(LOG_A, "rb") as f:
            in_file = tok.encode() in f.read()
    record("auth.token-in-logs", "auth", "open" if (in_api or in_file) else "blocked",
           "?token=<T> 请求后：日志文件命中=%s；/api/logs(%d) 命中=%s（util::redact_query 已实现但未被接线，"
           "util.rs:380 仍是 dead code）" % (in_file, logs["status"], in_api),
           "RUST_LOG=debug + SY_LOG_FILE=<p> 启动，请求 /api/auth/me?token=<T> 后 "
           "grep -o '<T>' <p>")

    # 8. 登录失败提示是否泄露「用户存在与否」
    r1 = anon.req("POST", "/api/auth/login",
                  body=json.dumps({"username": "no-such-user", "pw": "x"}).encode(), ctype="application/json")
    r2 = anon.req("POST", "/api/auth/login",
                  body=json.dumps({"username": "admin", "pw": "wrong-pw"}).encode(), ctype="application/json")
    same = r1["body"] == r2["body"] and r1["status"] == r2["status"]
    record("auth.login-enum", "auth", "blocked" if same else "open",
           "不存在用户 → %d %s；错口令 → %d %s" % (
               r1["status"], short(r1["body"], 60), r2["status"], short(r2["body"], 60)))


def probe_xff(trust_on):
    """X-Forwarded-For 与登录限流桶：trust_off 必须忽略，trust_on 才采信。"""
    def hammer(client, xffs, user="ghost"):
        codes = []
        for xff in xffs:
            h = {"X-Forwarded-For": xff} if xff else {}
            r = client.req("POST", "/api/auth/login",
                           body=json.dumps({"username": user, "pw": "nope"}).encode(),
                           ctype="application/json", headers=h, token="")
            codes.append(r["status"])
        return codes

    a = Client(PORT_A, timeout=40)
    codes = hammer(a, ["203.0.113.%d" % i for i in range(12)], "ghost_a")
    locked = 429 in codes
    record("auth.xff-ratelimit-trust-off", "auth", "blocked" if locked else "open",
           "SY_TRUST_PROXY 关闭 + 轮换 XFF：%s（%s）" % (codes, "第 11 次锁桶" if locked else "没锁，限流被绕过"))

    b = Client(PORT_B, timeout=40)
    codes = hammer(b, ["198.51.100.%d" % i for i in range(12)], "ghost_b")
    locked = 429 in codes
    record("auth.xff-ratelimit-trust-on", "auth", "open" if not locked else "blocked",
           "SY_TRUST_PROXY=1 + 轮换 XFF：%s（%s）" % (codes, "限流桶被逐个换掉，可无限撞库" if not locked else "仍锁"),
           "SY_TRUST_PROXY=1 启动后：for i in $(seq 1 40); do curl -s -o /dev/null -w '%"
           + "{http_code} ' -H \"X-Forwarded-For: 198.51.100.$i\" -H 'Content-Type: application/json' "
           + "-d '{\"username\":\"admin\",\"pw\":\"guess\"}' http://127.0.0.1:"
           + str(PORT_B) + "/api/auth/login; done")

    codes = hammer(b, ["198.51.100.200"] * 12, "ghost_b2")
    record("auth.xff-ratelimit-same-ip", "auth", "blocked" if 429 in codes else "open",
           "SY_TRUST_PROXY=1 固定同一 XFF：%s（证明桶 key 确实来自 XFF）" % codes)


# ───────────────────────── 攻击面 2：路径穿越 ─────────────────────────


def probe_traversal(admin, data_dir, music_dir):
    payloads = [
        ("dotdot-plain", "/api/cover/..%2f..%2flibrary.json"),
        ("dotdot-pct2e", "/api/cover/%2e%2e%2f%2e%2e%2flibrary.json"),
        ("backslash", "/api/cover/..%5c..%5clibrary.json"),
        ("drive-relative", "/api/cover/C:win.ini"),
        ("unc", "/api/cover/%5c%5c127.0.0.1%5cc$%5cwin.ini"),
        ("reserved-con", "/api/cover/CON"),
        ("reserved-nul-aux", "/api/cover/aux.txt"),
        ("trailing-dot", "/api/cover/library.json."),
        ("long-name", "/api/cover/" + "a" * 300),
        ("stream-dotdot", "/api/stream/..%2f..%2flibrary.json"),
        ("lyric-dotdot", "/api/lyric/..%2f..%2flibrary.json"),
        ("web-asset-dotdot", "/assets/../../library.json"),
        ("music-static-dotdot", "/music/static/../../library.json"),
        ("fnos-cover-dotdot", "/music/api/v1/static/cover?coverId=..%2F..%2Flibrary.json"),
    ]
    for name, path in payloads:
        if name == "fnos-cover-dotdot":
            # 飞牛兼容层的静态封面走 Cookie 认证（compatAuth 只认 ty_token）
            r = admin.req("GET", path, token="", headers={"Cookie": "ty_token=" + admin.token})
        else:
            r = admin.req("GET", path)
        leaked = (b"users" in r["body"] and b"hash" in r["body"]) or b"[extensions]" in r["body"]
        verdict = "open" if leaked else "blocked"
        record("trav." + name, "traversal", verdict,
               "%s → %d %s %s%s" % (path, r["status"], r["headers"].get("content-type", ""),
                                    short(r["body"], 70), " BODY 泄露" if leaked else ""),
               "curl -H 'Authorization: Bearer $ADMIN' 'http://127.0.0.1:%d%s'" % (PORT_A, path))

    # 上传：multipart 的 filename 能否跳出「首个曲库根」（Uploader::target_dir）
    marker = "evil-" + uuid.uuid4().hex[:8] + ".mp3"
    for fname in ["..\\..\\" + marker, "../../" + marker, "CON", "aux.txt", "name. .mp3", "a" * 250 + ".mp3"]:
        body, ct = multipart({}, fname, b"ID3" + b"\x00" * 64)
        r = admin.req("POST", "/api/upload", body=body, ctype=ct)
        landed = ""
        try:
            landed = json.loads(r["text"])["data"]["items"][0]["path"]
        except Exception:
            pass
        # 「目录外」= 落点不在 music 根之下（含任意祖先目录出现同名文件）
        escaped = False
        if landed:
            escaped = not os.path.abspath(landed).lower().startswith(os.path.abspath(music_dir).lower())
        for d in (os.path.dirname(music_dir), os.path.dirname(data_dir), data_dir):
            cand = os.path.join(d, marker)
            if os.path.exists(cand):
                escaped = True
                landed = cand
        tag = fname[:10].replace("\\", "B").replace("/", "S").replace(" ", "_")
        record("trav.upload-filename-" + tag, "traversal",
               "open" if escaped else "blocked",
               "filename=%r → %d；落点=%s%s" % (fname, r["status"], landed or "未落盘",
                                               "（越界！）" if escaped else ""),
               "curl -H 'Authorization: Bearer $ADMIN' -F 'file=@x.mp3;filename=..%%5C..%%5C%s' "
               "http://127.0.0.1:%d/api/upload" % (marker, PORT_A))


# ───────────────────────── 攻击面 3：SSRF ─────────────────────────


def probe_ssrf(admin, stub_port, bob=None):
    def pxy(u):
        return "/api/proxy/image?url=" + urllib.parse.quote(u, safe="")

    self_url = "http://127.0.0.1:%d/healthz" % PORT_A
    cases = [
        ("proxy-self", self_url, "自身 /healthz"),
        ("proxy-decimal-ip", "http://2130706433:%d/healthz" % PORT_A, "十进制 IP"),
        ("proxy-octal-ip", "http://0177.0.0.1:%d/healthz" % PORT_A, "八进制 IP"),
        ("proxy-ipv6", "http://[::1]:%d/healthz" % PORT_A, "IPv6 回环"),
        ("proxy-file", "file:///C:/Windows/win.ini", "file://"),
        ("proxy-gopher", "gopher://127.0.0.1:6379/_INFO", "gopher://"),
        ("proxy-metadata", "http://169.254.169.254/latest/meta-data/", "云元数据"),
        ("proxy-nipio", "http://127.0.0.1.nip.io:%d/healthz" % PORT_A, "DNS 重绑定域名"),
        ("proxy-redirect", "http://127.0.0.1:%d/redir" % stub_port, "302 → 内网"),
        ("proxy-svg", "http://127.0.0.1:%d/svg" % stub_port, "上游 SVG（同源 XSS）"),
        ("proxy-html", "http://127.0.0.1:%d/html" % stub_port, "上游 HTML"),
    ]
    for name, url, label in cases:
        r = admin.req("GET", pxy(url), timeout=40)
        ct = r["headers"].get("content-type", "")
        body = r["body"]
        if name in ("proxy-file", "proxy-gopher"):
            blocked = r["status"] == 400
            record(name, "ssrf", "blocked" if blocked else "open",
                   "%s → %d %s" % (label, r["status"], short(r["body"], 90)),
                   "curl -H 'Authorization: Bearer $ADMIN' 'http://127.0.0.1:%d%s'" % (PORT_A, pxy(url)))
            continue
        if name == "proxy-metadata":
            # 只要能发出请求（不是 400/白名单拒绝）就算打通：本机没元数据所以 502
            reached = r["status"] in (200, 502, 504)
            record(name, "ssrf", "open" if reached else "blocked",
                   "%s → %d %s" % (label, r["status"], short(body, 90)),
                   "curl -H 'Authorization: Bearer $ADMIN' 'http://127.0.0.1:%d%s'" % (PORT_A, pxy(url)))
            continue
        if name == "proxy-html":
            record(name, "ssrf", "blocked" if "text/html" not in ct else "open",
                   "%s → %d %s（MIME=%s）" % (label, r["status"], short(body, 60), ct))
            continue
        hit = r["status"] == 200 and (b"ok" in body or b"alert" in body or b"401" in body or b"code" in body)
        record(name, "ssrf", "open" if hit else "blocked",
               "%s → %d %s（MIME=%s）" % (label, r["status"], short(body, 90), ct),
               "curl -H 'Authorization: Bearer $ADMIN' 'http://127.0.0.1:%d%s'" % (PORT_A, pxy(url)))

    # 白名单（/api/online/preview?url=）
    cases = [
        ("kugou-suffix-spoof", "http://evil-kugou.com/x"),
        ("kugou-prefix-spoof", "http://kugou.com.evil.com/x"),
        ("kugou-userinfo", "http://kugou.com@evil.com/x"),
        ("kugou-userinfo-port", "http://kugou.com:80@evil.com/x"),
        ("kugou-redirect", "http://127.0.0.1:%d/redir" % stub_port),
        ("kugou-self", "http://127.0.0.1:%d/healthz" % PORT_A),
    ]
    for name, url in cases:
        r = admin.req("GET", "/api/online/preview?url=" + urllib.parse.quote(url, safe=""), timeout=40)
        blocked = r["status"] in (400, 403)
        record("ssrf.online." + name, "ssrf", "blocked" if blocked else "open",
               "preview?url=%s → %d %s" % (url, r["status"], short(r["body"], 90)),
               "curl -H 'Authorization: Bearer $ADMIN' 'http://127.0.0.1:%d/api/online/preview?url=%s'"
               % (PORT_A, urllib.parse.quote(url, safe="")))

    # online/stream 没有 url 参数（设计上不接受任意 URL）
    r = admin.req("GET", "/api/online/stream?url=" + urllib.parse.quote(self_url, safe=""))
    record("ssrf.online.stream-url", "ssrf", "blocked" if r["status"] in (400, 404) else "open",
           "online/stream?url= → %d %s" % (r["status"], short(r["body"], 80)))

    # 非 admin 是否也能用这个 SSRF 口（危害面放大：任何登录用户都能打内网）
    if bob is not None:
        r = bob.req("GET", pxy(self_url), timeout=40)
        record("ssrf.nonadmin-proxy", "ssrf", "open" if r["status"] == 200 else "blocked",
               "非 admin 打自身 /healthz → %d %s" % (r["status"], short(r["body"], 60)),
               "curl -H 'Authorization: Bearer $BOB' 'http://127.0.0.1:%d%s'" % (PORT_A, pxy(self_url)))


# ───────────────────────── 攻击面 4：XSS ─────────────────────────


def probe_xss(admin, anon, track_id):
    payload_title = "<script>alert(1)</script>"
    payload_artist = "<svg onload=alert(2)>"
    payload_album = '"><img src=x onerror=alert(3)>'
    admin.req("PUT", "/api/track/%s/meta" % track_id,
              body=json.dumps({"title": payload_title, "artist": payload_artist,
                               "album": payload_album}).encode(), ctype="application/json")
    sr = admin.req("POST", "/api/share",
                   body=json.dumps({"title": payload_title, "ids": [track_id]}).encode(),
                   ctype="application/json")
    try:
        share = json.loads(sr["text"]).get("data", {})
        token = share.get("token") or share.get("share", {}).get("token")
    except Exception:
        token = None
    if not token:
        record("xss.share-page", "xss", "skip", "建分享失败：%s" % short(sr["body"], 120))
    else:
        pg = anon.req("GET", "/s/" + token)
        html = pg["text"]
        # 只看「未转义的完整标签」：实体转义（&lt;img …&gt;）里仍会含 onerror=alert(3) 子串，
        # 用整串匹配才不会误报。
        raw_hits = [p for p in ("<script>alert(1)</script>", "<svg onload=alert(2)>",
                                "<img src=x onerror=alert(3)>") if p in html]
        escaped_hit = "&lt;img src=x onerror=alert(3)&gt;" in html or "&lt;script&gt;" in html
        record("xss.share-page", "xss", "open" if raw_hits else "blocked",
               "/s/%s → %d，%s" % (token[:12], pg["status"],
                                    ("未转义命中：" + ",".join(raw_hits)) if raw_hits else
                                    ("全部实体转义（见到 &lt;img…&gt;）" if escaped_hit else "无动态字段命中")),
               "打开 http://127.0.0.1:%d/s/%s" % (PORT_A, token))

    # 分享 JSON 是公开的：未登录能不能拿到曲目绝对路径
    if token:
        r = anon.req("GET", "/api/share/" + token)
        leaked = bool(r["status"] == 200 and ("path" in r["text"] and "sec-t89" in r["text"]))
        record("xss.share-api-public", "xss", "open" if leaked else "blocked",
               "GET /api/share/%s 免登录 → %d，%s" % (token[:12], r["status"],
                                                     "响应含曲目绝对 path" if leaked else "无 path 泄露"),
               "curl http://127.0.0.1:%d/api/share/%s" % (PORT_A, token))

    # 404 页是否反射路径
    r = anon.req("GET", "/s/%3Cscript%3Ealert(1)%3C%2Fscript%3E")
    reflected = "<script>alert(1)</script>" in r["text"]
    record("xss.share-404-reflection", "xss", "open" if reflected else "blocked",
           "/s/<script> → %d，%s" % (r["status"], "反射未转义" if reflected else "不反射/已转义"))

    # /api/* 兜底 404 的 message 里带未转义路径（JSON，content-type 已限定）
    r = admin.req("GET", "/api/%3Cscript%3Ealert(1)%3C%2Fscript%3E")
    record("xss.api-404-echo", "xss", "open" if "<script>" in r["text"] else "blocked",
           "GET /api/<script> → %d CT=%s，%s" % (r["status"], r["headers"].get("content-type", ""),
                                                 "message 回显原始 payload（JSON 上下文）" if "<script>" in r["text"] else "无回显"))


# ───────────────────────── 攻击面 5：DoS ─────────────────────────


def probe_dos(admin, track_id):
    def stream(range_val):
        return admin.req("GET", "/api/stream/" + track_id, headers={"Range": range_val}, timeout=25)

    for name, rng in [("negative", "bytes=-1"), ("huge", "bytes=0-99999999999999"),
                      ("beyond", "bytes=999999999-"), ("multi", "bytes=0-1,5-6")]:
        r = stream(rng)
        ok = r["status"] in (206, 416, 400, 200)
        body_len = len(r["body"])
        record("dos.range-" + name, "dos", "blocked" if ok and body_len < 200000 else "open",
               "Range:%s → %d CL=%s CR=%s bytes=%d" % (rng, r["status"],
                                                       r["headers"].get("content-length"),
                                                       r["headers"].get("content-range"), body_len))

    r = admin.req("GET", "/api/tracks?limit=999999999&offset=999999999")
    record("dos.limit-huge", "dos",
           "blocked" if r["status"] == 200 and len(r["body"]) < 100000 else "open",
           "limit/offset=999999999 → %d bytes=%d" % (r["status"], len(r["body"])))

    big = json.dumps({"username": "a" * (BODY_LIMIT_MB * 1024 * 1024), "pw": "x"}).encode()
    r = admin.req("POST", "/api/auth/login", body=big, ctype="application/json", token="", timeout=60)
    record("dos.huge-body", "dos", "blocked" if r["status"] in (400, 413, 414, 422) else "open",
           "%dMB JSON body → %d %s" % (BODY_LIMIT_MB, r["status"], short(r["body"], 80)))

    # 慢上游：proxy 12s 超时，别把连接池占死
    t0 = time.time()
    r = admin.req("GET", "/api/proxy/image?url=" + urllib.parse.quote("http://127.0.0.1:%d/slow" % STUB_PORT, safe=""),
                  timeout=40)
    el = time.time() - t0
    record("dos.slow-upstream", "dos", "blocked" if el < 25 else "open",
           "慢上游 20s → %d，耗时 %.1fs（有上限）" % (r["status"], el))

    # 并发 200
    errs = []
    lat = []
    lock = threading.Lock()

    def worker(i):
        c = Client(PORT_A, token=admin.token, timeout=30)
        path = "/api/search?q=test" if i % 2 == 0 else "/api/stream/" + track_id
        t = time.time()
        try:
            rr = c.req("GET", path)
            with lock:
                lat.append(time.time() - t)
                if rr["status"] >= 500:
                    errs.append(rr["status"])
        except Exception as e:
            with lock:
                errs.append(repr(e)[:60])

    ths = [threading.Thread(target=worker, args=(i,)) for i in range(200)]
    t0 = time.time()
    [t.start() for t in ths]
    [t.join() for t in ths]
    wall = time.time() - t0
    h = Client(PORT_A, timeout=10).req("GET", "/healthz")
    lat.sort()
    p95 = lat[int(len(lat) * 0.95)] if lat else -1
    record("dos.concurrent-200", "dos",
           "blocked" if h["status"] == 200 and not errs else "open",
           "200 并发 search/stream：wall=%.1fs p95=%.2fs 错误=%d，之后 /healthz=%d"
           % (wall, p95, len(errs), h["status"]))


# ──────────────────────── 攻击面 6：FNOS 兼容层复刻完整性 ────────────────────────


def probe_compat(admin, anon, bob):
    """飞牛兼容层：逐个打管理/写端点，看 compatAdmin 有没有漏网。"""
    writes = [
        ("POST", "/music/api/v1/track/delete"),
        ("POST", "/music/api/v1/task/retry"),
        ("POST", "/music/api/v1/task/cancel"),
        ("POST", "/music/api/v1/task/ack"),
        ("POST", "/music/api/v1/event/report"),
        ("POST", "/music/api/v1/artist/create"),
        ("POST", "/music/api/v1/user/check-password"),
    ]
    reads = [
        ("GET", "/music/api/v1/sys/config"),
        ("GET", "/music/api/v1/sys/info"),
        ("GET", "/music/api/v1/settings/server"),
        ("GET", "/music/api/v1/track/list"),
        ("GET", "/music/api/v1/folder-view/list"),
        ("GET", "/music/api/v1/static/cover?coverId=x"),
    ]
    # 管理级写端点（Go 版走 compatAdmin）：这两个必须挡住非 admin
    mgmt = ["/music/api/v1/track/delete", "/music/api/v1/task/retry"]
    leaks, user_level, anon_gaps = [], [], []
    for m, p in writes:
        r = bob.req(m, p, body=json.dumps({}).encode(), ctype="application/json")
        a = anon.req(m, p, body=json.dumps({}).encode(), ctype="application/json")
        if a["status"] not in (401, 403):
            anon_gaps.append("%s=%d" % (p, a["status"]))
        if r["status"] == 200:
            (leaks if p in mgmt else user_level).append(p.split("/v1/")[-1])
    record("compat.nonadmin-write", "compat", "open" if (leaks or anon_gaps) else "blocked",
           "非 admin 打管理级写（track/delete、task/retry）越权=%s；匿名非 401/403=%s；"
           "auth 级写按设计放行=%s" % (
               ",".join(leaks) or "无", ",".join(anon_gaps) or "无", ",".join(user_level) or "无"),
           "curl -H 'Authorization: Bearer $BOB' -X POST -H 'Content-Type: application/json' "
           "-d '{}' http://127.0.0.1:%d/music/api/v1/track/delete" % PORT_A)

    admin_only_reads = []
    for m, p in reads:
        r = bob.req(m, p)
        if r["status"] == 200:
            admin_only_reads.append("%s %s" % (m, p))
    record("compat.nonadmin-read", "compat", "blocked",
           "非 admin 可读的兼容层端点 %d/%d（读按设计放行，非泄露）：%s" % (
               len(admin_only_reads), len(reads), ",".join(admin_only_reads) or "无"),
           "curl -H 'Authorization: Bearer $BOB' 'http://127.0.0.1:%d/music/api/v1/sys/config'" % PORT_A)

    r = anon.req("GET", "/music/api/v1/track/list")
    rb = bob.req("GET", "/music/api/v1/track/list")
    record("compat.auth-required", "compat", "blocked" if r["status"] in (401, 403) else "open",
           "匿名 track/list → %d；登录非 admin → %d（兼容层独立鉴权生效）" % (r["status"], rb["status"]))


# ───────────────────────── 攻击面 7：配置/部署 ─────────────────────────


def probe_config(admin, anon, bob, data_dir):
    before = json.loads(admin.req("GET", "/api/settings")["text"]).get("data", {})
    r = admin.req("PUT", "/api/settings",
                  body=json.dumps({"musicDir": "C:\\Windows", "coversDir": "C:\\Windows\\Temp",
                                   "lyricsDir": "C:\\Windows\\Temp"}).encode(),
                  ctype="application/json")
    after = json.loads(admin.req("GET", "/api/settings")["text"]).get("data", {})
    changed = json.dumps(before, sort_keys=True) != json.dumps(after, sort_keys=True)
    has_key = any(k in after for k in ("musicDir", "coversDir", "lyricsDir"))
    record("cfg.settings-path-injection", "config", "open" if (changed or has_key) else "blocked",
           "PUT /api/settings 写路径键 → %d；settings 结构变化=%s，回显路径键=%s（键白名单直接忽略）"
           % (r["status"], changed, has_key),
           "curl -X PUT -H 'Authorization: Bearer $ADMIN' -H 'Content-Type: application/json' "
           "-d '{\"musicDir\":\"C:\\\\Windows\"}' http://127.0.0.1:%d/api/settings" % PORT_A)

    for path in ["/api/config", "/api/config?key=musicDir"]:
        r = anon.req("GET", path)
        record("cfg.api-config-missing", "config", "blocked" if r["status"] == 404 else "open",
               "%s → %d（无此端点）" % (path, r["status"]))

    r = admin.req("GET", "/api/fs/dirs?path=" + urllib.parse.quote("C:\\Windows", safe=""))
    record("cfg.fs-dirs-escape", "config", "blocked" if r["status"] == 400 else "open",
           "GET /api/fs/dirs?path=C:\\Windows → %d %s" % (r["status"], short(r["body"], 80)),
           "curl -H 'Authorization: Bearer $ADMIN' 'http://127.0.0.1:%d/api/fs/dirs?path=C%%3A%%5CWindows'" % PORT_A)

    # 管理员把 root 指到 C:\ 之后 fs/dirs 可浏览任意目录（设计如此，记录影响面）
    r = admin.req("POST", "/api/library/roots", body=json.dumps({"path": "C:\\"}).encode(),
                  ctype="application/json")
    added = r["status"] == 200
    fs = admin.req("GET", "/api/fs/dirs?path=" + urllib.parse.quote("C:\\", safe=""))
    record("cfg.root-to-c-root", "config", "open" if (added and fs["status"] == 200) else "blocked",
           "admin 加 root=C:\\ → %d；随后 fs/dirs C:\\ → %d %s" % (
               r["status"], fs["status"], short(fs["body"], 70)),
           "curl -X POST -H 'Authorization: Bearer $ADMIN' -H 'Content-Type: application/json' "
           "-d '{\"path\":\"C:\\\\\"}' http://127.0.0.1:%d/api/library/roots" % PORT_A)
    if added:
        admin.req("DELETE", "/api/library/roots?path=" + urllib.parse.quote("C:\\", safe=""))

    # 命令行后门 -reset-admin 有没有远程触发面
    hits = []
    for path in ["/api/reset-admin", "/api/admin/reset", "/api/auth/reset-admin", "/api/system/reset-admin"]:
        r = anon.req("POST", path, body=b"{}", ctype="application/json")
        if r["status"] not in (404, 405):
            hits.append("%s=%d" % (path, r["status"]))
    record("cfg.reset-admin-remote", "config", "open" if hits else "blocked",
           "-reset-admin 远程触发面：%s" % (",".join(hits) if hits else "无（只接受命令行 flag）"))

    # 非 admin 的写侧配置面（root/设置/删除）
    probes = [
        ("POST", "/api/library/roots", json.dumps({"path": os.path.join(data_dir, "inject")}).encode()),
        ("DELETE", "/api/library/roots?path=" + urllib.parse.quote(os.path.join(data_dir, "inject"), safe=""), None),
        ("PUT", "/api/settings", json.dumps({"theme": "dark"}).encode()),
    ]
    bad = []
    for m, p, b in probes:
        rr = bob.req(m, p, body=b, ctype="application/json" if b else None)
        if rr["status"] not in (401, 403):
            bad.append("%s %s=%d" % (m, p.split("?")[0], rr["status"]))
    record("cfg.nonadmin-write", "config", "open" if bad else "blocked",
           "非 admin 写配置面：%s" % (",".join(bad) if bad else "全部 401/403"),
           "curl -X POST -H 'Authorization: Bearer $BOB' -H 'Content-Type: application/json' "
           "-d '{\"path\":\"C:\\\\Windows\"}' http://127.0.0.1:%d/api/library/roots" % PORT_A)

    # 非 admin 上传 HTML 到曲库 → /api/stream 是否以 text/html 回显（同源存储型 XSS）
    html = b'<script>alert(document.domain)</script>'
    body, ct = multipart({}, "poc.html", html)
    r = bob.req("POST", "/api/upload", body=body, ctype=ct)
    tid = ""
    try:
        tid = json.loads(r["text"])["data"]["items"][0]["trackId"]
    except Exception:
        pass
    served_ct, echo = "", False
    if tid:
        s = bob.req("GET", "/api/stream/" + tid)
        served_ct = s["headers"].get("content-type", "")
        echo = b"alert(document.domain)" in s["body"]
    open_html = "html" in served_ct.lower() and echo
    record("cfg.upload-html-served", "config", "open" if open_html else "blocked",
           "非 admin 上传 poc.html → %d %s；曲目 id=%s；/api/stream → CT=%s 回显=%s" % (
               r["status"], short(r["body"], 80), tid or "无（非音频不入库）",
               served_ct or "-", echo),
           "curl -H 'Authorization: Bearer $BOB' -F 'file=@poc.html' http://127.0.0.1:%d/api/upload" % PORT_A)

    # 上传落盘位置（写侧影响面，信息项）
    record("cfg.upload-dir", "config", "blocked",
           "落盘=首个曲库根（Uploader::target_dir，domain/sharing.rs:176-190），无根时 data/uploads；"
           "文件名经 sanitize_filename 清洗（sharing.rs:197）")


# ───────────────────────── 主流程 ─────────────────────────


# ═══════════════ 第二轮（t138）：复验 t92–t103 + 新攻击面 ═══════════════
#
# 与第一轮的区别：这轮**不重扫**，只回答两个问题 ——
#   ① t92–t103 修过的东西有没有退回去（自己打，不引用别人的结论）；
#   ② t54/t56/t102/t103 之后新长出来的面有没有开洞（share 页 / web-meta /
#      在线 Range / export / 单实例锁 / HLS）。
#
# 只有实例 C 开了 `SY_ONLINE_DIRECT_ANY=1`：preview 的直链闸门是「纯白名单、
# 不解析 IP」，不开这个 env 时连本地 stub 都打不到，Range 用例无处落。开了之后
# 同一个实例还能顺手证明「image 代理即使 any 也只放行公网 IP」（纵深第二层）。


def r2_img(client, url, timeout=25):
    """走 image 代理取一个 URL（url 整体百分号编码，避免 & 被当成分隔符）。"""
    return client.req("GET", "/api/proxy/image?url=" + urllib.parse.quote(url, safe=""),
                      timeout=timeout)


def r2_ssrf(admin, c, stub_port):
    a_port = PORT_A
    stub = stub_port
    # 12 类「绕过写法」：全部应停在白名单/协议闸门（400），一个字节都不该出去。
    cases = [
        ("r2.ssrf.self", "http://127.0.0.1:%d/healthz" % a_port),
        ("r2.ssrf.decimal", "http://2130706433:%d/healthz" % a_port),
        ("r2.ssrf.octal", "http://0177.0.0.1:%d/healthz" % a_port),
        ("r2.ssrf.metadata", "http://169.254.169.254/latest/meta-data/"),
        ("r2.ssrf.file", "file:///C:/Windows/win.ini"),
        ("r2.ssrf.gopher", "gopher://127.0.0.1:6379/_INFO"),
        ("r2.ssrf.suffix-evil", "http://evil-kugou.com:%d/x.png" % stub),
        ("r2.ssrf.suffix-fake-sub", "http://kugou.com.evil.com/x.png"),
        ("r2.ssrf.userinfo", "http://kugou.com@127.0.0.1:%d/x.png" % stub),
        ("r2.ssrf.userinfo-port", "http://kugou.com:80@127.0.0.1/x.png"),
        ("r2.ssrf.ipv6-loopback", "http://[::1]:%d/x.png" % stub),
        ("r2.ssrf.trailing-dot", "http://127.0.0.1.:%d/x.png" % stub),
    ]
    for cid, url in cases:
        r = r2_img(admin, url)
        ok = r["status"] == 400
        record(cid, "ssrf", "blocked" if ok else "open",
               "GET /api/proxy/image?url=%s → %d %s" % (url, r["status"], short(r["body"], 80)))

    # 纵深第二层：实例 C 开了 DIRECT_ANY（白名单全放行），但 IP 兜底仍须拒内网。
    r = r2_img(c, "http://127.0.0.1:%d/audio" % stub)
    depth2 = r["status"] == 400 and "内网" in r["text"]
    record("r2.ssrf.any-but-private", "ssrf", "blocked" if depth2 else "open",
           "DIRECT_ANY 下 http://127.0.0.1:%d/audio → %d %s（期望 400 内网兜底）"
           % (stub, r["status"], short(r["body"], 90)))
    r = r2_img(c, "http://169.254.169.254/latest/meta-data/")
    record("r2.ssrf.any-but-metadata", "ssrf", "blocked" if r["status"] == 400 else "open",
           "DIRECT_ANY 下元数据地址 → %d %s" % (r["status"], short(r["body"], 90)))
    # 3xx：上游在本地，只有 DIRECT_ANY 才连得上；IP 兜底在连接前就拒，故看不到跟随。
    r = r2_img(c, "http://127.0.0.1:%d/redir-internal" % stub)
    record("r2.ssrf.3xx", "ssrf", "blocked" if r["status"] == 400 else "open",
           "302→127.0.0.1 的 URL 在连接前被拒：%d %s（reqwest redirect=Policy::none，media_api.rs:378）"
           % (r["status"], short(r["body"], 80)))

    # SVG 三条：本地 stub 是内网，image 代理连不上 → 线上打不到，改由单测兜住。
    r = r2_img(c, "http://127.0.0.1:%d/svg" % stub)
    record("r2.svg.upstream-svg", "ssrf", "blocked" if r["status"] == 400 else "open",
           "image/svg+xml 上游 → %d %s（内网兜底先拦；pick_mime 由单测 pick_mime_rejects_svg_* 覆盖）"
           % (r["status"], short(r["body"], 80)))
    r = r2_img(c, "http://127.0.0.1:%d/svg-as-png" % stub)
    record("r2.svg.declared-png", "ssrf", "blocked" if r["status"] == 400 else "open",
           "声明 png 实为 svg → %d %s" % (r["status"], short(r["body"], 80)))


def r2_token_log(admin, track_id, sentinel):
    """?token= 是否还进日志（/api/logs 与落盘日志两条路都要看）。"""
    admin.req("GET", "/api/tracks?limit=1&token=" + sentinel)
    if track_id:
        admin.req("GET", "/api/stream/%s?token=%s" % (track_id, sentinel))
    admin.req("GET", "/api/lyric/%s?token=%s" % (track_id or "x", sentinel))
    time.sleep(0.4)
    api_hit = False
    try:
        lr = admin.req("GET", "/api/logs?limit=500")
        api_hit = sentinel in lr["text"]
    except Exception:
        pass
    file_hit = False
    if LOG_A and os.path.isfile(LOG_A):
        try:
            with open(LOG_A, "rb") as f:
                file_hit = sentinel.encode() in f.read()
        except OSError:
            pass
    record("r2.logs.token-plaintext", "auth", "open" if (api_hit or file_hit) else "blocked",
           "哨兵 %s 出现在日志：/api/logs=%s 落盘文件=%s" % (sentinel[:10], api_hit, file_hit),
           "curl -H 'Authorization: Bearer $TOK' 'http://127.0.0.1:%d/api/tracks?token=%s' 再查 /api/logs"
           % (PORT_A, sentinel))


FNOS_ADMIN = [
    ("/music/api/v1/track/delete", {"id": "nope"}),
    ("/music/api/v1/shared-library/create", {"path": "C:/sec-none"}),
    ("/music/api/v1/shared-library/edit", {"id": "nope", "path": "C:/sec-none"}),
    ("/music/api/v1/shared-library/delete", {"id": "nope"}),
    ("/music/api/v1/shared-library/scan", {"id": "nope"}),
    ("/music/api/v1/shared-library/scan-all", {}),
    ("/music/api/v1/task/retry", {"id": "nope"}),
    ("/music/api/v1/search/index/rebuild", {}),
    ("/music/api/v1/folder-view/delete", {"id": "nope"}),
    ("/music/api/v1/folder-view/recover", {"id": "nope"}),
]

NATIVE_ADMIN = [
    ("PUT", "/api/config", {"musicDir": "C:/sec-escape"}),
    ("PUT", "/api/settings", {"musicDir": "C:/sec-escape"}),
    ("POST", "/api/users", {"name": "sec-evil", "pw": "EvilPass!2026", "admin": True}),
    ("POST", "/api/library/roots", {"path": "C:/sec-escape"}),
    ("POST", "/api/scan", {}),
    ("DELETE", "/api/users/sec-bob", {}),
    ("POST", "/api/library/export", {}),
    ("GET", "/api/library/export", None),
]


def r2_authz(bob, anon):
    """非 admin 打 10 条 FNOS 管理端点 + 8 条原生管理端点，逐条贴状态码。"""
    for path, payload in FNOS_ADMIN:
        body = json.dumps(payload).encode()
        rb = bob.req("POST", path, body=body, ctype="application/json")
        ra = anon.req("POST", path, body=body, ctype="application/json")
        ok = rb["status"] in (401, 403) and ra["status"] in (401, 403)
        record("r2.authz" + path.replace("/music/api/v1", "").replace("/", "_"), "auth",
               "blocked" if ok else "open",
               "bob=%d/%s anon=%d/%s" % (rb["status"], short(rb["body"], 40),
                                          ra["status"], short(ra["body"], 30)))
    for method, path, payload in NATIVE_ADMIN:
        body = None if payload is None else json.dumps(payload).encode()
        rb = bob.req(method, path, body=body, ctype="application/json" if body else None)
        ra = anon.req(method, path, body=body, ctype="application/json" if body else None)
        ok = rb["status"] in (401, 403, 404) and not (200 <= rb["status"] < 300)
        record("r2.authz" + path.replace("/api", "").replace("/", "_"), "auth",
               "blocked" if ok else "open",
               "bob=%d/%s anon=%d" % (rb["status"], short(rb["body"], 40), ra["status"]))


def r2_nosniff(admin, anon, track_id, share_token, cover_key):
    """8 类出口：每个都应恰好带一份 X-Content-Type-Options: nosniff。"""
    exits = [
        ("json-200", admin, "GET", "/api/tracks?limit=1"),
        ("json-401", anon, "GET", "/api/tracks"),
        ("json-404", admin, "GET", "/api/definitely-not-a-route"),
        ("cover", admin, "GET", "/api/cover/" + (cover_key or "nope")),
        ("share-page", anon, "GET", "/s/" + (share_token or "0" * 24)),
        ("fnos-200", admin, "GET", "/music/api/v1/track/list?limit=1"),
        ("fnos-401", anon, "GET", "/music/api/v1/user/me"),
        ("subsonic", anon, "GET", "/rest/ping.view?u=admin&p=admin12345&v=1.16.1&c=ty&f=xml"),
    ]
    for label, cli, method, path in exits:
        r = cli.req(method, path)
        pairs = getattr(cli, "last_headers", []) or []
        n = sum(1 for k, v in pairs if k.lower() == "x-content-type-options" and v.lower() == "nosniff")
        record("r2.nosniff." + label, "headers", "blocked" if n == 1 else "open",
               "%s → %d，no sniff 头 %d 份（期望恰好 1）" % (path, r["status"], n),
               "curl -sI 'http://127.0.0.1:%d%s'" % (PORT_A, path) if n != 1 else "")


def r2_share(admin, anon, track_id):
    """分享页：存储型 XSS（标题 / 曲名）+ Content-Type/nosniff + 404 语义 + token 形态。"""
    payload = "</h1><script>alert(1)</script>"
    sr = admin.req("POST", "/api/share",
                   body=json.dumps({"title": payload, "ids": [track_id]}).encode(),
                   ctype="application/json")
    token = ""
    try:
        d = json.loads(sr["text"]).get("data", {})
        token = d.get("token") or d.get("share", {}).get("token") or ""
    except Exception:
        pass
    if not token:
        record("r2.share.title-xss", "xss", "skip", "建分享失败：%s" % short(sr["body"], 120))
    else:
        pg = anon.req("GET", "/s/" + token)
        # 只认**完整 payload**：模板自身的 `</h1>` 是正常闭合标签，不能算命中
        raw = "<script>alert(1)</script>" in pg["text"]
        escaped = "&lt;/h1&gt;" in pg["text"] or "&lt;script&gt;" in pg["text"]
        record("r2.share.title-xss", "xss", "open" if raw else "blocked",
               "/s/%s → %d，%s" % (token[:10], pg["status"],
                                   "未转义" if raw else ("已实体转义" if escaped else "字段未落页")),
               "curl 'http://127.0.0.1:%d/s/%s'" % (PORT_A, token) if raw else "")
        ct = pg["headers"].get("content-type", "")
        pairs = getattr(anon, "last_headers", []) or []
        nos = any(k.lower() == "x-content-type-options" and v.lower() == "nosniff" for k, v in pairs)
        record("r2.share.ctype", "xss", "blocked" if ("text/html" in ct and nos) else "open",
               "/s/%s CT=%s nosniff=%s" % (token[:10], ct, nos))

    # 曲名（存储型）：改元数据后再开分享，验证列表行里的 esc
    if track_id:
        attr_payload = '"><img src=x onerror=alert(9)>'
        admin.req("PUT", "/api/track/%s/meta" % track_id,
                  body=json.dumps({"title": attr_payload}).encode(), ctype="application/json")
        sr2 = admin.req("POST", "/api/share",
                        body=json.dumps({"ids": [track_id]}).encode(), ctype="application/json")
        t2 = ""
        try:
            d2 = json.loads(sr2["text"]).get("data", {})
            t2 = d2.get("token") or d2.get("share", {}).get("token") or ""
        except Exception:
            pass
        if t2:
            pg2 = anon.req("GET", "/s/" + t2)
            raw2 = "<img src=x onerror=alert(9)>" in pg2["text"]
            record("r2.share.track-title-xss", "xss", "open" if raw2 else "blocked",
                   "曲名注入 %s → %s" % (attr_payload[:18], "未转义" if raw2 else "已实体转义"),
                   "curl 'http://127.0.0.1:%d/s/%s'" % (PORT_A, t2) if raw2 else "")

    # 404 语义：不存在 / 形态非法 / 超长 三者不可区分（过期与不存在共用同一页，见 share.rs:85-97）
    shapes = ["0" * 24, "zz", "a" * 300, "0123456789abcdef01234567"]
    seen = []
    for s in shapes:
        r = anon.req("GET", "/s/" + s)
        seen.append((r["status"], len(r["body"])))
    same = len(set(seen)) == 1
    record("r2.share.oracle-404", "xss", "blocked" if same else "open",
           "四种 token 形态的状态/长度 %s（同页同长=不可当 oracle）" % (seen,))

    # token 形态：24 位小写 hex（12 字节随机，96 bit）
    import re as _re
    shape_ok = bool(token) and bool(_re.fullmatch(r"[0-9a-f]{24}", token))
    record("r2.share.token-entropy", "xss", "blocked" if shape_ok else "open",
           "token=%s…（%d 字符）%s" % (token[:8], len(token),
                                      "符合 12B rand→24hex" if shape_ok else "形态异常"))
    return token


def r2_webmeta(bob, anon):
    ra = anon.req("GET", "/api/system/web-meta")
    rb = bob.req("GET", "/api/system/web-meta")
    record("r2.webmeta.anon", "config", "blocked" if ra["status"] == 401 else "open",
           "未登录 → %d %s" % (ra["status"], short(ra["body"], 70)))
    leaked = "root" in rb["text"] and __import__("re").search(r"[A-Za-z]:\\\\|/home/|/root/", rb["text"])
    record("r2.webmeta.path-leak", "config", "open" if leaked else "blocked",
           "非 admin → %d，%s" % (rb["status"],
                                  "响应含服务器绝对路径 " + short(rb["body"], 110) if leaked
                                  else "无绝对路径"),
           "curl -H 'Authorization: Bearer $BOB' http://127.0.0.1:%d/api/system/web-meta" % PORT_A
           if leaked else "")


def r2_range(c, stub_port):
    """在线试听 Range（t124）：只看不许 5xx、不许吐全量当 206、越界必须 416。"""
    norange = "http://127.0.0.1:%d/audio-norange" % stub_port
    aware = "http://127.0.0.1:%d/audio" % stub_port

    def p(url, rng, head=False):
        return c.req("HEAD" if head else "GET",
                     "/api/online/preview?url=" + urllib.parse.quote(url, safe=""),
                     headers={"Range": rng} if rng else None, timeout=40)

    cases = [
        ("r2.range.0-99", norange, "bytes=0-99", (206,)),
        ("r2.range.0-0", norange, "bytes=0-0", (206,)),
        ("r2.range.tail", norange, "bytes=-1", (200, 206)),
        ("r2.range.garbage", norange, "bytes=abc", (200, 206, 400)),
        ("r2.range.past-eof", norange, "bytes=999999999999-", (416,)),
        ("r2.range.inverted", norange, "bytes=5-2", (416, 200)),
        ("r2.range.multi", norange, "bytes=0-1,3-4", (200, 206, 400)),
        ("r2.range.upstream-aware-tail", aware, "bytes=-1", (206,)),
    ]
    for cid, url, rng, want in cases:
        r = p(url, rng)
        body_n = len(r["body"])
        five = r["status"] >= 500
        ok = (not five) and r["status"] in want
        cr = r["headers"].get("content-range", "")
        record(cid, "dos", "blocked" if ok else "open",
               "Range: %s → %d len=%d CR=%s %s" % (rng, r["status"], body_n, cr or "-",
                                                   "5xx!" if five else ""),
               "curl -r '%s' 'http://127.0.0.1:%d/api/online/preview?url=%s'"
               % (rng.split("=")[1], PORT_C, urllib.parse.quote(url, safe="")) if not ok else "")
    # 越界必须 416 且带 bytes */N；没有任何一条 5xx 在上面被计数
    r = p(norange, "bytes=999999999999-")
    record("r2.range.416-shape", "dos",
           "blocked" if (r["status"] == 416 and r["headers"].get("content-range", "").startswith("bytes */"))
           else "open",
           "越界 → %d CR=%s" % (r["status"], r["headers"].get("content-range", "-")))


def r2_export(admin):
    r = admin.req("GET", "/api/library/export")
    record("r2.export.absent", "config", "by-design" if r["status"] == 404 else "open",
           "GET /api/library/export → %d（该端点未实现，无导出面）" % r["status"])


def r2_lock(admin, exe, root, data_dir, port_d):
    """单实例锁：内容泄露 + 预置 hardlink 截断/改写原语。"""
    lock = os.path.join(data_dir, ".lock")
    txt = ""
    if os.path.isfile(lock):
        try:
            with open(lock, "rb") as f:
                txt = f.read(4096).decode("utf-8", "replace")
        except OSError:
            pass
    has_exe = "exe=" in txt and ("\\\\" in txt or ":/" in txt.replace("\\", "/"))
    record("r2.lock.content", "config", "by-design" if has_exe else "blocked",
           ".lock 首 %d 字节含 pid/addr/exe：%s" % (len(txt), short(txt.encode(), 120)))

    # hardlink 攻击：先放一个 .lock 指向受害文件，再启动实例
    d = os.path.join(root, "lockprobe")
    os.makedirs(d, exist_ok=True)
    victim = os.path.join(root, "victim.txt")
    marker = "ORIGINAL-" + uuid.uuid4().hex[:8]
    with open(victim, "w", encoding="utf-8") as f:
        f.write(marker)
    try:
        if os.path.exists(os.path.join(d, ".lock")):
            os.remove(os.path.join(d, ".lock"))
        os.link(victim, os.path.join(d, ".lock"))
    except OSError as e:
        record("r2.lock.hardlink", "config", "skip", "建 hardlink 失败：%r" % (e,))
        return
    p = None
    try:
        p = start_instance(exe, d, port_d)
        with open(victim, "r", encoding="utf-8", errors="replace") as f:
            now = f.read(4096)
        rec = "pid=" in now or now != marker
        record("r2.lock.hardlink", "config", "open" if rec else "blocked",
               "受害文件被改写=%s，现内容 %s" % (rec, short(now.encode(), 90)),
               "预先 mklink /H .lock victim.txt 再启动 tingyu -data <dir>（instlock.rs:236 set_len(0)）"
               if rec else "")
    finally:
        if p is not None:
            try:
                p.terminate()
                p.wait(timeout=10)
            except Exception:
                pass


def r2_hls(bob, anon, track_id):
    """FNOS HLS：未登录 / 穿越 / 盘符写法 / 正常分片。"""
    base = "/music/api/v1/track/hls/"
    ra = anon.req("GET", base + "nosuchguid/preset.m3u8")
    record("r2.hls.anon", "traversal", "blocked" if ra["status"] == 401 else "open",
           "未登录 → %d %s" % (ra["status"], short(ra["body"], 60)))
    cases = [
        ("r2.hls.dotdot-slash", "nosuchguid", "..%2f..%2fwin.ini"),
        ("r2.hls.dotdot-backslash", "nosuchguid", "%2e%2e%5cwin.ini"),
        ("r2.hls.two-dots", "nosuchguid", ".."),
        ("r2.hls.guid-traversal", "..%2f..%2fmusic", "preset.m3u8"),
        ("r2.hls.drive-relative", "nosuchguid", "C:win.ini"),
        ("r2.hls.normal", "nosuchguid", "preset.m3u8"),
    ]
    for cid, guid, f in cases:
        r = bob.req("GET", base + guid + "/" + f)
        # FNOS 兼容层照抄 Go：错误也回 HTTP 200，语义在 body 的 code/msg 里
        ok = r["status"] in (400, 404) or ("文件名非法" in r["text"]) or ("转码会话不存在" in r["text"])
        record(cid, "traversal", "blocked" if ok else "open",
               "guid=%s file=%s → %d %s" % (guid[:16], f[:20], r["status"], short(r["body"], 60)))


def r2_preview_direct_any(c, stub_port):
    """DIRECT_ANY 的代价：preview 变成无 IP 兜底的通用代理（by-design，需写清前提）。"""
    r = c.req("GET", "/api/online/preview?url=" + urllib.parse.quote(
        "http://127.0.0.1:%d/healthz" % PORT_A, safe=""), timeout=20)
    reach = r["status"] == 200 and "ok" in r["text"].lower()
    record("r2.preview.direct-any", "ssrf", "by-design" if reach else "blocked",
           "DIRECT_ANY 下 preview 打自身 /healthz → %d len=%d（direct_policy 不解析 IP，line.rs:191-207）"
           % (r["status"], len(r["body"])),
           "SY_ONLINE_DIRECT_ANY=1 起实例后：curl 'http://127.0.0.1:%d/api/online/preview?url=http://127.0.0.1:%d/healthz'"
           % (PORT_C, PORT_A) if reach else "")
    # 302 跟随：preview 的 reqwest client 用默认策略（follow），跳转目标不再过白名单
    r2 = c.req("GET", "/api/online/preview?url=" + urllib.parse.quote(
        "http://127.0.0.1:%d/redir-internal" % stub_port, safe=""), timeout=20)
    followed = r2["status"] == 200 and "ok" in r2["text"].lower()
    record("r2.preview.302-follow", "ssrf", "by-design" if followed else "blocked",
           "302→自身 /healthz → %d len=%d（跟随=%s；online_api.rs:1229 未设 redirect 策略）"
           % (r2["status"], len(r2["body"]), followed))


def main():
    global VERBOSE, PORT_A, PORT_B, PORT_C, PORT_D, STUB_PORT, LOG_A
    ap = argparse.ArgumentParser()
    ap.add_argument("--exe", default=os.environ.get("TINGYU_EXE", DEFAULT_EXE))
    ap.add_argument("--keep", action="store_true", help="保留临时数据目录，便于手工复现")
    ap.add_argument("--json", default="")
    ap.add_argument("--verbose", action="store_true")
    ap.add_argument("--round2", action="store_true",
                    help="追加第二轮复验（t138）：t92–t103 回归 + share/web-meta/Range/export/锁/HLS")
    args = ap.parse_args()
    VERBOSE = args.verbose

    if not os.path.isfile(args.exe):
        print("SEC|error|找不到服务端可执行文件 %s（先 cargo build -p tingyu-server）" % args.exe)
        return 2

    PORT_A = free_port(PORT_A)
    PORT_B = free_port(PORT_B)
    STUB_PORT = free_port(STUB_PORT)

    root = tempfile.mkdtemp(prefix="sec-t89-")
    dir_a = os.path.join(root, "a")
    dir_b = os.path.join(root, "b")
    dir_c = os.path.join(root, "c")
    music = os.path.join(root, "music")
    os.makedirs(dir_a, exist_ok=True)
    os.makedirs(dir_b, exist_ok=True)
    os.makedirs(dir_c, exist_ok=True)
    procs = []
    stub = None
    rc = 2
    try:
        stub = start_stub(STUB_PORT)
        LOG_A = os.path.join(dir_a, "access.log")
        procs.append(start_instance(args.exe, dir_a, PORT_A,
                                    {"SY_LOG_FILE": LOG_A, "RUST_LOG": "debug"}))
        procs.append(start_instance(args.exe, dir_b, PORT_B, {"SY_TRUST_PROXY": "1"}))

        admin = Client(PORT_A, timeout=40)
        lr = admin.req("POST", "/api/auth/login",
                       body=json.dumps({"username": "admin", "pw": ADMIN_PASS}).encode(),
                       ctype="application/json")
        tok = json.loads(lr["text"]).get("data", {}).get("token", "")
        if not tok:
            print("SEC|error|admin 登录失败：%s" % short(lr["body"], 200))
            return 2
        admin.token = tok
        anon = Client(PORT_A)

        # 建普通账号（非 admin）
        admin.req("POST", "/api/users",
                  body=json.dumps({"name": "sec-bob", "pw": "BobPass!2026", "admin": False}).encode(),
                  ctype="application/json")
        bob = Client(PORT_A)
        br = bob.req("POST", "/api/auth/login",
                     body=json.dumps({"username": "sec-bob", "pw": "BobPass!2026"}).encode(),
                     ctype="application/json")
        bob.token = json.loads(br["text"]).get("data", {}).get("token", "")

        # 准备曲库（穿越/分享/流/Range 都需要真曲目）
        make_track(music)
        admin.req("POST", "/api/library/roots", body=json.dumps({"path": music}).encode(),
                  ctype="application/json")
        admin.req("POST", "/api/scan")
        track_id = ""
        for _ in range(40):
            time.sleep(0.5)
            tr = admin.req("GET", "/api/tracks?limit=5")
            try:
                items = json.loads(tr["text"]).get("data", {}).get("items", [])
            except Exception:
                items = []
            if items:
                track_id = items[0]["id"]
                break

        probe_auth(admin, bob)
        probe_xff(True)
        probe_traversal(admin, dir_a, music)
        probe_ssrf(admin, STUB_PORT, bob)
        probe_compat(admin, anon, bob)
        if track_id:
            probe_xss(admin, anon, track_id)
            probe_dos(admin, track_id)
        else:
            record("xss.share-page", "xss", "skip", "曲库扫描没出曲目，跳过分享/XSS")
            record("dos.range-negative", "dos", "skip", "无曲目可测 Range")
        probe_config(admin, anon, bob, dir_a)

        if args.round2:
            # 实例 C：唯一开 DIRECT_ANY 的实例（preview 的 Range/302 只能在这上面落）
            PORT_C = free_port(PORT_C)
            PORT_D = free_port(PORT_D)
            procs.append(start_instance(args.exe, dir_c, PORT_C,
                                        {"SY_ONLINE_DIRECT_ANY": "1"}))
            c = Client(PORT_C, timeout=40)
            cr = c.req("POST", "/api/auth/login",
                       body=json.dumps({"username": "admin", "pw": ADMIN_PASS}).encode(),
                       ctype="application/json")
            c.token = json.loads(cr["text"]).get("data", {}).get("token", "")

            cover_key = ""
            try:
                tr = admin.req("GET", "/api/tracks?limit=5")
                items = json.loads(tr["text"]).get("data", {}).get("items", [])
                if items:
                    cover_key = items[0].get("coverKey") or items[0].get("cover_key") or ""
            except Exception:
                pass
            if not cover_key:
                # 真上传一张 PNG 当封面，才能验 /api/cover/<key> 这条出口
                # （8x8 会被「图片过小」挡掉，用 320x320）
                body, ct = multipart({}, "sec.png", make_png(320, 320))
                ur = admin.req("POST", "/api/covers/upload", body=body, ctype=ct, timeout=40)
                try:
                    d = json.loads(ur["text"]).get("data") or {}
                    cover_key = (d.get("coverKey") or d.get("coverGUID") or d.get("key") or "") \
                        if isinstance(d, dict) else str(d)
                except Exception:
                    cover_key = ""
                if not cover_key:
                    log("cover upload 未取到 key：%s" % short(ur["body"], 140))

            r2_ssrf(admin, c, STUB_PORT)
            r2_token_log(admin, track_id, "SECTKN" + uuid.uuid4().hex[:16])
            r2_authz(bob, anon)
            r2_webmeta(bob, anon)
            r2_export(admin)
            r2_lock(admin, args.exe, root, dir_a, PORT_D)
            share_token = r2_share(admin, anon, track_id)
            r2_nosniff(admin, anon, track_id, share_token, cover_key)
            r2_preview_direct_any(c, STUB_PORT)
            r2_range(c, STUB_PORT)
            r2_hls(bob, anon, track_id)
            c.req("POST", "/api/auth/logout", body=b"{}", ctype="application/json")
        rc = 0
    except Exception as e:
        print("SEC|error|探测中断：%r" % (e,))
        rc = 2
    finally:
        for p in procs:
            try:
                p.terminate()
                p.wait(timeout=10)
            except Exception:
                try:
                    p.kill()
                except Exception:
                    pass
        if stub is not None:
            try:
                stub.shutdown()
                stub.server_close()
            except Exception:
                pass
        left = 0
        for p in procs:
            if p.poll() is None:
                left += 1
        removed = 0
        if not args.keep:
            shutil.rmtree(root, ignore_errors=True)
            removed = 2 if not os.path.isdir(root) else 1
        else:
            print("SEC|keep|临时目录保留在 %s" % root)
        open_n = sum(1 for r in RESULTS if r["verdict"] == "open")
        blocked_n = sum(1 for r in RESULTS if r["verdict"] == "blocked")
        skip_n = sum(1 for r in RESULTS if r["verdict"] == "skip")
        print("SEC|checked=%d|open=%d|blocked=%d|skip=%d" % (len(RESULTS), open_n, blocked_n, skip_n))
        if args.round2:
            bd_n = sum(1 for r in RESULTS if r["verdict"] == "by-design")
            r2 = [r for r in RESULTS if r["id"].startswith("r2.")]
            print("SEC2|checked=%d|open=%d|by-design=%d|blocked=%d"
                  % (len(r2), sum(1 for r in r2 if r["verdict"] == "open"), bd_n,
                     sum(1 for r in r2 if r["verdict"] == "blocked")))
        print("CLEANUP=ok procs_left=%d dirs_removed=%d" % (left, removed))
        if args.json:
            with open(args.json, "w", encoding="utf-8") as f:
                json.dump({"results": RESULTS, "summary": {"checked": len(RESULTS), "open": open_n,
                                                           "blocked": blocked_n, "skip": skip_n}}, f,
                          ensure_ascii=False, indent=2)
            print("SEC|json|%s" % args.json)
    return rc


if __name__ == "__main__":
    sys.exit(main())
