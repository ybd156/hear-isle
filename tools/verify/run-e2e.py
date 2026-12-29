#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""听屿端到端验收：Linux 一键构建、起服、断言、清理。

用法（仓库根目录）：
  python3 tools/verify/run-e2e.py
  python3 tools/verify/run-e2e.py --skip-build
  python3 tools/verify/run-e2e.py --keep-temp
  python3 tools/verify/run-e2e.py --authz --backfill
  python3 tools/verify/run-e2e.py --build-dir /tmp/tingyu-target

并发约定：
  * 默认构建目录为 rust/target（可用 CARGO_TARGET_DIR 覆盖）。如果默认产物正在被
    别的进程运行，脚本自动改用 rust/target-e2e-shared，不停止别人的进程。
  * 脚本只停止自己启动的服务进程组（start_new_session + killpg），绝不按进程名杀。
  * 脚本级单实例锁使用 flock，进程异常退出时由内核自动释放。
  * --clean-stale 只清理 target-e2e-YYYYMMDD-HHMMSS 形态的历史构建目录。
"""

from __future__ import annotations

import argparse
import datetime as _dt
import fcntl
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
RUST_DIR = REPO / "rust"
PY_SCRIPT = HERE / "e2e_acceptance.py"
STALE_RE = re.compile(r"^target-e2e-\d{8}-\d{6}$")
BUILD_TOOLS = {"cargo", "rustc", "rustup", "clippy-driver", "clippy", "sccache", "tingyu", "build-script-build"}


def say(msg: str) -> None:
    print(f"==> {msg}", flush=True)


def warn(msg: str) -> None:
    print(f"!!  {msg}", flush=True)


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def pid_alive(pid: int) -> bool:
    if pid <= 0:
        return False
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def proc_info(pid: int) -> tuple[str, str]:
    exe = cmd = ""
    try:
        exe = os.path.realpath(os.readlink(f"/proc/{pid}/exe"))
    except OSError:
        pass
    try:
        raw = Path(f"/proc/{pid}/cmdline").read_bytes()
        cmd = " ".join(x.decode("utf-8", "replace") for x in raw.split(b"\0") if x)
    except OSError:
        pass
    return exe, cmd


def ancestry_pids() -> set[int]:
    out: set[int] = set()
    cur = os.getpid()
    for _ in range(16):
        if cur <= 1 or cur in out:
            break
        out.add(cur)
        try:
            stat = Path(f"/proc/{cur}/stat").read_text(encoding="utf-8", errors="replace")
            # comm 可能带空格与括号，取最后一个 ')' 后的字段
            fields = stat[stat.rfind(")") + 2 :].split()
            cur = int(fields[1])
        except (OSError, ValueError, IndexError):
            break
    return out


def all_pids() -> list[int]:
    try:
        return [int(x) for x in os.listdir("/proc") if x.isdigit()]
    except OSError:
        return []


def exe_in_use(path: Path) -> list[int]:
    target = os.path.realpath(path)
    out: list[int] = []
    for pid in all_pids():
        if pid == os.getpid():
            continue
        exe, _ = proc_info(pid)
        if exe and exe == target:
            out.append(pid)
    return out


def dir_in_use(path: Path) -> tuple[int, str, str] | None:
    norm = os.path.realpath(path).rstrip("/")
    ancestors = ancestry_pids()
    for pid in all_pids():
        if pid in ancestors:
            continue
        exe, cmd = proc_info(pid)
        if exe.startswith(norm + "/"):
            return pid, "exe path", ""
        if not cmd or norm not in cmd:
            continue
        try:
            comm = Path(f"/proc/{pid}/comm").read_text(encoding="utf-8", errors="replace").strip()
        except OSError:
            comm = ""
        if comm in BUILD_TOOLS or re.search(r"cargo|rustc|--target-dir", cmd):
            return pid, "cmdline", cmd
    return None


def dir_size_mb(path: Path) -> float:
    total = 0
    for root, _dirs, files in os.walk(path, onerror=lambda _e: None):
        for name in files:
            try:
                total += os.path.getsize(os.path.join(root, name))
            except OSError:
                pass
    return round(total / (1024 * 1024), 1)


def remove_stale_targets(parent: Path, shared: Path, keep: Path, dry_run: bool) -> float:
    if not parent.is_dir():
        say("CLEAN_STALE=(nothing to clean)")
        return 0.0
    candidates: list[Path] = []
    for p in sorted(parent.iterdir()):
        if not p.is_dir() or not p.name.startswith("target-e2e-"):
            continue
        if p.resolve() in (shared.resolve(), keep.resolve()) or not STALE_RE.match(p.name):
            say(f"忽略（不符合 target-e2e-YYYYMMDD-HHMMSS 约定，永不删） {p}")
            continue
        candidates.append(p)
    if not candidates:
        say("CLEAN_STALE=(nothing to clean)")
        return 0.0
    freed = 0.0
    for p in candidates:
        mb = dir_size_mb(p)
        busy = dir_in_use(p)
        if busy:
            pid, why, cmd = busy
            warn(f"SKIP(in-use by PID {pid} [{why}] {p}: {cmd[:120]})")
            continue
        if dry_run:
            say(f"DRYRUN 将删除 {p}（{mb} MB）")
            freed += mb
            continue
        say(f"删除残留构建目录 {p}（{mb} MB）")
        try:
            shutil.rmtree(p)
            freed += mb
        except OSError as e:
            warn(f"删除失败 {p}：{e}")
    if dry_run:
        say(f"DRYRUN 合计可释放 {freed:.1f} MB（未删除任何文件）")
    else:
        say(f"CLEAN_STALE 释放合计 {freed:.1f} MB")
    return freed


def default_target_dir() -> Path:
    raw = os.environ.get("CARGO_TARGET_DIR", "").strip()
    if not raw:
        return RUST_DIR / "target"
    p = Path(raw)
    return p if p.is_absolute() else (RUST_DIR / p).resolve()


def http_ok(url: str, timeout: float = 3.0) -> bool:
    try:
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(url, timeout=timeout) as r:
            return r.status == 200
    except Exception:
        return False


def tail_lines(path: Path, n: int = 40) -> str:
    try:
        return "\n".join(path.read_text(encoding="utf-8", errors="replace").splitlines()[-n:])
    except OSError:
        return ""


def acquire_runner_lock() -> tuple[int, Path]:
    lock_path = Path(tempfile.gettempdir()) / "tingyu-e2e.lock"
    fd = os.open(lock_path, os.O_RDWR | os.O_CREAT, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        try:
            info = os.read(fd, 4096).decode("utf-8", "replace")
        except OSError:
            info = ""
        os.close(fd)
        print(f"ERROR: 已有 run-e2e.py 实例在运行：{info}", file=sys.stderr)
        raise SystemExit(2)
    os.ftruncate(fd, 0)
    os.write(fd, json.dumps({"scriptPid": os.getpid(), "startedAt": _dt.datetime.now().isoformat()}).encode())
    return fd, lock_path


def run_capture(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, text=True, encoding="utf-8", errors="replace", **kw)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="听屿 Rust 版端到端验收（Linux）")
    ap.add_argument("--exe", default="", help="被测可执行文件；留空则由构建目录推导")
    ap.add_argument("--build-dir", default="", help="强制 CARGO_TARGET_DIR")
    ap.add_argument("--port", type=int, default=0, help="监听端口；0 表示自动选空闲端口")
    ap.add_argument("--skip-build", action="store_true", help="复用已有二进制，不执行 cargo build")
    ap.add_argument("--release", action="store_true", help="构建/使用 release profile")
    ap.add_argument("--offline", action="store_true", help="给 cargo build 加 --offline")
    ap.add_argument("--clean-stale", action="store_true", help="清理 target-e2e-YYYYMMDD-HHMMSS 残留目录")
    ap.add_argument("--dry-run", action="store_true", help="与 --clean-stale 搭配，只列出不删除")
    ap.add_argument("--keep-temp", action="store_true", help="保留临时目录与日志")
    ap.add_argument("--boot-timeout", type=float, default=45.0)
    ap.add_argument("--python", default=sys.executable, help="运行验收脚本的 Python")
    ap.add_argument("--authz", action="store_true", help="额外跑越权矩阵")
    ap.add_argument("--backfill", action="store_true", help="额外跑封面回填复核")
    ap.add_argument("--ui-probe", action="store_true", help="额外跑 Chrome 收藏回归（需要 Chrome）")
    ap.add_argument("--skip-purity", action="store_true", help="跳过前端源码纯净度扫描")
    ap.add_argument("--ui-headed", action="store_true", help="UI 探针显示浏览器窗口")
    ap.add_argument("--ui-clicks", type=int, default=10)
    ap.add_argument("--node", default="node")
    ap.add_argument("--chrome", default="")
    args = ap.parse_args(argv)

    lock_fd, lock_path = acquire_runner_lock()
    profile = "release" if args.release else "debug"
    default_target = default_target_dir()
    shared_target = default_target.parent / "target-e2e-shared"
    build_target = Path(args.build_dir).expanduser().resolve() if args.build_dir else default_target
    exe = Path(args.exe).expanduser().resolve() if args.exe else build_target / profile / "tingyu"
    build_reused = "explicit" if args.build_dir else "default"
    build_switched = ""
    proc: subprocess.Popen | None = None
    tmp: Path | None = None
    exit_code = 1
    py_total = py_retried = py_flaky = "n/a"
    purity_note = "PURITY|SKIP"
    purity_fail = False
    bf_note = ""
    bf_fail = False
    ui_note = ""
    ui_fail = False
    result_json: Path | None = None
    report_result = True

    try:
        if args.clean_stale:
            say("CLEAN_STALE=on" + (" DRYRUN=on（只列将删项，不删任何文件）" if args.dry_run else "（只删 target-e2e-YYYYMMDD-HHMMSS）"))
            remove_stale_targets(default_target.parent, shared_target, default_target, args.dry_run)
            if args.dry_run:
                report_result = False
                exit_code = 0
                return 0

        if not args.skip_build and not args.build_dir:
            busy = exe_in_use(exe)
            if busy:
                build_switched = f"因 {exe} 被 PID {','.join(map(str, busy))} 占用而切换"
                build_target = shared_target
                exe = build_target / profile / "tingyu"
                build_reused = "shared" if exe.exists() else "first"
                warn(build_switched)
                warn(f"改用固定共享构建目录：{build_target}（不动别人的进程）")

        say(f"BUILD_TARGET_DIR={build_target}")
        say(f"BUILD_REUSED={build_reused}")
        say(f"BUILD_SWITCHED={build_switched or '(no)'}")

        if not args.skip_build:
            cargo = shutil.which("cargo")
            if not cargo:
                raise RuntimeError("找不到 cargo；请安装 Rust 工具链或使用 --skip-build --exe")
            cmd = [cargo, "build", "-p", "tingyu-server", "--locked"]
            if args.release:
                cmd.append("--release")
            if args.offline:
                cmd.append("--offline")
            say(" ".join(cmd) + f" (CARGO_TARGET_DIR={build_target})")
            env = dict(os.environ)
            env["CARGO_TARGET_DIR"] = str(build_target)
            rc = subprocess.run(cmd, cwd=RUST_DIR, env=env).returncode
            if rc != 0:
                raise RuntimeError(f"cargo build 失败（exit {rc}，构建目录 {build_target}）")

        if not exe.is_file():
            raise RuntimeError(f"找不到可执行文件：{exe}（去掉 --skip-build 先构建，或检查 --build-dir/--release）")
        say(f"exe: {exe}")
        busy = exe_in_use(exe)
        if busy:
            warn(f"该 exe 当前被 PID {','.join(map(str, busy))} 占用；本脚本只读/启动，不会停止它")

        stamp = _dt.datetime.now().strftime("%Y%m%d-%H%M%S")
        tmp = Path(tempfile.mkdtemp(prefix=f"tingyu-e2e-{stamp}-{os.getpid()}-"))
        data_dir, music_dir = tmp / "data", tmp / "music"
        data_dir.mkdir(parents=True, exist_ok=True)
        music_dir.mkdir(parents=True, exist_ok=True)
        say(f"临时目录: {tmp}")

        r = run_capture([args.python, str(PY_SCRIPT), "prepare", "--music-dir", str(music_dir)])
        if r.returncode != 0:
            raise RuntimeError("生成音频 fixture 失败")

        out_log, err_log = tmp / "stdout.log", tmp / "stderr.log"
        result_json = tmp / "result.json"
        ready = False
        port = args.port
        last_tail = ""
        for attempt in range(1, 4):
            if port <= 0:
                port = free_port()
            base_url = f"http://127.0.0.1:{port}"
            say(f"端口: {port}（第 {attempt} 次尝试）")
            cmd = [str(exe), "-data", str(data_dir), "-addr", f"127.0.0.1:{port}", "-music", str(music_dir)]
            say("启动: " + " ".join(cmd))
            env = dict(os.environ)
            # 只对本次临时实例放行：httpbin.org 用于真实上游错误码，127.0.0.1 用于慢源 stub。
            env["SY_ONLINE_DIRECT_HOSTS"] = "httpbin.org,127.0.0.1"
            with open(out_log, "ab") as out_f, open(err_log, "ab") as err_f:
                proc = subprocess.Popen(cmd, env=env, stdout=out_f, stderr=err_f, start_new_session=True)
            deadline = time.monotonic() + args.boot_timeout
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    break
                if http_ok(base_url + "/healthz"):
                    ready = True
                    break
                time.sleep(0.35)
            if ready:
                break
            last_tail = (tail_lines(err_log) + "\n" + tail_lines(out_log)).strip()
            port_clash = bool(re.search(r"address already in use|AddrInUse|地址已在使用", last_tail, re.I))
            if proc.poll() is None:
                try:
                    os.killpg(proc.pid, signal.SIGTERM)
                    proc.wait(timeout=2)
                except (ProcessLookupError, subprocess.TimeoutExpired):
                    try:
                        os.killpg(proc.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
            if port_clash and attempt < 3:
                warn(f"端口 {port} 被占用（AddrInUse），换端口重试")
                port = 0
                continue
            warn(f"服务启动失败（第 {attempt} 次）：{' | '.join(last_tail.splitlines()[-3:])}")
            break

        if not ready:
            print("!! 服务在超时前未就绪，启动日志尾部：", file=sys.stderr)
            print(tail_lines(err_log, 60), file=sys.stderr)
            print(tail_lines(out_log, 60), file=sys.stderr)
            return 1

        say(f"服务就绪：http://127.0.0.1:{port}")
        py_args = [
            args.python,
            str(PY_SCRIPT),
            "run",
            "--base-url", f"http://127.0.0.1:{port}",
            "--log", str(err_log),
            "--log", str(out_log),
            "--exe", str(exe),
            "--data-dir", str(data_dir),
            "--json-out", str(result_json),
        ]
        if args.authz:
            py_args.append("--authz")
        if args.skip_purity:
            py_args.append("--skip-purity")
        # 验收脚本里的 SSRF 白名单断言会读取同一个环境变量判断服务端行为；
        # 之前只传给了服务端，导致 CI 上该断言误报（SY_ONLINE_DIRECT_HOSTS 为空）。
        exit_code = subprocess.run(py_args, env=env).returncode

        if result_json.is_file():
            try:
                rj = json.loads(result_json.read_text(encoding="utf-8"))
                py_total = rj.get("total", "n/a")
                py_retried = rj.get("retried", "n/a")
                py_flaky = rj.get("flaky_fail", "n/a")
                purity = rj.get("purity")
                if purity:
                    status = purity.get("status")
                    if status in ("PASS", "FAIL"):
                        purity_note = f"PURITY|files={purity.get('files')}|handlers={purity.get('handlers')}|hits={purity.get('hits')}"
                        purity_fail = status == "FAIL"
                    else:
                        purity_note = f"PURITY|SKIP {purity.get('reason', '')}"
                else:
                    purity_note = "PURITY|SKIP 结果里没有 purity 字段"
            except (OSError, ValueError) as e:
                warn(f"解析结果 JSON 失败（RETRIED 将显示 n/a）：{e}")

        if args.backfill:
            bf_script = HERE / "cover_backfill_check.py"
            if not bf_script.is_file():
                warn("缺少 cover_backfill_check.py，跳过 --backfill")
            else:
                say("跑 cover_backfill 四段复核…")
                p = run_capture(
                    [args.python, str(bf_script), "--base", f"http://127.0.0.1:{port}", "--data-dir", str(data_dir)],
                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                )
                lines = p.stdout.splitlines()
                for line in lines:
                    print("   " + line)
                hit = next((line for line in reversed(lines) if "BACKFILL|" in line), "")
                bf_note = ("；" + hit[hit.index("BACKFILL|") :]) if hit else "；BACKFILL|未产出汇总行"
                bf_fail = p.returncode != 0

        if args.ui_probe:
            ui_script = HERE / "ui_favorite_probe.mjs"
            node = shutil.which(args.node)
            if not ui_script.is_file():
                warn("缺少 ui_favorite_probe.mjs，跳过 --ui-probe")
                ui_note, ui_fail = "；UIPROBE|missing-script", True
            elif not node:
                warn(f"找不到 node（{args.node}），跳过 --ui-probe")
                ui_note = "；UIPROBE|SKIP no-node"
            else:
                say(f"跑收藏链路真鼠标回归（{args.ui_clicks} 次点击，Chrome）…")
                ui_json = tmp / "uiprobe.json"
                ui_args = [node, str(ui_script), "--url", f"http://127.0.0.1:{port}", "--clicks", str(args.ui_clicks), "--json-out", str(ui_json)]
                if args.chrome:
                    ui_args += ["--chrome", args.chrome]
                if args.ui_headed:
                    ui_args.append("--headed")
                p = run_capture(ui_args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                lines = p.stdout.splitlines()
                for line in lines:
                    print("   " + line)
                hit = next((line for line in reversed(lines) if line.startswith("UIPROBE|")), "")
                ui_note = "；" + hit if hit else "；UIPROBE|未产出汇总行"
                ui_fail = p.returncode != 0

        return exit_code if not (bf_fail or ui_fail or purity_fail) else 1
    except (RuntimeError, OSError) as e:
        print(f"ERROR: {e}", file=sys.stderr)
        return 1
    finally:
        if proc is not None and proc.poll() is not None:
            warn(f"服务端在跑测期间已退出：EXIT={proc.returncode}（不是收尾停的）")
        if proc is not None and proc.poll() is None:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
                try:
                    proc.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait(timeout=2)
            except (ProcessLookupError, subprocess.TimeoutExpired):
                warn(f"自己启动的服务未能停止，残留 PID={proc.pid}（临时目录 {tmp}），请人工处理")
        if tmp is not None:
            if exit_code != 0 and tmp.exists():
                print("---- stderr (tail 25) ----", file=sys.stderr)
                print(tail_lines(tmp / "stderr.log", 25), file=sys.stderr)
            if args.keep_temp:
                say(f"已保留临时目录: {tmp}")
                if result_json and result_json.is_file():
                    say(f"结果 JSON: {result_json}")
            else:
                shutil.rmtree(tmp, ignore_errors=True)
        try:
            fcntl.flock(lock_fd, fcntl.LOCK_UN)
        finally:
            os.close(lock_fd)
            try:
                lock_path.unlink(missing_ok=True)
            except OSError:
                pass

        try:
            exe_bytes = exe.stat().st_size
            exe_mtime = _dt.datetime.fromtimestamp(exe.stat().st_mtime).strftime("%Y-%m-%d %H:%M:%S")
        except OSError:
            exe_bytes, exe_mtime = 0, "n/a"
        try:
            dirty = len(subprocess.check_output(["git", "status", "--porcelain"], cwd=REPO, text=True).splitlines())
        except (OSError, subprocess.CalledProcessError):
            dirty = -1

        if report_result:
            print()
            print(f"BUILD_TARGET_DIR={build_target}")
            print(f"BUILD_REUSED={'explicit' if args.build_dir else build_reused}")
            print(f"EXE_BYTES={exe_bytes}  EXE_MTIME={exe_mtime}  GIT_DIRTY_COUNT={dirty}")
            print(purity_note)
            outcome = "PASS" if exit_code == 0 and not (bf_fail or ui_fail or purity_fail) else "FAIL"
            print(
                f"RESULT: {outcome}  (TOTAL={py_total} RETRIED={py_retried} FLAKY_FAIL={py_flaky} "
                f"BUILD_TARGET_DIR={build_target} BUILD_REUSED={'explicit' if args.build_dir else build_reused} "
                f"EXE_BYTES={exe_bytes} EXE_MTIME={exe_mtime} GIT_DIRTY_COUNT={dirty})"
            )
            if bf_note:
                print(("BACKFILL_RESULT: FAIL" if bf_fail else "BACKFILL_RESULT: PASS") + bf_note)
            if ui_note:
                print(("UIPROBE_RESULT: FAIL" if ui_fail else "UIPROBE_RESULT: PASS") + ui_note)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
