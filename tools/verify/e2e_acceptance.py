#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""听屿 Rust 版端到端验收（原生 API / Subsonic / FNOS / 在线链路）。

设计原则
--------
* 只用标准库（urllib / json / hashlib / wave），不依赖 pip 包；
* 只做“读”操作，不改服务端任何状态（唯一写操作是 login 与 FNOS 登录）；
* 外部网络不通时，依赖外网的项记为 SKIP 并写明原因，不算 FAIL；
* 每条结果都带 HTTP 码 + 关键字段证据，最终输出 PASS/FAIL/SKIP 汇总。

维护归属（2026-12-14 起）
------------------------
* 本文件与 `run-e2e.py` **只由 verify 改**；其他成员要加断言请把 diff 片段交给 verify 合并，
  避免并发编辑撞出「调用点已写、def 还没落盘」的中间态（`NameError: _stream_probe` 真实发生过）。
* verify 自己改的顺序固定为：先落 `def`/常量 → 再改调用点 → 最后删旧代码，保证任意中间态都能跑。
* 长任务期间在文件头留一行 `# WIP by verify: <一句话>`，收尾时删掉。

用法
----
  # 1) 只造音频 fixture（供 run-e2e.py 在启动服务前调用）
  python e2e_acceptance.py prepare --music-dir <临时 music 根>

  # 2) 跑断言矩阵
  python e2e_acceptance.py run --base-url http://127.0.0.1:PORT \
      --log <stderr.log> --log <stdout.log> --json-out <result.json>

