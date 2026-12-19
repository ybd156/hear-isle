#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""听屿 Rust 服务端性能探针（纯标准库，无第三方依赖）。

用途：一条命令复算 docs/performance.md 里的核心数字。

    python tools/verify/perf_probe.py \
        --bin D:/AItool/rust/target-perf/release/tingyu.exe --label release

设计要点
--------
* **只打 127.0.0.1 上自己起的实例**，端口自动挑，数据目录在 %TEMP% 下，测完可 `--clean`。
* **开放回路（open-loop）限速**：按固定 QPS 排时刻表发请求，而不是「N 个线程猛打」。
  线程池一饱和延迟就会自我掩盖，看不出真实的服务端排队。这里用一个全局 slot 计数器，
  每个 slot 有自己的发送时刻 t0 + i/qps；worker 抢 slot 后睡到点再打。
* **每线程一条 keep-alive 连接**（真实客户端行为），不搞「每请求重新三次握手」。
* RSS / CPU 用 Win32 `GetProcessMemoryInfo` / `GetProcessTimes`，采样线程与压测并行。
* 输出两类：人看的表格行 `PERF|case=…|p50=…|p95=…|rss=…`，以及 `--json` 落盘的原始明细。

夹具
----
* 合成 WAV（0.2s@8kHz mono 16bit = 3244 字节），只造文件名不造标签；
* 先起一个空库实例把 admin 用户/目录骨架落地，存成「基座模板」，之后每个用例复制模板
  → 冷启动计时里不含 PBKDF2 建用户的开销（这点在报告里写明）；
* 库模板（3 / 1000 / 5000 首）用真扫描器扫出来，落到 `<tmp>/data/libN`，可重复使用；
* 封面夹具直接写进 `<data>/covers/perf-cover.jpg`，走 CoverStore 的「直读」分支。

用法示例
--------
    # 全量（约 6~10 分钟，release）
    python tools/verify/perf_probe.py --bin .../release/tingyu.exe --label release

    # 只测 API 阶梯
    python tools/verify/perf_probe.py --bin ... --only ladder

    # 常驻内存趋势（10 分钟）
    python tools/verify/perf_probe.py --bin ... --only idle --idle-min 10

    # 用完清理临时数据
    python tools/verify/perf_probe.py --clean