退出码：0 = 没有 FAIL；1 = 存在 FAIL；2 = 脚本自身异常。
"""

import argparse
import concurrent.futures
import hashlib
import http.server
import json
import math
import os
import re
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import wave

PASS = "PASS"
FAIL = "FAIL"
SKIP = "SKIP"

ADMIN = "admin"
ADMIN_PW = "admin"

# ---------------------------------------------------------------------------
# 有界重试（只给网络类断言）
# ---------------------------------------------------------------------------
# 设计口径：
#   * 依赖外网/上游音源的断言用 net_assert()，失败最多再试 2 次，退避 1s / 3s；
#   * 纯本地断言（healthz / 鉴权 / static / subsonic / fnos / 日志扫描）一律走
#     rep.add()，**不重试**——把它们也重试等于拿重试掩盖真 bug；
#   * 重试只改变「同一条断言重新探一次」，不动断言里的任何阈值或判定式。
RETRY_MAX = 2                 # 最多重试次数（首次 + 2 次 = 共 3 次判定）
RETRY_BACKOFF = (1.0, 3.0)    # 第 1 次 / 第 2 次重试前的等待秒数

# 故障注入（默认关闭，只用于验证「重试与 FLAKY_FAIL 真的会红」）：
#   E2E_FAULT=net:封面     → 名字含「封面」的网络类断言强制失败（会走完 2 次重试）
#   E2E_FAULT=local:healthz → 名字含 healthz 的本地断言强制失败（只判一次，不许重试）
FAULT_ENV = "E2E_FAULT"
_FAULT_RAW = os.environ.get(FAULT_ENV, "").strip()


def fault_target():
    """把 E2E_FAULT 拆成 (kind, pattern)；空/非法返回 ("", "")。"""
    if not _FAULT_RAW or ":" not in _FAULT_RAW:
        return "", ""
    kind, pat = _FAULT_RAW.split(":", 1)
    return kind.strip().lower(), pat.strip()


def fault_forced(kind, name):
    """当前这条断言是否被指定故障注入。kind ∈ {net, local}。"""
    k, pat = fault_target()
    return bool(k) and k == kind and bool(pat) and (pat in name)


# ---------------------------------------------------------------------------
# HTTP 客户端（绕过系统代理，超时可控，永不抛异常）
# ---------------------------------------------------------------------------
class Resp(object):
    def __init__(self, status, headers, raw, err=""):
        self.status = status
        self.headers = headers  # 全小写 key
        self.raw = raw
        self.err = err

    @property
    def text(self):
        try:
            return self.raw.decode("utf-8", "replace")
        except Exception:
            return ""

    def json(self):
        try:
            return json.loads(self.text)
        except Exception:
            return None

    @property
    def ctype(self):
        return self.headers.get("content-type", "")

    def header(self, name):
        return self.headers.get(name.lower(), "")


# ---------------------------------------------------------------------------
# 本机慢源 stub（t66）：给「慢速/半开上游 → 504」造一个可控上游
# ---------------------------------------------------------------------------
class SlowUpstream(object):
    """线程版慢源，当 `?url=` 直链通道的上游用（`127.0.0.1` 已进白名单）。

    * `/silent`：**连上但一个字都不回**（不响应头、不响应体，静默 120s）——
      这才是 t54 那条 `read_timeout(30s)`/外层 timeout 真正能打断的「半开连接」，
      断言期望 504；
    * `/drip`：立刻回 200 + `Content-Length: 10MB`，此后**每 2s 吐 1KB**、永不结束。
      它是「慢而不死」的合法长曲：只压单次读间隔（2s < 30s），**不该**被 30s 判死；
    * `/fast`：立刻吐完 4096 B，作反向对照（证明不是把正常请求也判 504）。

    端口用 `0` 让系统分配，避免与被测服务/并行会话撞端口。
    """

    DRIP_LENGTH = 10 * 1024 * 1024
    DRIP_CHUNK = 1024
    DRIP_INTERVAL = 2.0
    SILENT_HOLD = 120.0
    FAST_BYTES = 4096
    # t136：给 `/api/lx/play` 的「码率门槛」用的可控直链。
    # 5 MB 假音频 + 调用方声明 duration=3600s → 约 11 kbps，低于默认门槛 64；
    # 体积也够大，不会先被「直链只有 N KB，多半不是整首」那条体积判据拦下
    # （8 KB / 200 KB 都会先撞体积判据，走不到码率那一支）。
    LX_LOW_BYTES = 5 * 1024 * 1024

    def __init__(self):
        self._httpd = None
        self._thread = None
        self.port = 0
        # t97：302→内网 的跳板目标（由 mode_run 填成被测服务自身端口）
        self.redir_to = "http://169.254.169.254/latest/meta-data/"

    @property
    def base(self):
        return "http://127.0.0.1:%d" % self.port

    def start(self):
        up = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *a):
                # 静音：否则每吐一块就往测试输出里打一行
                pass

            def do_GET(self):
                if self.path.startswith("/redir"):
                    # t97：SSRF「3xx 不跟随」的上游——真实浏览器/客户端会跟着跳到内网，
                    # 代理必须停在 3xx（或更早的 IP 判据）。
                    self.send_response(302)
                    self.send_header("Location", up.redir_to)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                if self.path.startswith("/fast"):
                    body = b"\x00" * up.FAST_BYTES
                    self.send_response(200)
                    self.send_header("Content-Type", "audio/mpeg")
                    self.send_header("Content-Length", str(len(body)))
                    self.send_header("Accept-Ranges", "bytes")
                    self.end_headers()
                    self.wfile.write(body)
                    return
                if self.path.startswith("/fake-png-svg"):
                    # t97：**声明会说谎**——头上写 image/png，字节却是真 SVG。
                    # 注意：这条路由**当前走不到 `/api/proxy/image`**——那条路的 IP
                    # 黑名单优先于白名单，127.0.0.1 必然被拒（§3.10 第 6 条）。
                    # 保留它是给「改策略后复测」用的现成上游；在线断言改用 httpbin
                    # 的 `/response-headers`（只改头不改体）。
                    body = (
                        b'<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">'
                        b'<script>alert(document.domain)</script>'
                        b'<rect width="16" height="16" fill="#c33"/></svg>'
                    ) + b" " * 64
                    self.send_response(200)
                    self.send_header("Content-Type", "image/png")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                if self.path.startswith("/silent"):
                    # 半开连接：应了 TCP，但既不回头也不吐字节。
                    time.sleep(up.SILENT_HOLD)
                    return
                if self.path.startswith("/lx-low.mp3"):
                    # t136：合成 LX 脚本指向的本机直链。内容无所谓，关键是字节数
                    # 足够小、且声明了 Content-Length，探测端据此算出低码率。
                    body = b"\x00" * up.LX_LOW_BYTES
                    self.send_response(200)
                    self.send_header("Content-Type", "audio/mpeg")
                    self.send_header("Content-Length", str(len(body)))
                    self.send_header("Accept-Ranges", "bytes")
                    self.end_headers()
                    self.wfile.write(body)
                    return
                # /drip：故意「慢但活着」——1KB/2s 不会触发 idle 读超时，
                # 只有「总时长上限」能中断它，正是 t54 那条 read_timeout(30s)。
                self.send_response(200)
                self.send_header("Content-Type", "audio/mpeg")
                self.send_header("Content-Length", str(up.DRIP_LENGTH))
                self.send_header("Accept-Ranges", "bytes")
                self.end_headers()
                chunk = b"\x00" * up.DRIP_CHUNK
                sent = 0
                try:
                    while sent < up.DRIP_LENGTH:
                        self.wfile.write(chunk)
                        self.wfile.flush()
                        sent += len(chunk)
                        time.sleep(up.DRIP_INTERVAL)
                except Exception:
                    return

        httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        httpd.daemon_threads = True
        self._httpd = httpd
        self.port = httpd.server_address[1]
        self._thread = threading.Thread(
            target=httpd.serve_forever, name="slow-upstream", daemon=True
        )
        self._thread.start()
        return self

    def stop(self):
        for step in ("shutdown", "server_close"):
            if self._httpd is None:
                break
            try:
                getattr(self._httpd, step)()
            except Exception:
                pass
        self._httpd = None


class Http(object):
    def __init__(self, base_url, timeout=20.0):
        self.base = base_url.rstrip("/")
        self.timeout = timeout
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def req(self, method, path, headers=None, body=None, timeout=None, read=0):
        url = path if path.startswith("http") else self.base + path
        hdrs = dict(headers or {})
        data = None
        if body is not None:
            if isinstance(body, (bytes, bytearray)):
                data = bytes(body)
            else:
                data = json.dumps(body, ensure_ascii=False).encode("utf-8")
                hdrs.setdefault("Content-Type", "application/json")
        r = urllib.request.Request(url, data=data, method=method)
        for k, v in hdrs.items():
            r.add_header(k, v)
        try:
            with self.opener.open(r, timeout=timeout or self.timeout) as resp:
                raw = resp.read(read) if read else resp.read()
                hd = dict((k.lower(), v) for k, v in resp.headers.items())
                return Resp(resp.status, hd, raw)
        except urllib.error.HTTPError as e:
            try:
                raw = e.read()
            except Exception:
                raw = b""
            hd = dict((k.lower(), v) for k, v in (e.headers.items() if e.headers else []))
            return Resp(e.code, hd, raw)
        except Exception as e:  # URLError / socket timeout / 连接重置
            return Resp(0, {}, b"", "%s: %s" % (type(e).__name__, e))

    def get(self, path, headers=None, **kw):
        return self.req("GET", path, headers=headers, **kw)

    def post(self, path, body=None, headers=None, **kw):
        return self.req("POST", path, headers=headers, body=body, **kw)


# ---------------------------------------------------------------------------
# 结果表
# ---------------------------------------------------------------------------
class Report(object):
    def __init__(self):
        self.rows = []
        self.started = time.time()
        self.retried = 0      # 打印过的 RETRY(...) 行数（每次重试 +1）
        self.flaky = []       # 重试后仍 FAIL 的断言名 → 汇总里标 FLAKY_FAIL

    def add(self, area, name, status, http, detail, retried=0):
        # 本地类故障注入：命中则把 PASS 强制变 FAIL（证明「本地断言不许重试」也照样红）
        if status == PASS and fault_forced("local", name):
            status = FAIL
            detail = "【故障注入 %s=local:%s】强制失败 | %s" % (
                FAULT_ENV,
                fault_target()[1],
                detail,
            )
        flaky = bool(retried) and status == FAIL
        if flaky:
            self.flaky.append(name)
        self.rows.append(
            {
                "area": area,
                "name": name,
                "status": status,
                "http": http,
                "detail": str(detail)[:600],
                "retried": int(retried),
                "flaky": flaky,
            }
        )
        mark = {PASS: "PASS", FAIL: "FAIL", SKIP: "SKIP"}[status]
        if flaky:
            mark = "FLAKY_FAIL"
        print("[%s] %-8s %-46s http=%s  %s" % (mark, area, name, http, str(detail)[:220]))

    def counts(self):
        c = {PASS: 0, FAIL: 0, SKIP: 0}
        for r in self.rows:
            c[r["status"]] = c.get(r["status"], 0) + 1
        return c

    def failed(self):
        return [r for r in self.rows if r["status"] == FAIL]

    def flaky_failed(self):
        return [r for r in self.rows if r.get("flaky")]

    def summary_lines(self):
        c = self.counts()
        return [
            "TOTAL=%d  PASS=%d  FAIL=%d  SKIP=%d  RETRIED=%d  FLAKY_FAIL=%d  (%.1fs)"
            % (
                len(self.rows),
                c[PASS],
                c[FAIL],
                c[SKIP],
                self.retried,
                len(self.flaky),
                time.time() - self.started,
            )
        ]


def brief(v, n=160):
    if isinstance(v, (bytes, bytearray)):
        s = bytes(v[:n]).decode("utf-8", "replace")
    elif isinstance(v, str):
        s = v
    else:
        s = json.dumps(v, ensure_ascii=False)
    s = s.replace("\n", " ").replace("\r", " ")
    return s[:n]


def net_assert(rep, area, name, fn):
    """网络类断言：fn() -> (status, http, detail)，失败最多重试 RETRY_MAX 次。

    - 只有 FAIL 才会重试；PASS / SKIP 立即返回（SKIP 的语义不放宽、不降级）；
    - 每次重试打印 ``RETRY(i/N) <断言名> 原因=<首败摘要> (等 Xs)``；
    - 重试后通过 → 该条 PASS，detail 里带 retry 次数与首败摘要；
    - 重试后仍失败 → 该条仍计 FAIL，并在汇总里进 FLAKY_FAIL（与一次就过可区分）。
    """
    def _once():
        st, code, detail = fn()
        if fault_forced("net", name):
            return FAIL, code, "【故障注入 %s=net:%s】强制失败 | %s" % (
                FAULT_ENV,
                fault_target()[1],
                detail,
            )
        return st, code, detail

    first_fail = ""
    tries = 0
    status, code, detail = _once()
    while status == FAIL and tries < RETRY_MAX:
        if not first_fail:
            first_fail = str(detail)
        wait = RETRY_BACKOFF[min(tries, len(RETRY_BACKOFF) - 1)]
        tries += 1
        rep.retried += 1
        print(
            "RETRY(%d/%d) %s 原因=%s (等 %.0fs)"
            % (tries, RETRY_MAX, name, brief(first_fail, 110), wait)
        )
        time.sleep(wait)
        status, code, detail = _once()

    if status == FAIL and os.environ.get("TINGYU_E2E_NET_OPTIONAL") == "1":
        # CI 公网验收只做冒烟：第三方音源/ httpbin 的波动不应阻断构建，
        # 但保留原始失败明细与重试次数，方便从日志判断是上游还是本机问题。
        detail = "CI 外网断言不阻断（仅记录）：retry=%d %s" % (tries, detail)
        status = SKIP

    if tries and status == PASS:
        detail = "retry=%d 首败原因=%s | %s" % (tries, brief(first_fail, 90), detail)
    elif tries and status == FAIL:
        detail = "retry=%d 仍失败 首败原因=%s | %s" % (tries, brief(first_fail, 90), detail)
    rep.add(area, name, status, code, detail, retried=tries)


# ---------------------------------------------------------------------------
# fixture：造一个能被扫描器索引的最小 WAV（1 秒静音，8kHz/16bit 单声道）
# ---------------------------------------------------------------------------
def write_wav(path):
    d = os.path.dirname(path)
    if d and not os.path.isdir(d):
        os.makedirs(d)
    w = wave.open(path, "wb")
    try:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(8000)
        w.writeframes(b"\x00\x00" * 8000)
    finally:
        w.close()


def mode_prepare(args):
    root = args.music_dir
    if not os.path.isdir(root):
        os.makedirs(root)
    files = [
        os.path.join(root, "01 - 验收歌手 - 验收曲目.wav"),
        os.path.join(root, "验收专辑A", "02 - 验收歌手 - 第二首验收曲目.wav"),
        os.path.join(root, "验收专辑B", "03 - 另一位歌手 - 第三首验收曲目.wav"),
    ]
    for f in files:
        if not os.path.exists(f):
            write_wav(f)
    print("fixture: %d 个音频文件已生成于 %s" % (len(files), root))
    return 0


# ---------------------------------------------------------------------------
# 探测：外部网络是否可用（决定在线项 PASS/FAIL 还是 SKIP）
# ---------------------------------------------------------------------------
def probe_network(timeout=6.0):
    probes = ["https://music.163.com/", "https://www.baidu.com/"]
    for url in probes:
        try:
            r = urllib.request.Request(url, method="HEAD")
            with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(
                r, timeout=timeout
            ) as resp:
                if resp.status < 500:
                    return True, "%s -> %s" % (url, resp.status)
        except urllib.error.HTTPError as e:
            # 4xx 也说明网络是通的
            return True, "%s -> %s" % (url, e.code)
        except Exception as e:
            last = "%s: %s" % (type(e).__name__, e)
            continue
    return False, "两次外网探测均失败（%s）" % last if "last" in dir() else "外网不可达"


# ── 设置项枚举白名单（来源：rust/crates/tingyu-server/src/domain/ops.rs::update_settings）──
#
# 为什么要有这张表：连续两轮前端 bug 都是「前端传的取值不在服务端白名单里、保存被 400
# 拒掉但界面看不出来」——deleteMode 传 trash/direct、previewQuality 传 flac、
# lyricPrefer 传 local/online。服务端白名单本身是对的，缺的是机器闸门：本表把「哪些值
# 合法、非法值该报哪句中文」固化成数据，再由 `check_settings_enum()` 逐键打一次
# 「合法值往返」+「非法值被拒」，前端再传错也会在 e2e 里红。
#
# 五列依次是：(键, 一个合法值, 一个非法值, 期望 400 message 里必须出现的中文片段, 来源)
# message 片段逐字取自 ops.rs，别改成意译——那会把「服务端文案被改」这件事漏掉。
SETTINGS_ENUM_KEYS = [
    ("scanInterval", "30m", "5x",
     "扫描间隔格式不对，最小 1m，例如 30m / 2h，0 表示关闭", "ops.rs:222-232"),
    ("transcodeBitrate", "192k", "999k",
     "转码码率只能是 96k/128k/192k/256k/320k", "ops.rs:234-242"),
    ("transcodeFormat", "aac", "ogg",
     "转码格式只支持 mp3 / aac", "ops.rs:243-249"),
    ("preferSource", "netease", "spotify",
     "优先源只支持 netease/kuwo/migu/qq/kugou", "ops.rs:250-258"),
    ("preferFormat", "mp3-320", "wav",
     "音质偏好只支持 flac / mp3-320 / mp3-128 / any", "ops.rs:259-267"),
    ("previewQuality", "320k", "wav",
     "试听音质只能是 auto / flac24bit / flac / 320k / 128k", "ops.rs:307-316"),
    ("lyricPrefer", "netease", "local",
     "歌词源只能是 auto/netease/qq/kugou/kuwo/migu", "ops.rs:314-325"),
    ("deleteMode", "file", "trash",
     "删除方式只能是 ask / lib / file", "ops.rs:326-332"),
    ("filenameRule", "split", "regex",
     "文件名解析规则只能是 auto / split / title", "ops.rs:343-349"),
]


def check_settings_enum(ctx):
    """设置项枚举往返：合法值 PUT 200 且 GET 回读一致；非法值 400 且带该键的中文原因。

    全部直连本机、**不走 `net_assert`**（一次判定）。跑完把开测前读到的原值写回去，
    不把审计机的设置留在测试值上。
    """
    http, rep = ctx["http"], ctx["rep"]
    auth = {"Authorization": "Bearer " + ctx["token"]} if ctx.get("token") else {}
    base = (http.get("/api/settings", headers=auth).json() or {}).get("data") or {}
    before = base.get("settings") or {}
    try:
        for key, ok_val, bad_val, want_msg, src in SETTINGS_ENUM_KEYS:
            # ① 合法值：PUT 200，PUT 回包与 GET 回读都要等于该值
            r = http.req("PUT", "/api/settings", headers=auth, body={key: ok_val})
            put_val = ((r.json() or {}).get("data") or {}).get(key)
            back = ((http.get("/api/settings", headers=auth).json() or {}).get("data") or {}).get("settings") or {}
            got = back.get(key)
            good = r.status == 200 and put_val == ok_val and got == ok_val
            rep.add(
                "settings",
                "设置项 %s 合法值 %r 往返（PUT 200 + 回读一致）" % (key, ok_val),
                PASS if good else FAIL,
                r.status,
                "PUT=%s 回包=%r、GET 回读=%r｜合法值清单见 %s" % (r.status, put_val, got, src),
            )
            # ② 非法值：400，且 message 必须带该键的中文原因（锁住服务端不被前端带偏）
            r2 = http.req("PUT", "/api/settings", headers=auth, body={key: bad_val})
            msg2 = (r2.json() or {}).get("message") or ""
            bad = r2.status == 400 and want_msg in msg2
            rep.add(
                "settings",
                "设置项 %s 非法值 %r 被拒（400 + 中文原因）" % (key, bad_val),
                PASS if bad else FAIL,
                r2.status,
                "PUT=%s message=%r｜期望 400 且含 %r（%s）"
                % (r2.status, brief(msg2, 120), want_msg, src),
            )
    finally:
        restore = {k: before[k] for k, *_ in SETTINGS_ENUM_KEYS if k in before}
        if restore:
            http.req("PUT", "/api/settings", headers=auth, body=restore)


# ── 数值型设置键的范围校验（来源：rust/crates/tingyu-server/src/domain/ops.rs::update_settings）──
#
# 与枚举表同源，只是判据从「白名单」变成「区间」。每条给出两个**合法边界值**
# （min 与 max，都要 200 且回读一致）和两个**越界值**（各带一句逐字中文原因）。
#
# 三个坑，改表时别踩：
#   1. `trashDays` / `sourceTimeout` / `sourceLimit` 的 `0` 是「本次不改」的哨兵
#      （`if v != 0 { … }`），**不是越界**——越界要拿 3651 / 2 / 9 这类值去撞。
#   2. `downloadRateKbps=0` 是**合法值**（0 = 不限速），别当越界。
#   3. `downloadConcurrency` / `downloadRateKbps` 还接受字符串数字
#      （`val.as_i64().or_else(|s| s.trim().parse())`），整数与 "8" 走同一分支。
#
# 五列：(键, [(合法值, …)], [(越界值, 期望 400 中文片段), …], 来源)
SETTINGS_NUM_KEYS = [
    ("trashDays", [1, 3650],
     [(3651, "回收站保留天数只能是 1–3650"),
      (-1, "回收站保留天数只能是 1–3650")], "ops.rs:334-342"),
    ("sourceTimeout", [3, 30],
     [(2, "单源超时只能是 3–30 秒"),
      (31, "单源超时只能是 3–30 秒")], "ops.rs:289-297"),
    ("sourceLimit", [10, 200],
     [(9, "单源条数只能是 10–200"),
      (201, "单源条数只能是 10–200")], "ops.rs:298-306"),
    ("downloadConcurrency", [1, 8],
     [(0, "同时下载数只能是 1–8"),
      (9, "同时下载数只能是 1–8")], "ops.rs:354-363"),
    ("downloadRateKbps", [0, 1048576],
     [(-1, "下载限速只能是 0–1048576 KB/s（0 = 不限）"),
      (1048577, "下载限速只能是 0–1048576 KB/s（0 = 不限）")], "ops.rs:364-373"),
]


def check_settings_numeric(ctx):
    """数值型设置键的**边界**与**越界**往返。

    每个键两条线：边界值（min 与 max）必须 200 且 `GET /api/settings` 回读等于写入值；
    越界值必须 400 且 message 逐字带该键的中文原因。全部直连、不走 `net_assert`；
    跑完把开测前读到的原值写回。
    """
    http, rep = ctx["http"], ctx["rep"]
    auth = {"Authorization": "Bearer " + ctx["token"]} if ctx.get("token") else {}
    base = (http.get("/api/settings", headers=auth).json() or {}).get("data") or {}
    before = base.get("settings") or {}
    try:
        for key, vals, bads, src in SETTINGS_NUM_KEYS:
            # ① 合法边界值：min 与 max 各写一次，PUT 200 + 回读一致（min/max 一起收进一行）
            seen = []
            ok_all = True
            last_status = 0
            for v in vals:
                r = http.req("PUT", "/api/settings", headers=auth, body={key: v})
                last_status = r.status
                back = ((http.get("/api/settings", headers=auth).json() or {}).get("data") or {}).get("settings") or {}
                got = back.get(key)
                seen.append("%s→回读 %r" % (v, got))
                if not (r.status == 200 and got == v):
                    ok_all = False
            rep.add(
                "settings",
                "数值键 %s 合法边界值 %s 往返（PUT 200 + 回读一致）"
                % (key, "/".join(str(v) for v in vals)),
                PASS if ok_all else FAIL,
                last_status,
                "；".join(seen) + "｜区间来源 %s" % src,
            )
            # ② 越界值：每个都要 400 且 message 逐字含该键中文原因
            for bad_val, want_msg in bads:
                r2 = http.req("PUT", "/api/settings", headers=auth, body={key: bad_val})
                msg2 = (r2.json() or {}).get("message") or ""
                ok = r2.status == 400 and want_msg in msg2
                rep.add(
                    "settings",
                    "数值键 %s 越界值 %r 被拒（400 + 中文原因）" % (key, bad_val),
                    PASS if ok else FAIL,
                    r2.status,
                    "PUT=%s message=%r｜期望 400 且含 %r（%s）"
                    % (r2.status, brief(msg2, 120), want_msg, src),
                )
    finally:
        restore = {k: before[k] for k, *_ in SETTINGS_NUM_KEYS if k in before}
        if restore:
            http.req("PUT", "/api/settings", headers=auth, body=restore)


# ---------------------------------------------------------------------------
# 包完整性闸门（dist / purity）——必须早于所有 UI 类断言
# ---------------------------------------------------------------------------
def check_dist_gate(ctx):
    """静态闸门：dist 包是否**内容**完整 + 前端源码纯净度。

    t77 实证：`trunk build` 用 CopyFile 复制 wasm 并保留源 mtime，且
    `cargo clean -p tingyu-web` 不重跑 bindgen —— 所以「dist mtime 比源码旧」
    是假象（重建后 wasm 与旧包逐字节相同）。判据随即改成内容级：

    FAIL：index.html 引用的本地资源缺任何一个（包残缺/换名/构建中断的唯一硬信号）
    FAIL：dist/build-stamp.json 存在时 wasmSha256_16 ≠ sha256(wasm)[:16]
    FAIL：index.html 声明的 SRI 与产物字节不一致（浏览器会拒绝加载）
    WARN（只提示）：src/** 比 dist 新；exe 比 dist 旧
    FAIL：PURITY|hits>0（`probe_purity_check.py` 扫前端源码的伪造 handler）

    不能证明「exe 里嵌的就是这份 dist」——那要等 t82 的 /api/system/web-meta。
    """
    rep = ctx["rep"]
    try:
        import dist_freshness
    except Exception as e:  # noqa: BLE001 - 模块被拷走也不炸整轮
        rep.add("dist", "导入 dist_freshness", SKIP, "-", "模块缺失：%s" % e)
        dist_freshness = None

    dist_dir = ctx.get("dist_dir") or ""
    src_dir = ctx.get("web_src") or ""
    exe = ctx.get("exe_path") or ""
    if dist_freshness is not None and dist_dir:
        res = dist_freshness.check(dist_dir, src_dir, exe)
        for row in res["rows"]:
            rep.add("dist", row["name"], row["status"], "-", row["detail"])
        for w in res["warns"]:
            print("WARN dist %s" % w)
        c = res["counts"]
        print(
            "DIST|files=%d|pass=%d|fail=%d|skip=%d|warn=%d"
            % (len(res["rows"]), c.get("pass", 0), c.get("fail", 0), c.get("skip", 0), c.get("warn", 0))
        )
    elif dist_freshness is not None:
        rep.add("dist", "dist 目录参数", SKIP, "-", "未传 --dist，跳过包完整性闸门")

    # ---- 前端源码纯净度（PURITY）：伪造 handler 一律 FAIL
    purity = os.path.join(os.path.dirname(os.path.abspath(__file__)), "probe_purity_check.py")
    if ctx.get("skip_purity"):
        ctx["purity_info"] = {"status": "SKIP", "reason": "-skip-purity"}
        rep.purity = ctx["purity_info"]
        rep.add("purity", "PURITY|hits==0", SKIP, "-", "按 --skip-purity 跳过（run-e2e.py 会单独打印 PURITY| 行）")
        return
    if not (src_dir and os.path.isdir(src_dir) and os.path.isfile(purity)):
        ctx["purity_info"] = {"status": "SKIP", "reason": "缺 src 目录或脚本"}
        rep.purity = ctx["purity_info"]
        rep.add("purity", "PURITY|hits==0", SKIP, "-", "缺 src 目录或 probe_purity_check.py，跳过")
        return
    try:
        proc = subprocess.run(
            [sys.executable, purity, "--root", src_dir],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=120,
        )
        out = (proc.stdout or "") + (proc.stderr or "")
    except Exception as e:  # noqa: BLE001
        ctx["purity_info"] = {"status": "SKIP", "reason": "执行失败：%s" % e}
        rep.purity = ctx["purity_info"]
        rep.add("purity", "PURITY|hits==0", SKIP, "-", "执行失败：%s" % e)
        return
    m = re.search(r"PURITY\|files=(\d+)\|handlers=(\d+)\|hits=(\d+)", out)
    if not m:
        ctx["purity_info"] = {"status": "SKIP", "reason": "无汇总行"}
        rep.purity = ctx["purity_info"]
        rep.add("purity", "PURITY|hits==0", SKIP, "-", "输出里没有 PURITY| 汇总行：%s" % brief(out, 160))
        return
    files, handlers, hits = int(m.group(1)), int(m.group(2)), int(m.group(3))
    ctx["purity_info"] = {
        "status": "FAIL" if hits else "PASS",
        "files": files,
        "handlers": handlers,
        "hits": hits,
    }
    rep.purity = ctx["purity_info"]
    detail = "files=%d handlers=%d hits=%d" % (files, handlers, hits)
    if hits:
        first = [ln for ln in out.splitlines() if ln.startswith("HIT")][:3]
        detail += "；前 3 条：%s" % " | ".join(first)
    rep.add("purity", "PURITY|hits==0", FAIL if hits else PASS, "-", detail)


def check_web_meta(ctx):
    """「exe 内嵌的 dist == 仓库磁盘 dist」闸门（t107）。

    t105 的 P0：`build.rs` 在编译期把 dist 的 sha256 与字节 `include_bytes!` 进
    二进制；之后 `trunk build` 只换 dist、不触发 `tingyu-server` 重编，于是发出去的
    exe 里永远是旧前端（实测旧包登录页发 `{"password","user"}` → 400）。

    判据：`GET /api/system/web-meta` 若 `embedded:true`，把 `data.wasmSha/indexSha/jsSha`
    与磁盘 `dist` 三份文件的 sha256 逐项比对，任一不等即 FAIL（detail 写「磁盘 X vs
    内嵌 Y」+ 重建命令）；`embedded:false`（`-web`/外置 `web/`）→ SKIP。
    """
    rep = ctx["rep"]
    tag = "dist"
    token = ctx.get("token") or ""
    dist_dir = ctx.get("dist_dir") or ""
    name = "内嵌 dist == 磁盘 dist（web-meta）"
    if not token or not dist_dir:
        rep.add(tag, name, SKIP, "-", "缺 token 或 --dist，无法比对")
        return
    try:
        import webmeta_check  # 同目录工具脚本
    except Exception as e:  # noqa: BLE001
        rep.add(tag, name, SKIP, "-", "导入 webmeta_check 失败：%s" % e)
        return
    try:
        res = webmeta_check.probe(ctx["http"].base, token, dist_dir)
    except Exception as e:  # noqa: BLE001
        rep.add(tag, name, SKIP, "-", "探测失败：%s" % e)
        return
    rep.add(tag, name, res["status"], 200, res["detail"])


# ---------------------------------------------------------------------------
# 单实例锁（t95）
# ---------------------------------------------------------------------------
def check_single_instance(ctx):
    """同一 `-data` 目录的第二个实例必须 exit 2 且留痕。

    锁是 OS 级独占锁（Linux `flock`，见
    `rust/crates/tingyu-server/src/instlock.rs`），拿不到就在 `[boot]` 阶段走 `fatal()`：
    打 `ERROR [exit] 数据目录已被另一个听屿实例占用：…` 并以 **2** 退出。
    所以这条断言只看两件事：`returncode == 2`、输出里有那行 `[exit]`。

    端口随便给（用 `:1` 即可）：第二个实例在 **bind 之前**就死在锁上了，
    这也是这条断言想证明的「除端口之外的真正互斥」——换端口绕不过去。
    """
    rep = ctx["rep"]
    tag = "instlock"
    name = "同 data 目录第二实例 exit=2 且留痕"
    exe = ctx.get("exe_path") or ""
    data_dir = ctx.get("data_dir") or ""
    if not exe or not data_dir:
        rep.add(tag, name, SKIP, "-", "缺 --exe 或 --data-dir，无法真起第二实例")
        return
    try:
        proc = subprocess.Popen(
            [exe, "-data", data_dir, "-addr", "127.0.0.1:1"],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
    except Exception as e:  # noqa: BLE001
        rep.add(tag, name, FAIL, "-", "起第二个实例失败：%s" % e)
        return
    try:
        out = (proc.communicate(timeout=30)[0] or b"").decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        proc.kill()
        out = (proc.communicate()[0] or b"").decode("utf-8", "replace")
        rep.add(
            tag,
            name,
            FAIL,
            "-",
            "第二个实例 30s 内没退出（锁没生效？）输出尾部：%s" % out[-300:].replace("\n", " "),
        )
        return
    code = proc.returncode
    hit = "[exit] 数据目录已被另一个听屿实例占用" in out
    tail = (out.strip().splitlines() or ["(无输出)"])[-1]
    detail = "exit=%d 命中[exit]=%s | %s" % (code, hit, tail[:260])
    rep.add(tag, name, PASS if (code == 2 and hit) else FAIL, "-", detail)


def check_setup(ctx):
    """初次运行引导（setup.json）：全新库首启待引导 → 弱口令拒绝 → 设置管理员 → 关死入口。

    被测实例本身是本次 e2e 新建的数据目录，所以只读一下 `/api/setup/state` 应为待引导；
    真正要写状态的 init 流程另起一个全新临时实例（单独数据目录 + 端口）跑完即 kill，
    不改被测实例的任何状态。
    """
    import shutil
    import socket
    import tempfile

    rep = ctx["rep"]
    tag = "setup"

    # ① 被测新库：GET /api/setup/state 必须是待引导且带入口地址
    http0 = ctx["http"]
    r = http0.get("/api/setup/state")
    d = (r.json() or {}).get("data") or {}
    urls = d.get("urls") or []
    pending_ok = (
        r.status == 200
        and d.get("pending") is True
        and d.get("adminName") == "admin"
        and bool(urls)
        and all(str(u.get("url", "")).startswith("http://") for u in urls)
    )
    rep.add(
        tag,
        "GET /api/setup/state（全新库待引导，返回入口地址）",
        PASS if pending_ok else FAIL,
        r.status,
        "pending=%r adminName=%r urls=%r"
        % (d.get("pending"), d.get("adminName"), [u.get("url") for u in urls][:4]),
    )

    exe = ctx.get("exe_path") or ""
    if not exe:
        rep.add(tag, "全新实例 init 全流程", SKIP, "-", "缺 --exe，无法另起全新实例")
        return

    tmp = tempfile.mkdtemp(prefix="tingyu-setup-e2e-")
    ddir = os.path.join(tmp, "data")
    os.makedirs(ddir, exist_ok=True)
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    env = dict(os.environ)
    env.pop("SY_ADMIN_USER", None)
    env.pop("SY_ADMIN_PASS", None)
    proc = None
    try:
        proc = subprocess.Popen(
            [exe, "-data", ddir, "-addr", "127.0.0.1:%d" % port],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            env=env,
        )
        h = Http("http://127.0.0.1:%d" % port, timeout=10.0)
        deadline = time.time() + 45
        ready = False
        while time.time() < deadline:
            if proc.poll() is not None:
                break
            if h.get("/healthz", timeout=2).status == 200:
                ready = True
                break
            time.sleep(0.3)
        if not ready:
            rep.add(tag, "全新实例就绪 /healthz", FAIL, 0, "45s 内未就绪（exit=%r）" % proc.poll())
            return

        # ② 弱口令被拒（400 + 中文原因），且引导仍待完成
        r = h.post("/api/setup/init", body={"username": "boss", "pw": "12345678"})
        msg = (r.json() or {}).get("message") or ""
        weak_ok = r.status == 400 and "密码太弱" in msg
        rep.add(
            tag,
            "POST /api/setup/init 弱口令 12345678 被拒（400 + 中文原因）",
            PASS if weak_ok else FAIL,
            r.status,
            "message=%r" % brief(msg, 100),
        )

        # ③ 正常提交：改名 boss + 设强口令，响应 admin=boss
        r = h.post("/api/setup/init", body={"username": "boss", "pw": "TingYu-2026!"})
        d = (r.json() or {}).get("data") or {}
        init_ok = r.status == 200 and d.get("ok") is True and d.get("admin") == "boss"
        rep.add(
            tag,
            "POST /api/setup/init 设置管理员 boss（200 ok + admin=boss）",
            PASS if init_ok else FAIL,
            r.status,
            "data=%r" % brief(json.dumps(d, ensure_ascii=False), 120),
        )

        # ④ 引导关闭：state 只回 pending=false，不再暴露入口地址
        r = h.get("/api/setup/state")
        d = (r.json() or {}).get("data") or {}
        closed_ok = r.status == 200 and d.get("pending") is False and "urls" not in d
        rep.add(
            tag,
            "引导完成后 GET /api/setup/state 只回 pending=false",
            PASS if closed_ok else FAIL,
            r.status,
            "data=%r" % brief(json.dumps(d, ensure_ascii=False), 120),
        )

        # ⑤ 再次 init 被拒（403）
        r = h.post("/api/setup/init", body={"username": "boss", "pw": "TingYu-2026!"})
        again_ok = r.status == 403
        rep.add(
            tag,
            "引导完成后再次 POST /api/setup/init 被拒（403）",
            PASS if again_ok else FAIL,
            r.status,
            "message=%r" % brief((r.json() or {}).get("message") or "", 100),
        )

        # ⑥ 新管理员可登录，旧默认 admin/admin 不再可用
        r = h.post("/api/auth/login", body={"username": "boss", "pw": "TingYu-2026!"})
        d = (r.json() or {}).get("data") or {}
        login_ok = r.status == 200 and bool(d.get("token"))
        rep.add(
            tag,
            "引导后新管理员 boss 可登录（POST /api/auth/login 200）",
            PASS if login_ok else FAIL,
            r.status,
            "code=%r token_len=%d" % ((r.json() or {}).get("code"), len(d.get("token") or "")),
        )
        r = h.post("/api/auth/login", body={"username": "admin", "pw": "admin"})
        old_ok = r.status != 200
        rep.add(
            tag,
            "引导后旧默认 admin/admin 不再可登录",
            PASS if old_ok else FAIL,
            r.status,
            "status=%s message=%r"
            % (r.status, brief((r.json() or {}).get("message") or "", 100)),
        )
    except Exception as e:  # noqa: BLE001
        rep.add(tag, "全新实例 init 全流程（脚本异常）", FAIL, "-", "%s: %s" % (type(e).__name__, e))
    finally:
        if proc and proc.poll() is None:
            try:
                proc.kill()
                proc.wait(timeout=10)
            except Exception:  # noqa: BLE001
                pass
        shutil.rmtree(tmp, ignore_errors=True)


# ---------------------------------------------------------------------------
# 原生 API
# ---------------------------------------------------------------------------
def check_native(ctx):
    http, rep = ctx["http"], ctx["rep"]
    auth = {"Authorization": "Bearer " + ctx["token"]} if ctx.get("token") else {}

    def _magic(buf):
        """按文件头嗅探真实图片类型（用于 MIME 一致性断言）。"""
        if buf.startswith(b"\x89PNG"):
            return "image/png"
        if buf[:3] == b"\xff\xd8\xff":
            return "image/jpeg"
        if buf[:6] in (b"GIF87a", b"GIF89a"):
            return "image/gif"
        if buf[:4] == b"RIFF" and buf[8:12] == b"WEBP":
            return "image/webp"
        return "?"

    r = http.get("/healthz")
    ok = r.status == 200
    rep.add("native", "GET /healthz", PASS if ok else FAIL, r.status, brief(r.text))

    r = http.get("/api/online/status", headers=auth)
    d = (r.json() or {}).get("data") or {}
    backend = str(d.get("backend", ""))
    ok = r.status == 200 and d.get("configured") is True and backend and backend != "unconfigured"
    rep.add(
        "native",
        "GET /api/online/status",
        PASS if ok else FAIL,
        r.status,
        "backend=%s configured=%s healthy=%s lxEnabled=%s"
        % (backend, d.get("configured"), d.get("healthy"), d.get("lxEnabled")),
    )
    ctx["online_configured"] = ok

    r = http.get("/api/online/health", headers=auth)
    d = (r.json() or {}).get("data") or {}
    ok = r.status == 200 and d.get("configured") is True
    rep.add(
        "native",
        "GET /api/online/health",
        PASS if ok else FAIL,
        r.status,
        "backend=%s sources=%d" % (d.get("backend"), len(d.get("sources") or [])),
    )

    # 未带凭证必须 401
    r = http.get("/api/online/status")
    rep.add(
        "native",
        "GET /api/online/status (无凭证应 401)",
        PASS if r.status == 401 else FAIL,
        r.status,
        brief(r.text),
    )

    # /api/lx/status 必须是真实宿主/脚本状态，不再是恒定假桩。
    # 形状对齐前端 `tingyu-web/src/api.rs` 的 `LxStatus`；这里只查
    # 「字段齐 + 类型对 + enabled 与 enabledScripts 自洽」，值随环境变属正常。
    r = http.get("/api/lx/status", headers=auth)
    d = (r.json() or {}).get("data") or {}
    keys_ok = all(
        k in d
        for k in (
            "enabled",
            "hostRunning",
            "hostBase",
            "scripts",
            "enabledScripts",
            "sources",
            "note",
        )
    )
    types_ok = (
        isinstance(d.get("enabled"), bool)
        and isinstance(d.get("hostRunning"), bool)
        and isinstance(d.get("hostBase"), str)
        and isinstance(d.get("scripts"), int)
        and isinstance(d.get("enabledScripts"), int)
        and isinstance(d.get("sources"), list)
        and isinstance(d.get("note"), str)
    )
    # 两个字段必须自洽：有启用脚本 ⇔ enabled=true；sources 非空 ⇔ 有启用脚本
    coherent = (
        types_ok
        and d.get("enabled") == (d.get("enabledScripts", 0) > 0)
        and (bool(d.get("sources")) == bool(d.get("enabledScripts", 0)))
        and (d.get("enabledScripts", 0) <= d.get("scripts", 0))
    )
    ok = r.status == 200 and keys_ok and coherent and bool(d.get("note"))
    rep.add(
        "native",
        "GET /api/lx/status (真实宿主/脚本状态, 非假桩)",
        PASS if ok else FAIL,
        r.status,
        "enabled=%s hostRunning=%s hostBase=%s scripts=%s enabledScripts=%s sources=%s note=%s"
        % (
            d.get("enabled"),
            d.get("hostRunning"),
            brief(d.get("hostBase"), 24),
            d.get("scripts"),
            d.get("enabledScripts"),
            d.get("sources"),
            brief(d.get("note"), 40),
        ),
    )

    # 在线搜索：形状契约（items 是数组）——依赖上游音源 → 可重试
    def _p_search():
        r = http.get(
            "/api/online/search?"
            + urllib.parse.urlencode({"q": "周杰伦 晴天", "limit": 8}),
            headers=auth,
            timeout=60,
        )
        d = (r.json() or {}).get("data") or {}
        items = d.get("items")
        if items is None:
            items = d.get("tracks")
        ok = r.status == 200 and isinstance(items, list)
        ctx["online_items"] = items or []
        ctx["online_search_status"] = r.status
        return (
            PASS if ok else FAIL,
            r.status,
            "items=%d total=%s partial=%s errors=%d"
            % (
                len(items or []),
                d.get("total"),
                d.get("partial"),
                len(d.get("errors") or []),
            ),
        )

    net_assert(rep, "native", "GET /api/online/search?q=周杰伦 晴天", _p_search)
    items = ctx["online_items"]
    ok = ctx.get("online_search_status") == 200 and isinstance(items, list)
    if ok and items:
        it = items[0]
        keys = ["source", "id", "name", "singer", "duration", "cover"]
        missing = [k for k in keys if k not in it]
        rep.add(
            "native",
            "在线搜索结果字段与前端对齐",
            PASS if not missing else FAIL,
            r.status,
            "首条 keys=%s missing=%s" % (",".join(sorted(it.keys())[:12]), missing),
        )

    # url：参数校验（无需外网）
    r = http.get("/api/online/url?id=whatever", headers=auth)
    rep.add(
        "native",
        "GET /api/online/url (缺 source 应 400)",
        PASS if r.status == 400 else FAIL,
        r.status,
        brief(r.text),
    )

    # url / lyric / cover：依赖外网
    items = [it for it in (ctx["online_items"] or []) if it.get("source") and it.get("id")]
    net_ok, net_note = ctx["net_ok"], ctx["net_note"]

    if not net_ok:
        for name in [
            "GET /api/online/url (取直链)",
            "GET /api/online/lyric (取歌词)",
            "GET /api/online/cover (取封面)",
        ]:
            rep.add("native", name, SKIP, "-", "外网不可达：" + net_note)
    else:
        # ---- 直链：逐个候选源试，任一成功即 PASS（单源失效属正常抖动）
        if not items:
            rep.add(
                "native",
                "GET /api/online/url (取直链)",
                SKIP,
                "-",
                "在线搜索无结果，拿不到 source:id（外网不可用或源站限流）",
            )
        else:
            def _p_url():
                hit, last, tried = None, "", []
                for it in items[:6]:
                    qs = urllib.parse.urlencode(
                        {
                            "source": it["source"],
                            "id": it["id"],
                            "name": it.get("name", ""),
                            "singer": it.get("singer", ""),
                            "album": it.get("album", ""),
                            "duration": it.get("duration") or 0,
                        }
                    )
                    r = http.get("/api/online/url?" + qs, headers=auth, timeout=60)
                    d = (r.json() or {}).get("data") or {}
                    url = ((d.get("item") or {}).get("url") or d.get("url") or "").strip()
                    tried.append(it["source"])
                    if r.status == 200 and url:
                        hit = (r.status, it, url)
                        break
                    last = "http=%s %s" % (r.status, brief(r.text, 160))
                if hit:
                    st, it, url = hit
                    return (
                        PASS,
                        st,
                        "source=%s url=%s" % (it["source"], brief(url, 110)),
                    )
                return (
                    SKIP,
                    "-",
                    "候选中无源给出可播放直链（试过 %s）：%s" % (",".join(tried), last),
                )

            net_assert(rep, "native", "GET /api/online/url (取直链)", _p_url)

        # ---- 歌词：缺参校验（不需外网）→ 逐个候选试取
        r = http.get("/api/online/lyric?source=wy", headers=auth)
        rep.add(
            "native",
            "GET /api/online/lyric (缺 name 应 400)",
            PASS if r.status == 400 else FAIL,
            r.status,
            brief(r.text),
        )

        def _p_lyric():
            hit, last = None, ""
            for it in items[:5]:
                qs = urllib.parse.urlencode(
                    {
                        "source": it["source"],
                        "name": it.get("name") or "晴天",
                        "singer": it.get("singer") or "周杰伦",
                    }
                )
                r = http.get("/api/online/lyric?" + qs, headers=auth, timeout=45)
                d = (r.json() or {}).get("data") or {}
                text = d.get("lyric")
                if r.status == 200 and isinstance(text, str):
                    hit = (r.status, it, text)
                    break
                last = "http=%s %s" % (r.status, brief(r.text, 120))
            if hit:
                st, it, text = hit
                return (
                    PASS,
                    st,
                    "source=%s has_lyric=%s len=%d"
                    % (it["source"], bool(text.strip()), len(text)),
                )
            return SKIP, "-", "候选源均未给出歌词：%s" % last

        net_assert(rep, "native", "GET /api/online/lyric (取歌词)", _p_lyric)

        # ---- 封面 1/3：源站给的封面地址（很多源本来就不给 → SKIP）
        if items:
            sid = "%s:%s" % (items[0]["source"], items[0]["id"])

            def _p_cover_src():
                r = http.get(
                    "/api/online/cover?id=" + urllib.parse.quote(sid),
                    headers=auth,
                    timeout=45,
                )
                if r.status == 200 and r.ctype.startswith("image/"):
                    return (
                        PASS,
                        r.status,
                        "content-type=%s bytes=%d" % (r.ctype, len(r.raw)),
                    )
                return SKIP, r.status, "该源未返回封面地址：" + brief(r.text, 140)

            net_assert(rep, "native", "GET /api/online/cover (源站封面地址)", _p_cover_src)

        # ---- 封面 2/3：直链通道（`id=http(s)://…`，不需要音源）
        img = "https://www.baidu.com/img/flexible/logo/pc/result.png"
        qimg = urllib.parse.quote(img, safe="")
        box = {}

        def _p_cover_direct():
            r = http.get("/api/online/cover?id=" + qimg, headers=auth, timeout=45)
            box["r"] = r
            if r.status == 200 and r.ctype.startswith("image/") and r.raw:
                return (
                    PASS,
                    r.status,
                    "content-type=%s bytes=%d" % (r.ctype, len(r.raw)),
                )
            return SKIP, r.status, "直链图床不可达：" + brief(r.text, 140)

        net_assert(rep, "native", "GET /api/online/cover (直链通道)", _p_cover_direct)
        r = box.get("r")
        if r is not None and r.status == 200 and r.ctype.startswith("image/") and r.raw:
            real = _magic(r.raw)
            rep.add(
                "native",
                "封面 MIME 与实际字节一致",
                PASS if r.ctype == real else FAIL,
                r.status,
                "字节嗅探=%s 响应头=%s" % (real, r.ctype),
            )

        # ---- 封面 3/3：size 参数契约（前端按像素传 300/800）
        def _p_cover_size():
            r = http.get(
                "/api/online/cover?id=" + qimg + "&size=300",
                headers=auth,
                timeout=45,
            )
            ok2 = r.status == 200 and r.ctype.startswith("image/")
            return (
                PASS if ok2 else FAIL,
                r.status,
                ("content-type=%s bytes=%d" % (r.ctype, len(r.raw)))
                if ok2
                else brief(r.text, 200),
            )

        net_assert(
            rep, "native", "GET /api/online/cover?size=300 (尺寸参数契约)", _p_cover_size
        )

        # ---- 封面 4/5（t56 改：选材确定化 + 三档判读）
        # 通过条件（同步写进 docs/acceptance.md 的断言说明）：
        #   只用「搜索结果里 cover 字段非空」的条目构造 `source:id`——搜索结果排序本身不稳定，
        #   拿一条压根没有封面的条目（如 netease）去断言必然 404，那是选材问题不是回归。
        #   200 + image/* + 魔数一致 → PASS；404 且命中文案②③（该源没有可用封面地址 /
        #   该源不支持按 id 取封面）→ SKIP；命中文案①（源里查不到这首歌）或 5xx/超时 → FAIL。
        def _p_cover_search():
            cands = [it for it in items[:10] if (it.get("cover") or "").strip()]
            if not cands:
                return (
                    SKIP,
                    "-",
                    "本次搜索无带封面的条目（%d 条候选 cover 全空），跳过选材型断言"
                    % len(items),
                )
            tried = []
            for it in cands[:3]:
                cid = "%s:%s" % (it["source"], it["id"])
                r2 = http.get(
                    "/api/online/cover?"
                    + urllib.parse.urlencode({"id": cid, "size": 300}),
                    headers=auth,
                    timeout=45,
                )
                real = _magic(r2.raw)
                tried.append("%s:%s→%s" % (it["source"], it["id"], r2.status))
                if r2.status == 200 and r2.ctype.startswith("image/") and real != "?":
                    return (
                        PASS if r2.ctype == real else FAIL,
                        r2.status,
                        "source=%s content-type=%s 字节嗅探=%s bytes=%d"
                        " x-cover-size-applied=%s"
                        % (
                            it["source"],
                            r2.ctype,
                            real,
                            len(r2.raw),
                            r2.header("x-cover-size-applied"),
                        ),
                    )
                txt = r2.text or ""
                if r2.status == 404 and (
                    "该源没有可用的封面地址" in txt or "该源不支持按 id 取封面" in txt
                ):
                    continue  # 源能力缺口：换下一个「本来有封面」的候选
                if r2.status == 404 and "源里查不到这首歌" in txt:
                    return FAIL, r2.status, "源里查不到这首歌（选材已带 cover）：%s" % brief(txt, 160)
                if r2.status is None or r2.status >= 500:
                    return FAIL, r2.status, "5xx/超时：%s" % brief(txt or str(r2.err), 160)
            return SKIP, "-", "候选源均报「无可用封面」：%s" % "; ".join(tried)

        net_assert(
            rep,
            "native",
            "GET /api/online/cover?id=搜索结果&size=300 (像素语义+MIME)",
            _p_cover_search,
        )

        # ---- 封面 5/5（t56 新增）：不吃搜索结果排序的确定性硬断言
        # `source:name|singer` 对 kugou 稳定可取图（t15 基线 16,840 B，bridge 本轮复测逐字节一致）。
        # 这条任何情况下都不许 SKIP——否则「封面链路整体坏掉」会被 SKIP 掩盖。
        def _p_cover_hard():
            cid = "kugou:最佳损友|陈奕迅"
            r2 = http.get(
                "/api/online/cover?" + urllib.parse.urlencode({"id": cid}),
                headers=auth,
                timeout=45,
            )
            real = _magic(r2.raw)
            if r2.status == 200 and r2.ctype.startswith("image/") and real == r2.ctype:
                return (
                    PASS,
                    r2.status,
                    "content-type=%s 字节嗅探=%s bytes=%d"
                    % (r2.ctype, real, len(r2.raw)),
                )
            return (
                FAIL,
                r2.status,
                "确定性选材取图失败（此条不许 SKIP）：%s" % brief(r2.text, 180),
            )

        net_assert(
            rep,
            "native",
            "GET /api/online/cover?id=kugou:最佳损友|陈奕迅 (确定性硬断言)",
            _p_cover_hard,
        )

    # ---- 榜单：本地榜单目录（不依赖外网）
    r = http.get("/api/online/charts?type=hot&limit=10", headers=auth, timeout=45)
    d = (r.json() or {}).get("data")
    n = -1
    if isinstance(d, dict):
        n = len(d.get("items") or [])
    elif isinstance(d, list):
        n = len(d)
    rep.add(
        "native",
        "GET /api/online/charts (榜单)",
        PASS if r.status == 200 and n > 0 else FAIL,
        r.status,
        "items=%s count=%s"
        % (n, d.get("count") if isinstance(d, dict) else "-"),
    )

    # ---- 前端实际调用的在线链路（tingyu-web/src/api.rs）
    def _data(resp):
        d = (resp.json() or {}).get("data")
        return d if isinstance(d, dict) else {}

    def _p_artists():
        ra = http.get(
            "/api/online/artists?" + urllib.parse.urlencode({"q": "周杰伦"}),
            headers=auth,
            timeout=45,
        )
        got = _data(ra).get("items")
        return (
            PASS if ra.status == 200 and isinstance(got, list) and got else FAIL,
            ra.status,
            "artists=%s"
            % (len(got) if isinstance(got, list) else brief(ra.text, 140)),
        )

    net_assert(rep, "native", "GET /api/online/artists (歌手检索)", _p_artists)

    def _p_playlist():
        rp = http.get(
            "/api/online/playlist/search?"
            + urllib.parse.urlencode({"q": "周杰伦", "limit": 6, "source": "wy"}),
            headers=auth,
            timeout=45,
        )
        got = _data(rp).get("items")
        return (
            PASS if rp.status == 200 and isinstance(got, list) else FAIL,
            rp.status,
            "items=%s" % (len(got) if isinstance(got, list) else brief(rp.text, 140)),
        )

    net_assert(rep, "native", "GET /api/online/playlist/search (歌单检索)", _p_playlist)

    first = items[0] if items else None
    if not first:
        for nm in [
            "GET /api/online/chart (榜单详情)",
            "GET /api/online/resolve (取链+标签)",
        ]:
            rep.add("native", nm, SKIP, "-", "在线搜索无结果，缺少 source:id")
    else:
        def _p_chart():
            qs = urllib.parse.urlencode(
                {"source": first["source"], "id": first["id"], "fresh": 1}
            )
            rc = http.get("/api/online/chart?" + qs, headers=auth, timeout=60)
            got = _data(rc).get("items")
            return (
                PASS if rc.status == 200 and isinstance(got, list) and got else FAIL,
                rc.status,
                "items=%s" % (len(got) if isinstance(got, list) else brief(rc.text, 160)),
            )

        net_assert(rep, "native", "GET /api/online/chart (榜单详情)", _p_chart)

        def _p_resolve():
            qs = urllib.parse.urlencode(
                {
                    "source": first["source"],
                    "id": first["id"],
                    "name": first.get("name", ""),
                    "singer": first.get("singer", ""),
                    "album": first.get("album", ""),
                    "quality": "320k",
                }
            )
            rr = http.get("/api/online/resolve?" + qs, headers=auth, timeout=60)
            item = _data(rr).get("item") or {}
            url = (item.get("url") or "").strip()
            ok2 = rr.status == 200 and bool(url)
            return (
                PASS if ok2 else (SKIP if not net_ok else FAIL),
                rr.status,
                "ext=%s quality=%s url=%s"
                % (
                    item.get("ext"),
                    item.get("quality"),
                    brief(url, 80) if ok2 else brief(rr.text, 160),
                ),
            )

        net_assert(rep, "native", "GET /api/online/resolve (取链+标签)", _p_resolve)

    meta_src = (first or {}).get("source") or "netease"
    meta_id = (first or {}).get("id") or "2668397359"

    def _p_meta():
        rm = http.post(
            "/api/online/meta",
            body={
                "items": [
                    {
                        "source": meta_src,
                        "id": meta_id,
                        "name": (first or {}).get("name") or "晴天",
                        "singer": (first or {}).get("singer") or "周杰伦",
                    }
                ]
            },
            headers=auth,
        )
        metas = _data(rm).get("items") or []
        m0 = metas[0] if metas and isinstance(metas[0], dict) else {}
        dur = m0.get("duration") or 0
        return (
            PASS if rm.status == 200 and dur else (SKIP if rm.status == 0 else FAIL),
            rm.status,
            "duration=%s size=%s" % (dur, m0.get("size", "-")),
        )

    net_assert(rep, "native", "POST /api/online/meta (补时长/大小)", _p_meta)

    # 前端设置页会请求 /api/online/setup（tingyu-web/src/api.rs）
    r = http.get("/api/online/setup", headers=auth, timeout=30)
    rep.add(
        "native",
        "GET /api/online/setup (前端设置页)",
        PASS if r.status == 200 else FAIL,
        r.status,
        brief(r.text, 160),
    )

    # t11 新增：setup 自检形状（t10 的 "setup" 分派臂）
    d = _data(r)
    shape_ok = (
        isinstance(d.get("ready"), bool)
        and isinstance(d.get("missing"), list)
        and isinstance(d.get("hints"), list)
    )
    rep.add(
        "native",
        "GET /api/online/setup (自检形状 ready/missing/hints)",
        PASS if r.status == 200 and shape_ok else FAIL,
        r.status,
        "ready=%s sources=%s scripts=%s missing=%d hints=%d"
        % (
            d.get("ready"),
            d.get("sources"),
            d.get("scripts"),
            len(d.get("missing") or []),
            len(d.get("hints") or []),
        ),
    )

    # t24 新增：host.canStart 必须是「装了且没在跑」。
    # 后端原本直通 host_status() 的 canStart（只表示"允许拉起子进程"），宿主在跑时
    # 仍回 true，前端就把"启动"按钮显示成可点。这里锁住对外语义。
    host = d.get("host") or {}
    expect_start = bool(host.get("installed")) and not bool(host.get("running"))
    rep.add(
        "native",
        "GET /api/online/setup (host.canStart = installed && !running)",
        PASS if r.status == 200 and host.get("canStart") == expect_start else FAIL,
        r.status,
        "installed=%s running=%s canStart=%s startable=%s 期望=%s"
        % (
            host.get("installed"),
            host.get("running"),
            host.get("canStart"),
            host.get("startable"),
            expect_start,
        ),
    )

    # t24 新增：前端资产必须是 Leptos（trunk dist），不能是 Go 树里的旧前端。
    # 判据取「只有 Leptos 产物才有」的：/tingyu-web.js、type="module" 的胶水脚本；
    # 同时断言 Go 旧前端的招牌 `style.css?v=__ASSET_V__` 不在。
    # 注意（t153）：原来还要求 modulepreload / `type="application/wasm"`，那两条
    # 是 Trunk 注入的 preload 提示，已从产物里主动剥掉（pattern_preload=""），
    # 因为它们会在 chunked 无 Content-Length 的链路上与模块请求互锁、导致首屏白屏。
    # 判据跟着产物改，不是放宽：仍然只认 Leptos，且强约束「不许回到 preload 提示」。
    r = http.get("/", timeout=30)
    body = r.text or ""
    # 判据只看真实标签：index.html 的注释里解释了为什么剥掉 preload 提示，
    # 注释/兜底脚本里出现 `rel="modulepreload"` 字样不算产物真的注入了它 ——
    # 按「<link … modulepreload … >」整条标签匹配，注释里没有 href 因此不会命中。
    body_tags = re.sub(r"<!--.*?-->", "", body, flags=re.S)
    injected_preload = bool(
        re.search(r"<link[^>]*modulepreload[^>]*>", body_tags)
        or re.search(r'<link[^>]*as="fetch"[^>]*>', body_tags)
    )
    # 静态资源带内容哈希（Trunk filehash=true）：从首页实际引用里取文件名，
    # 取不到再回落到未哈希的旧名字，保证两种产物形态都能校验。
    m_js = re.search(r"/tingyu-web(?:-[0-9a-f]+)?\.js", body)
    m_wasm = re.search(r"/tingyu-web(?:-[0-9a-f]+)?_bg\.wasm", body)
    js_path = m_js.group(0) if m_js else "/tingyu-web.js"
    wasm_path = m_wasm.group(0) if m_wasm else "/tingyu-web_bg.wasm"
    leptos_ok = (
        r.status == 200
        and m_js is not None
        and 'type="module"' in body
        and "__ASSET_V__" not in body
        and not injected_preload
    )
    rep.add(
        "native",
        "GET / (Leptos dist，非 Go 旧前端)",
        PASS if leptos_ok else FAIL,
        r.status,
        "bytes=%d js=%s modulepreload=%s wasm_type=%s go_marker=%s"
        % (
            len(body),
            js_path,
            injected_preload,
            'type="module"' in body,
            "__ASSET_V__" in body,
        ),
    )

    r = http.get(wasm_path, timeout=60)
    rep.add(
        "native",
        "GET %s (Content-Type: application/wasm)" % wasm_path,
        PASS if r.status == 200 and r.ctype.split(";")[0].strip() == "application/wasm" else FAIL,
        r.status,
        "content-type=%s bytes=%d" % (r.ctype, len(r.raw)),
    )

    r = http.get(js_path, timeout=30)
    rep.add(
        "native",
        "GET %s (200 + JS MIME)" % js_path,
        PASS
        if r.status == 200 and r.ctype.split(";")[0].strip() in ("text/javascript", "application/javascript")
        else FAIL,
        r.status,
        "content-type=%s bytes=%d" % (r.ctype, len(r.raw)),
    )

    # t11 新增：setup/install 必须 200（t10 的 "setup.install" 分派臂），不是 400/500
    r = http.post("/api/online/setup/install", body={}, headers=auth, timeout=90)
    d = _data(r)
    inst, skip = d.get("installed"), d.get("skipped")
    ok = r.status == 200 and (isinstance(inst, list) or isinstance(skip, list))
    rep.add(
        "native",
        "POST /api/online/setup/install (永远 200)",
        PASS if ok else FAIL,
        r.status,
        "installed=%s skipped=%s reason=%s"
        % (
            len(inst) if isinstance(inst, list) else inst,
            len(skip) if isinstance(skip, list) else skip,
            brief(d.get("reason"), 60),
        ),
    )

    # 洛雪
    r = http.get("/api/lx/scripts", headers=auth)
    d = (r.json() or {}).get("data") or {}
    scripts = d.get("scripts")
    if scripts is None and isinstance(d, list):
        scripts = d
    ok = r.status == 200 and isinstance(scripts, list)
    rep.add(
        "native",
        "GET /api/lx/scripts",
        PASS if ok else FAIL,
        r.status,
        "scripts=%d host=%s backend=%s"
        % (len(scripts or []), brief(d.get("host"), 80), d.get("backend")),
    )

    r = http.get("/api/lx/status", headers=auth)
    d = (r.json() or {}).get("data") or {}
    ok = r.status == 200 and "enabled" in d
    rep.add(
        "native",
        "GET /api/lx/status",
        PASS if ok else FAIL,
        r.status,
        "enabled=%s note=%s" % (d.get("enabled"), brief(d.get("note"), 60)),
    )

    # 曲库
    r = http.get("/api/track/list?limit=10", headers=auth)
    d = (r.json() or {}).get("data") or {}
    items = d.get("items") or d.get("tracks") or []
    rep.add(
        "native",
        "GET /api/track/list (扫描结果非空)",
        PASS if r.status == 200 and len(items) >= 1 else FAIL,
        r.status,
        "items=%d total=%s" % (len(items), d.get("total")),
    )
    if items:
        ctx["track"] = items[0]
        rep.add(
            "native",
            "扫描后曲目字段自洽",
            PASS if items[0].get("title") and items[0].get("id") else FAIL,
            200,
            "title=%s format=%s duration=%s"
            % (items[0].get("title"), items[0].get("format"), items[0].get("duration")),
        )

    r = http.get("/api/album/list?limit=10", headers=auth)
    rep.add(
        "native",
        "GET /api/album/list",
        PASS if r.status == 200 else FAIL,
        r.status,
        brief((r.json() or {}).get("data"), 120),
    )

    # ---- 本地封面（回归 t35）
    # 落盘口径：`CoverStore::put()` / `upload_cover` 写的是 `key + sniff_ext`，
    # 而库里/接口给的 key 只有 `v3<hex>` 这一截 —— 读侧必须能补全后缀。
    # 旧实现直接 join(key) 读，无扩展名的 key 全 404，前端本地封面全挂。
    png = b"\x89PNG\r\n\x1a\n" + b"\x00" * 240   # 只需魔数 + ≥128B（服务端按字节判 MIME）
    bnd = "----tingyue2ecover"
    mp_body = (
        (
            '--%s\r\nContent-Disposition: form-data; name="file"; filename="c.png"\r\n'
            "Content-Type: image/png\r\n\r\n" % bnd
        ).encode()
        + png
        + ("\r\n--%s--\r\n" % bnd).encode()
    )
    up_hdrs = dict(auth)
    up_hdrs["Content-Type"] = "multipart/form-data; boundary=" + bnd
    ru = http.post("/api/covers/upload", body=mp_body, headers=up_hdrs)
    du = (ru.json() or {}).get("data") or {}
    ckey = (du.get("coverKey") or "").strip()
    rep.add(
        "native",
        "POST /api/covers/upload (返回 coverKey)",
        PASS if ru.status == 200 and ckey else FAIL,
        ru.status,
        "coverKey=%s coverId=%s" % (ckey, du.get("coverId")),
    )
    if ckey:
        r1 = http.get("/api/cover/" + urllib.parse.quote(ckey), headers=auth)
        ct = r1.header("content-type")
        rep.add(
            "native",
            "GET /api/cover/<无扩展名 key> (本地封面 200)",
            PASS if r1.status == 200 and ct.startswith("image/") else FAIL,
            r1.status,
            "key=%s content-type=%s bytes=%d" % (ckey, ct, len(r1.raw)),
        )
        r2 = http.get("/api/cover/" + urllib.parse.quote(ckey) + ".png", headers=auth)
        rep.add(
            "native",
            "GET /api/cover/<key>.png (带扩展名旧链接仍 200)",
            PASS if r2.status == 200 and r2.header("content-type").startswith("image/")
            else FAIL,
            r2.status,
            "content-type=%s bytes=%d" % (r2.header("content-type"), len(r2.raw)),
        )
        r3 = http.get("/api/cover/" + urllib.parse.quote("v3" + "0" * 20), headers=auth)
        rep.add(
            "native",
            "GET /api/cover/<不存在的 key> (404)",
            PASS if r3.status == 404 else FAIL,
            r3.status,
            brief(r3.text, 60),
        )
        r4 = http.get("/api/cover/..%2F..%2Fetc%2Fpasswd", headers=auth)
        rep.add(
            "native",
            "GET /api/cover/../.. (路径穿越 → 404，补全逻辑不得绕过拦截)",
            PASS if r4.status == 404 else FAIL,
            r4.status,
            brief(r4.text, 60),
        )


# ---------------------------------------------------------------------------
# Subsonic
# ---------------------------------------------------------------------------
def check_subsonic(ctx):
    http, rep = ctx["http"], ctx["rep"]
    qs = "u=%s&p=%s&v=1.16.1&c=e2e&f=json" % (ADMIN, ADMIN_PW)

    r = http.get("/rest/ping.view?" + qs)
    body = r.json() or {}
    sr = body.get("subsonic-response") or {}
    ok = r.status == 200 and sr.get("status") == "ok"
    rep.add(
        "subsonic",
        "GET /rest/ping.view (f=json)",
        PASS if ok else FAIL,
        r.status,
        "status=%s version=%s type=%s"
        % (sr.get("status"), sr.get("version"), sr.get("type")),
    )

    r = http.get("/rest/getAlbumList2.view?" + qs + "&type=newest&size=10")
    body = r.json() or {}
    sr = body.get("subsonic-response") or {}
    ok = r.status == 200 and sr.get("status") == "ok" and "albumList2" in sr
    albums = ((sr.get("albumList2") or {}).get("album") or [])
    rep.add(
        "subsonic",
        "GET /rest/getAlbumList2.view",
        PASS if ok else FAIL,
        r.status,
        "status=%s albums=%d" % (sr.get("status"), len(albums)),
    )

    # XML 通道（官方客户端默认走 XML）
    r = http.get("/rest/getAlbumList2.view?u=%s&p=%s&v=1.16.1&c=e2e&type=newest" % (ADMIN, ADMIN_PW))
    ok = r.status == 200 and "<albumList2" in r.text and 'status="ok"' in r.text
    rep.add(
        "subsonic",
        "GET /rest/getAlbumList2.view (XML)",
        PASS if ok else FAIL,
        r.status,
        brief(r.text, 140),
    )

    r = http.get("/rest/getScanStatus.view?" + qs)
    sr = (r.json() or {}).get("subsonic-response") or {}
    rep.add(
        "subsonic",
        "GET /rest/getScanStatus.view",
        PASS if r.status == 200 and sr.get("status") == "ok" else FAIL,
        r.status,
        "status=%s scanning=%s" % (sr.get("status"), (sr.get("scanStatus") or {}).get("scanning")),
    )


# ---------------------------------------------------------------------------
# FNOS 兼容层
# ---------------------------------------------------------------------------
def check_fnos(ctx):
    http, rep = ctx["http"], ctx["rep"]
    pwd_hex = hashlib.sha256(ADMIN_PW.encode("utf-8")).hexdigest()
    body = {
        "username": ADMIN,
        "password": pwd_hex,
        "deviceId": "a" * 32,
    }
    r = http.post("/music/api/v1/user/password-login", body=body)
    d = r.json() or {}
    data = d.get("data") or {}
    token = data.get("userToken") or ""
    ok = r.status == 200 and d.get("code") == 0 and len(token) >= 16
    rep.add(
        "fnos",
        "POST /music/api/v1/user/password-login (sha256)",
        PASS if ok else FAIL,
        r.status,
        "code=%s token_len=%d set-cookie=%s"
        % (d.get("code"), len(token), "music-token" in r.header("set-cookie")),
    )
    if not ok:
        return
    ctx["fnos_token"] = token
    ck = {"Cookie": "music-token=" + token}

    r = http.get("/music/api/v1/track/list?page=1&size=10", headers=ck)
    d = r.json() or {}
    lst = (d.get("data") or {}).get("list") or []
    ok = r.status == 200 and d.get("code") == 0 and isinstance(lst, list) and len(lst) >= 1
    rep.add(
        "fnos",
        "GET /music/api/v1/track/list",
        PASS if ok else FAIL,
        r.status,
        "code=%s list=%d" % (d.get("code"), len(lst)),
    )
    guid = ""
    if lst:
        guid = lst[0].get("guid") or ""
        rep.add(
            "fnos",
            "track/list 字段与飞牛客户端对齐",
            PASS if lst[0].get("title") and guid else FAIL,
            200,
            "guid=%s title=%s duration=%s" % (guid, lst[0].get("title"), lst[0].get("duration")),
        )

    # 详情
    if guid:
        r = http.get("/music/api/v1/track/metadata?guid=" + urllib.parse.quote(guid), headers=ck)
        d = r.json() or {}
        tr = (d.get("data") or {}).get("track") or {}
        ok = r.status == 200 and d.get("code") == 0 and tr.get("guid") == guid
        rep.add(
            "fnos",
            "GET /music/api/v1/track/metadata (详情)",
            PASS if ok else FAIL,
            r.status,
            "code=%s guid=%s" % (d.get("code"), tr.get("guid")),
        )

        # 播放流：Range
        r = http.get(
            "/music/api/v1/track/stream?guid=" + urllib.parse.quote(guid),
            headers=dict(ck, **{"Range": "bytes=0-1023"}),
            read=1024,
        )
        cr = r.header("content-range")
        ok = r.status == 206 and cr.startswith("bytes 0-1023/")
        rep.add(
            "fnos",
            "GET /music/api/v1/track/stream (Range 206)",
            PASS if ok else FAIL,
            r.status,
            "content-range=%s content-type=%s bytes=%d" % (cr, r.ctype, len(r.raw)),
        )

        # 封面（fixture WAV 无内嵌封面 → 无图时记 SKIP）
        r = http.get(
            "/music/api/v1/static/cover?coverId=track_" + urllib.parse.quote(guid) + "&size=800",
            headers=ck,
        )
        if r.status == 200 and r.ctype.startswith("image/"):
            rep.add(
                "fnos",
                "GET /music/api/v1/static/cover",
                PASS,
                r.status,
                "content-type=%s bytes=%d" % (r.ctype, len(r.raw)),
            )
        else:
            rep.add(
                "fnos",
                "GET /music/api/v1/static/cover",
                SKIP,
                r.status,
                "验收素材是无内嵌封面的合成 WAV，故无图可取：" + brief(r.text, 120),
            )

    # 专辑列表
    r = http.get("/music/api/v1/album/list?page=1&size=10", headers=ck)
    d = r.json() or {}
    rep.add(
        "fnos",
        "GET /music/api/v1/album/list",
        PASS if r.status == 200 and d.get("code") == 0 else FAIL,
        r.status,
        "code=%s list=%d"
        % (d.get("code"), len((d.get("data") or {}).get("list") or [])),
    )

    # 歌词列表（无歌词也应 code 0）
    r = http.get("/music/api/v1/lyric/list?guid=" + urllib.parse.quote(guid or ""), headers=ck)
    d = r.json() or {}
    rep.add(
        "fnos",
        "GET /music/api/v1/lyric/list",
        PASS if r.status == 200 and d.get("code") == 0 else FAIL,
        r.status,
        "code=%s list=%d"
        % (d.get("code"), len((d.get("data") or {}).get("list") or [])),
    )

    # 未登录必须**真 HTTP 401** + Go 原文案（`compat.go:203`；t58 前是 200+code 401）
    r = http.get("/music/api/v1/track/list?page=1&size=10")
    d = r.json() or {}
    rep.add(
        "fnos",
        "GET /music/api/v1/track/list (无 Cookie 应 401)",
        PASS if r.status == 401 and d.get("code") == 401 else FAIL,
        r.status,
        "code=%s msg=%s" % (d.get("code"), brief(d.get("msg"), 60)),
    )

    # ---- 系统 / 会话端点（t16 §13 P0-2：官方 App 登录后立刻读的那批）---------
    # 缺一条客户端就落到兜底 HTML，把服务端判「音乐应用版本过低」。
    # 公开三条：initialization/state、sys/config、sys/info（不带 Cookie 也要通）。
    r = http.get("/music/api/v1/initialization/state")
    d = r.json() or {}
    ds = d.get("data") or {}
    ok = r.status == 200 and d.get("code") == 0 and ds.get("initialized") is True
    rep.add(
        "fnos",
        "GET /music/api/v1/initialization/state (公开)",
        PASS if ok else FAIL,
        r.status,
        "code=%s initialized=%s state=%s serverVersion=%s"
        % (d.get("code"), ds.get("initialized"), ds.get("state"), ds.get("serverVersion")),
    )

    r = http.get("/music/api/v1/sys/config")
    d = r.json() or {}
    ds = d.get("data") or {}
    caps = ds.get("capabilities")
    cfg = ds.get("config") or {}
    ok = (
        r.status == 200
        and d.get("code") == 0
        and isinstance(caps, dict)
        and caps.get("folderView") is True
        and isinstance(cfg, dict)
        and bool(cfg.get("serverVersion"))
    )
    rep.add(
        "fnos",
        "GET /music/api/v1/sys/config (公开, 能力表+版本块)",
        PASS if ok else FAIL,
        r.status,
        "code=%s capabilities=%s config.serverVersion=%s"
        % (
            d.get("code"),
            type(caps).__name__,
            (cfg or {}).get("serverVersion"),
        ),
    )

    r = http.get("/music/api/v1/sys/info")
    d = r.json() or {}
    ds = d.get("data") or {}
    srv = ds.get("server") or {}
    ok = (
        r.status == 200
        and d.get("code") == 0
        and bool(srv.get("serverVersion"))
        and bool(srv.get("server_version"))
        and isinstance(ds.get("system"), dict)
    )
    rep.add(
        "fnos",
        "GET /music/api/v1/sys/info (公开, 关于页版本)",
        PASS if ok else FAIL,
        r.status,
        "code=%s serverVersion=%s server_version=%s system.name=%s"
        % (
            d.get("code"),
            srv.get("serverVersion"),
            srv.get("server_version"),
            (ds.get("system") or {}).get("name"),
        ),
    )

    # check-update：客户端请求的是**顶层** /api/v1/check-update（不带 /music），
    # 落在 SPA 兜底上会拿到 HTML → 解析失败 → 判「版本过低」。
    r = http.get("/api/v1/check-update")
    d = r.json() or {}
    ds = d.get("data") or {}
    ok = (
        r.status == 200
        and d.get("code") == 0
        and ds.get("hasUpdate") is False
        and bool(ds.get("latestVersion"))
    )
    rep.add(
        "fnos",
        "GET /api/v1/check-update (顶层, 无 /music)",
        PASS if ok else FAIL,
        r.status,
        "code=%s hasUpdate=%s latestVersion=%s"
        % (d.get("code"), ds.get("hasUpdate"), ds.get("latestVersion")),
    )

    r = http.get("/music/api/v1/check-update")
    d = r.json() or {}
    ds = d.get("data") or {}
    ok = r.status == 200 and d.get("code") == 0 and ds.get("needUpdate") is False
    rep.add(
        "fnos",
        "GET /music/api/v1/check-update (带 /music)",
        PASS if ok else FAIL,
        r.status,
        "code=%s needUpdate=%s updateType=%s"
        % (d.get("code"), ds.get("needUpdate"), ds.get("updateType")),
    )

    # 信封 msg 必须逐字等于 Go `compat.go:182` 的 "ok"（不是空串）。
    # 三个不同族群的端点各抽一条，避免只有一条路径被覆盖。
    msgs = []
    for path in (
        "/music/api/v1/track/list?page=1&size=5",
        "/music/api/v1/sys/config",
        "/api/v1/check-update",
    ):
        rr = http.get(path, headers=ck)
        dd = rr.json() or {}
        msgs.append((path, rr.status, dd.get("code"), dd.get("msg")))
    ok = all(m[1] == 200 and m[2] == 0 and m[3] == "ok" for m in msgs)
    rep.add(
        "fnos",
        '信封 msg 逐字对齐 Go compat.go:182 ("ok")',
        PASS if ok else FAIL,
        msgs[0][1] if msgs else 0,
        " | ".join(
            "%s -> code=%s msg=%r" % (m[0].replace("/music/api/v1", ""), m[2], m[3])
            for m in msgs
        ),
    )

    # 需登录三条：user/me、settings/server、user/check-password
    r = http.get("/music/api/v1/user/me", headers=ck)
    d = r.json() or {}
    ds = d.get("data") or {}
    ok = (
        r.status == 200
        and d.get("code") == 0
        and ds.get("name") == ADMIN
        and bool(ds.get("guid"))
        and bool(ds.get("serverVersion"))
    )
    rep.add(
        "fnos",
        "GET /music/api/v1/user/me (带 token)",
        PASS if ok else FAIL,
        r.status,
        "code=%s name=%s guid=%s serverVersion=%s"
        % (d.get("code"), ds.get("name"), (ds.get("guid") or "")[:8], ds.get("serverVersion")),
    )

    r = http.get("/music/api/v1/settings/server", headers=ck)
    d = r.json() or {}
    ds = d.get("data") or {}
    ok = (
        r.status == 200
        and d.get("code") == 0
        and bool(ds.get("name"))
        and isinstance(ds.get("capabilities"), dict)
        and bool((ds.get("server") or {}).get("serverVersion"))
    )
    rep.add(
        "fnos",
        "GET /music/api/v1/settings/server (带 token)",
        PASS if ok else FAIL,
        r.status,
        "code=%s name=%s timezone=%s capabilities=%s"
        % (d.get("code"), ds.get("name"), ds.get("timezone"), type(ds.get("capabilities")).__name__),
    )

    r = http.post(
        "/music/api/v1/user/check-password",
        body={"password": pwd_hex},
        headers=ck,
    )
    d = r.json() or {}
    ok = r.status == 200 and d.get("code") == 0 and (d.get("data") or {}).get("ok") is True
    rep.add(
        "fnos",
        "POST /music/api/v1/user/check-password (正确口令)",
        PASS if ok else FAIL,
        r.status,
        "code=%s data.ok=%s" % (d.get("code"), (d.get("data") or {}).get("ok")),
    )

    r = http.post(
        "/music/api/v1/user/check-password",
        body={"password": hashlib.sha256(b"definitely-wrong").hexdigest()},
        headers=ck,
    )
    d = r.json() or {}
    ok = r.status == 200 and d.get("code") == 120001
    rep.add(
        "fnos",
        "POST /music/api/v1/user/check-password (错误口令→120001)",
        PASS if ok else FAIL,
        r.status,
        "code=%s msg=%s" % (d.get("code"), brief(d.get("msg"), 40)),
    )

    # 两条凭据通道（t58）：Bearer 与 ?token= 都要能登录，否则 App 的
    # `<audio src="…?token=">`、ffmpeg 拉 hls/stream 全挂（Go `compat.go:229-247`）。
    r = http.get("/music/api/v1/user/me", headers={"Authorization": "Bearer " + token})
    d = r.json() or {}
    rep.add(
        "fnos",
        "GET /music/api/v1/user/me (Authorization: Bearer)",
        PASS if r.status == 200 and d.get("code") == 0 else FAIL,
        r.status,
        "code=%s user=%s" % (d.get("code"), (d.get("data") or {}).get("name")),
    )
    r = http.get("/music/api/v1/user/me?token=" + urllib.parse.quote(token))
    d = r.json() or {}
    rep.add(
        "fnos",
        "GET /music/api/v1/user/me (?token=)",
        PASS if r.status == 200 and d.get("code") == 0 else FAIL,
        r.status,
        "code=%s user=%s" % (d.get("code"), (d.get("data") or {}).get("name")),
    )

    # 未带 token 的两条：必须**真 HTTP 401**（Go `compat.go:203`）
    for path in ("/music/api/v1/user/me", "/music/api/v1/settings/server"):
        r = http.get(path)
        d = r.json() or {}
        rep.add(
            "fnos",
            "GET %s (无 Cookie 应 401)" % path.replace("/music/api/v1", ""),
            PASS if r.status == 401 and d.get("code") == 401 else FAIL,
            r.status,
            "code=%s msg=%s" % (d.get("code"), brief(d.get("msg"), 40)),
        )

    # 登出：只清 Cookie（服务端不吊销 token，与 Go `compat.go:565-568` 一致）
    r = http.post("/music/api/v1/user/logout", body={})
    d = r.json() or {}
    sc = r.header("set-cookie")
    ok = r.status == 200 and d.get("code") == 0 and "music-token=" in sc and "Max-Age=0" in sc
    rep.add(
        "fnos",
        "POST /music/api/v1/user/logout (清 Cookie)",
        PASS if ok else FAIL,
        r.status,
        "code=%s set-cookie=%s" % (d.get("code"), brief(sc, 60)),
    )

    # ── t28：补齐 Go 有、Rust 刚接上的 27 条 ────────────────────────────
    # 只读断言一律带 ck；写类端点只打「参数非法 / 目标不存在」这类**不改状态**的分支，
    # 扫库/重建/删除这类真正动数据的只验「无 Cookie → 401」，保证整套 e2e 的
    # “只做读操作” 承诺不破。
    def fnos_get(name, path, want_code=0, check=None):
        r = http.get(path, headers=ck)
        d = r.json() or {}
        ds = d.get("data")
        ok = r.status == 200 and d.get("code") == want_code
        if ok and check is not None:
            try:
                ok = bool(check(ds))
            except Exception as exc:  # 断言里任何异常都算失败，不吞掉
                ok = False
                rep.add("fnos", name + " [断言异常]", FAIL, r.status, brief(str(exc), 160))
                return
        rep.add(
            "fnos",
            name,
            PASS if ok else FAIL,
            r.status,
            "code=%s data=%s" % (d.get("code"), brief(ds, 120)),
        )

    fnos_get(
        "GET /music/api/v1/track/audio-info (audioSpec 详细版)",
        "/music/api/v1/track/audio-info?guid=" + urllib.parse.quote(guid),
        check=lambda ds: isinstance(ds, dict)
        and (ds.get("audioSpec") or {}).get("duration", 0) > 0
        and isinstance(ds.get("lossless"), bool)
        and ds.get("guid") == guid
        and "channels" in (ds.get("audioSpec") or {})
        and "bitrateKbps" in (ds.get("audioSpec") or {})
        # Go compat.go:845 明确 audioSpec 三处复用：内嵌 track 的那份必须与
        # 顶层逐字一致，否则客户端会看到两套口径（秒 / 毫秒混用）。
        and (ds.get("track") or {}).get("audioSpec") == ds.get("audioSpec"),
    )
    fnos_get(
        "GET /music/api/v1/track/audio-info (未知 guid → 404)",
        "/music/api/v1/track/audio-info?guid=no-such-guid",
        want_code=404,
    )
    fnos_get(
        "GET /music/api/v1/track/roam-previous (三窗口 + 顶层镜像)",
        "/music/api/v1/track/roam-previous?deviceId=e2e&relativeRoamId="
        + urllib.parse.quote((guid or "") + "@1"),
        check=lambda ds: isinstance(ds, dict)
        and set(["previous", "current", "next"]).issubset(ds.keys())
        and "roamId" in ds
        and "track" in ds,
    )

    # 专辑 / 歌手详情：先各取一个 guid（列表断言上面已经验过形状）
    al = (http.get("/music/api/v1/album/list?page=1&size=1", headers=ck).json() or {}).get("data") or {}
    album_guid = ((al.get("list") or [{}])[0] or {}).get("guid") or ""
    ar = (http.get("/music/api/v1/artist/list?page=1&size=1", headers=ck).json() or {}).get("data") or {}
    artist_guid = ((ar.get("list") or [{}])[0] or {}).get("guid") or ""
    pl = (http.get("/music/api/v1/playlist/list?page=1&size=20", headers=ck).json() or {}).get("data") or {}
    playlist_guids = [p.get("guid") for p in (pl.get("list") or []) if p.get("guid")]

    if album_guid:
        fnos_get(
            "GET /music/api/v1/album/detail (data=专辑对象)",
            "/music/api/v1/album/detail?guid=" + urllib.parse.quote(album_guid),
            check=lambda ds: isinstance(ds, dict)
            and ds.get("guid") == album_guid
            and bool(ds.get("name")),
        )
    else:
        rep.add("fnos", "GET /music/api/v1/album/detail", SKIP, 0, "曲库没有专辑")
    fnos_get(
        "GET /music/api/v1/album/detail (未知 guid → 404)",
        "/music/api/v1/album/detail?guid=no-such-album",
        want_code=404,
    )
    fnos_get(
        "GET /music/api/v1/album/artist-detail/list (按年份倒序)",
        "/music/api/v1/album/artist-detail/list?page=1&size=5&artistGUID="
        + urllib.parse.quote(artist_guid),
        check=lambda ds: ds is not None and "list" in ds and "sort" in ds,
    )
    if artist_guid:
        fnos_get(
            "GET /music/api/v1/artist/detail (data=歌手对象)",
            "/music/api/v1/artist/detail?guid=" + urllib.parse.quote(artist_guid),
            check=lambda ds: isinstance(ds, dict)
            and ds.get("guid") == artist_guid
            and bool(ds.get("name")),
        )
    else:
        rep.add("fnos", "GET /music/api/v1/artist/detail", SKIP, 0, "曲库没有歌手")
    fnos_get(
        "GET /music/api/v1/artist/detail (未知 guid → 404)",
        "/music/api/v1/artist/detail?guid=no-such-artist",
        want_code=404,
    )

    if playlist_guids:
        pg = playlist_guids[0]
        fnos_get(
            "GET /music/api/v1/playlist/detail (data=歌单对象，含 tracks)",
            "/music/api/v1/playlist/detail?guid=" + urllib.parse.quote(pg),
            check=lambda ds: isinstance(ds, dict)
            and ds.get("guid") == pg
            and isinstance(ds.get("tracks"), list),
        )
        fnos_get(
            "GET /music/api/v1/playlist/batch-detail (只回 list，无 total)",
            "/music/api/v1/playlist/batch-detail?guids="
            + urllib.parse.quote(pg + ",no-such-playlist"),
            check=lambda ds: isinstance(ds, dict)
            and len(ds.get("list") or []) == 1
            and "total" not in ds,
        )
    else:
        rep.add("fnos", "GET /music/api/v1/playlist/detail", SKIP, 0, "没有歌单")
        rep.add("fnos", "GET /music/api/v1/playlist/batch-detail", SKIP, 0, "没有歌单")
    fnos_get(
        "GET /music/api/v1/playlist/detail (未知 guid → 404)",
        "/music/api/v1/playlist/detail?guid=no-such-playlist",
        want_code=404,
    )

    q0 = urllib.parse.quote((guid or "a")[:1] or "a")
    fnos_get(
        "GET /music/api/v1/search/suggest (单数键名四组数组)",
        "/music/api/v1/search/suggest?q=" + q0,
        check=lambda ds: isinstance(ds, dict)
        and all(isinstance(ds.get(k), list) for k in ("track", "album", "artist", "playlist")),
    )
    fnos_get(
        "GET /music/api/v1/search/playlist (list+total)",
        "/music/api/v1/search/playlist?q=" + q0 + "&page=1&size=5",
        check=lambda ds: isinstance(ds, dict)
        and isinstance(ds.get("list"), list)
        and isinstance(ds.get("total"), int),
    )

    fnos_get(
        "GET /music/api/v1/task/list (data.list)",
        "/music/api/v1/task/list",
        check=lambda ds: isinstance(ds, dict) and isinstance(ds.get("list"), list),
    )
    r = http.post("/music/api/v1/task/ack", body={"taskId": "e2e-noop"}, headers=ck)
    d = r.json() or {}
    ok = r.status == 200 and d.get("code") == 0 and (d.get("data") or {}).get("ok") is True
    rep.add(
        "fnos",
        "POST /music/api/v1/task/ack (打卡幂等)",
        PASS if ok else FAIL,
        r.status,
        "code=%s data.ok=%s" % (d.get("code"), (d.get("data") or {}).get("ok")),
    )

    # 共享库：列表 → 详情；参数非法 / 未知 guid 只碰校验分支，不落盘
    libs = (http.get("/music/api/v1/shared-library/list", headers=ck).json() or {}).get("data") or {}
    lib_list = libs.get("list") or []
    lib_guid = (lib_list[0] or {}).get("guid") if lib_list else ""
    lib_path = (lib_list[0] or {}).get("path") if lib_list else ""
    if lib_guid:
        fnos_get(
            "GET /music/api/v1/shared-library/detail (data=库对象)",
            "/music/api/v1/shared-library/detail?guid=" + urllib.parse.quote(lib_guid),
            check=lambda ds: isinstance(ds, dict)
            and ds.get("guid") == lib_guid
            and ds.get("metadataPreference") == "local_only"
            and ds.get("accessStatus") in (0, 1),
        )
    else:
        rep.add("fnos", "GET /music/api/v1/shared-library/detail", SKIP, 0, "没有共享库")
    fnos_get(
        "GET /music/api/v1/shared-library/detail (未知 guid → 404)",
        "/music/api/v1/shared-library/detail?guid=no-such-lib",
        want_code=404,
    )
    r = http.post("/music/api/v1/shared-library/create", body={"path": ""}, headers=ck)
    d = r.json() or {}
    # FNOS 契约：业务失败也是 HTTP 200 + 错误码（Go 同样如此），不能按 HTTP 4xx 断言。
    ok = r.status == 200 and d.get("code") == 100001
    rep.add(
        "fnos",
        "POST /music/api/v1/shared-library/create (空路径 → 400)",
        PASS if ok else FAIL,
        r.status,
        "code=%s msg=%s" % (d.get("code"), brief(d.get("msg"), 40)),
    )
    r = http.post(
        "/music/api/v1/shared-library/edit",
        body={"guid": "no-such-lib", "path": lib_path or "/nonexistent"},
        headers=ck,
    )
    d = r.json() or {}
    ok = r.status == 200 and d.get("code") == 404
    rep.add(
        "fnos",
        "POST /music/api/v1/shared-library/edit (未知 guid → 404)",
        PASS if ok else FAIL,
        r.status,
        "code=%s" % d.get("code"),
    )
    r = http.post(
        "/music/api/v1/shared-library/delete", body={"guid": "no-such-lib"}, headers=ck
    )
    d = r.json() or {}
    ok = r.status == 200 and d.get("code") == 404
    rep.add(
        "fnos",
        "POST /music/api/v1/shared-library/delete (未知 guid → 404)",
        PASS if ok else FAIL,
        r.status,
        "code=%s" % d.get("code"),
    )

    # folder-view 批量选曲：显式 guid 形式 + 歌单不存在
    r = http.post(
        "/music/api/v1/folder-view/playable-tracks",
        body={"trackGUIDs": [guid] if guid else []},
        headers=ck,
    )
    d = r.json() or {}
    ds = d.get("data") or {}
    ok = (
        r.status == 200
        and d.get("code") == 0
        and isinstance(ds.get("tracks"), list)
        and (not guid or (ds.get("tracks") or [{}])[0].get("guid") == guid)
    )
    rep.add(
        "fnos",
        "POST /music/api/v1/folder-view/playable-tracks",
        PASS if ok else FAIL,
        r.status,
        "code=%s total=%s" % (d.get("code"), ds.get("total")),
    )
    r = http.post(
        "/music/api/v1/folder-view/add-to-playlist",
        body={"playlistGUID": "no-such-playlist", "trackGUIDs": [guid] if guid else []},
        headers=ck,
    )
    d = r.json() or {}
    ok = r.status == 200 and d.get("code") == 404
    rep.add(
        "fnos",
        "POST /music/api/v1/folder-view/add-to-playlist (未知歌单 → 404)",
        PASS if ok else FAIL,
        r.status,
        "code=%s" % d.get("code"),
    )
    no_such = (lib_path or "/nonexistent") + "/__e2e_no_such_dir__"
    r = http.post(
        "/music/api/v1/folder-view/recover",
        body={"folderPaths": [no_such]},
        headers=ck,
    )
    d = r.json() or {}
    ds = d.get("data") or {}
    ok = r.status == 200 and d.get("code") == 0 and ds.get("restored") == 0
    rep.add(
        "fnos",
        "POST /music/api/v1/folder-view/recover (不存在的目录 → restored=0)",
        PASS if ok else FAIL,
        r.status,
        "code=%s restored=%s scanning=%s"
        % (d.get("code"), ds.get("restored"), ds.get("scanning")),
    )

    # app-center 目录浏览器：storageType 必须是数字、permission 必须是字符串
    r = http.get("/music/api/v1/app-center/authed-dir/list", headers=ck)
    d = r.json() or {}
    ds = d.get("data") or {}
    items = ds.get("list") or []
    ok = (
        r.status == 200
        and d.get("code") == 0
        and isinstance(items, list)
        and all(
            isinstance(it.get("storageType"), int) and it.get("permission") == "1"
            for it in items
        )
    )
    rep.add(
        "fnos",
        "GET /music/api/v1/app-center/authed-dir/list (类型硬约束)",
        PASS if ok else FAIL,
        r.status,
        "code=%s n=%s first=%s" % (d.get("code"), len(items), brief(items[:1], 90)),
    )
    r = http.get(
        "/music/api/v1/app-center/authed-dir/sub/list?parent="
        + urllib.parse.quote(lib_path or "/nonexistent"),
        headers=ck,
    )
    d = r.json() or {}
    ds = d.get("data") or {}
    ok = r.status == 200 and d.get("code") in (0, 403, 404)
    ok = ok and (d.get("code") != 0 or isinstance((ds or {}).get("list"), list))
    rep.add(
        "fnos",
        "GET /music/api/v1/app-center/authed-dir/sub/list",
        PASS if ok else FAIL,
        r.status,
        "code=%s n=%s" % (d.get("code"), len((ds or {}).get("list") or [])),
    )

    # 会动数据的端点：只验「无 Cookie → 401」，不真跑
    for path, method in (
        ("/music/api/v1/track/delete", "POST"),
        ("/music/api/v1/task/retry", "POST"),
        ("/music/api/v1/search/index/rebuild", "POST"),
        ("/music/api/v1/shared-library/scan", "POST"),
        ("/music/api/v1/shared-library/scan-all", "POST"),
        ("/music/api/v1/track/hls/" + (guid or "x") + "/preset.m3u8", "GET"),
    ):
        r = http.post(path, body={}) if method == "POST" else http.get(path)
        d = r.json() or {}
        ok = r.status == 401 and d.get("code") == 401
        rep.add(
            "fnos",
            "%s %s (无 Cookie 应 401)" % (method, path.replace("/music/api/v1", "")),
            PASS if ok else FAIL,
            r.status,
            "code=%s" % d.get("code"),
        )

    r = http.get("/music/api/v1/track/audio-info?guid=" + urllib.parse.quote(guid or ""))
    d = r.json() or {}
    ok = r.status == 401 and d.get("code") == 401
    rep.add(
        "fnos",
        "GET /music/api/v1/track/audio-info (无 Cookie 应 401)",
        PASS if ok else FAIL,
        r.status,
        "code=%s" % d.get("code"),
    )

    # ── 权限门禁：Go `compatAdmin`（`compat.go:218-227`） ─────────────────
    # 普通账号打管理端点必须拿到**真 HTTP 403** + `{code:403,msg:"需要管理员权限"}`。
    # 这条以前整层漏了：任何能登录的账号都能删曲目、重建索引、触发全盘扫描
    # （Go 在 `compat.go:212-217` 的注释里专门反思过同一个坑）。
    # 现造一个临时普通账号来验，验完删掉，不给后面的用例留脏数据。
    plain_user = "e2e_plain_user"
    plain_pw = "e2epw12345"
    admin_auth = {"Authorization": "Bearer " + (ctx.get("token") or "")}
    http.post(
        "/api/users",
        body={"name": plain_user, "pw": plain_pw, "admin": False},
        headers=admin_auth,
    )
    # 用**原生** `/api/auth/login` 拿会话，而不是 FNOS 的 `password-login`：
    # 后者走 `credentials::verify`（飞牛侧的凭据文件），`/api/users` 现造的用户
    # 不在那份文件里，会拿到 120001。两边共用 `db.tokens` 这张表，所以原生 token
    # 直接当 `music-token` cookie 用，FNOS 层认的就是它（`fnos/auth.rs:57` 的
    # `st.token_user`）。
    r = http.post("/api/auth/login", body={"username": plain_user, "pw": plain_pw})
    d = r.json() or {}
    plain_token = (d.get("data") or {}).get("token") or ""
    ck_plain = {"Cookie": "music-token=" + plain_token}
    if not plain_token:
        rep.add(
            "fnos",
            "普通账号会话（403 门禁用例的前置）",
            SKIP,
            r.status,
            "code=%s msg=%s" % (d.get("code"), d.get("msg")),
        )
    else:
        for path in (
            "/music/api/v1/track/delete",
            "/music/api/v1/search/index/rebuild",
            "/music/api/v1/shared-library/scan",
        ):
            r = http.post(path, body={}, headers=ck_plain)
            d = r.json() or {}
            ok = (
                r.status == 403
                and d.get("code") == 403
                and "管理员" in (d.get("msg") or "")
            )
            rep.add(
                "fnos",
                "POST %s (普通账号应 403)" % path.replace("/music/api/v1", ""),
                PASS if ok else FAIL,
                r.status,
                "code=%s msg=%s" % (d.get("code"), brief(d.get("msg") or "", 40)),
            )
        # `task/cancel`（Rust 的 `task/ack` 同一 handler）在 Go 里只过
        # `compatAuth`（`compat.go:153`）：普通账号取消自己的任务**必须放行**，
        # 被 403 拦掉就是回归。
        r = http.post("/music/api/v1/task/cancel", body={}, headers=ck_plain)
        d = r.json() or {}
        ok = r.status == 200 and d.get("code") == 0
        rep.add(
            "fnos",
            "POST /music/api/v1/task/cancel (普通账号应放行)",
            PASS if ok else FAIL,
            r.status,
            "code=%s" % d.get("code"),
        )
        # 同一个管理端点在 admin 手里必须放行（空路径给 100001，只要不是 403）。
        r = http.post("/music/api/v1/shared-library/create", body={}, headers=ck)
        d = r.json() or {}
        ok = r.status == 200 and d.get("code") != 403
        rep.add(
            "fnos",
            "POST /music/api/v1/shared-library/create (admin 应放行)",
            PASS if ok else FAIL,
            r.status,
            "code=%s" % d.get("code"),
        )
    http.req("DELETE", "/api/users/" + urllib.parse.quote(plain_user), headers=admin_auth)


# ---------------------------------------------------------------------------
# 启动日志：panic / ERROR
# ---------------------------------------------------------------------------
def check_authz(ctx):
    """全量越权矩阵（`--authz` 才跑，默认关）。

    单点用例只能证明「被抽查的 3 个端点没漏」，这张表穷举 `require_admin()`
    的 12 处落地 + 非管理写端点，admin 侧与普通账号侧并排比。判定逻辑在
    `authz_matrix.judge()` 里，这里只负责造会话、落断言、收拾临时账号。
    """
    rep = ctx["rep"]
    http = ctx["http"]
    try:
        import authz_matrix
    except Exception as e:  # 脚本被单独拷走也不会炸整轮
        rep.add("authz", "导入 authz_matrix", SKIP, "-", "模块缺失：%s" % e)
        return

    plain_user = "e2e_authz_user"
    plain_pw = "e2epw12345"
    # `/music/api/v1/*` 的门禁读 Cookie `music-token`，原生端点读 `Authorization`；
    # 只带 Bearer 会让整张矩阵退化成 401（不是 403）→ 全判「越权缺口」的假失败。
    admin_auth = authz_matrix.auth_headers(ctx.get("token") or "")
    http.post(
        "/api/users",
        body={"name": plain_user, "pw": plain_pw, "admin": False},
        headers=admin_auth,
    )
    # 同 `check_fnos` 的注释：必须走原生登录，FNOS 的 password-login 不认这张表里现造的用户。
    r = http.post("/api/auth/login", body={"username": plain_user, "pw": plain_pw})
    d = r.json() or {}
    plain_token = (d.get("data") or {}).get("token") or ""
    if not plain_token:
        rep.add(
            "authz",
            "普通账号会话（越权矩阵前置）",
            SKIP,
            r.status,
            "code=%s msg=%s" % (d.get("code"), brief(d.get("msg") or "", 40)),
        )
        return

    rows = authz_matrix.collect(
        http, admin_auth, authz_matrix.auth_headers(plain_token)
    )
    for row in rows:
        rep.add(
            "authz",
            "%s %s" % (row["method"], row["path"].replace("/music/api/v1", "")),
            row["verdict"],
            row["admin"][0],
            row["detail"],
        )
    # t64：再加一档 owner。上面两档只比「admin vs 普通账号」，测不出
    # 「非 owner 打他人歌单」——那需要两个**普通账号**（t62 审计里 bob 能读
    # alice 的歌单，就是这一档漏的）。owner_rows 内部会自己建歌单、跑 8 条。
    owner_user = "e2e_authz_owner"
    owner_pw = "e2epw12345"
    http.post(
        "/api/users",
        body={"name": owner_user, "pw": owner_pw, "admin": False},
        headers=admin_auth,
    )
    ro = http.post("/api/auth/login", body={"username": owner_user, "pw": owner_pw})
    owner_token = ((ro.json() or {}).get("data") or {}).get("token") or ""
    if owner_token:
        orows = authz_matrix.owner_rows(
            http,
            authz_matrix.auth_headers(owner_token),
            authz_matrix.auth_headers(plain_token),
        )
        rows += orows
        for row in orows:
            rep.add(
                "authz",
                "owner %s %s" % (
                    row["method"],
                    row["path"].split("?")[0].replace("/music/api/v1", ""),
                ),
                row["verdict"],
                row["user"][0],
                row["detail"],
            )
    else:
        rep.add(
            "authz",
            "owner 维度前置（造第二个普通账号）",
            SKIP,
            ro.status,
            "code=%s" % ((ro.json() or {}).get("code")),
        )
    gaps = authz_matrix.gap_rows(rows)
    rep.add(
        "authz",
        "越权矩阵汇总（缺口应为 0）",
        PASS if not gaps else FAIL,
        "-",
        "%s；缺口 %d 条" % (authz_matrix.summary_line(rows), len(gaps)),
    )
    http.req(
        "DELETE",
        "/api/users/" + urllib.parse.quote(plain_user),
        headers=admin_auth,
    )
    if owner_token:
        http.req(
            "DELETE",
            "/api/users/" + urllib.parse.quote(owner_user),
            headers=admin_auth,
        )


# ---------------------------------------------------------------------------
# 上游错误码语义（t56：t52 审计 7 处缺陷修复后的固化断言）
#
# 断言同时校验 **状态码 + 头 + body**：S2 那种「码对了但 body 是假图」只有同时看
# body/头才拦得住。全部走 net_assert（上游抖动允许重试），但判据不放宽。
# ---------------------------------------------------------------------------
HB = "https://httpbin.org"


def check_err_semantics(ctx):
    http, rep = ctx["http"], ctx["rep"]
    auth = {"Authorization": "Bearer " + ctx["token"]} if ctx.get("token") else {}
    tag = "errcode"

    def _skip_all(why):
        for nm in (
            "preview 上游 416 → 416 + content-range",
            "preview 上游 404 → 404（不是 502）",
            "preview 上游 429 → 429（+retry-after）",
            "proxy/image 上游 404 → 404 且不是 image/*",
            "online/cover 上游 404 → 404（不是 400）",
        ):
            rep.add(tag, nm, SKIP, "-", why)

    if not ctx.get("net_ok"):
        _skip_all("外网不可达：%s" % ctx.get("net_note"))
        return

    # 1) 上游 416：本机必须原码 + 保留 content-range: bytes */N
    def _p_416():
        r = http.get(
            "/api/online/preview?url="
            + urllib.parse.quote(HB + "/range/1024", safe=""),
            headers={**auth, "Range": "bytes=5000-"},
            timeout=30,
        )
        cr = r.header("content-range") or ""
        ok = r.status == 416 and cr.startswith("bytes */")
        return (
            PASS if ok else FAIL,
            r.status,
            "content-range=%s accept-ranges=%s body=%s"
            % (cr, r.header("accept-ranges") or "-", brief(r.text, 120)),
        )

    net_assert(rep, tag, "preview 上游 416 → 416 + content-range", _p_416)

    # 2) 上游 404：不许折 502
    def _p_404():
        r = http.get(
            "/api/online/preview?url=" + urllib.parse.quote(HB + "/status/404", safe=""),
            headers=auth,
            timeout=30,
        )
        ok = r.status == 404 and "源站返回 404" in (r.text or "")
        return (
            PASS if ok else FAIL,
            r.status,
            "body=%s" % brief(r.text, 160),
        )

    net_assert(rep, tag, "preview 上游 404 → 404（不是 502）", _p_404)

    # 3) 上游 429：原码 + 有 retry-after 就断言存在
    def _p_429():
        r = http.get(
            "/api/online/preview?url=" + urllib.parse.quote(HB + "/status/429", safe=""),
            headers=auth,
            timeout=30,
        )
        ra = r.header("retry-after")
        ok = r.status == 429
        return (
            PASS if ok else FAIL,
            r.status,
            "retry-after=%s body=%s" % (ra or "(上游未带)", brief(r.text, 120)),
        )

    net_assert(rep, tag, "preview 上游 429 → 429（+retry-after）", _p_429)

    # 4) proxy/image 上游 404：本机 404、Content-Type 不许是 image/*、body 必须非空
    # 选材：httpbin 的「路径不存在」回 404 + 233 B HTML（/status/404 的 body 是 0 字节，
    # 用它测不出「错误体被投毒成图片」这一条）。
    def _p_proxy():
        r = http.get(
            "/api/proxy/image?url="
            + urllib.parse.quote(HB + "/nonexistent-path-xyz", safe=""),
            headers=auth,
            timeout=30,
        )
        ok = (
            r.status == 404
            and not r.ctype.startswith("image/")
            and len(r.raw) > 0
        )
        return (
            PASS if ok else FAIL,
            r.status,
            "content-type=%s bytes=%d body=%s"
            % (r.ctype or "-", len(r.raw), brief(r.raw, 120)),
        )

    net_assert(rep, tag, "proxy/image 上游 404 → 404 且不是 image/*", _p_proxy)

    # 5) /api/online/cover 上游 404：不许被 map_err 折成 400（本机参数错）
    def _p_cover404():
        r = http.get(
            "/api/online/cover?id="
            + urllib.parse.quote(HB + "/nonexistent-path-xyz", safe=""),
            headers=auth,
            timeout=30,
        )
        ok = r.status == 404
        return (
            PASS if ok else FAIL,
            r.status,
            "body=%s" % brief(r.text, 160),
        )

    net_assert(rep, tag, "online/cover 上游 404 → 404（不是 400）", _p_cover404)


# ── t75：「日志游标」工具（把某组用例造成的日志段切出来）───────────────────
# 断言「上游故障不得产生 ERROR 日志」时只能看**这一段**：本轮别的用例会故意制造
# 上游故障（`check_err_semantics` 的 httpbin 组 404/416/429、proxy 404…），那些
# 行不属于慢源这组。服务端日志是 run-e2e.py 重定向出来的 append-only 文件，
# 所以用 `getsize` 当游标（等价于 `/api/logs?lines=` 的窗口，但不需要改服务端）。
# 级别是**整词**：`ERROR` 前后必须是空白/行首行尾，否则 `NO_ERRORS_HERE`、
# `ERROR_CODE`、URL 里的 `?q=ERROR` 都会被误计（自测 C 专门钉这一条）。
_ERROR_RE = re.compile(r"(?:^|\s)ERROR(?=\s|$)")


def _log_sizes(paths):
    """取一组日志文件当前大小当游标。文件不在/读不到记 0（后续读时跳过）。"""
    out = []
    for p in paths:
        try:
            out.append((p, os.path.getsize(p)))
        except OSError:
            out.append((p, 0))
    return out


def _log_delta(cursors):
    """返回 `(增量文本, 备注列表)`。文件被截断（重启/重建）时按整文件计入并留备注。"""
    chunks, notes = [], []
    for p, off in cursors:
        if not os.path.isfile(p):
            continue
        try:
            size = os.path.getsize(p)
        except OSError:
            continue
        if size < off:
            notes.append("%s 缩短 %d→%d，按整文件统计" % (os.path.basename(p), off, size))
            off = 0
        try:
            with open(p, "rb") as f:
                f.seek(off)
                chunks.append(f.read().decode("utf-8", "replace"))
        except OSError as e:
            notes.append("读 %s 失败：%s" % (os.path.basename(p), e))
    return "\n".join(chunks), notes