"""

from __future__ import annotations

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
from typing import Any, Dict, List, Optional, Tuple

# ─────────────────────────────── 平台计量 ────────────────────────────────
IS_WIN = os.name == "nt"

if IS_WIN:
    import ctypes
    from ctypes import wintypes as wt

    _k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    _psapi = ctypes.WinDLL("psapi", use_last_error=True)

    class _PMC(ctypes.Structure):
        _fields_ = [
            ("cb", wt.DWORD),
            ("PageFaultCount", wt.DWORD),
            ("PeakWorkingSetSize", ctypes.c_size_t),
            ("WorkingSetSize", ctypes.c_size_t),
            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
            ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
            ("PagefileUsage", ctypes.c_size_t),
            ("PeakPagefileUsage", ctypes.c_size_t),
            ("PrivateUsage", ctypes.c_size_t),
        ]

    class _FT(ctypes.Structure):
        _fields_ = [("lo", wt.DWORD), ("hi", wt.DWORD)]

        def secs(self) -> float:
            return ((self.hi << 32) | self.lo) / 1e7

    class ProcMeter:
        """一个进程的 RSS / CPU 秒数读数。"""

        def __init__(self, pid: int):
            self.pid = pid
            self.handle = _k32.OpenProcess(0x1000 | 0x0400, False, pid)
            if not self.handle:
                raise OSError(f"OpenProcess({pid}) 失败: {ctypes.get_last_error()}")

        def rss(self) -> int:
            pmc = _PMC()
            pmc.cb = ctypes.sizeof(_PMC)
            if not _psapi.GetProcessMemoryInfo(self.handle, ctypes.byref(pmc), pmc.cb):
                return 0
            return int(pmc.WorkingSetSize)

        def cpu(self) -> float:
            c, e, k, u = _FT(), _FT(), _FT(), _FT()
            if not _k32.GetProcessTimes(
                self.handle, ctypes.byref(c), ctypes.byref(e), ctypes.byref(k), ctypes.byref(u)
            ):
                return 0.0
            return k.secs() + u.secs()

        def close(self) -> None:
            if self.handle:
                _k32.CloseHandle(self.handle)
                self.handle = 0

else:  # pragma: no cover - 只为让脚本在非 Windows 上不炸
    class ProcMeter:  # type: ignore
        def __init__(self, pid: int):
            self.pid = pid

        def rss(self) -> int:
            try:
                with open(f"/proc/{self.pid}/status", "r", encoding="utf-8") as fh:
                    for line in fh:
                        if line.startswith("VmRSS:"):
                            return int(line.split()[1]) * 1024
            except OSError:
                pass
            return 0

        def cpu(self) -> float:
            try:
                with open(f"/proc/{self.pid}/stat", "r", encoding="utf-8") as fh:
                    parts = fh.read().split()
                return (int(parts[13]) + int(parts[14])) / os.sysconf("SC_CLK_TCK")
            except (OSError, IndexError, ValueError):
                return 0.0

        def close(self) -> None:
            pass


# ─────────────────────────────── 统计工具 ────────────────────────────────


def pct(sorted_vals: List[float], q: float) -> float:
    """最近秩法百分位（与常见压测工具口径一致，无需插值）。"""
    if not sorted_vals:
        return 0.0
    if q <= 0:
        return sorted_vals[0]
    idx = int(round(q * (len(sorted_vals) - 1)))
    idx = max(0, min(len(sorted_vals) - 1, idx))
    return sorted_vals[idx]


def summarize(lat: List[float]) -> Dict[str, float]:
    if not lat:
        return {"n": 0, "p50": 0.0, "p95": 0.0, "p99": 0.0, "min": 0.0, "max": 0.0, "stdev": 0.0}
    s = sorted(lat)
    n = len(s)
    mean = sum(s) / n
    var = sum((x - mean) ** 2 for x in s) / n
    return {
        "n": n,
        "p50": pct(s, 0.50),
        "p95": pct(s, 0.95),
        "p99": pct(s, 0.99),
        "min": s[0],
        "max": s[-1],
        "mean": mean,
        "stdev": var ** 0.5,
    }


def ms(x: float) -> float:
    return round(x * 1000.0, 3)


def mb(x: float) -> float:
    return round(x / (1024.0 * 1024.0), 2)


# ─────────────────────────────── HTTP ────────────────────────────────────


class Clerk:
    """一个 keep-alive 连接的极简 HTTP 客户端（控制面用）。"""

    def __init__(self, host: str, port: int, token: Optional[str] = None, timeout: float = 120.0):
        self.host = host
        self.port = port
        self.token = token
        self.timeout = timeout
        self.conn: Optional[http.client.HTTPConnection] = None

    def _get(self) -> http.client.HTTPConnection:
        if self.conn is None:
            self.conn = http.client.HTTPConnection(self.host, self.port, timeout=self.timeout)
        return self.conn

    def close(self) -> None:
        if self.conn is not None:
            try:
                self.conn.close()
            except Exception:
                pass
            self.conn = None

    def req(
        self,
        method: str,
        path: str,
        body: Optional[bytes] = None,
        headers: Optional[Dict[str, str]] = None,
        retry: bool = False,
    ) -> Tuple[int, bytes, Dict[str, str], float]:
        hdrs = {"Accept": "*/*", "User-Agent": "tingyu-perf/1.0"}
        if self.token:
            hdrs["Authorization"] = "Bearer " + self.token
        if headers:
            hdrs.update(headers)
        if body is not None:
            hdrs.setdefault("Content-Type", "application/json")
        t0 = time.perf_counter()
        try:
            c = self._get()
            c.request(method, path, body=body, headers=hdrs)
            r = c.getresponse()
            data = r.read()
            el = time.perf_counter() - t0
            return r.status, data, {k.lower(): v for k, v in r.getheaders()}, el
        except Exception:
            self.close()
            if not retry:
                raise
            c = self._get()
            c.request(method, path, body=body, headers=hdrs)
            r = c.getresponse()
            data = r.read()
            el = time.perf_counter() - t0
            return r.status, data, {k.lower(): v for k, v in r.getheaders()}, el

    # 便捷封装 -------------------------------------------------------------
    def get_json(self, path: str, retry: bool = False) -> Tuple[int, Any]:
        st, data, _, _ = self.req("GET", path, retry=retry)
        try:
            return st, json.loads(data.decode("utf-8"))
        except Exception:
            return st, None

    def post_json(self, path: str, payload: Any, retry: bool = False) -> Tuple[int, Any]:
        body = json.dumps(payload).encode("utf-8")
        st, data, _, _ = self.req("POST", path, body=body, retry=retry)
        try:
            return st, json.loads(data.decode("utf-8"))
        except Exception:
            return st, None


def free_port() -> int:
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


# ─────────────────────────────── 服务进程 ────────────────────────────────


class ServerDied(RuntimeError):
    pass


class Server:
    """自起一个 tingyu.exe，负责就绪探测 / 停止 / 日志落盘。

    `Server.kind` 决定命令行形状：`rust`（-port，`-music`）或 `go`（-addr host:port，`-library`）。
    """

    kind = "rust"

    def __init__(
        self,
        exe: str,
        data_dir: str,
        music: Optional[str] = None,
        env: Optional[Dict[str, str]] = None,
        tag: str = "srv",
        log_dir: Optional[str] = None,
    ):
        self.exe = exe
        self.data_dir = data_dir
        self.music = music
        self.port = free_port()
        self.tag = tag
        self.log_path = os.path.join(
            log_dir or os.path.join(tempfile.gettempdir(), "tingyu-perf", "logs"), f"{tag}-{self.port}.log"
        )
        self._env = dict(os.environ)
        if env:
            self._env.update(env)
        self.proc: Optional[subprocess.Popen] = None
        self.meter: Optional[ProcMeter] = None
        self._logfh = None
        self.clerk: Optional[Clerk] = None

    @property
    def base(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def cmd(self) -> List[str]:
        if Server.kind == "go":
            c = [self.exe, "-data", self.data_dir, "-addr", f"127.0.0.1:{self.port}",
                 "-scan-interval", "0", "-log-file", self.log_path]
            if self.music:
                c += ["-library", self.music]
            return c
        c = [self.exe, "-data", self.data_dir, "-addr", "127.0.0.1", "-port", str(self.port),
             "-log", "warn", "-scan-interval", "0"]
        if self.music:
            c += ["-music", self.music]
        return c

    # 就绪：/healthz 通就算可用 -------------------------------------------
    def _alive(self) -> bool:
        try:
            s = socket.create_connection(("127.0.0.1", self.port), timeout=0.25)
        except OSError:
            return False
        try:
            s.sendall(b"GET /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            s.settimeout(0.5)
            head = s.recv(96)
            first = head.split(b"\r\n", 1)[0]
            if not first.startswith(b"HTTP/1.1 "):
                return False
            try:
                code = int(first.split()[1])
            except (IndexError, ValueError):
                return False
            # 404 也说明 HTTP 面已经起来了（Go 版没有 /healthz）
            return 200 <= code < 500
        except OSError:
            return False
        finally:
            try:
                s.close()
            except OSError:
                pass

    def start(self, timeout: float = 120.0) -> float:
        """返回「进程启动 → /healthz 可用」秒数。"""
        os.makedirs(os.path.dirname(self.log_path), exist_ok=True)
        self._logfh = open(self.log_path, "wb")
        flags = 0
        if IS_WIN:
            flags = 0x08000000  # CREATE_NO_WINDOW
        t0 = time.perf_counter()
        self.proc = subprocess.Popen(
            self.cmd(),
            cwd=self.data_dir,
            env=self._env,
            stdout=self._logfh,
            stderr=subprocess.STDOUT,
            creationflags=flags,
        )
        self.meter = ProcMeter(self.proc.pid)
        deadline = t0 + timeout
        while time.perf_counter() < deadline:
            if self.proc.poll() is not None:
                raise ServerDied(
                    f"{self.tag}: 进程在就绪前退出 code={self.proc.returncode}\n{self.tail_log()}"
                )
            if self._alive():
                ready = time.perf_counter() - t0
                self.clerk = Clerk("127.0.0.1", self.port)
                return ready
            time.sleep(0.002)
        raise ServerDied(f"{self.tag}: {timeout}s 内没就绪\n{self.tail_log()}")

    def tail_log(self, n: int = 2000) -> str:
        try:
            with open(self.log_path, "rb") as fh:
                return fh.read()[-n:].decode("utf-8", "replace")
        except OSError:
            return "<无日志>"

    def login(self, user: str = "admin", pw: str = "admin") -> str:
        assert self.clerk
        st, body = self.clerk.post_json(
            "/api/auth/login", {"username": user, "pw": pw}, retry=True
        )
        if st != 200 or not isinstance(body, dict):
            raise RuntimeError(f"{self.tag}: 登录失败 st={st} body={str(body)[:300]}\n{self.tail_log()}")
        data = body.get("data") or {}
        token = data.get("token") or ""
        if not token:
            raise RuntimeError(f"{self.tag}: 登录响应没有 token: {str(body)[:300]}")
        self.clerk.token = token
        return token

    def rss(self) -> int:
        return self.meter.rss() if self.meter else 0

    def cpu(self) -> float:
        return self.meter.cpu() if self.meter else 0.0

    def stop(self) -> None:
        if self.clerk:
            self.clerk.close()
            self.clerk = None
        if self.proc and self.proc.poll() is None:
            try:
                self.proc.terminate()
            except Exception:
                pass
            try:
                self.proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                try:
                    self.proc.kill()
                    self.proc.wait(timeout=5)
                except Exception:
                    pass
        # LX 的 node 宿主是被服务端拉起来的子进程，terminate 服务端不一定带走它，
        # 而它 cwd 落在 data 目录里 → 留着会让下一次 copy_tree/rmtree 撞句柄。
        try:
            subprocess.run(
                ["powershell", "-NoProfile", "-Command",
                 "Get-CimInstance Win32_Process -Filter \"Name='node.exe'\" | "
                 f"Where-Object {{ $_.CommandLine -like '*{os.path.basename(self.data_dir)}*' }} | "
                 "ForEach-Object { Stop-Process -Id $_.ProcessId -Force }"],
                capture_output=True, timeout=20)
        except Exception:
            pass
        if self.meter:
            self.meter.close()
            self.meter = None
        if self._logfh:
            self._logfh.close()
            self._logfh = None


class Sampler(threading.Thread):
    """与压测并行的 RSS / CPU 峰值采样。"""

    def __init__(self, srv: Server, interval: float = 0.2):
        super().__init__(daemon=True)
        self.srv = srv
        self.interval = interval
        self.peak_rss = 0
        self.peak_cpu = 0.0
        self._halt = threading.Event()
        self._cpu0 = srv.cpu()
        self._t0 = time.perf_counter()

    def run(self) -> None:
        while not self._halt.is_set():
            rss = self.srv.rss()
            if rss > self.peak_rss:
                self.peak_rss = rss
            wall = time.perf_counter() - self._t0
            if wall > 0.2:
                used = self.srv.cpu() - self._cpu0
                load = 100.0 * used / wall
                if load > self.peak_cpu:
                    self.peak_cpu = load
            self._halt.wait(self.interval)

    def stop(self) -> Tuple[int, float]:
        self._halt.set()
        self.join(timeout=2.0)
        # 收尾再补一次，避免短用例采样不到峰值
        rss = self.srv.rss()
        if rss > self.peak_rss:
            self.peak_rss = rss
        wall = time.perf_counter() - self._t0
        if wall > 0.2:
            load = 100.0 * (self.srv.cpu() - self._cpu0) / wall
            if load > self.peak_cpu:
                self.peak_cpu = load
        return self.peak_rss, self.peak_cpu


# ───────────────────────── 开放回路压测 ─────────────────────────


def load_test(
    port: int,
    path: str,
    qps: float,
    duration: float,
    token: Optional[str] = None,
    headers: Optional[Dict[str, str]] = None,
    warm: float = 0.5,
    threads: Optional[int] = None,
    host: str = "127.0.0.1",
) -> Dict[str, Any]:
    """固定 QPS 排时刻表打一条路径；返回延迟分布 + 错误率 + 有效 QPS。

    时刻表：slot i 的目标时刻 = t0 + warm + i/qps。worker 抢到 slot 后就睡到点再发。
    `warm` 秒内的请求算预热，丢弃统计（但连接留在池里）。
    """
    total = int(round(qps * duration))
    warm_slots = int(round(qps * warm))
    slots = total + warm_slots
    nthreads = threads or max(4, min(int(qps) or 4, 32))

    lat: List[float] = []
    errs: List[str] = []
    lock = threading.Lock()
    next_slot = [0]
    t0 = time.perf_counter() + 0.05

    def worker() -> None:
        clerk = Clerk(host, port, token=token, timeout=60.0)
        hdrs = dict(headers or {})
        while True:
            with lock:
                i = next_slot[0]
                next_slot[0] += 1
            if i >= slots:
                break
            target = t0 + warm + i / qps
            d = target - time.perf_counter()
            if d > 0:
                time.sleep(d)
            try:
                req_path = path.replace("{i}", str(i)) if "{i}" in path else path
                st, body, _h, el = clerk.req("GET", req_path, headers=hdrs)
                measured = i >= warm_slots
                if measured:
                    if 200 <= st < 400:
                        with lock:
                            lat.append(el)
                    else:
                        with lock:
                            errs.append(f"{st}")
            except Exception as exc:  # noqa: BLE001
                clerk.close()
                if i >= warm_slots:
                    with lock:
                        errs.append(type(exc).__name__)
        clerk.close()

    workers = [threading.Thread(target=worker, daemon=True) for _ in range(nthreads)]
    wall0 = time.perf_counter()
    for w in workers:
        w.start()
    for w in workers:
        w.join(timeout=duration + warm + 120)
    wall = time.perf_counter() - wall0

    s = summarize(lat)
    ok_n = len(lat)
    return {
        "qps_target": qps,
        "duration": duration,
        "n_ok": ok_n,
        "n_err": len(errs),
        "err_rate": (len(errs) / (ok_n + len(errs))) if (ok_n + len(errs)) else 0.0,
        "err_kinds": sorted(set(errs))[:5],
        "p50_ms": ms(s["p50"]),
        "p95_ms": ms(s["p95"]),
        "p99_ms": ms(s["p99"]),
        "min_ms": ms(s["min"]),
        "max_ms": ms(s["max"]),
        "stdev_ms": ms(s["stdev"]),
        "achieved_qps": round(ok_n / duration, 1) if duration > 0 else 0.0,
        "wall": round(wall, 2),
    }


def spot(client: Clerk, path: str, n: int = 20, headers: Optional[Dict[str, str]] = None,
         vary: bool = False,
         method: str = "GET") -> Dict[str, Any]:
    """闭环串行采样：适合「只看单请求代价」的场景（在线/LX/封面）。"""
    lat: List[float] = []
    errs: List[Any] = []
    codes: List[int] = []
    for k in range(n):
        try:
            req_path = path.replace("{i}", str(k)) if vary else path
            st, _body, _h, el = client.req(method, req_path, headers=headers, retry=True)
            codes.append(st)
            if 200 <= st < 400:
                lat.append(el)
            else:
                errs.append(st)
        except Exception as exc:  # noqa: BLE001
            errs.append(type(exc).__name__)
            client.close()
    s = summarize(lat)
    return {
        "n_ok": len(lat),
        "n_err": len(errs),
        "err_kinds": sorted({str(e) for e in errs})[:6],
        "codes": sorted(set(codes)),
        "p50_ms": ms(s["p50"]),
        "p95_ms": ms(s["p95"]),
        "max_ms": ms(s["max"]),
        "stdev_ms": ms(s["stdev"]),
    }


# ─────────────────────────────── 夹具 ────────────────────────────────


WAV_HDR = None


def wav_bytes(seconds: float = 0.2, rate: int = 8000) -> bytes:
    """0.2s 8kHz mono 16bit 的正经 WAV（3244 字节）。"""
    import math

    frames = int(seconds * rate)
    data = bytearray()
    for i in range(frames):
        v = int(12000 * math.sin(2 * math.pi * 440 * i / rate))
        data += struct.pack("<h", v)
    header = b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVE"
    header += b"fmt " + struct.pack("<IHHIIHH", 16, 1, 1, rate, rate * 2, 2, 16)
    header += b"data" + struct.pack("<I", len(data))
    return header + bytes(data)


def ensure_music(root: str, n: int) -> str:
    """生成 n 个 WAV（幂等：目录已足量就直接用）。"""
    d = os.path.join(root, "music", f"n{n}")
    marker = os.path.join(d, ".complete")
    if os.path.exists(marker):
        return d
    if os.path.isdir(d):
        shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d, exist_ok=True)
    blob = wav_bytes()
    for i in range(n):
        artist = f"Artist{i % 20:02d}"
        title = f"Track{i:05d}"
        with open(os.path.join(d, f"{artist} - {title}.wav"), "wb") as fh:
            fh.write(blob)
    open(marker, "w").close()
    return d


def ensure_music_split(root: str, n: int, dirs: int) -> str:
    """同一批文件摊到 `dirs` 个子目录里 —— 用来验证「每文件一次 read_dir」的放大。"""
    d = os.path.join(root, "music", f"s{n}x{dirs}")
    marker = os.path.join(d, ".complete")
    if os.path.exists(marker):
        return d
    shutil.rmtree(d, ignore_errors=True)
    blob = wav_bytes()
    per = max(1, n // dirs)
    idx = 0
    for k in range(dirs):
        sub = os.path.join(d, f"d{k:02d}")
        os.makedirs(sub, exist_ok=True)
        for _ in range(per):
            if idx >= n:
                break
            with open(os.path.join(sub, f"Artist{idx % 20:02d} - Track{idx:05d}.wav"), "wb") as fh:
                fh.write(blob)
            idx += 1
    open(marker, "w").close()
    return d


def fresh_dir(path: str) -> str:
    shutil.rmtree(path, ignore_errors=True)
    os.makedirs(path, exist_ok=True)
    return path


def copy_tree(src: str, dst: str) -> str:
    shutil.rmtree(dst, ignore_errors=True)
    # 可重跑：同一 label 反复跑不该因残留目录/句柄炸掉
    for _ in range(5):
        shutil.rmtree(dst, ignore_errors=True)
        if not os.path.exists(dst):
            break
        time.sleep(0.2)
    shutil.copytree(src, dst, dirs_exist_ok=True)
    return dst


def dir_size(path: str) -> int:
    total = 0
    for base, _dirs, files in os.walk(path):
        for f in files:
            try:
                total += os.path.getsize(os.path.join(base, f))
            except OSError:
                pass
    return total


# ─────────────────────────────── 用例 ────────────────────────────────


class Probe:
    def __init__(self, args: argparse.Namespace):
        self.args = args
        self.root = args.tmp or os.path.join(tempfile.gettempdir(), "tingyu-perf")
        self.bin = args.bin
        self.label = args.label
        self.results: List[Dict[str, Any]] = []
        self.cases: List[str] = []
        self.meta: Dict[str, Any] = {}
        os.makedirs(self.root, exist_ok=True)
        self.fixtures = os.path.join(self.root, "fixtures")

    # -- 记录 --------------------------------------------------------------
    def record(self, case: str, kind: str, data: Dict[str, Any], note: str = "",
               rss_peak: Optional[int] = None, cpu_peak: Optional[float] = None) -> None:
        row = {"case": case, "kind": kind, "label": self.label, **data}
        if rss_peak is not None:
            row["rss_peak_mb"] = mb(rss_peak)
        if cpu_peak is not None:
            row["cpu_peak_pct"] = round(cpu_peak, 1)
        if note:
            row["note"] = note
        self.results.append(row)
        print(self.fmt(row), flush=True)

    @staticmethod
    def fmt(row: Dict[str, Any]) -> str:
        bits = [f"PERF|case={row['case']}"]
        for k in ("p50_ms", "p95_ms", "p99_ms", "max_ms", "stdev_ms"):
            if k in row:
                bits.append(f"{k[:-3]}={row[k]}")
        if "rss_peak_mb" in row:
            bits.append(f"rss={row['rss_peak_mb']}MB")
        if "rss_mb" in row:
            bits.append(f"rss={row['rss_mb']}MB")
        if "cpu_peak_pct" in row:
            bits.append(f"cpu={row['cpu_peak_pct']}%")
        if "n_ok" in row:
            bits.append(f"n={row['n_ok']}")
        if row.get("n_err"):
            bits.append(f"err={row['n_err']}({','.join(str(x) for x in row.get('err_kinds', []))})")
        if "qps_target" in row:
            bits.append(f"qps={row['qps_target']}")
        if "achieved_qps" in row:
            bits.append(f"achieved={row['achieved_qps']}")
        if "value" in row:
            bits.append(f"value={row['value']}")
        if row.get("note"):
            bits.append(f"note={row['note']}")
        return "|".join(str(b) for b in bits)

    # -- 基座模板 ----------------------------------------------------------
    def ensure_base(self) -> str:
        """空库跑一次的模板：admin 用户 + 目录骨架（library.json / covers / lx …）。"""
        base = os.path.join(self.root, "base")
        stamp = os.path.join(base, ".ready")
        if os.path.exists(stamp):
            return base
        d = fresh_dir(base)
        srv = Server(self.bin, d, tag="base", log_dir=os.path.join(self.root, "logs"))
        srv.start()
        try:
            srv.login()
        finally:
            srv.stop()
        time.sleep(0.2)
        for junk in os.listdir(d):
            if junk.startswith("library.json.bak"):
                pass
        open(stamp, "w").close()
        return base

    def ensure_lib(self, n: int) -> Tuple[str, str]:
        """返回 (data_dir 模板, music_dir)。模板里的 roots 指向 fixtures 下的 music 目录。"""
        music = ensure_music(self.fixtures, n) if n else ""
        data = os.path.join(self.root, "data", f"lib{n}")
        stamp = os.path.join(data, ".ready")
        if os.path.exists(stamp):
            return data, music
        base = self.ensure_base()
        copy_tree(base, data)
        os.remove(os.path.join(data, ".ready")) if os.path.exists(os.path.join(data, ".ready")) else None
        srv = Server(self.bin, data, music=music or None, tag=f"build{n}",
                     log_dir=os.path.join(self.root, "logs"))
        srv.start()
        try:
            srv.login()
            if n:
                self.wait_scan(srv, expect=n, timeout=1800, require_move=False)
        finally:
            srv.stop()
        open(stamp, "w").close()
        return data, music

    @staticmethod
    def mp3_audio() -> bytes:
        """真实 mp3 音频负载。

        合成帧只够 Go 版读标签：Rust 侧的 lofty 在帧不合法时整体解析失败，
        专辑/艺术家会退化成空串（实测 `album="" artist=""`，全部并成「未知专辑」）。
        所以用 ffmpeg 造过一次的小模板（`%TEMP%\\tingyu-perf-mp3top\\tpl.mp3`，
        0.2 s 静音、32 kbps、1.7 KB），之后每首只重写前面的 ID3 标签、复用这段音频。
        """
        tpl = os.path.join(tempfile.gettempdir(), "tingyu-perf-mp3top", "tpl.mp3")
        try:
            with open(tpl, "rb") as fh:
                raw = fh.read()
            # 帧同步字不是只有 `FF FB`：ffmpeg 这份模板是 MPEG-2.5（`FF E3`）。
            # 判据放宽成「0xFF + 高 3 位全 1」。
            for i in range(len(raw) - 1):
                if raw[i] == 0xFF and (raw[i + 1] & 0xE0) == 0xE0:
                    return raw[i:]
        except OSError:
            pass
        return b"\xff\xfb\x90\x00" + b"\x00" * 413

    @staticmethod
    def mp3_bytes(title: str, artist: str, album: str, audio: bytes = b"") -> bytes:
        """一小段带 ID3v2.4 标签的「mp3」：读标签用，不用来听。

        为什么要它：`wav` 没标签，而 **Go 版的专辑/艺术家只来自标签**
        （`meta.go` 读 tag，缺专辑只交给在线补全链路 `cover_enrich` 去刮，没有「按目录名兜底」），
        所以拿无标签 wav 测 `/api/albums`、`/api/search` 时 Go 侧恒为 0 专辑 —— 不能同口径比。
        这里手写 ID3v2.4（UTF-8，`TIT2/TPE1/TALB`）+ 一个 417 字节的 MPEG-1 Layer III 帧，
        两个版本的扫描器都能从中拿到标题/艺术家/专辑（时长会是 0.03 s 左右，不影响索引计数）。
        """

        def syncsafe(n: int) -> bytes:
            return bytes([(n >> 21) & 0x7F, (n >> 14) & 0x7F, (n >> 7) & 0x7F, n & 0x7F])

        # 用 ID3v2.3 + 编码 0（ISO-8859-1）：夹具的标题/艺术家/专辑都是 ASCII，
        # 这样最保守 —— v2.4 的 UTF-8 编码位（0x03）在个别老旧读标签实现里会被忽略。
        frames = b""
        for fid, text in (("TIT2", title), ("TPE1", artist), ("TALB", album)):
            body = b"\x00" + text.encode("latin-1", "replace")
            # v2.3 的帧长是**普通 4 字节大端**，不是 syncsafe（那是 v2.4 的规矩）。
            frames += fid.encode("ascii") + len(body).to_bytes(4, "big") + b"\x00\x00" + body
        tag = b"ID3\x03\x00\x00" + syncsafe(len(frames)) + frames
        return tag + (audio or (b"\xff\xfb\x90\x00" + b"\x00" * 413))

    @staticmethod
    def set_roots(data_dir: str, music: str) -> None:
        """把 `library.json` 的 `roots` 指向本次夹具目录。

        必须改配置、不能只靠命令行：两个版本的行为都是「配置里已经有 roots 就听配置的」，
        `-library` / `-music` 只在**空配置**时生效。`ensure_base()` 是用「无音乐目录」建的，
        所以拿它复制出来的 data 目录如果不改 roots，被测实例会去扫一个不存在的
        `/music`（Go 日志：`曲库目录不可用：/music`、`共 0`）—— 那样测出来的是空库。
        """
        path = os.path.join(data_dir, "library.json")
        with open(path, "r", encoding="utf-8") as fh:
            doc = json.load(fh)
        doc["roots"] = [music]
        with open(path, "w", encoding="utf-8") as fh:
            json.dump(doc, fh, ensure_ascii=False)

    def ensure_music_albums(self, albums: int, per: int) -> str:
        """`albums` 张专辑 × `per` 首（`ArtistNN/AlbumNNNN/Track…`）。

        为什么不用 `ensure_music`：那个夹具全部平铺在**一个**目录里、
        文件名是 `ArtistNN - TrackNNNNN.wav`，扫出来的专辑数只有个位数，
        拿它测 `/api/albums` 的分页/排序等于没测（t140 踩过同一个坑）。
        这里让每张专辑独占一个父目录，专辑数 = `albums`。

        `--fmt mp3` 写**带 ID3 标签**的小 mp3（见 `mp3_bytes`）：Go 版的专辑/艺术家
        只认标签，无标签 wav 会让 Go 侧 albums=0、两边的 `/api/albums` 完全不可比。
        """
        fmt = getattr(self.args, "fmt", "wav") or "wav"
        d = os.path.join(self.fixtures, "music", f"a{albums}x{per}-{fmt}v4")
        marker = os.path.join(d, ".complete")
        if os.path.exists(marker):
            return d
        shutil.rmtree(d, ignore_errors=True)
        blob = wav_bytes()
        audio = self.mp3_audio() if fmt == "mp3" else b""
        for a in range(albums):
            artist = f"Artist{a % 25:02d}"  # 25 艺术家 × N 专辑：艺术家维度不至于只有 1 个
            album = f"Album{a:04d}"
            sub = os.path.join(d, artist, album)
            os.makedirs(sub, exist_ok=True)
            for k in range(per):
                title = f"Track{a:04d}-{k:02d}"
                if fmt == "mp3":
                    with open(os.path.join(sub, title + ".mp3"), "wb") as fh:
                        fh.write(self.mp3_bytes(title, artist, album, audio))
                else:
                    with open(os.path.join(sub, title + ".wav"), "wb") as fh:
                        fh.write(blob)
        open(marker, "w").close()
        return d

    @staticmethod
    def scan_state(srv: Server) -> Dict[str, Any]:
        assert srv.clerk
        st, body = srv.clerk.get_json("/api/scan", retry=True)
        return (body or {}).get("data") or body or {}

    @staticmethod
    def wait_scan(srv: Server, expect: Optional[int] = None, timeout: float = 900.0,
                  prev_started: Optional[int] = None,
                  require_move: bool = True) -> Dict[str, Any]:
        """等一次扫描结束（判据同 `wait_scan_cycle`，另可要求 done 达到 expect）。"""
        deadline = time.time() + timeout
        last: Dict[str, Any] = {}
        saw = False
        while time.time() < deadline:
            last = Probe.scan_state(srv)
            done = int(last.get("done") or 0)
            if last.get("running"):
                saw = True
            elif (saw or not require_move) and (expect is None or done >= expect):
                return last
            time.sleep(0.01)
        raise RuntimeError(f"扫描超时：{last}")

    @staticmethod
    def wait_scan_cycle(srv: Server, timeout: float = 120.0, poll: float = 0.004) -> bool:
        """等到「这一轮扫描跑完」：先看到 running=True，再看到 running=False。

        不能用 startedAt / added / updated 判定：`startedAt` 是**秒**粒度（连续几次
        40ms 的增量扫会撞在同一秒里），而 added/updated 是**每轮重置**的计数（每轮都
        恰好是 1，前后相等反而看不出变化）。只有 running 翻转是每轮必然发生的。
        """
        deadline = time.time() + timeout
        saw = False
        while time.time() < deadline:
            st = Probe.scan_state(srv)
            if st.get("running"):
                saw = True
            elif saw:
                return True
            time.sleep(poll)
        return False

    @staticmethod
    def wait_running(srv: Server, want: bool = True, timeout: float = 15.0) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            if bool(Probe.scan_state(srv).get("running")) is want:
                return True
            time.sleep(0.01)
        return False

    def boot_once(self, data_template: str, tag: str, settle: float = 2.0) -> Dict[str, Any]:
        """复制模板 → 起 → 量就绪 → 采样 RSS → 停。"""
        work = os.path.join(self.root, "work", tag)
        copy_tree(data_template, work)
        srv = Server(self.bin, work, tag=tag, log_dir=os.path.join(self.root, "logs"))
        try:
            ready = srv.start()
            rss0 = srv.rss()
            time.sleep(settle)
            rss1 = srv.rss()
            cpu = srv.cpu()
        finally:
            srv.stop()
        return {
            "ready_ms": ms(ready),
            "rss_boot_mb": mb(rss0),
            "rss_settle_mb": mb(rss1),
            "cpu_boot_s": round(cpu, 3),
        }

    # -- 1. 冷启动 ---------------------------------------------------------
    def case_boot(self) -> None:
        n_samples = self.args.boot_samples
        for n in (0, 3, 1000):
            print(f"BEGIN|boot{n}", flush=True)
            data, _music = self.ensure_lib(n)
            samples = []
            for i in range(n_samples):
                samples.append(self.boot_once(data, f"boot{n}-{i}"))
            for key in ("ready_ms", "rss_settle_mb"):
                vals = [s[key] for s in samples]
                st = summarize(vals)
                self.record(
                    f"boot{n}.{key}", "boot",
                    {"p50_ms": st["p50"] if key.endswith("ms") else st["p50"],
                     "p95_ms": st["p95"] if key.endswith("ms") else st["p95"],
                     "max_ms": st["max"] if key.endswith("ms") else st["max"],
                     "stdev_ms": st["stdev"] if key.endswith("ms") else st["stdev"],
                     "n_ok": st["n"],
                     "min_ms": st["min"] if key.endswith("ms") else st["min"]},
                    note=f"{n} 首库，{n_samples} 次取中位/百分位，含进程创建+就绪探测",
                )
            # 单列一档绝对值，便于报告里直接引用
            self.record(
                f"boot{n}.abs", "boot",
                {"value": f"ready_p50={samples[0]['ready_ms']}ms",
                 "rss_mb": samples[0]["rss_settle_mb"], "n_ok": len(samples)},
                note=f"首样本绝对值 ready={sorted(s['ready_ms'] for s in samples)[len(samples)//2]}ms",
            )

    # -- 2. 扫描 -----------------------------------------------------------
    def case_scan(self) -> None:
        for n in (1000, 5000):
            print(f"BEGIN|scan{n}", flush=True)
            music = ensure_music(self.fixtures, n)
            base = self.ensure_base()
            work = copy_tree(base, os.path.join(self.root, "work", f"scan{n}"))
            srv = Server(self.bin, work, tag=f"scan{n}", log_dir=os.path.join(self.root, "logs"))
            srv.start()
            try:
                srv.login()
                smp = Sampler(srv)
                smp.start()
                prev = self.scan_state(srv)
                t0 = time.perf_counter()
                st, body = srv.clerk.post_json("/api/library/roots", {"path": music}, retry=True)
                if st != 200:
                    raise RuntimeError(f"add_root 失败 st={st} {str(body)[:200]}")
                state = self.wait_scan(srv, expect=n, timeout=1800,
                                       prev_started=int(prev.get("startedAt") or 0))
                wall = time.perf_counter() - t0
                rss_peak, cpu_peak = smp.stop()
                added = int(state.get("added") or 0)
                self.record(
                    f"scan{n}.full", "scan",
                    {"p50_ms": ms(wall), "n_ok": added},
                    note=f"首扫 {n} 个文件，wall={wall:.2f}s，added={added}，"
                         f"{added / wall if wall else 0:.0f} 文件/秒",
                    rss_peak=rss_peak, cpu_peak=cpu_peak,
                )

                # 增量扫：改 1 个文件的 mtime/size
                victim = None
                for f in os.listdir(music):
                    if f.endswith(".wav"):
                        victim = os.path.join(music, f)
                        break
                if victim:
                    samples = []
                    for _ in range(3):
                        with open(victim, "ab") as fh:
                            fh.write(b"\x00\x00")  # 每次先真的改掉字节数
                        st_v = os.stat(victim)
                        bumped = max(st_v.st_mtime + 2.0, time.time() + 1.0)
                        # mtime 只有 1s 粒度：不显式往前推，后两次改动会被判「未变」
                        os.utime(victim, (bumped, bumped))
                        for attempt in range(3):
                            t1 = time.perf_counter()
                            srv.clerk.req("POST", "/api/scan?force=0", body=b"{}")
                            seen = self.wait_scan_cycle(srv, timeout=120)
                            el = ms(time.perf_counter() - t1)
                            if seen:
                                samples.append(el)
                                print(f"INCR|{n}|{el}ms", flush=True)
                                break
                            print(f"INCR_MISS|{n}|attempt={attempt}", flush=True)
                    self.record(
                        f"scan{n}.incr", "scan",
                        {"p50_ms": summarize(samples)["p50"], "p95_ms": max(samples),
                         "min_ms": min(samples), "n_ok": len(samples)},
                        note="改 1 个文件后增量扫（force=false），3 次",
                    )
                # 大库下单请求代价
                for path, label in (
                    ("/api/tracks?limit=50", "tracks50"),
                    ("/api/tracks?limit=500", "tracks500"),
                    ("/api/albums", "albums"),
                    ("/api/search?q=Track00001", "search"),
                ):
                    r = spot(srv.clerk, path, n=self.args.spot_n)
                    self.record(f"api{n}.{label}", "api_single", r, note=f"{n} 首库、冷连接串行")
            finally:
                srv.stop()

    # -- 2b. 扫描的目录形状对照 -------------------------------------------
    def case_shapes(self) -> None:
        """同一批 5000 个文件：摊平 1 个目录 vs 分散 50 个目录。

        两者文件数、字节数、扫描算法完全相同，差只差在 **每个文件的父目录里有多少条目**
        —— 若「每文件一次 read_dir」是真瓶颈，分散版应该明显更快。
        """
        cases = [
            ("flat1", ensure_music(self.fixtures, 5000)),
            ("split50", ensure_music_split(self.fixtures, 5000, 50)),
        ]
        for label, music in cases:
            print(f"BEGIN|shapes.{label}", flush=True)
            base = self.ensure_base()
            work = copy_tree(base, os.path.join(self.root, "work", f"shape-{label}"))
            srv = Server(self.bin, work, tag=f"shape-{label}", log_dir=os.path.join(self.root, "logs"))
            srv.start()
            try:
                srv.login()
                smp = Sampler(srv)
                smp.start()
                prev = self.scan_state(srv)
                t0 = time.perf_counter()
                srv.clerk.post_json("/api/library/roots", {"path": music}, retry=True)
                self.wait_scan(srv, expect=5000, timeout=1800,
                               prev_started=int(prev.get("startedAt") or 0))
                wall = time.perf_counter() - t0
                rss_peak, cpu_peak = smp.stop()
                self.record(
                    f"scan5000.{label}", "scan", {"p50_ms": ms(wall), "n_ok": 5000},
                    note=("1 个目录装 5000 文件" if label == "flat1"
                          else "50 个目录 × 100 文件"),
                    rss_peak=rss_peak, cpu_peak=cpu_peak,
                )
            finally:
                srv.stop()

    # -- 3. API 阶梯 --------------------------------------------------------
    def case_ladder(self) -> None:
        n = self.args.lib
        data, _music = self.ensure_lib(n)
        work = copy_tree(data, os.path.join(self.root, "work", f"ladder{n}"))
        srv = Server(self.bin, work, tag=f"ladder{n}", log_dir=os.path.join(self.root, "logs"))
        srv.start()
        try:
            token = srv.login()
            st, body = srv.clerk.get_json("/api/tracks?limit=1", retry=True)
            tracks = ((body or {}).get("data") or {})
            items = tracks.get("items") or tracks.get("tracks") or []
            tid = items[0].get("id") if items else ""
            # 封面夹具：直接落在 covers 目录，走 resolve 的直读分支
            cov_dir = os.path.join(work, "covers")
            os.makedirs(cov_dir, exist_ok=True)
            with open(os.path.join(cov_dir, "perf-cover.jpg"), "wb") as fh:
                fh.write(b"\xff\xd8\xff\xe0" + b"\x00" * 64 + b"\xff\xd9")
            with open(os.path.join(work, "perf-big.jpg"), "wb") as fh:
                fh.write(b"\xff\xd8\xff\xe0" + b"\x00" * (200 * 1024) + b"\xff\xd9")

            self.meta["sample_track_id"] = tid
            ladder = []
            for qps in self.args.qps:
                print(f"BEGIN|ladder@{qps}", flush=True)
                for path, name, hdrs in (
                    ("/api/tracks?limit=50", "tracks50", None),
                    ("/api/cover/perf-cover.jpg", "cover", None),
                    (f"/api/stream/{tid}", "stream_range", {"Range": "bytes=0-1023"}),
                ):
                    smp = Sampler(srv)
                    smp.start()
                    r = load_test(
                        srv.port, path, qps=qps, duration=self.args.load_secs,
                        token=token, headers=hdrs,
                    )
                    rss_peak, cpu_peak = smp.stop()
                    self.record(f"ladder{n}.{name}@{qps}", "ladder", r,
                                rss_peak=rss_peak, cpu_peak=cpu_peak)
                    ladder.append((name, qps, r))
            # 首个抖动点：p95 > 2× 最低档 p95 且 > 20ms 的第一个 qps
            self.meta["ladder"] = [
                {"name": n2, "qps": q, "p50": r["p50_ms"], "p95": r["p95_ms"], "err": r["err_rate"]}
                for n2, q, r in ladder
            ]

            # 扫描期并发：5000 首库 force 扫 + 50qps /api/tracks
            big, _m = self.ensure_lib(5000)
            self.meta["scan_contention"] = self.scan_contention(big)
        finally:
            srv.stop()

    def scan_contention(self, big_data: str) -> Dict[str, Any]:
        work = copy_tree(big_data, os.path.join(self.root, "work", "contention"))
        srv = Server(self.bin, work, tag="contention", log_dir=os.path.join(self.root, "logs"))
        srv.start()
        try:
            token = srv.login()
            # 基线（不扫）
            base = load_test(srv.port, "/api/tracks?limit=50", qps=50, duration=4.0, token=token)
            # 扫描中
            prev = self.scan_state(srv)
            srv.clerk.req("POST", "/api/scan?force=1", body=b"{}")
            started_ok = self.wait_running(srv, True, timeout=15.0)
            smp = Sampler(srv)
            smp.start()
            busy = load_test(srv.port, "/api/tracks?limit=50", qps=50, duration=6.0, token=token)
            rss_peak, cpu_peak = smp.stop()
            # 扫描在 t100 之后只要 0.5~1.7s，6 s 压测期间就已经跑完 →
            # require_move=True 会一直等「再看到一次 running=True」，白等到 900 s 超时。
            # 这里用 require_move=False：只要求「这一轮已经结束」，不要求必须再观测到翻转。
            self.wait_scan(srv, timeout=900, prev_started=int(prev.get("startedAt") or 0),
                           require_move=False)
            self.record("scan5000.contention", "contention", busy,
                        note=f"基线 p50={base['p50_ms']}ms p95={base['p95_ms']}ms；"
                             f"全扫期间 50qps 打 /api/tracks；force 扫描已启动={started_ok}",
                        rss_peak=rss_peak, cpu_peak=cpu_peak)
            return {"base": base, "busy": busy}
        finally:
            srv.stop()

    # -- 4. 在线 / LX -------------------------------------------------------
    def case_online(self) -> None:
        base = self.ensure_base()
        work = copy_tree(base, os.path.join(self.root, "work", "online"))
        # LX 夹具：脚本正文里的 __STUB_BASE__ 要等 stub 端口定下来才替换，所以先只准备目录
        lx_dir = os.path.join(work, "lx")
        scripts = os.path.join(lx_dir, "scripts")
        os.makedirs(scripts, exist_ok=True)
        tpl_js = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                              "fixtures", "lx_perfstub.js")
        if not os.path.exists(tpl_js):
            print("SKIP|case=online|仓库不再附带 LX 夹具脚本，跳过 online 用例", flush=True)
            self.results.append({"case": "online.SKIPPED", "kind": "skip",
                                 "label": self.label,
                                 "reason": "仓库不再附带 LX 夹具脚本"})
            return

        # 本地 stub 音频服务（preview 的「源」）
        stub_port = free_port()
        stop_stub = threading.Event()
        payload = (b"\xff\xf3\x00\x00" + os.urandom(1024 * 1024))  # 1MB
        payload_big = (b"\xff\xf3\x00\x00" + os.urandom(8 * 1024 * 1024))  # 8MB（判别流式用）
        payloads = {"small": payload, "big": payload_big}

        def stub() -> None:
            s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            s.bind(("127.0.0.1", stub_port))
            s.listen(16)
            s.settimeout(0.5)
            while not stop_stub.is_set():
                try:
                    c, _ = s.accept()
                except socket.timeout:
                    continue
                except OSError:
                    break
                threading.Thread(target=self._stub_conn, args=(c, payloads), daemon=True).start()
            s.close()

        th = threading.Thread(target=stub, daemon=True)
        th.start()

        # stub 起来了，再落 LX 脚本 + index.json（脚本把 musicUrl 指回本地 stub）
        js_text = open(tpl_js, encoding="utf-8").read().replace(
            "__STUB_BASE__", f"http://127.0.0.1:{stub_port}")
        js_path = os.path.join(scripts, "perfstub.js")
        with open(js_path, "w", encoding="utf-8", newline="\n") as fh:
            fh.write(js_text)
        now = int(time.time())
        index = {
            "version": 1,
            "scripts": [{
                "id": "perfstub", "name": "perf stub", "version": "1.0.0",
                "author": "perf", "description": "本地假源", "homepage": "",
                "sources": {"tx": {"name": "perf-stub",
                                   "actions": ["musicUrl", "lyric", "search"],
                                   "qualitys": ["128k"]}},
                "enabled": {"tx": True},
                "rank": {"tx": 0},
                "stats": {},
                "addedAt": now, "mtime": now, "size": os.path.getsize(js_path),
            }],
        }
        with open(os.path.join(lx_dir, "index.json"), "w", encoding="utf-8") as fh:
            json.dump(index, fh, ensure_ascii=False)

        env = {
            "SEARCH_TIMEOUT": "2",
            "HTTP_TIMEOUT": "2",
            "SEARCH_BUDGET": "2",
            "SY_ONLINE_DIRECT_ANY": "1",
            "TINGYU_NODE": self.args.node or "",
        }
        print("BEGIN|online", flush=True)
        srv = Server(self.bin, work, tag="online", env=env, log_dir=os.path.join(self.root, "logs"))
        srv.start()
        try:
            srv.login()
            # 4.1 搜索（源不可达档：SEARCH_TIMEOUT=2）
            # 关键词每次不同：同一关键词会被在线搜索缓存命中（cached=true），p50 会掉到 1ms 级
            r = spot(srv.clerk, "/api/online/search?q=perf{i}", n=self.args.online_n, vary=True)
            self.record("online.search.timeout2", "online", r,
                        note="外网源按 2s 超时截断（SEARCH_TIMEOUT=2/HTTP_TIMEOUT=2）")
            r = spot(srv.clerk, "/api/online/search/stream?q=perf{i}", n=self.args.online_n, vary=True)
            self.record("online.search_stream.timeout2.path", "online", r,
                        note="流式搜索单请求 wall（含全部源完成）")
            # 4.2 首个源 vs 全完成
            firsts, totals, nsrc, kinds = [], [], [], []
            for _ in range(self.args.online_n):
                t0 = time.perf_counter()
                lines, first, first_any = self.read_ndjson(
                    srv.clerk, f"/api/online/search/stream?q=perf-{time.time():.6f}")
                total = time.perf_counter() - t0
                totals.append(total)
                if first is not None:
                    firsts.append(first)
                if first_any is not None:
                    firsts.append(first_any) if first is None else None
                nsrc.append(len([x for x in lines if x.get("type") == "source"]))
                kinds.append(",".join(sorted({str(x.get("type")) for x in lines})) or "empty")
            fs, ts = summarize(firsts), summarize(totals)
            self.record("online.search_stream.first_source", "online",
                        {"p50_ms": ms(fs["p50"]), "p95_ms": ms(fs["p95"]), "min_ms": ms(fs["min"]),
                         "max_ms": ms(fs["max"]), "n_ok": fs["n"]},
                        note=(f"首个 source 行（无 source 行时退化为首个任意行）；"
                              f"平均源数={sum(nsrc)/len(nsrc) if nsrc else 0:.1f}；行类型={sorted(set(kinds))}"))
            self.record("online.search_stream.total", "online",
                        {"p50_ms": ms(ts["p50"]), "p95_ms": ms(ts["p95"]), "min_ms": ms(ts["min"]),
                         "max_ms": ms(ts["max"]), "n_ok": ts["n"]},
                        note=f"done 行到达（全源完成）样本数={ts['n']}")
            # 4.2b 并发下的流式搜索：源慢时会不会把 worker 拖死（本 server SEARCH_TIMEOUT=2）
            for q in (10, 25):
                print(f"BEGIN|online_stream@{q}qps", flush=True)
                smp = Sampler(srv)
                smp.start()
                r = load_test(srv.port, "/api/online/search/stream?q=perf{i}", qps=q, duration=4.0,
                              token=srv.clerk.token)
                rss_peak, cpu_peak = smp.stop()
                self.record(f"online.search_stream@{q}qps", "online", r,
                            note="源不可达（2s 超时）时的并发表现",
                            rss_peak=rss_peak, cpu_peak=cpu_peak)
            # 4.3 preview（本地 stub，1MB）
            pv = spot(srv.clerk,
                      f"/api/online/preview?url=http://127.0.0.1:{stub_port}/audio.mp3",
                      n=self.args.online_n)
            thr = 1.0 / (summarize([pv["p50_ms"] / 1000.0])["p50"]) if pv["p50_ms"] else 0
            self.record("online.preview.1mb", "online", pv,
                        note=f"本地 stub 1MB；缓冲式代理，首字节≈全量；吞吐≈{thr:.1f} req/s")

            # 4.3a preview 的「首字节」与「全量」分开计，并用「1 MB vs 8 MB」判别流式与否：
            #   ttfb 与大小无关 → 真流式；ttfb ∝ 大小 → 缓冲式代理（整包收完才吐首字节）。
            def ttfb_probe(path: str, hdrs: Dict[str, str],
                           n: int) -> Tuple[Dict[str, float], Dict[str, float], List[int]]:
                tt: List[float] = []
                to: List[float] = []
                sz: List[int] = []
                for _ in range(n):
                    c = http.client.HTTPConnection("127.0.0.1", srv.port, timeout=120)
                    h = {"Authorization": "Bearer " + srv.clerk.token}
                    h.update(hdrs)
                    try:
                        t0 = time.perf_counter()
                        c.request("GET", path, headers=h)
                        resp = c.getresponse()
                        firstb = resp.read(1)
                        t1 = time.perf_counter()
                        sz.append(len(firstb) + len(resp.read()))
                    finally:
                        c.close()
                    tt.append(t1 - t0)
                    to.append(time.perf_counter() - t0)
                return summarize(tt), summarize(to), sz

            prev_base = f"/api/online/preview?url=http://127.0.0.1:{stub_port}"
            for case, sub, hdrs in (
                ("online.preview.ttfb", "/small.mp3", {}),
                ("online.preview.ttfb.range", "/small.mp3", {"Range": "bytes=0-1023"}),
                ("online.preview.ttfb.8mb", "/big.mp3", {}),
            ):
                s_tt, s_to, sz = ttfb_probe(prev_base + sub, hdrs, max(5, self.args.online_n))
                self.record(case, "online",
                            {"p50_ms": ms(s_tt["p50"]), "p95_ms": ms(s_tt["p95"]),
                             "min_ms": ms(s_tt["min"]), "max_ms": ms(s_tt["max"]),
                             "n_ok": s_tt["n"],
                             "value": (f"total_p50={ms(s_to['p50']):.2f}ms "
                                       f"ttfb/total={s_tt['p50'] / s_to['p50']:.2f} "
                                       f"bytes={sorted(set(sz))}")},
                            note="首字节 vs 全量（1MB 与 8MB 对比即可判定流式/缓冲）")

            # 4.3b 取链（只解析直链、不传输字节）：与 preview 的差即传输成本
            rv = spot(srv.clerk,
                      "/api/online/resolve?source=tx&id=1&name=perf&singer=stub"
                      "&album=stub&duration=100",
                      n=max(5, self.args.online_n))
            self.record("online.resolve", "online", rv,
                        note="只解析直链不传字节；与 preview 的差=传输成本")
            # 4.4 LX：status / scripts / search / play（假源 tx → 本地 stub 直链）
            r = spot(srv.clerk, "/api/lx/status", n=3)
            self.record("lx.status", "lx", r)
            st, body = srv.clerk.get_json("/api/lx/scripts", retry=True)
            d = ((body or {}).get("data") or {})
            self.meta["lx_backend"] = d.get("backend")
            self.meta["lx_scripts"] = len(d.get("scripts") or [])
            self.record("lx.scripts", "raw",
                        {"value": f"backend={d.get('backend')} scripts={len(d.get('scripts') or [])}",
                         "n_ok": 1},
                        note="宿主后端类型与已装脚本数")

            def post_lat(path: str, payload: Dict[str, Any], n: int) -> Tuple[List[float], List[int]]:
                lat: List[float] = []
                sts: List[int] = []
                for _ in range(n):
                    t1 = time.perf_counter()
                    st, _b = srv.clerk.post_json(path, payload, retry=True)
                    lat.append(time.perf_counter() - t1)
                    sts.append(st)
                return lat, sts

            # 搜索走 POST（GET 是 405），body 里放关键词
            lat: List[float] = []
            sts: List[int] = []
            items = -1
            for _ in range(self.args.online_n):
                t1 = time.perf_counter()
                st, b = srv.clerk.post_json("/api/lx/search",
                                            {"keyword": "test", "limit": 5}, retry=True)
                lat.append(time.perf_counter() - t1)
                sts.append(st)
                if st == 200 and isinstance(b, dict):
                    dd = b.get("data") or {}
                    items = len(dd.get("items") or [])
                    self.meta["lx_search_errors"] = dd.get("errors")
                    self.meta["lx_search_semantics"] = dd.get("semantics")
            s_lx = summarize(lat)
            self.record("lx.search", "lx",
                        {"p50_ms": ms(s_lx["p50"]), "p95_ms": ms(s_lx["p95"]),
                         "max_ms": ms(s_lx["max"]), "stdev_ms": ms(s_lx["stdev"]),
                         "n_ok": s_lx["n"], "value": f"items={items}"},
                        note=f"statuses={sorted(set(sts))}；脚本源 tx 的源内搜索")

            # play：直链探测会真的去 GET 那个 url，所以脚本把 musicUrl 指回本地 stub
            play_body = {"source": "tx", "id": "1", "name": "perf", "singer": "stub",
                         "album": "stub", "duration": 100}
            cold_lat, cold_st = post_lat("/api/lx/play", play_body, 3)
            self.record("lx.play.cold", "lx",
                        {"p50_ms": 0.0, "p95_ms": 0.0, "max_ms": ms(max(cold_lat)), "n_ok": 3,
                         "value": f"statuses={cold_st} samples={[round(ms(x), 1) for x in cold_lat]}"},
                        note="前 3 次（含 node 宿主冷启）")

            warm_lat, warm_st = post_lat("/api/lx/play", play_body, max(5, self.args.online_n))
            ok_lat = [x for x, st in zip(warm_lat, warm_st) if 200 <= st < 300]
            s_play = summarize(ok_lat)
            self.record("lx.play.warm", "lx",
                        {"p50_ms": ms(s_play["p50"]), "p95_ms": ms(s_play["p95"]),
                         "min_ms": ms(s_play["min"]), "max_ms": ms(s_play["max"]),
                         "stdev_ms": ms(s_play["stdev"]), "n_ok": s_play["n"],
                         "value": f"statuses={sorted(set(warm_st))}"},
                        note="node 宿主 dispatch + 直链校验（本地 stub 200）")

            dead_lat, dead_st = post_lat("/api/lx/play",
                                         dict(play_body, id="dead-1"), 1)
            self.record("lx.play.deadlink", "lx",
                        {"p50_ms": ms(dead_lat[0]), "max_ms": ms(dead_lat[0]),
                         "n_ok": 1, "value": f"statuses={dead_st}"},
                        note="直链指向不可达地址（10.255.255.1）时最坏一档，单次")
        finally:
            srv.stop()
            stop_stub.set()

    @staticmethod
    def _stub_conn(c: socket.socket, payloads: Dict[str, bytes]) -> None:
        try:
            c.settimeout(10)
            req = c.recv(4096)
            head = req.split(b"\r\n")
            method = head[0].split(b" ")[0] if head else b"GET"
            # 路径里带 big 就给 8MB：让 preview 的 ttfb 能用「大小是否影响首字节」判别流式/缓冲
            payload = payloads["big"] if b"/big" in head[0] else payloads["small"]
            body = b""
            if method != b"HEAD":
                body = payload
            c.sendall(
                b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\n"
                + f"Content-Length: {len(payload)}\r\n".encode()
                + b"Connection: close\r\n\r\n" + body
            )
        except OSError:
            pass
        finally:
            try:
                c.close()
            except OSError:
                pass

    @staticmethod
    def read_ndjson(clerk: Clerk, path: str) -> Tuple[List[dict], Optional[float], Optional[float]]:
        """边读边记时间戳，返回 (所有行, 首个 source 行耗时秒, 首个任意行耗时秒)。

        源全挂时不会出现 `source` 行，只有 `error` / `done`，所以两个时间都要留。
        """
        t0 = time.perf_counter()
        first = None
        first_any = None
        rows: List[dict] = []
        try:
            c = clerk._get()
            hdrs = {"Accept": "application/x-ndjson"}
            if clerk.token:  # 不加这行拿到的是一行 401 JSON，流式指标会全错
                hdrs["Authorization"] = "Bearer " + clerk.token
            c.request("GET", path, headers=hdrs)
            r = c.getresponse()
            while True:
                line = r.readline()
                if not line:
                    break
                el = time.perf_counter() - t0
                try:
                    obj = json.loads(line.decode("utf-8"))
                except Exception:
                    continue
                rows.append(obj)
                if first_any is None:
                    first_any = el
                if first is None and obj.get("type") == "source":
                    first = el
        except Exception:
            clerk.close()
            raise
        return rows, first, first_any

    # -- 5. 常驻 RSS --------------------------------------------------------
    def case_idle(self) -> None:
        data, _m = self.ensure_lib(self.args.lib)
        work = copy_tree(data, os.path.join(self.root, "work", "idle"))
        srv = Server(self.bin, work, tag="idle", log_dir=os.path.join(self.root, "logs"))
        srv.start()
        try:
            srv.login()
            minutes = self.args.idle_min
            marks = [0, 1, 2, 5, 10, 15, 20, 30]
            marks = [m for m in marks if m <= minutes]
            if marks[-1] != minutes:
                marks.append(minutes)
            t0 = time.time()
            seq = []
            for m in marks:
                wait = t0 + m * 60 - time.time()
                if wait > 0:
                    time.sleep(wait)
                raw = srv.rss()
                # 顺手打一次 /api/tracks，看「有流量时」与「纯静置」的差别
                st, _ = srv.clerk.get_json("/api/tracks?limit=1", retry=True)
                after = srv.rss()
                seq.append({"min": m, "rss_mb": mb(raw), "rss_after_req_mb": mb(after)})
                print(f"IDLE|t={m}min|rss={mb(raw)}MB|after_req={mb(after)}MB|st={st}", flush=True)
            self.results.append({"case": "idle.rss_trend", "kind": "idle", "label": self.label,
                                 "n_ok": len(seq), "series": seq,
                                 "rss_mb": seq[-1]["rss_mb"], "value": f"{seq[0]['rss_mb']}MB→{seq[-1]['rss_mb']}MB"})
        finally:
            srv.stop()

    # -- 6. 读接口 apple-to-apple（Rust / Go 用同一套文件、同一批请求） --------
    def case_apiread(self) -> None:
        albums = int(self.args.albums)
        per = int(self.args.per_album)
        music = self.ensure_music_albums(albums, per)
        work = fresh_dir(os.path.join(self.root, "work", f"apiread-{self.label}"))
        copy_tree(self.ensure_base(), work)
        self.set_roots(work, music)
        srv = Server(self.bin, work, music=music, tag=f"apiread-{self.label}",
                     log_dir=os.path.join(self.root, "logs"))
        srv.start()
        try:
            srv.login()

            def track_total() -> int:
                _s, body = srv.clerk.get_json("/api/tracks?limit=1", retry=True)
                return int(((body or {}).get("data") or {}).get("total") or 0)

            # 两个版本的「首次扫描」触发方式不同：Rust 靠 `POST /api/scan?force=1`，
            # Go 是启动时发现空库就自己扫（`[boot] 曲库为空，启动首次扫描`），且它没有
            # `done` 字段语义。所以判据统一成「库里真的出现了曲目」，不看 /api/scan 的字段。
            t_scan = time.time()
            if track_total() == 0:
                srv.clerk.req("POST", "/api/scan?force=1", body=b"{}")
            # 「总数连续 1.2 s 不变」才算扫完：只看 >0 会在**扫到一半**时就开始测
            # （Go 首扫 5000 首约 2 s，第一次实测就撞上了 tracks=530 的半成品状态）。
            deadline = time.time() + 240
            last, stable_at = -1, time.time()
            while time.time() < deadline:
                cur = track_total()
                if cur != last:
                    last, stable_at = cur, time.time()
                if cur > 0 and (time.time() - stable_at) > 1.2:
                    break
                time.sleep(0.15)
            scan_wait = round(time.time() - t_scan, 3)
            counts: Dict[str, Any] = {}
            for key, path in (("tracks", "/api/tracks?limit=1"),
                              ("albums", "/api/albums?limit=1"),
                              ("artists", "/api/artists?limit=1")):
                _s, body = srv.clerk.get_json(path, retry=True)
                data = (body or {}).get("data") or {}
                counts[key] = data.get("total")
            # Go 版首页之外还有一层 `data`；`counts` 全为 None 时说明字段名不同，
            # 此时按 0 记并在 note 里标明 —— 数字可争议，但不能悄悄编。
            needle = os.environ.get("PERF_NEEDLE", "track1")
            rows = []
            for name, path in (
                ("tracks500", "/api/tracks?limit=500"),
                ("albums.name50", "/api/albums?limit=50&sort=name"),
                ("albums.recent50", "/api/albums?limit=50&sort=recent"),
                ("artists.name50", "/api/artists?limit=50&sort=name"),
                ("search.track", f"/api/search?q={needle}&limit=100"),
            ):
                print(f"BEGIN|apiread.{name}", flush=True)
                r = spot(srv.clerk, path, n=self.args.spot_n)
                note = (f"库计数 tracks={counts.get('tracks')} albums={counts.get('albums')} "
                        f"artists={counts.get('artists')}；就绪等扫描 {scan_wait}s")
                self.record(f"apiread.{name}", "apiread", r, note=note)
                rows.append({"case": name, **{k: r[k] for k in ("n_ok", "p50_ms", "p95_ms")}})
            self.meta["apiread"] = {"kind": Server.kind, "counts": counts, "rows": rows}
        finally:
            srv.stop()

    # -- 驱动 ---------------------------------------------------------------
    def run(self) -> None:
        self.meta.update(
            {
                "label": self.label,
                "bin": os.path.abspath(self.bin),
                "bin_mb": mb(os.path.getsize(self.bin)),
                "bin_mtime": time.strftime("%Y-%m-%d %H:%M:%S", time.localtime(os.path.getmtime(self.bin))),
                "cpu_count": os.cpu_count(),
                "tmp_dir": os.path.abspath(self.root),
                "argv": sys.argv,
            }
        )
        for kv in [x for x in (self.args.env or "").split(",") if x.strip()]:
            k, _, v = kv.partition("=")
            os.environ[k.strip()] = v.strip()
            print(f"EXTRA_ENV|{k.strip()}={v.strip()}", flush=True)
        name = os.environ.get("COMPUTERNAME", "")
        self.meta["host"] = name
        if IS_WIN:
            try:
                self.meta["os"] = subprocess.run(
                    ["cmd", "/c", "ver"], capture_output=True, text=True, timeout=10
                ).stdout.strip()
            except Exception:
                self.meta["os"] = "unknown"
            try:
                self.meta["ram_gib"] = round(
                    int(subprocess.run(
                        ["wmic", "ComputerSystem", "get", "TotalPhysicalMemory"],
                        capture_output=True, text=True, timeout=10).stdout.split()[1]
                    ) / (1024 ** 3), 2)
            except Exception:
                pass
        print(f"ENV|label={self.label}|bin={self.meta['bin_mb']}MB|mtime={self.meta['bin_mtime']}"
              f"|cpu={self.meta['cpu_count']}|tmp={self.meta['tmp_dir']}", flush=True)

        only = [x.strip() for x in (self.args.only or "").split(",") if x.strip()]
        todo = only or ["boot", "scan", "shapes", "ladder", "online", "idle"]
        for name, fn in (
            ("boot", self.case_boot),
            ("scan", self.case_scan),
            ("shapes", self.case_shapes),
            ("ladder", self.case_ladder),
            ("online", self.case_online),
            ("idle", self.case_idle),
            ("apiread", self.case_apiread),
        ):
            if name not in todo:
                continue
            t_case = time.time()
            try:
                fn()
            except Exception as exc:  # noqa: BLE001 —— 单个用例炸了不该毁掉整轮
                import traceback

                print(f"FAIL|case={name}|{type(exc).__name__}: {exc}", flush=True)
                traceback.print_exc()
                self.results.append({"case": f"{name}.FAILED", "kind": "error",
                                     "label": self.label, "error": f"{type(exc).__name__}: {exc}",
                                     "traceback": traceback.format_exc()[-3000:]})
            finally:
                print(f"CASE_DONE|{name}|{time.time()-t_case:.1f}s", flush=True)

        # 临时数据占了多少磁盘（报告里要写清）
        disk = {
            "tmp_total_mb": mb(dir_size(self.root)),
            "fixtures_mb": mb(dir_size(self.fixtures)) if os.path.isdir(self.fixtures) else 0.0,
        }
        self.meta["disk"] = disk
        print(f"DISK|tmp={disk['tmp_total_mb']}MB|fixtures={disk['fixtures_mb']}MB|path={self.root}",
              flush=True)

        out = self.args.json or os.path.join(self.root, f"perf-{self.label}.json")
        with open(out, "w", encoding="utf-8") as fh:
            json.dump({"meta": self.meta, "results": self.results}, fh, ensure_ascii=False, indent=2)
        print(f"DONE|rows={len(self.results)}|json={out}", flush=True)


def main() -> int:
    ap = argparse.ArgumentParser(description="听屿 Rust 服务端性能探针（纯标准库）")
    ap.add_argument("--bin", help="tingyu 可执行文件路径")
    ap.add_argument("--label", default="local", help="标签（debug / release）")
    ap.add_argument("--only", default="", help="逗号分隔：boot,scan,shapes,ladder,online,idle,apiread")
    ap.add_argument("--qps", default="20,50,100,200", help="并发阶梯")
    ap.add_argument("--load-secs", type=float, default=5.0, help="每一档 QPS 的测量时长")
    ap.add_argument("--lib", type=int, default=5000, help="阶梯 / 常驻用例用多大的库")
    ap.add_argument("--albums", type=int, default=1000, help="apiread 用例的专辑数（每张一个目录）")
    ap.add_argument("--per-album", type=int, default=5, help="apiread 用例每张专辑几首")
    ap.add_argument("--fmt", default="mp3", choices=["mp3", "wav"],
                    help="apiread 夹具格式：mp3=带 ID3 标签（Go 版专辑/艺术家只认标签）")
    ap.add_argument("--spot-n", type=int, default=10, help="闭环单请求采样次数")
    ap.add_argument("--online-n", type=int, default=5, help="在线/LX 每档采样次数")
    ap.add_argument("--boot-samples", type=int, default=5, help="冷启动重复次数")
    ap.add_argument("--idle-min", type=float, default=10.0, help="常驻 RSS 观测时长（分钟）")
    ap.add_argument("--tmp", default="", help="临时根目录（默认 %%TEMP%%/tingyu-perf）")
    ap.add_argument("--json", default="", help="结果落盘路径")
    ap.add_argument("--node", default="", help="LX node 后端用的 node.exe（写进 TINGYU_NODE）")
    ap.add_argument("--env", default="", help="额外环境变量，K=V,K2=V2（所有自起实例继承）")
    ap.add_argument("--kind", default="rust", choices=["rust", "go"], help="被测二进制是哪一版")
    ap.add_argument("--clean", action="store_true", help="清掉临时夹具后退出")
    args = ap.parse_args()

    if args.clean:
        root = args.tmp or os.path.join(tempfile.gettempdir(), "tingyu-perf")
        before = dir_size(root) if os.path.isdir(root) else 0
        shutil.rmtree(root, ignore_errors=True)
        print(f"CLEAN|removed={root}|freed={mb(before)}MB")
        return 0

    if not args.bin:
        ap.error("--bin 必填（或用 --clean）")
    if not os.path.isfile(args.bin):
        print(f"BIN|missing={args.bin}", file=sys.stderr)
        return 2

    args.qps = [float(x) for x in str(args.qps).split(",") if x.strip()]
    Server.kind = args.kind
    pr = Probe(args)
    t0 = time.time()
    pr.run()
    print(f"ELAPSED|{time.time()-t0:.1f}s", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