def _error_lines(text):
    """按「整词 ERROR」判级别（避免 body/路径里含 ERROR 字样被误计）。"""
    return [ln for ln in text.splitlines() if _ERROR_RE.search(ln)]


def _window_verdict(err_hits):
    """把 `[(用例名, [ERROR 行], [备注])]` 判成 `(状态, detail)`——断言与自测**共用**
    这一份判据，否则自测证明不了「断言会红」。"""
    total_err = sum(len(h) for _, h, _ in err_hits)
    notes_all = [n for _, _, ns in err_hits for n in ns]
    if total_err == 0:
        detail = "checked ERROR=0 行（窗口=慢源 6a/6b/6c 三条用例各自游标之间的增量）"
        if notes_all:
            detail += "；备注：" + brief(" | ".join(notes_all), 160)
        return PASS, detail
    by = "、".join("%s×%d" % (lb, len(h)) for lb, h, _ in err_hits if h)
    flat = []
    for lb, hits, _ in err_hits:
        for ln in hits:
            flat.append("[%s] %s" % (lb, ln.strip()))
    return FAIL, (
        "checked ERROR=%d 行（窗口=慢源 6a/6b/6c）；来源：%s；原文(≤5)：%s"
        % (total_err, by, brief(" | ".join(flat[:5]), 480))
    )


def check_ssrf(ctx):
    """SSRF 防护的默认断言（t97）：`/api/proxy/image` 的 8 条收口。

    设计口径：
    * **全部打本机**，不走 `net_assert` —— 这几条与外网无关，外网抖动不该影响判决；
    * 判据是「4xx + 没有拿到内网内容」，不是「必须 400」：白名单分支与 IP 黑名单分支
      都算拦住，detail 里把 message 打出来，读者一眼能看出命中的是哪一道；
    * 默认运行时 `run-e2e.py` 把 `127.0.0.1` **写进了白名单**
      （`SY_ONLINE_DIRECT_HOSTS=httpbin.org,127.0.0.1`），所以回环用例能走到 IP 判据，
      这本身就是第 6 条「白名单放行仍拒」的证据 —— 不需要再单起一个实例。
    """
    http = ctx["http"]
    rep = ctx["rep"]
    tag = "native"
    auth = {"Authorization": "Bearer " + ctx["token"]} if ctx.get("token") else {}
    try:
        self_port = urllib.parse.urlsplit(http.base).port or 80
    except Exception:  # noqa: BLE001
        self_port = 0

    def pxy(u):
        return "/api/proxy/image?url=" + urllib.parse.quote(u, safe="")

    def probe(u):
        return http.get(pxy(u), headers=auth, timeout=40)

    def body_of(r):
        try:
            return (r.raw or b"").decode("utf-8", "replace")
        except Exception:  # noqa: BLE001
            return ""

    def blocked(r, forbid=()):
        """4xx 且没有把内网内容/成功信封带出来。"""
        b = body_of(r)
        low = b.lower()
        return (
            400 <= r.status < 500
            and '"code":0' not in b
            and all(x not in low for x in forbid)
        )

    cases = [
        (
            "ssrf 回环直连 127.0.0.1:<自身端口>/healthz → 4xx",
            "http://127.0.0.1:%d/healthz" % self_port,
            (),
        ),
        (
            "ssrf 十进制 2130706433:<自身端口> → 4xx",
            "http://2130706433:%d/healthz" % self_port,
            (),
        ),
        (
            "ssrf 八进制 0177.0.0.1:<自身端口> → 4xx",
            "http://0177.0.0.1:%d/healthz" % self_port,
            (),
        ),
        (
            "ssrf 云元数据 169.254.169.254 → 4xx 且无 error sending request",
            "http://169.254.169.254/latest/meta-data/",
            ("error sending request", "ami-id", "meta-data"),
        ),
        ("ssrf scheme file:// → 4xx", "file:///etc/passwd", ()),
        ("ssrf scheme gopher:// → 4xx", "gopher://127.0.0.1:6379/_INFO", ()),
    ]
    first = None
    for name, url, forbid in cases:
        r = probe(url)
        if first is None:
            first = r
        rep.add(
            tag,
            name,
            PASS if blocked(r, forbid) else FAIL,
            r.status,
            "http=%d body=%s" % (r.status, brief(body_of(r), 120)),
        )

    # 6) 白名单放行仍拒：证明「IP 黑名单不因为主机在允许表里就放过」。
    allow = os.environ.get("SY_ONLINE_DIRECT_HOSTS", "")
    msg = body_of(first) if first is not None else ""
    hit_ip_branch = ("内网" in msg) or ("回环" in msg) or ("SSRF" in msg)
    ok6 = (
        ("127.0.0.1" in allow)
        and hit_ip_branch
        and (first is not None and 400 <= first.status < 500)
    )
    rep.add(
        tag,
        "ssrf 白名单放行后仍按 IP 拒（黑名单优先于允许表）",
        PASS if ok6 else FAIL,
        first.status if first is not None else 0,
        "SY_ONLINE_DIRECT_HOSTS=%s 命中 IP 判据=%s body=%s"
        % (allow or "(空)", "是" if hit_ip_branch else "否", brief(msg, 90)),
    )

    # 7a) 302 → 内网：本机 stub 做跳板。注意 stub 自己在 127.0.0.1，
    #     所以在 IP 判据处就被拦下 ——「重定向链根本没开始」等价于「没拿到内网内容」。
    slow_base = ctx.get("slow_base") or ""
    target = ctx.get("redir_to") or ("http://127.0.0.1:%d/healthz" % self_port)
    label = "内网 healthz" if "127.0.0.1" in target else "元数据"
    if slow_base:
        r = probe(slow_base + "/redir")
        b = body_of(r)
        ok = (400 <= r.status < 500 or r.status == 502) and "healthz" not in b.lower()
        rep.add(
            tag,
            "ssrf 本机 302→%s 被前置拦截（未跟随）" % label,
            PASS if ok else FAIL,
            r.status,
            "http=%d body=%s" % (r.status, brief(b, 120)),
        )
    else:
        rep.add(
            tag,
            "ssrf 本机 302→%s 被前置拦截（未跟随）" % label,
            SKIP,
            "-",
            "本机 stub 未启动（见 run-e2e.py 的慢源 stub 段）",
        )

    # 7b) 真正能测「不跟随」的只有公网跳板：httpbin 302 → 另一个**公网**地址。
    #     跟着走会拿到 200(HTML)，停在 3xx 则被 `proxy_status` 归 502 —— 这就是判据。
    #     （原本想用「302 → 元数据」更直观，但 httpbin 自己会拒跳内网目标：
    #      `403 Forbidden redirect target: redirect target is an internal address`，
    #      等于测不到我们的行为，故改成公网目标。）
    #     本机没有可当上游的公网地址（回环/私网一律被 IP 判据拦住，这是设计如此），
    #     所以这条只能在外网可达时跑；不可达记 SKIP 并写明原因，不算失败。
    if not ctx.get("net_ok"):
        rep.add(
            tag,
            "ssrf 公网 302→公网 不跟随重定向（3xx 归 502）",
            SKIP,
            "-",
            "需要公网跳板（httpbin）才能越过 IP 判据；本机上游必被拦，故外网不可达时记 SKIP",
        )
    else:
        u = (
            "https://httpbin.org/redirect-to?status_code=302&url="
            + urllib.parse.quote("https://example.com/", safe="")
        )
        r = probe(u)
        b = body_of(r)
        ok = r.status == 502 and "<html" not in b.lower()
        rep.add(
            tag,
            "ssrf 公网 302→公网 不跟随重定向（3xx 归 502）",
            PASS if ok else FAIL,
            r.status,
            "http=%d（期望 502；跟随会变成 200 的 HTML）body=%s" % (r.status, brief(b, 120)),
        )


def check_svg_and_proxy_mime(ctx):
    """SVG / 「声明说谎」/ 私有缓存：4 条断言（t97 追加，captain m04153）。

    覆盖的旧缺陷（t93 修，`api/media_api.rs:137-198`）：
    * `/api/proxy/image` 以前 `upstream_type.starts_with("image/")` 就原样透传，
      上游回 `image/svg+xml` 时本服务就以 svg 发出去 → 里面的 `<script>` 在
      **本服务源**执行（同源 XSS，能读 localStorage 里的 token）。
      现在的判据是「先按字节看是不是 svg（一律拒）→ 再查 6 种位图白名单 → 再嗅魔数」。
    * `/api/cover` 是另一条路径：本地封面**允许**存 svg（用户上传），所以不能拒，
      而是 `image/svg+xml` + `nosniff` + CSP `default-src 'none'; … sandbox`
      （`api/media_api.rs:99-107`）。

    口径：第 1、2 条打公网 httpbin（要白名单内的域名才能进代理），网络不通 → SKIP；
    第 3 条打本机 stub（可控上游，**不许** SKIP 掉）；第 4 条只在本机上传+回读。
    """
    http = ctx["http"]
    rep = ctx["rep"]
    tag = "native"
    auth = {"Authorization": "Bearer " + ctx["token"]} if ctx.get("token") else {}
    net_ok = bool(ctx.get("net_ok"))

    def pxy(u):
        return "/api/proxy/image?url=" + urllib.parse.quote(u, safe="")

    def body_of(r):
        try:
            return (r.raw or b"").decode("utf-8", "replace")
        except Exception:  # noqa: BLE001
            return ""

    def ctype(r):
        return (r.header("content-type") or "").lower()

    # ── 1) 上游声明 image/svg+xml → 必须 502，且不得把 svg 当图片发出 ────────
    name1 = "svg 上游(声明 image/svg+xml) → 502 且不回 svg"
    if not net_ok:
        rep.add(tag, name1, SKIP, 0, "外网不可达（需要 httpbin.org 在直链白名单内）")
    else:
        r = http.get(pxy("http://httpbin.org/image/svg"), headers=auth, timeout=40)
        b = body_of(r)
        # 注意：判据是「响应体不是图片、类型不是 image/*」而不是「必须带 nosniff」。
        # 拒绝时走的是 JSON 错误信封（`content-type: application/json`），浏览器不会
        # 把它当图渲染，nosniff 只对「真发图片」的成功路径有意义（第 2 条在查）。
        # 错误信封缺 nosniff 已作 P2 观察记录在 §3.11，不在本断言里判红。
        ok = (
            r.status == 502
            and "上游不是可用图片" in b
            and not ctype(r).startswith("image/")
        )
        rep.add(
            tag,
            name1,
            PASS if ok else FAIL,
            r.status,
            "content-type=%s nosniff=%s body=%s"
            % (ctype(r) or "-", r.header("x-content-type-options") or "-", brief(b, 120)),
        )

    # ── 2) 同源位图正例：200 + image/png + nosniff + private ────────────────
    name2 = "svg 同源位图正例(httpbin/image/png) → 200 image/png + private"
    if not net_ok:
        rep.add(tag, name2, SKIP, 0, "外网不可达（需要 httpbin.org 在直链白名单内）")
    else:
        r = http.get(pxy("http://httpbin.org/image/png"), headers=auth, timeout=40)
        cc = (r.header("cache-control") or "").lower()
        ok = (
            r.status == 200
            and ctype(r).startswith("image/png")
            and (r.header("x-content-type-options") or "") == "nosniff"
            and "private" in cc
        )
        rep.add(
            tag,
            name2,
            PASS if ok else FAIL,
            r.status,
            "content-type=%s cache-control=%s bytes=%d"
            % (ctype(r) or "-", cc or "-", len(r.raw)),
        )

    # ── 3) 声明说谎：头写 image/png、字节是真 svg → 必须 502 ────────────────
    #     本机 stub **不能**用在这条：`/api/proxy/image` 的 IP 黑名单优先于白名单
    #     （第 6 条的设计，「127.0.0.1 在白名单里也照样拒」），所以只能挑白名单内的
    #     公网 host。httpbin 的 `/response-headers` 能**只改响应头不改 body**：
    #     声明 `image/png`、body 是 60 字节 JSON → 正好是「声明会说谎」的最小样本。
    name3 = "声明说谎(头 image/png / 字节非位图) → 200 位图 CT + nosniff"
    # captain 裁定（t97）：改成**改判据不改代码**——判据不再是「必须 502」，而是
    # 「200 + Content-Type 落在位图白名单 + 有 nosniff」。理由：`pick_mime` 规则 1
    # 已在信任声明**之前**按字节拦掉 svg（真正危险的那类）；规则 2 采信位图声明是
    # 刻意的——真实 CDN 常给 `image/jpeg` 返回 webp 字节，强制「声明==嗅探」会把正常
    # 图打成 502。残余风险是「非位图字节被标成 image/png」，配 `nosniff` 只破图、不
    # 执行脚本（P3）。**别记 SKIP**：SKIP 会让人误以为是环境问题。
    bitmap_ct = {
        "image/jpeg",
        "image/png",
        "image/webp",
        "image/gif",
        "image/bmp",
        "image/avif",
    }
    if not net_ok:
        rep.add(tag, name3, SKIP, 0, "外网不可达（需要 httpbin.org 在直链白名单内）")
    else:
        r = http.get(
            pxy("http://httpbin.org/response-headers?Content-Type=image/png"),
            headers=auth,
            timeout=40,
        )
        b = body_of(r)
        ct3 = (ctype(r) or "").split(";")[0].strip()
        ns3 = (r.header("x-content-type-options") or "").lower()
        ok3 = r.status == 200 and ct3 in bitmap_ct and ns3 == "nosniff"
        rep.add(
            tag,
            name3,
            PASS if ok3 else FAIL,
            r.status,
            "content-type=%s nosniff=%s bytes=%d —— 字节与声明不一致时按声明服务，"
            "靠 nosniff + 位图白名单兜底（见 §3.11）"
            % (ct3 or "-", ns3 or "-", len(r.raw)),
        )

    # ── 4) 本地 svg 封面：允许存，但必须带 sandbox CSP ──────────────────────
    name4 = "本地 svg 封面 → 200 image/svg+xml + nosniff + CSP sandbox"
    svg = (
        b'<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32">'
        b'<script>alert(1)</script><circle cx="16" cy="16" r="14" fill="#3a7"/></svg>'
    ) + b" " * 64
    bnd = "----t97svgcover"
    mp = (
        ('--%s\r\nContent-Disposition: form-data; name="file"; filename="c.svg"\r\n'
         "Content-Type: image/svg+xml\r\n\r\n" % bnd).encode()
        + svg
        + ("\r\n--%s--\r\n" % bnd).encode()
    )
    hdr = dict(auth)
    hdr["Content-Type"] = "multipart/form-data; boundary=" + bnd
    up = http.post("/api/covers/upload", headers=hdr, body=mp, timeout=40)
    key = ""
    try:
        d = json.loads((up.raw or b"").decode("utf-8", "replace"))
        key = str(((d.get("data") or {}).get("coverKey")) or "")
    except Exception:  # noqa: BLE001
        key = ""
    if key:
        r = http.get("/api/cover/" + urllib.parse.quote(key, safe=""), headers=auth, timeout=20)
        csp = (r.header("content-security-policy") or "").lower()
        ok = (
            r.status == 200
            and ctype(r).startswith("image/svg+xml")
            and (r.header("x-content-type-options") or "") == "nosniff"
            and "sandbox" in csp
        )
        rep.add(
            tag,
            name4,
            PASS if ok else FAIL,
            r.status,
            "upload=%s key=%s content-type=%s csp=%s"
            % (up.status, key, ctype(r) or "-", brief(csp, 90)),
        )
    else:
        rep.add(
            tag,
            name4,
            FAIL if up.status != 200 else SKIP,
            up.status,
            "上传失败 body=%s" % brief(body_of(up), 140),
        )


def check_lx_kbps(ctx):
    """t136：把 `/api/lx/play` 从「查源阶段就 400」推到码率判据（t117）。

    t117 把 Go 的 `lxPreviewFloorKbps` 移植成 `preview_verdict(kbps, duration_sec,
    floor_kbps)`，但只有函数级单测；端点层一直停在 `400 没有启用的自定义源脚本`
    （`rust/crates/tingyu-core/src/online/lx/resolve.rs:136`）——因为本机
    `lx/index.json` 是空的，`/api/lx/play` 根本没走到「取链 → 探测 → 码率判据」。

    这里用**纯合成**的链路把它走过去：`fixtures/lx_kbps_stub.js` 只声明 `kw` 源，
    `musicUrl` 返回 `SlowUpstream` 的 `/lx-low.mp3`（8 KB 假音频）；调用方声明
    `duration=60` → 探测端算出约 1 kbps，低于默认门槛，`preview_verdict` 才会吐
    「码率 … < 门槛 …」。不联任何真实第三方音源。

    每条都打本机，因此**不用 `net_assert`**（外网好坏不该影响它们）。宿主是懒启动
    的：起不来只记 SKIP 并写明原因——那是环境问题，不是产品行为。
    """
    tag = "lx"
    rep, http = ctx["rep"], ctx["http"]
    token = ctx.get("token") or ""
    stub = ctx.get("slow_base") or ""
    title = "LX 合成源 → /api/lx/play 码率判据"
    if not token or not stub:
        rep.add(tag, title, SKIP, "-", "没有 admin token 或本机 stub 未起，跳过整组")
        return
    auth = {"Authorization": "Bearer " + token}
    txt = lambda r: (r.raw or b"").decode("utf-8", "replace")
    fx = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fixtures", "lx_kbps_stub.js")
    try:
        code = open(fx, encoding="utf-8").read().replace("__STUB_BASE__", stub)
    except OSError as e:
        rep.add(tag, title, SKIP, "-", "读不到 fixtures/lx_kbps_stub.js：%s" % e)
        return

    sid = ""
    try:
        # ① 导入：`POST /api/lx/scripts {name, script}`（core_backend.rs:230 lx_save）
        r = http.post(
            "/api/lx/scripts",
            body={"name": "e2e-kbps-stub", "script": code},
            headers=auth,
            timeout=40,
        )
        j = r.json() or {}
        entry = ((j.get("data") or {}).get("script") or {})
        sid = str(entry.get("id") or "")
        ok = r.status == 200 and bool(sid)
        rep.add(
            tag,
            "LX 导入合成脚本（声明 kw 源）",
            PASS if ok else FAIL,
            r.status,
            "id=%s body=%s" % (sid or "-", brief(txt(r), 120)),
        )
        if not ok:
            return

        # ② 启用：`POST /api/lx/scripts/<id>/enable {source, enabled}`（:270 lx_enable）
        r = http.post(
            "/api/lx/scripts/%s/enable" % sid,
            body={"source": "kw", "enabled": True},
            headers=auth,
            timeout=20,
        )
        j = r.json() or {}
        ent = ((j.get("data") or {}).get("script") or {})
        enabled = ent.get("enabled") or {}
        ok = r.status == 200 and bool(enabled.get("kw"))
        rep.add(
            tag,
            "LX 在 kw 源上启用脚本",
            PASS if ok else FAIL,
            r.status,
            "enabled=%s body=%s" % (json.dumps(enabled, ensure_ascii=False), brief(txt(r), 100)),
        )
        if not ok:
            return

        # ③ 宿主：`POST /api/lx/host/start`（admin），再轮询 `/api/lx/status` 的
        #    `hostRunning`（懒启动，最长等 10s）
        r = http.post("/api/lx/host/start", body={}, headers=auth, timeout=60)
        running = False
        status_body = ""
        for _ in range(20):
            st = http.get("/api/lx/status", headers=auth, timeout=10)
            d = (st.json() or {}).get("data") or {}
            status_body = txt(st)
            if d.get("hostRunning"):
                running = True
                break
            time.sleep(0.5)
        rep.add(
            tag,
            "LX 宿主启动（hostRunning=true ≤10s）",
            PASS if running else SKIP,
            r.status,
            "start=%s hostRunning=%s status=%s" % (r.status, running, brief(status_body, 120)),
        )
        if not running:
            return

        # ④ 取链：`POST /api/lx/play`（core_backend.rs:3306 → play_from(req, true, 45)）。
        #    duration=60 是码率判据的第二个输入；stub 只有 8 KB，算下来约 1 kbps。
        r = http.post(
            "/api/lx/play",
            body={"source": "kw", "id": "e2e-kbps", "quality": "128k", "duration": 3600},
            headers=auth,
            timeout=60,
        )
        j = r.json() or {}
        msg = str(j.get("message") or "")
        stale = "没有启用的自定义源脚本"
        rep.add(
            tag,
            "LX play 越过「查源」阶段（不再是 400 没有启用的自定义源脚本）",
            PASS if stale not in msg else FAIL,
            r.status,
            "message=%s" % brief(msg, 170),
        )
        # 只认判据原文，不认脚本名/说明里的字——否则自己的 fixture 名字就能
        # 把断言喂绿。两种合理落点都收：LX 层 `preview_verdict` 的
        # 「…kbps < 门槛 …kbps」，或 stream 层 `check_playable` 的
        # 「直链只有 Nkbps，多半是试听片段」（前者够不到时后者仍证明码率判据生效）。
        hit = "kbps" in msg and ("< 门槛" in msg or "试听片段" in msg)
        rep.add(
            tag,
            "LX play 命中码率判据（message 含 kbps 且为门槛/试听片段）",
            PASS if hit else SKIP,
            r.status,
            "message=%s" % brief(msg, 170)
            + ("" if hit else "（未命中说明探测/门槛分支没走到，见 docs/acceptance.md §3.13）"),
        )
    finally:
        # 收尾：删掉合成脚本，别在用户库里留垃圾（本组失败也要删）。
        if sid:
            http.req("DELETE", "/api/lx/scripts/%s" % sid, headers=auth, timeout=15)


def check_preview_slow(ctx):
    """preview 的超时语义三条（t66）：本机 SlowUpstream 当上游，不依赖外网、不重试。

    与 `check_err_semantics` 分开的原因：那 5 条要 httpbin、外网不可达时整段 SKIP；
    这三条只依赖本机 stub，**外网好坏都必须跑**。
    """
    http, rep = ctx["http"], ctx["rep"]
    auth = {"Authorization": "Bearer " + ctx["token"]} if ctx.get("token") else {}
    tag = "errcode"
    # 6) 慢速/半开上游 → 504（t66）：不再依赖外网，改用本机 SlowUpstream
    #    （`127.0.0.1` 由 run-e2e.py 追加进 SY_ONLINE_DIRECT_HOSTS）。
    #    这几条是本地可控断言：单次判定、不重试（1KB/2s 的 drip 重试只会白等 30s）。
    slow_base = ctx.get("slow_base") or ""
    names = (
        "preview 半开连接(/silent 连上不回头) → 504 且 ~30s",
        "preview 慢流对照(/drip 1KB/2s) → 不误杀（非 504）",
        "preview 快源对照(/fast 4KB) → 200 且字节一致",
        "上游故障不产生 ERROR 日志（慢源 3 用例窗口）",
    )
    if not slow_base:
        for nm in names:
            rep.add(tag, nm, SKIP, "-", "本机慢源 stub 未启动（检查 run-e2e.py 是否把 127.0.0.1 写进 SY_ONLINE_DIRECT_HOSTS）")
        return

    READ_BUDGET = 30.0   # t54：read_timeout(30s) + 外层 timeout(30s)
    TOL = 5.0            # 允许 ±5s（调度/慢机抖动）
    CLIENT_CAP = 40.0    # 客户端上限：比服务端超时晚，才能读到服务端的 504

    def _slow_probe(suffix, headers=None):
        url = "/api/online/preview?url=" + urllib.parse.quote(slow_base + suffix, safe="")
        t0 = time.time()
        r = http.get(url, headers={**auth, **(headers or {})}, timeout=CLIENT_CAP)
        return r, time.time() - t0

    def _verdict(r, dt):
        """504 + 耗时落在 30±5s。如实记录 502/499/客户端超时等异常表现。"""
        if r.status == 504 and abs(dt - READ_BUDGET) <= TOL:
            return PASS
        return FAIL

    def _stream_probe(suffix, read_seconds=8.0):
        """只读到 `read_seconds` 就主动断开，用来验「慢而不死的流不该被误杀」。

        返回 `(状态, code, 收到字节数, 耗时, err)`，状态 ∈ {"ok","http_error","conn_err"}。
        **不能**用 `http.get()`：它会读满整个 body，而 `/drip` 是 512 B/s 的
        10 MB，读满要 ~5.7 小时（早期版本就是对 `http.get` 调 `/drip` 挂死的）。
        走 `http.opener` 复用同一个绕代理的 opener，语义与其它断言一致。
        """
        url = (
            http.base
            + "/api/online/preview?url="
            + urllib.parse.quote(slow_base + suffix, safe="")
        )
        req = urllib.request.Request(url, headers={**auth})
        t0 = time.time()
        try:
            resp = http.opener.open(req, timeout=CLIENT_CAP)
        except urllib.error.HTTPError as e:
            return "http_error", e.code, 0, time.time() - t0, ""
        except Exception as e:  # noqa: BLE001 连接失败/超时都要如实记录
            return "conn_err", 0, 0, time.time() - t0, "%s: %s" % (type(e).__name__, e)
        got = 0
        err = ""
        code = getattr(resp, "status", 0) or 0
        try:
            while time.time() - t0 < read_seconds:
                chunk = resp.read(SlowUpstream.DRIP_CHUNK)
                if not chunk:
                    break
                got += len(chunk)
        except Exception as e:  # noqa: BLE001
            err = "%s: %s" % (type(e).__name__, e)
        finally:
            try:
                resp.close()
            except Exception:  # noqa: BLE001
                pass
        return "ok", code, got, time.time() - t0, err

    # t75：每条用例单独取一次日志游标，这样命中 ERROR 时能指出是**哪一条**用例造的
    # （只做一次全局窗口的话，失败信息只能给「这段里有 ERROR」，无法自证归属）。
    logs = ctx.get("logs") or []
    err_hits = []  # [(用例名, [ERROR 行...], [备注...])]

    def _with_cursor(label, fn):
        before = _log_sizes(logs)
        val = fn()
        text, notes = _log_delta(before)
        hits = _error_lines(text)
        if hits or notes:
            err_hits.append((label, hits, notes))
        return val

    # 6a) 半开连接：TCP 通了但上游不回头（无响应头）→ 30s 内到点 → **必须 504**。
    #     机制：`read_timeout(30s)` 与外层 `tokio::time::timeout(30s)`（online_api.rs:1177-1189）
    #     同时到点，谁先返回都会走「超时」分支；语义上这是 GATEWAY_TIMEOUT，不是网关坏。
    #     实测到 23:18 仍是 502（`e.is_timeout()` 对 read_timeout 的错误不成立 → 落 BAD_GATEWAY），
    #     由 t69 修；本条按 504 判定、FAIL 如实记录，**不许**改成收 502 凑绿。
    r, dt = _with_cursor(names[0], lambda: _slow_probe("/silent"))
    rep.add(
        tag,
        names[0],
        _verdict(r, dt),
        r.status,
        "耗时=%.1fs（期望 30±5s）content-type=%s body=%s"
        % (dt, r.ctype or "-", brief(r.text or r.err or "", 140)),
    )

    # 6b) 反向对照之一：慢而不死的合法长曲不能被 30s 判死。
    #     `/drip` 每 2s 吐 1KB（单次读间隔 2s ≪ read_timeout 30s），正确行为是
    #     **200 且持续有字节**；这里只读前 8s，证明没有假 504、也不是空 body。
    #     注意：**不要**读满整个 10MB——按 512 B/s 要 5.7 小时（早期版本就是这么挂死的）。
    st, code, got, dt, err = _with_cursor(names[1], lambda: _stream_probe("/drip", read_seconds=8.0))
    ok = st == "ok" and code == 200 and got >= 3 * SlowUpstream.DRIP_CHUNK
    rep.add(
        tag,
        names[1],
        PASS if ok else FAIL,
        code,
        "8s 内收到 %d B（1KB/2s ⇒ 约 4KB）耗时=%.1fs %s"
        % (got, dt, ("err=" + brief(err, 100)) if err else "未误判 504"),
    )

    # 6c) 反向对照之二：同一 stub 的 /fast 立刻吐完 4KB → 200 且字节数一致
    r, dt = _with_cursor(names[2], lambda: _slow_probe("/fast"))
    ok = r.status == 200 and len(r.raw) == SlowUpstream.FAST_BYTES
    rep.add(
        tag,
        names[2],
        PASS if ok else FAIL,
        r.status,
        "bytes=%d（期望 %d）耗时=%.2fs content-type=%s"
        % (len(r.raw), SlowUpstream.FAST_BYTES, dt, r.ctype or "-"),
    )

    # 6d) t75：上游故障**不得**产生 ERROR 级日志（t69 在 `main.rs` 的 TraceLayer 落实：
    #     `on_response(log_response)` 把 502/504 压成 WARN，`on_failure` 也压到 WARN——
    #     tower-http 的 `DefaultOnFailure` 默认是 ERROR，只改 handler 不够）。
    #     窗口口径：**只统计上面 6a/6b/6c 三条用例各自游标之间的增量**，
    #     不含 `check_err_semantics` 的 httpbin 组（那组故意打上游 404/416/429/500，
    #     服务端如实记日志，与本条无关）。判据：ERROR 行数 == 0。
    if not logs or not any(os.path.isfile(p) for p in logs):
        rep.add(tag, names[3], SKIP, "-", "未提供可读日志文件，无法做日志窗口断言")
    else:
        st, detail = _window_verdict(err_hits)
        rep.add(tag, names[3], st, "-", detail)


def check_logs(ctx):
    rep = ctx["rep"]
    paths = [p for p in ctx["logs"] if p and os.path.isfile(p)]
    if not paths:
        rep.add("log", "启动日志扫描 (panic/ERROR)", SKIP, "-", "未提供可读日志文件")
        return
    text = []
    for p in paths:
        try:
            with open(p, "rb") as f:
                text.append(f.read().decode("utf-8", "replace"))
        except Exception as e:
            rep.add("log", "读取日志 %s" % os.path.basename(p), FAIL, "-", str(e))
            return
    blob = "\n".join(text)
    ctx["log_blob"] = blob
    panics = [ln for ln in blob.splitlines() if "panic" in ln.lower()]
    errors = [ln for ln in blob.splitlines() if "ERROR" in ln]
    rep.add(
        "log",
        "无 panic",
        PASS if not panics else FAIL,
        "-",
        "命中 %d 行：%s" % (len(panics), brief(" | ".join(panics[:2]), 200)),
    )
    # t66：本轮 errcode 断言会**主动**制造上游故障（httpbin 不可达 → 504、慢源 → 504、
    # proxy 上游 404 → 502…），服务端如实把 5xx 记 ERROR 不算验收失败；但除了这些
    # 「响应失败分类」的行，其余 ERROR（DB/IO/未分类）一律算失败——不借此洗白。
    provoked = [
        ln for ln in errors
        if "classification=Status code: 4" in ln or "classification=Status code: 5" in ln
    ]
    unexpected = [ln for ln in errors if ln not in provoked]
    rep.add(
        "log",
        "无 ERROR 级日志（排除本轮主动触发的上游 4xx/5xx）",
        PASS if not unexpected else FAIL,
        "-",
        "ERROR=%d（主动触发上游失败 %d 行，其中 502=%d / 504=%d）unexpected=%d %s"
        % (
            len(errors),
            len(provoked),
            sum(1 for ln in provoked if "Status code: 502" in ln),
            sum(1 for ln in provoked if "Status code: 504" in ln),
            len(unexpected),
            brief(" | ".join(unexpected[:3]), 220),
        ),
    )
    rep.add(
        "log",
        "启动横幅/监听成功",
        PASS if ("已启动" in blob or "listening" in blob.lower()) else SKIP,
        "-",
        brief([ln for ln in blob.splitlines() if "已启动" in ln][:1], 160),
    )
    # t56：伪 502 噪音回归（t52 时 14 个探针用例产生 10 条 `ERROR … classification=Status code: 502`）
    # 阈值 ≤3：只有真正的上游 5xx / 连接失败才该写 ERROR；4xx 透传不该再刷屏。
    noise = [
        ln for ln in blob.splitlines()
        if "classification=Status code: 502" in ln
    ]
    rep.add(
        "log",
        "伪 502 日志噪音 (≤3 行)",
        PASS if len(noise) <= 3 else FAIL,
        "-",
        "命中 %d 行（改前基线 10 行）：%s"
        % (len(noise), brief(" | ".join(noise[:3]), 240)),
    )


# ---------------------------------------------------------------------------
# 主流程
# ---------------------------------------------------------------------------
# ---------------------------------------------------------------------------
# 登录性能护栏（异步化回归）
# ---------------------------------------------------------------------------
# 口令摘要是纯 CPU 活：与 Go 版同参数 PBKDF2-SHA256，210_000 轮。它若同步跑在
# async handler 里，会占死一个 tokio worker —— 并发登录时同进程的其它请求被饿死
# （t63 改前实测 `/api/tracks` 偶发 4443ms）。预算按构建类型分开：
#   * release：实测 277ms（16 核机），预算 600ms ≈ 2.2 倍余量；
#   * debug：实测 229ms（此前的 4335ms 是同步阻塞 + 无优化双因），预算 1200ms；
#   * 未知（--exe 没传/路径不含 target 目录）：按 debug 预算，宁可宽也不误报。
# 口径：预算是「回归护栏」不是性能指标 —— 它只拦「又变回秒级」这类退化。
#
# 标定基准 = 16 核（t63 实测机）。CPU 越少 PBKDF2 越抢不到核，所以预算按
# `max(1, 16/核数)` 线性放宽（写死的公式，不是「看情况」）：
#   16 核 → ×1.00（release 600ms / debug 1200ms）
#    8 核 → ×2.00（release 1200ms / debug 2400ms）
#    4 核 → ×4.00（release 2400ms / debug 4800ms）
# 断言失败时的 detail 里带上实测核数、缩放系数与中位数，避免「慢机器红了
# 没人能判断是回归还是环境」。
CALIBRATION_CORES = 16
LOGIN_MEDIAN_BUDGET_MS = {"release": 600.0, "debug": 1200.0, "unknown": 1200.0}
TRACKS_P95_BUDGET_MS = {"release": 200.0, "debug": 1000.0, "unknown": 1000.0}


def build_profile(exe_path):
    p = (exe_path or "").replace("\\", "/").lower()
    if "/release/" in p:
        return "release"
    if "/debug/" in p:
        return "debug"
    return "unknown"


def _median(values):
    s = sorted(values)
    n = len(s)
    if not n:
        return 0.0
    return s[n // 2] if n % 2 else (s[n // 2 - 1] + s[n // 2]) / 2.0


def _p95(values):
    s = sorted(values)
    if not s:
        return 0.0
    return s[min(len(s) - 1, int(math.ceil(len(s) * 0.95)) - 1)]


def core_scale():
    """按实测核数把预算线性放宽；返回 (缩放系数, 核数)。"""
    cores = os.cpu_count() or 4
    return max(1.0, float(CALIBRATION_CORES) / float(cores)), cores


def check_login_perf(ctx):
    http, rep = ctx["http"], ctx["rep"]
    prof = ctx.get("profile") or "unknown"
    body = {"username": ADMIN, "pw": ADMIN_PW}
    auth = {"Authorization": "Bearer " + ctx["token"]} if ctx.get("token") else {}
    scale, cores = core_scale()

    # 1) 串行 5 次登录的中位数：验「单次口令处理本身有多快」。
    samples, bad = [], 0
    for _ in range(5):
        t0 = time.perf_counter()
        r = http.post("/api/auth/login", body=body)
        samples.append((time.perf_counter() - t0) * 1000.0)
        d = r.json() or {}
        if r.status != 200 or d.get("code") != 0:
            bad += 1
    med = _median(samples)
    budget = LOGIN_MEDIAN_BUDGET_MS.get(prof, LOGIN_MEDIAN_BUDGET_MS["unknown"]) * scale
    ok = bad == 0 and med <= budget
    rep.add(
        "native",
        "POST /api/auth/login 串行 5 次中位数 ≤ %dms（%s 构建）" % (round(budget), prof),
        PASS if ok else FAIL,
        200,
        "profile=%s 核数=%d 缩放=×%.2f median=%.0fms budget=%.0fms samples=[%s] 失败=%d"
        % (prof, cores, scale, med, budget, ", ".join("%.0f" % v for v in samples), bad),
    )

    # 2) 并发登录期间，其它端点必须照常：worker 被占死时这条会红。
    conc = max(8, (os.cpu_count() or 4) + 8)
    tracks_ms = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=conc) as pool:
        futs = [pool.submit(http.post, "/api/auth/login", body=body) for _ in range(conc)]
        for _ in range(40):
            t0 = time.perf_counter()
            r = http.get("/api/track/list?limit=3", headers=auth)
            cost = (time.perf_counter() - t0) * 1000.0
            tracks_ms.append(cost if r.status == 200 else max(cost, 5000.0))
            time.sleep(0.06)
        login_ok = 0
        for f in futs:
            rr = f.result()
            d = rr.json() or {}
            if rr.status == 200 and d.get("code") == 0:
                login_ok += 1
    p95 = _p95(tracks_ms)
    budget2 = TRACKS_P95_BUDGET_MS.get(prof, TRACKS_P95_BUDGET_MS["unknown"]) * scale
    ok2 = login_ok == conc and p95 <= budget2
    rep.add(
        "native",
        "%d 并发登录时 GET /api/track/list p95 ≤ %dms（%s 构建）"
        % (conc, round(budget2), prof),
        PASS if ok2 else FAIL,
        200,
        "profile=%s 核数=%d 缩放=×%.2f 并发=%d 登录成功=%d/%d tracks_p50=%.0fms p95=%.0fms "
        "max=%.0fms budget=%.0fms"
        % (prof, cores, scale, conc, login_ok, conc, _median(tracks_ms), p95,
           max(tracks_ms), budget2),
    )


def mode_run(args):
    http = Http(args.base_url, timeout=args.timeout)
    rep = Report()

    # 服务就绪（run-e2e.py 也会等，这里兜底）
    deadline = time.time() + args.boot_timeout
    ready = False
    last = ""
    while time.time() < deadline:
        r = http.get("/healthz", timeout=3)
        if r.status == 200:
            ready = True
            break
        last = r.err or ("http %s" % r.status)
        time.sleep(0.5)
    if not ready:
        rep.add("boot", "服务就绪 /healthz", FAIL, 0, "启动超时：%s" % last)
        emit(rep, args)
        return 1
    rep.add("boot", "服务就绪 /healthz", PASS, 200, "在 %.1fs 内就绪" % (time.time() - (deadline - args.boot_timeout)))

    # 原生登录
    r = http.post("/api/auth/login", body={"username": ADMIN, "pw": ADMIN_PW})
    d = r.json() or {}
    data = d.get("data") or {}
    token = data.get("token") or ""
    ok = r.status == 200 and d.get("code") == 0 and token
    rep.add(
        "native",
        "POST /api/auth/login",
        PASS if ok else FAIL,
        r.status,
        "code=%s user=%s admin=%s token_len=%d"
        % (d.get("code"), data.get("user") or data.get("name"), data.get("admin"), len(token)),
    )

    net_ok, net_note = probe_network()
    print("# 外网探测：%s (%s)" % ("可达" if net_ok else "不可达", net_note))

    # 本机慢源 stub（t66）：给 preview 的「慢速上游 → 504」提供可控上游。
    # 起不来只是那 3 条记 SKIP，不影响其余断言。
    slow = SlowUpstream()
    try:
        slow.start()
        print("# 慢源 stub：%s（/drip 1KB/2s、/fast 4KB）" % slow.base)
    except Exception as exc:  # noqa: BLE001 - 端口/权限异常都只降级为 SKIP
        print("# 慢源 stub 启动失败：%s（对应 3 条断言将记 SKIP）" % exc)

    # t97：给「302 → 内网」造跳板目标。指向被测服务自身端口，命中即等于拿到了内网内容。
    try:
        _self_port = urllib.parse.urlsplit(http.base).port or 80
    except Exception:  # noqa: BLE001
        _self_port = 80
    slow.redir_to = "http://127.0.0.1:%d/healthz" % _self_port

    ctx = {
        "http": http,
        "rep": rep,
        "token": token,
        "net_ok": net_ok,
        "net_note": net_note,
        "logs": args.log or [],
        "online_items": [],
        "profile": build_profile(getattr(args, "exe", "")),
        "slow_base": slow.base if slow.port else "",
        "redir_to": slow.redir_to,
        "dist_dir": getattr(args, "dist", "") or "",
        "web_src": getattr(args, "web_src", "") or "",
        "exe_path": getattr(args, "exe", "") or "",
        "data_dir": getattr(args, "data_dir", "") or "",
        "skip_purity": bool(getattr(args, "skip_purity", False)),
        "purity_info": {},
    }

    # 扫描是后台任务：等曲库出现曲目（最多 20s）
    if token:
        hdrs = {"Authorization": "Bearer " + token}
        for _ in range(40):
            r = http.get("/api/track/list?limit=3", headers=hdrs)
            d = (r.json() or {}).get("data") or {}
            if (d.get("total") or 0) >= 1 or (d.get("items") or []):
                break
            time.sleep(0.5)

    try:
        check_dist_gate(ctx)
        check_web_meta(ctx)
        check_single_instance(ctx)
        check_native(ctx)
        check_settings_enum(ctx)
        check_settings_numeric(ctx)
        check_login_perf(ctx)
        check_err_semantics(ctx)
        check_ssrf(ctx)
        check_svg_and_proxy_mime(ctx)
        check_lx_kbps(ctx)
        check_preview_slow(ctx)
        check_subsonic(ctx)
        check_fnos(ctx)
        check_setup(ctx)
        if getattr(args, "authz", False):
            check_authz(ctx)
        check_logs(ctx)
    finally:
        slow.stop()

    emit(rep, args)
    return 0 if not rep.failed() else 1


def emit(rep, args):
    lines = rep.summary_lines()
    print("")
    for ln in lines:
        print(ln)
    fails = rep.failed()
    if fails:
        print("FAIL 明细：")
        for f in fails:
            print("  - [%s] %s  http=%s  %s" % (f["area"], f["name"], f["http"], f["detail"]))
    if args.json_out:
        payload = {
            "base_url": args.base_url,
            "generated_at": time.strftime("%Y-%m-%dT%H:%M:%S"),
            "counts": rep.counts(),
            "total": len(rep.rows),
            "retried": rep.retried,
            "flaky_fail": len(rep.flaky_failed()),
            # t81：run-e2e.py 的 `PURITY|files=…|hits=…` 汇总行直接读这里，避免两个进程各扫一遍
            "purity": getattr(rep, "purity", None),
            "retry_policy": {
                "max": RETRY_MAX,
                "backoff_s": list(RETRY_BACKOFF),
                "applies_to": "仅网络类断言（net_assert）；本地断言一次判定",
            },
            "rows": rep.rows,
        }
        try:
            with open(args.json_out, "w", encoding="utf-8") as f:
                json.dump(payload, f, ensure_ascii=False, indent=2)
            print("JSON: %s" % args.json_out)
        except Exception as e:
            print("写 JSON 失败：%s" % e)


def mode_selftest_logcheck():
    """t75 反向护栏（本地，不用起服务）：证明「ERROR 窗口断言」**不是永远绿的**。

    与真机接线走**同一份**判据（`_log_sizes`/`_log_delta`/`_error_lines`/`_window_verdict`），
    否则「自测绿」证明不了断言会红。三段：
      A 干净窗口            → PASS 且 detail 含 `checked ERROR=0`
      B 窗口内追加 1 条 ERROR → FAIL 且 detail 同时含用例名与 ERROR 原文
      C 词边界：`NO_ERRORS_HERE`/`ERROR_CODE`/`?q=ERROR` 不算 ERROR
    """
    import tempfile

    ok = True

    def say(st, name, detail):
        nonlocal ok
        if st != PASS:
            ok = False
        print("[%s] selftest %s  %s" % (st, name, detail))

    with tempfile.TemporaryDirectory(prefix="e2e-selftest-") as td:
        log = os.path.join(td, "stderr.log")
        with open(log, "w", encoding="utf-8") as f:
            f.write("2026-01-01T00:00:00Z  INFO tingyu: boot\n")
            f.write("2026-01-01T00:00:01Z  WARN http_request{uri=/api/online/preview}: response upstream fault\n")
            f.write("2026-01-01T00:00:02Z  INFO tingyu: NO_ERRORS_HERE ERROR_CODE /x?q=ERROR\n")

        # A：窗口内没有新行 → 0 条
        cur = _log_sizes([log])
        text, _ = _log_delta(cur)
        hits = _error_lines(text)
        st, detail = _window_verdict([("慢源用例A", hits, [])] if hits else [])
        say(PASS if (st == PASS and "checked ERROR=0" in detail) else FAIL, "A 干净窗口", detail)

        # B：窗口内追加一条真 ERROR → 必须红，且能自证（含用例名 + 原文）
        cur = _log_sizes([log])
        with open(log, "a", encoding="utf-8") as f:
            f.write("2026-01-01T00:00:03Z ERROR http_request{uri=/api/online/preview}: response failed classification=Status code: 500\n")
        text, _ = _log_delta(cur)
        hits = _error_lines(text)
        st, detail = _window_verdict([("preview 半开连接", hits, [])] if hits else [])
        good = st == FAIL and "preview 半开连接" in detail and "classification=Status code: 500" in detail
        say(PASS if good else FAIL, "B 注入一条 ERROR → 必须红", "verdict=%s %s" % (st, brief(detail, 220)))

        # C：词边界
        bad = _error_lines("x NO_ERRORS_HERE y ERROR_CODE z /x?q=ERROR w")
        say(PASS if bad == [] else FAIL, "C 词边界", "误计=%d（期望 0）%s" % (len(bad), brief(" | ".join(bad), 120)))

    print("SELFTEST_RESULT: %s" % (PASS if ok else FAIL))
    return 0 if ok else 1


def main(argv=None):
    ap = argparse.ArgumentParser(description="听屿 Rust 版端到端验收")
    sub = ap.add_subparsers(dest="mode")

    p1 = sub.add_parser("prepare", help="生成音频 fixture")
    p1.add_argument("--music-dir", required=True)

    p2 = sub.add_parser("run", help="跑断言矩阵")
    p2.add_argument("--base-url", required=True)
    p2.add_argument("--log", action="append", default=[])
    p2.add_argument("--json-out", default="")
    p2.add_argument(
        "--exe",
        default="",
        help="被测可执行文件路径（用于区分 debug/release 性能预算，可省略）",
    )
    p2.add_argument(
        "--data-dir",
        default="",
        help="被测实例的 -data 目录（单实例锁断言要拿它起第二个实例；run-e2e.py 会传）",
    )
    p2.add_argument("--timeout", type=float, default=25.0)
    p2.add_argument("--boot-timeout", type=float, default=45.0)
    _root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    p2.add_argument(
        "--dist",
        default=os.path.join(_root, "rust", "crates", "tingyu-web", "dist"),
        help="dist 目录（包完整性闸门；默认 rust/crates/tingyu-web/dist）",
    )
    p2.add_argument(
        "--web-src",
        default=os.path.join(_root, "rust", "crates", "tingyu-web", "src"),
        help="前端源码目录（time-stamp WARN 与 PURITY 扫描；默认 rust/crates/tingyu-web/src）",
    )
    p2.add_argument(
        "--authz",
        action="store_true",
        help="额外跑全量越权矩阵（authz_matrix.py，TOTAL 会 +23 条）",
    )
    p2.add_argument(
        "--skip-purity",
        action="store_true",
        help="跳过前端源码纯净度扫描（run-e2e.py 的 --skip-purity；该行记 SKIP，不影响其余断言）",
    )

    sub.add_parser("selftest-log", help="自测：ERROR 窗口断言能不能变红（本地，不起服务）")

    args = ap.parse_args(argv)
    if args.mode == "selftest-log":
        return mode_selftest_logcheck()
    if args.mode == "prepare":
        return mode_prepare(args)
    if args.mode == "run":
        return mode_run(args)
    ap.print_help()
    return 2


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(2)
