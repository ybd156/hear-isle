#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""musicdl HTTP sidecar.

为 Go 主服务（听屿）提供 JSON over HTTP 的搜索 / 下载能力。
仅依赖 Python 标准库实现 Web 层；抓取能力由 pip 包 musicdl 提供。

接口：
    GET  /healthz
    GET  /search?q=&sources=&limit=
    POST /download  {"source","id","name","singer","album"}

契约细节见 README.md。
"""

from __future__ import annotations

import json
import importlib
import math
import logging
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import uuid
from collections import OrderedDict
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

LOG = logging.getLogger("musicdl-sidecar")

# --------------------------------------------------------------------------
# 环境变量
# --------------------------------------------------------------------------


def _env_int(name: str, default: int, minimum: int = 1) -> int:
    raw = os.environ.get(name, "").strip()
    if not raw:
        return default
    try:
        value = int(raw)
    except ValueError:
        LOG.warning("环境变量 %s=%r 不是整数，使用默认值 %s", name, raw, default)
        return default
    return max(minimum, value)


def _env_float(name: str, default: float, minimum: float = 1.0) -> float:
    raw = os.environ.get(name, "").strip()
    if not raw:
        return default
    try:
        value = float(raw)
    except ValueError:
        LOG.warning("环境变量 %s=%r 不是数字，使用默认值 %s", name, raw, default)
        return default
    return max(minimum, value)


DOWNLOAD_DIR = os.path.abspath(os.environ.get("DOWNLOAD_DIR", "/downloads").strip() or "/downloads")
# 目录不存在时的下载会直接 502（Windows 上默认的 /downloads 解析成 D:\downloads 通常没有）
try:
    os.makedirs(DOWNLOAD_DIR, exist_ok=True)
except OSError:
    pass
LIMIT_DEFAULT = _env_int("LIMIT_DEFAULT", 10)
LIMIT_MAX = 100
HTTP_TIMEOUT = _env_float("HTTP_TIMEOUT", 30.0, 1.0)
MAX_CONCURRENCY = _env_int("MAX_CONCURRENCY", 4, 1)
API_TOKEN = os.environ.get("API_TOKEN", "").strip()
# 默认只绑回环：这个进程能往曲库写文件（/download），裸绑 0.0.0.0 等于同网段谁都能写盘。
# 容器/需要被别的机器访问时显式设 LISTEN_HOST=0.0.0.0。
LISTEN_HOST = os.environ.get("LISTEN_HOST", "127.0.0.1").strip() or "127.0.0.1"
# 没配 API_TOKEN 时默认拒绝启动。只给本机调试留一个显式开关，
# 避免"忘了设 token"静默变成"任何人都能调 /download 往曲库里写文件"。
ALLOW_NO_TOKEN = os.environ.get("ALLOW_NO_TOKEN", "").strip().lower() in {"1", "true", "yes", "on"}
LISTEN_PORT = _env_int("PORT", 53000, 1)
# 单源搜索 watchdog（秒）。每个源独立计时，到点先返回已完成部分，超时源进 errors。
SEARCH_TIMEOUT = _env_float("SEARCH_TIMEOUT", 25.0, 1.0)
# 单次 /download 的整体预算（秒）。
DOWNLOAD_TIMEOUT = _env_float("DOWNLOAD_TIMEOUT", 300.0, 5.0)
# 单次 /resolve 的整体预算（秒）。主源回源 + 跨源兜底共享同一个 deadline，
# 否则「主源 12s + 兜底 12s」会叠加成 24s+（实测不存在的 id 要 26.6s 才回空）。
RESOLVE_BUDGET = _env_float("RESOLVE_BUDGET", 8.0, 2.0)
# /resolve 里「本源回源搜索」单独占的份额（秒），剩下的留给跨源兜底。
RESOLVE_PRIMARY_BUDGET = _env_float("RESOLVE_PRIMARY_BUDGET", 3.5, 1.0)
# 每个源内部并发抓取页面数。
PER_SOURCE_THREADS = _env_int("PER_SOURCE_THREADS", 2, 1)
# 搜索整体并发源数。
SEARCH_WORKERS = _env_int("SEARCH_WORKERS", 8, 1)
# 搜索结果缓存（供 /download 复用已解析的直链），单位秒。
SEARCH_CACHE_TTL = _env_float("SEARCH_CACHE_TTL", 1800.0, 0.0)
# 网易云「深度取链」的等待上限：匿名访问拿不到官方直链时要走 musicdl 的多中转站
# 链路，单曲 20~40s（十几个中转站逐个试）。超过这个时间就当这次走不通。
DEEP_RESOLVE_TIMEOUT = _env_float("DEEP_RESOLVE_TIMEOUT", 90.0, 5.0)
# /search 下发的一次性 token 有效期（秒），token -> SongInfo。
TOKEN_TTL = _env_float("TOKEN_TTL", 600.0, 1.0)

# 默认启用的源白名单：migu / netease / kuwo / qianqian。
# kugou 已知经常挂（musicdl issue #118），默认关闭，用 ENABLE_KUGOU=1 或
# 显式 sources=kugou / SOURCES=kugou,... 打开。
DEFAULT_SOURCE_WHITELIST = ["migu", "netease", "kuwo", "qianqian"]

# musicdl 的工作目录（存放它自己写的 pkl / 日志），与 DOWNLOAD_DIR 隔离。
#
# 不能用 tempfile.mkdtemp() 落在 %TEMP%：沙箱（DSH 等）对 %TEMP% 下新建子目录有限制，
# 而 musicdl 的每个 client 会在 work_dir 下再建 <ClientClass> 子目录
# （musicdl/modules/base.py: IOUtils.touchdir(os.path.join(self.work_dir, self.source))），
# 于是报 PermissionError: [WinError 5] 拒绝访问 .../musicdl-work-xxxx/QQMusicClient。
# 默认放到仓库内可写目录，并把 tempfile.tempdir 一起指过去。
_HERE = os.path.dirname(os.path.abspath(__file__))
# 默认工作根：优先 <仓库根>/online-music/.work（与 lxmusic-service 同级的可写目录），
# 不存在则退回本文件同级的 .work。
_SIBLING_WORK = os.path.join(os.path.dirname(_HERE), "online-music", ".work")
_DEFAULT_WORK_DIR = (
    _SIBLING_WORK if os.path.isdir(os.path.dirname(_SIBLING_WORK)) else os.path.join(_HERE, ".work")
)
WORK_DIR = (
    os.environ.get("LYX_WORKDIR", "").strip()
    or os.environ.get("WORK_DIR", "").strip()
    or _DEFAULT_WORK_DIR
)
WORK_DIR = os.path.abspath(os.path.expanduser(WORK_DIR))
try:
    os.makedirs(WORK_DIR, exist_ok=True)
except OSError as _work_err:
    LOG.warning("WORK_DIR=%s 不可写（%s），回退到当前目录下的 .work", WORK_DIR, _work_err)
    WORK_DIR = os.path.abspath(".work")
    os.makedirs(WORK_DIR, exist_ok=True)
# musicdl / 其依赖内部用 tempfile.mkdtemp() 的临时目录也跟随工作根目录
tempfile.tempdir = WORK_DIR

# 下载并发闸门
DOWNLOAD_SEM = threading.Semaphore(MAX_CONCURRENCY)

# --------------------------------------------------------------------------
# 源别名
# --------------------------------------------------------------------------

# 短名 -> musicdl 客户端类名。短名同时用于 API 的 source 字段。
SOURCE_ALIASES = {
    # 国内平台
    "netease": "NeteaseMusicClient",
    "qq": "QQMusicClient",
    "kugou": "KugouMusicClient",
    "kuwo": "KuwoMusicClient",
    "migu": "MiguMusicClient",
    "qianqian": "QianqianMusicClient",
    "bilibili": "BilibiliMusicClient",
    "fivesing": "FiveSingMusicClient",
    "soda": "SodaMusicClient",
    "bodian": "BodianMusicClient",
    "streetvoice": "StreetVoiceMusicClient",
    "moov": "MOOVMusicClient",
    # 海外流媒体 / 独立
    "youtube": "YouTubeMusicClient",
    "joox": "JooxMusicClient",
    "apple": "AppleMusicClient",
    "jamendo": "JamendoMusicClient",
    "soundcloud": "SoundCloudMusicClient",
    "deezer": "DeezerMusicClient",
    "qobuz": "QobuzMusicClient",
    "spotify": "SpotifyMusicClient",
    "tidal": "TIDALMusicClient",
    "fma": "FMAMusicClient",
    "jiosaavn": "JioSaavnMusicClient",
    "opengameart": "OpenGameArtMusicClient",
    "suno": "SunoMusicClient",
    "wikimedia": "WikimediaCommonsMusicClient",
    "audius": "AudiusMusicClient",
    "ccmixter": "CCMixterMusicClient",
    # 音频 / 电台
    "ximalaya": "XimalayaMusicClient",
    "lizhi": "LizhiMusicClient",
    "qingting": "QingtingMusicClient",
    "lrts": "LRTSMusicClient",
    "itunes": "ITunesMusicClient",
    # 聚合站
    "mp3juice": "MP3JuiceMusicClient",
    "tunehub": "TuneHubMusicClient",
    "gdstudio": "GDStudioMusicClient",
    "myfreemp3": "MyFreeMP3MusicClient",
    "jbsou": "JBSouMusicClient",
    "xiaobai": "XiaoBaiMusicClient",
    # 第三方下载站
    "mitu": "MituMusicClient",
    "buguyy": "BuguyyMusicClient",
    "gequbao": "GequbaoMusicClient",
    "yinyuedao": "YinyuedaoMusicClient",
    "xiageba": "XiagebaMusicClient",
    "fangpi": "FangpiMusicClient",
    "fivesong": "FiveSongMusicClient",
    "kkws": "KKWSMusicClient",
    "gequhai": "GequhaiMusicClient",
    "heishan": "HeishanMusicClient",
    "htqyy": "HTQYYMusicClient",
    "twot58": "TwoT58MusicClient",
    "yinyueku": "YinyuekuMusicClient",
    "gequke": "GequkeMusicClient",
    "mgmp3": "MGMP3MusicClient",
    "leedodo": "LeedodoMusicClient",
    "sgogo": "SgogoMusicClient",
    "xmfwav": "XMFWAVMusicClient",
}

CLASS_TO_ALIAS = {v: k for k, v in SOURCE_ALIASES.items()}


def _norm_key(text: str) -> str:
    """源名归一化：小写、去分隔符、去掉 MusicClient 后缀。"""
    return re.sub(r"[^a-z0-9]", "", (text or "").lower()).removesuffix("musicclient")


# netease / NeteaseMusicClient / netease_music_client / NetEase 都能落到同一类名
_ALIAS_LOOKUP: dict[str, str] = {}
for _alias, _class_name in SOURCE_ALIASES.items():
    _ALIAS_LOOKUP[_norm_key(_alias)] = _class_name
    _ALIAS_LOOKUP[_norm_key(_class_name)] = _class_name


def normalize_source(raw: str) -> str | None:
    """把 netease / NeteaseMusicClient / NETEASE / netease_music_client 归一成 musicdl 类名。"""
    token = (raw or "").strip()
    if not token:
        return None
    return _ALIAS_LOOKUP.get(_norm_key(token))


def alias_of(class_name: str) -> str:
    return CLASS_TO_ALIAS.get(class_name, class_name)


def parse_sources(raw: str | None, default: list[str]) -> tuple[list[str], list[dict]]:
    """解析 sources 参数，返回 (类名列表, 无法识别的源错误列表)。"""
    if not raw or not raw.strip():
        return list(default), []
    classes: list[str] = []
    errors: list[dict] = []
    for token in raw.replace(" ", "").split(","):
        if not token:
            continue
        class_name = normalize_source(token)
        if class_name is None:
            errors.append({"source": token, "error": "unknown source"})
            continue
        if class_name not in classes:
            classes.append(class_name)
    return classes, errors


# --------------------------------------------------------------------------
# musicdl 运行时
# --------------------------------------------------------------------------

MUSICDL_VERSION = "unknown"
# 内置源组件（musicdl）是「非商业」许可，不随镜像分发：由用户在网页「设置 → 内置源组件」
# 里按需安装到 DEPS_DIR（持久卷），所以这个进程必须在它缺席时也能正常起来。
MUSICDL_OK = False
MUSICDL_PIN = os.environ.get("MUSICDL_PIN", "2.14.2").strip() or "2.14.2"
DEPS_DIR = os.path.abspath(os.environ.get("PIP_TARGET", "/deps").strip() or "/deps")
# 网易云 VIP cookie（MUSIC_U=...）。不配也能用，只是 VIP/版权曲目拿不到整首：
# 匿名请求 player/url 对这类曲目直接回空，第三方中转也只给 34kbps 试听片段。
# 配上本人账号的 cookie 后，官方接口会给出可直接播放的整首地址。
NETEASE_COOKIE = os.environ.get("NETEASE_COOKIE", "").strip()


def _netease_cookies() -> dict:
    """把 NETEASE_COOKIE 拆成 cookie 字典：既接受 `MUSIC_U=xxx; os=pc` 整串，
    也接受只给 MUSIC_U 的值。空串返回空字典（requests 会当成无 cookie）。"""
    raw = NETEASE_COOKIE
    if not raw:
        return {}
    if "=" not in raw:
        return {"MUSIC_U": raw}
    jar = {}
    for part in raw.split(";"):
        if "=" in part:
            k, v = part.split("=", 1)
            k, v = k.strip(), v.strip()
            if k:
                jar[k] = v
    return jar
_INSTALL_LOCK = threading.Lock()
_INSTALL: dict = {"running": False, "log": "", "error": "", "startedAt": 0.0, "finishedAt": 0.0}
_REGISTERED: dict = {}
_CLIENTS: dict[tuple[str, int], object] = {}
_CLIENTS_LOCK = threading.Lock()
_CACHE: "OrderedDict[tuple[str, str], tuple[float, object]]" = OrderedDict()
_CACHE_LOCK = threading.Lock()
_CACHE_MAX = 4000

# /search 下发的一次性 token -> SongInfo，供 /download 直接取用（TTL 见 TOKEN_TTL）。
_TOKENS: "OrderedDict[str, tuple[float, object]]" = OrderedDict()
_TOKENS_LOCK = threading.Lock()
_TOKENS_MAX = 20000


def ensure_deps_path() -> None:
    """把用户自装的依赖目录挂进 sys.path（镜像里没有 musicdl）。"""
    if DEPS_DIR and os.path.isdir(DEPS_DIR) and DEPS_DIR not in sys.path:
        sys.path.insert(0, DEPS_DIR)
        importlib.invalidate_caches()


def init_musicdl() -> bool:
    """导入 musicdl 并缓存注册表；没装就返回 False，不让进程退出。"""
    global MUSICDL_VERSION, _REGISTERED, MUSICDL_OK
    ensure_deps_path()
    try:
        import musicdl as pkg
        from musicdl.modules import BuildMusicClient, MusicClientBuilder  # noqa: F401
    except Exception as err:  # noqa: BLE001 - 任何导入失败都只说明「还没装」
        MUSICDL_OK = False
        MUSICDL_VERSION = "unknown"
        _REGISTERED = {}
        LOG.warning(
            "内置源组件未安装（%s）。在网页「设置 → 内置源组件」里可以一键安装 %s",
            err,
            MUSICDL_PIN,
        )
        return False
    MUSICDL_VERSION = getattr(pkg, "__version__", "unknown")
    _REGISTERED = dict(MusicClientBuilder.REGISTERED_MODULES)
    MUSICDL_OK = True
    LOG.info("musicdl %s 已加载，注册源 %d 个", MUSICDL_VERSION, len(_REGISTERED))
    return True


def setup_status() -> dict:
    with _INSTALL_LOCK:
        state = dict(_INSTALL)
    return {
        "installed": MUSICDL_OK,
        "version": MUSICDL_VERSION if MUSICDL_OK else "",
        "required": MUSICDL_PIN,
        "depsDir": DEPS_DIR,
        "neteaseCookie": bool(NETEASE_COOKIE),
        "sources": len(_REGISTERED) if MUSICDL_OK else 0,
        "installing": bool(state["running"]),
        "log": str(state["log"])[-4000:],
        "error": state["error"],
    }


def _install_worker() -> None:
    try:
        os.makedirs(DEPS_DIR, exist_ok=True)
        base = [
            sys.executable,
            "-m",
            "pip",
            "install",
            "--no-cache-dir",
            "--upgrade",
            "--target",
            DEPS_DIR,
            f"musicdl=={MUSICDL_PIN}",
        ]
        # 先用环境里配的源（国内镜像往往没有 musicdl），失败再退回官方 PyPI。
        attempts = [base, base + ["--index-url", "https://pypi.org/simple"]]
        proc = None
        out = ""
        for i, cmd in enumerate(attempts):
            LOG.info("开始安装内置源组件（第 %d 次）：%s", i + 1, " ".join(cmd))
            proc = subprocess.run(cmd, capture_output=True, text=True, timeout=900)
            out += (proc.stdout or "") + (proc.stderr or "")
            if proc.returncode == 0:
                break
            LOG.warning("第 %d 次安装失败（退出码 %d），%s", i + 1, proc.returncode,
                        "改用官方 PyPI 重试" if i + 1 < len(attempts) else "不再重试")
        with _INSTALL_LOCK:
            _INSTALL["log"] = out[-8000:]
        if proc is None or proc.returncode != 0:
            with _INSTALL_LOCK:
                _INSTALL["error"] = f"pip 退出码 {proc.returncode if proc else -1}"
            LOG.error("内置源组件安装失败：pip 退出码 %s", proc.returncode if proc else "?")
            return
        importlib.invalidate_caches()
        if not init_musicdl():
            with _INSTALL_LOCK:
                _INSTALL["error"] = "装完了但导入失败，看日志最后几行"
            return
        LOG.info("内置源组件安装完成：musicdl %s", MUSICDL_VERSION)
    except Exception as err:  # noqa: BLE001
        with _INSTALL_LOCK:
            _INSTALL["error"] = f"{type(err).__name__}: {err}"
        LOG.error("内置源组件安装异常：%s", err)
    finally:
        with _INSTALL_LOCK:
            _INSTALL["running"] = False
            _INSTALL["finishedAt"] = time.time()


def start_install() -> dict:
    """后台跑 pip install；立刻返回当前状态，前端轮询 /setup/status。"""
    with _INSTALL_LOCK:
        if _INSTALL["running"]:
            raise ApiError(409, "正在安装中，请稍候")
        _INSTALL.update(
            {"running": True, "log": "", "error": "", "startedAt": time.time(), "finishedAt": 0.0}
        )
    threading.Thread(target=_install_worker, name="musicdl-install", daemon=True).start()
    return setup_status()


def require_musicdl() -> None:
    if not MUSICDL_OK:
        raise ApiError(
            503,
            "内置源组件未安装：打开「设置 → 内置源组件」点安装（一次性，约 1 分钟）",
        )


# 这些路由的底层实现全走 musicdl（BuildMusicClient / SongInfo），没装就直接 503，
# 而不是让 ImportError 冒到通用 except 里变成 500。
NEED_MUSICDL_ROUTES = {
    "/search", "/search/stream", "/artists", "/resolve", "/lyric", "/enrich",
    "/preview", "/playlist", "/playlist/search", "/download", "/probe", "/meta",
}


def default_sources() -> list[str]:
    env = os.environ.get("SOURCES", "").strip()
    if env:
        classes, _ = parse_sources(env, [])
        if classes:
            return classes
        LOG.warning("SOURCES=%r 未匹配任何已知源，回退到默认白名单", env)

    whitelist_env = os.environ.get("DEFAULT_SOURCES", "").strip()
    tokens = whitelist_env.split(",") if whitelist_env else DEFAULT_SOURCE_WHITELIST
    classes: list[str] = []
    for token in tokens:
        class_name = normalize_source(token)
        if class_name and class_name in _REGISTERED and class_name not in classes:
            classes.append(class_name)
    if os.environ.get("ENABLE_KUGOU", "").strip() in {"1", "true", "True", "yes"}:
        kugou = SOURCE_ALIASES["kugou"]
        if kugou in _REGISTERED and kugou not in classes:
            classes.append(kugou)
    return classes


def get_client(class_name: str, limit: int):
    """按 (源, limit) 复用客户端，避免重复构造 session。"""
    key = (class_name, limit)
    with _CLIENTS_LOCK:
        client = _CLIENTS.get(key)
        if client is not None:
            return client
        from musicdl.modules import BuildMusicClient

        cfg = {
            "type": class_name,
            "search_size_per_source": limit,
            "search_size_per_page": limit,
            "strict_limit_search_size_per_page": True,
            "work_dir": os.path.join(WORK_DIR, class_name),
            "disable_print": True,
            "maintain_session": False,
            "max_retries": 2,
        }
        client = BuildMusicClient(module_cfg=cfg)
        _CLIENTS[key] = client
        return client


def _request_overrides() -> dict:
    # musicdl 把该 dict 直接展开进 requests，timeout 必须是 (connect, read)。
    return {"timeout": (min(10.0, HTTP_TIMEOUT), HTTP_TIMEOUT)}


# --------------------------------------------------------------------------
# 酷我直连搜索（musicdl KuwoMusicClient.search 的兜底）
#
# 实测 musicdl 走 www.kuwo.cn/search/searchMusicBykeyWord，多词关键词会进慢速
# 模糊匹配：「晴天 周杰伦」25s 超时、「晴天周杰伦」14~19s。而酷我自己的老搜索
# 接口 search.kuwo.cn/r.s 三种写法都是 150~500ms 返回，所以这里直接拿老接口搜，
# 再逐条用 antiserver.kuwo.cn/anti.s 换直链；任何一步失败都静默回落 musicdl。
# --------------------------------------------------------------------------

KUWO_CLASS = "KuwoMusicClient"
# 直连搜索的总预算（秒）。超过就只返回已经拿到的部分，剩下的 download_url 留空。
KUWO_DIRECT_BUDGET = _env_float("KUWO_DIRECT_BUDGET", 8.0, 1.0)
# www 搜索接口最多占用的预算（秒）。它经常被酷我风控，不能让它吃掉换直链的时间。
KUWO_WWW_BUDGET = _env_float("KUWO_WWW_BUDGET", 2.0, 0.5)
# 换直链的并发数（一首一次 anti.s，单次约 150~400ms）。
KUWO_URL_WORKERS = _env_int("KUWO_URL_WORKERS", 4, 1)

_KUWO_SEARCH_OLD = "http://search.kuwo.cn/r.s"
_KUWO_SEARCH_WWW = "https://www.kuwo.cn/api/www/search/searchMusicBykeyWord"
_KUWO_ANTI = "http://antiserver.kuwo.cn/anti.s"
_KUWO_COVER_BASE = "http://img3.kuwo.cn/star/albumcover/"

# 酷我是国内站：走本机海外代理会 7s 读超时（实测），直连 150~500ms。
# 所以酷我的所有请求显式绕过 http(s)_proxy。
_KUWO_NO_PROXY = {"http": None, "https": None}

# www 接口在酷我改版后经常回 {"success":false,"message":"The request is illegal!"}，
# 探测失败就冷却一段时间，别让每次搜索都为它白等两秒。
_kuwo_www_state = {"down_until": 0.0}
_kuwo_www_lock = threading.Lock()
_KUWO_WWW_COOLDOWN = _env_float("KUWO_WWW_COOLDOWN", 300.0, 0.0)


def _kuwo_timeout(deadline: float) -> tuple:
    """沿用 _request_overrides() 的超时语义，再裁到本次直连的剩余预算内。"""
    base = _request_overrides().get("timeout") or (10.0, HTTP_TIMEOUT)
    try:
        connect, read = float(base[0]), float(base[1])
    except (TypeError, ValueError, IndexError):
        connect, read = 10.0, HTTP_TIMEOUT
    remaining = deadline - time.time()
    return (max(1.0, min(connect, remaining)), max(1.5, min(read, remaining)))


def _kuwo_headers(referer: str = "http://www.kuwo.cn/") -> dict:
    # _PREVIEW_UA 在本文件更靠下的位置定义，调用时才取，模块导入期不会碰它。
    return {"User-Agent": _PREVIEW_UA, "Referer": referer, "Accept": "*/*"}


def _kuwo_url_timeout(deadline: float) -> tuple:
    """anti.s 单条换链的超时。

    实测这接口偶尔会被限流挂住，若把整个剩余预算都给它，一条卡住就能吃掉 7 秒；
    所以这里给死上限（2.5s），拿不到就留空，别拖累整次搜索。
    """
    remaining = max(0.5, deadline - time.time())
    return (max(0.5, min(1.5, remaining)), max(0.8, min(2.5, remaining)))


def _kuwo_int(value, default: int = 0) -> int:
    try:
        return int(float(str(value).strip()))
    except (TypeError, ValueError):
        return default


def _kuwo_clean_text(value) -> str:
    """酷我的伪 JSON 里带 &nbsp; 和重复转义的 \\\\u0026，统一还原成正常文本。

    实测「DJ杨洋\\\\u0026何友」这种歌名，服务端把 & 转义成了四层反斜杠 + u0026，
    ast 解析后还剩两层，所以这里按「任意层反斜杠 + uXXXX」整体还原。
    """
    import html as _html

    text = re.sub(r"\\+u([0-9a-fA-F]{4})", lambda m: chr(int(m.group(1), 16)), str(value or ""))
    text = _html.unescape(text).replace("\xa0", " ")
    return " ".join(text.split())


def _kuwo_parse_pseudo_json(text: str) -> dict:
    """酷我老接口返回单引号伪 JSON，沿用歌单接口那套宽松解析（ast 字面量）。"""
    import ast as _ast

    raw = (text or "").strip()
    if not raw:
        return {}
    try:
        data = _ast.literal_eval(raw)
    except (ValueError, SyntaxError) as err:
        raise ValueError(f"kuwo pseudo-json unparsable: {err}") from err
    return data if isinstance(data, dict) else {}


def _kuwo_cover_of(item: dict) -> str:
    """搜索结果里的封面：老接口只给 web_albumpic_short 这种相对路径。"""
    for key in ("albumpic", "pic", "web_albumpic_short"):
        value = str(item.get(key) or "").strip()
        if not value:
            continue
        if value.startswith("http"):
            return value
        if key == "web_albumpic_short":
            return _KUWO_COVER_BASE + value.lstrip("/")
    return ""


def _kuwo_rows_from_old(data: dict) -> list:
    rows = []
    for item in (data.get("abslist") or []):
        if not isinstance(item, dict):
            continue
        rid = str(item.get("MUSICRID") or item.get("DC_TARGETID") or item.get("MKVRID") or "")
        rid = rid.removeprefix("MUSIC_").strip()
        name = _kuwo_clean_text(item.get("SONGNAME") or item.get("NAME"))
        if not rid or not name:
            continue
        rows.append({
            "rid": rid,
            "name": name,
            "singer": _kuwo_clean_text(item.get("ARTIST")),
            "album": _kuwo_clean_text(item.get("ALBUM")),
            "duration_s": _kuwo_int(item.get("DURATION")),
            "cover": _kuwo_cover_of(item),
            "pay": str(item.get("PAY") or "0"),
        })
    return rows


def _kuwo_rows_from_www(data: dict) -> list:
    """www 接口（成功时）的结构：{"data": {"list": [...]}}，字段名比老接口干净。"""
    payload = data.get("data") if isinstance(data, dict) else None
    raw_list = payload.get("list") if isinstance(payload, dict) else None
    rows = []
    for item in (raw_list or []):
        if not isinstance(item, dict):
            continue
        rid = str(item.get("rid") or item.get("musicrid") or item.get("MUSICRID") or "")
        rid = rid.removeprefix("MUSIC_").strip()
        name = _kuwo_clean_text(item.get("name") or item.get("songName") or item.get("SONGNAME"))
        if not rid or not name:
            continue
        rows.append({
            "rid": rid,
            "name": name,
            "singer": _kuwo_clean_text(item.get("artist") or item.get("ARTIST")),
            "album": _kuwo_clean_text(item.get("album") or item.get("ALBUM")),
            "duration_s": _kuwo_int(item.get("duration") or item.get("DURATION")),
            "cover": _kuwo_cover_of(item),
            "pay": str(item.get("pay") or item.get("PAY") or "0"),
        })
    return rows


def _kuwo_www_search(keyword: str, limit: int, deadline: float) -> list:
    """优先走的 web 搜索接口；拿不到（含被风控）就返回空列表并冷却一阵。"""
    import requests as _rq

    with _kuwo_www_lock:
        if time.time() < _kuwo_www_state["down_until"]:
            return []
    # 给 www 单独一个子预算：它挂了也不能把后面换直链的时间用光。
    sub_deadline = min(deadline, time.time() + KUWO_WWW_BUDGET)
    failed = False
    sess = _rq.Session()
    try:
        # 没有 kw_token cookie 时接口直接回 "The request is illegal!"
        sess.get("http://www.kuwo.cn/", headers=_kuwo_headers(), timeout=_kuwo_timeout(sub_deadline))
        if time.time() >= sub_deadline:
            raise TimeoutError("kuwo www budget exhausted")
        token = sess.cookies.get("kw_token") or ""
        resp = sess.get(
            _KUWO_SEARCH_WWW,
            params={"key": keyword, "pn": 1, "rn": max(1, min(limit, 50)), "httpsStatus": 1},
            headers={**_kuwo_headers(), "csrf": token,
                     "Accept": "application/json, text/plain, */*"},
            timeout=_kuwo_timeout(sub_deadline),
        )
        resp.raise_for_status()
        data = resp.json()
        rows = _kuwo_rows_from_www(data) if isinstance(data, dict) else []
        if isinstance(data, dict) and data.get("success") is False:
            failed = True  # {"success":false,"message":"The request is illegal!"}
    except Exception:  # noqa: BLE001 - web 接口不可用是常态，交给老接口
        rows = []
        failed = True
    finally:
        sess.close()
    if failed:
        with _kuwo_www_lock:
            _kuwo_www_state["down_until"] = time.time() + _KUWO_WWW_COOLDOWN
    return rows


def _kuwo_old_search(keyword: str, limit: int, deadline: float) -> list:
    """老搜索接口：单引号伪 JSON，快且稳（实测 150~500ms）。"""
    import requests as _rq

    resp = _rq.get(
        _KUWO_SEARCH_OLD,
        params={"all": keyword, "ft": "music", "itemset": "web_2013", "client": "kt",
                "pn": 0, "rn": max(1, min(limit, 50)), "rformat": "json", "encoding": "utf8"},
        headers=_kuwo_headers(),
        timeout=_kuwo_timeout(deadline),
        proxies=_KUWO_NO_PROXY,
    )
    resp.raise_for_status()
    resp.encoding = "utf-8"
    return _kuwo_rows_from_old(_kuwo_parse_pseudo_json(resp.text))


def _kuwo_direct_url(rid: str, deadline: float) -> str:
    """rid -> 可直连的 mp3 地址；拿不到返回空串（下游 /probe 会判不可播）。"""
    import requests as _rq

    resp = _rq.get(
        _KUWO_ANTI,
        params={"type": "convert_url", "format": "mp3", "response": "url", "rid": f"MUSIC_{rid}"},
        headers=_kuwo_headers(),
        timeout=_kuwo_url_timeout(deadline),
        allow_redirects=False,
        proxies=_KUWO_NO_PROXY,
    )
    if resp.status_code in (301, 302, 303, 307, 308):
        location = (resp.headers.get("Location") or "").strip()
        return location if location.startswith("http") else ""
    if resp.status_code != 200:
        return ""
    match = re.search(r"https?://[^\s\"'<>]+", resp.text or "")
    return match.group(0) if match else ""


def _kuwo_song_from_row(row: dict, download_url: str):
    """构造成 musicdl SongInfo：/download、/probe、/preview 都按它的属性走。"""
    from musicdl.modules import SongInfo

    duration_s = _kuwo_int(row.get("duration_s"))
    status = {}
    if download_url:
        status = {"ok": True, "download_url": download_url, "ext": "mp3",
                  "file_size_bytes": 0, "file_size": "0MB"}
    return SongInfo(
        raw_data={"search": dict(row)},
        source=KUWO_CLASS,
        root_source=KUWO_CLASS,
        song_name=row.get("name") or row.get("rid") or "",
        singers=row.get("singer") or "",
        album=row.get("album") or "",
        ext="mp3",
        duration_s=duration_s or None,
        duration=f"{duration_s // 60}:{duration_s % 60:02d}" if duration_s else "",
        lyric=None,
        cover_url=row.get("cover") or "",
        download_url=download_url,
        download_url_status=status,
        default_download_headers=_kuwo_headers(),
        identifier=str(row.get("rid") or ""),
    )


def _kuwo_direct_search(keyword: str, limit: int) -> list:
    """酷我直连搜索。成功返回 SongInfo 列表（可能部分没有直链），失败抛异常给调用方兜底。"""
    kw = (keyword or "").strip()
    try:
        want = max(1, int(limit))
    except (TypeError, ValueError):
        want = LIMIT_DEFAULT
    if not kw:
        return []

    started = time.time()
    deadline = started + KUWO_DIRECT_BUDGET

    rows = _kuwo_www_search(kw, want, deadline)
    if not rows:
        try:
            rows = _kuwo_old_search(kw, want, deadline)
        except Exception:
            # 老接口偶尔抽一下（限流/抖动），预算还够就再试一次，
            # 不然一次抖动就掉回 musicdl 那条 14~70 秒的慢路径。
            if time.time() >= deadline - 1.5:
                raise
            rows = _kuwo_old_search(kw, want, deadline)
    rows = rows[:want]
    if not rows:
        return []

    # 直链并发换；超出预算的那几条留空，不让整次搜索卡在 anti.s 上。
    urls: dict = {}
    pool = ThreadPoolExecutor(max_workers=min(KUWO_URL_WORKERS, len(rows)))
    try:
        futures = {pool.submit(_kuwo_direct_url, row["rid"], deadline): row["rid"] for row in rows}
        wait(list(futures), timeout=max(0.5, deadline - time.time()))
        for future, rid in futures.items():
            if not future.done() or future.cancelled():
                continue
            try:
                url = future.result()
            except Exception:  # noqa: BLE001 - 单条直链失败不影响整批
                continue
            if url:
                urls[rid] = url
    finally:
        pool.shutdown(wait=False, cancel_futures=True)

    # anti.s 对并发比较敏感，漏掉的在预算内串行补一次；还拿不到就留空。
    for row in rows:
        if row["rid"] in urls or time.time() >= deadline - 0.5:
            continue
        try:
            url = _kuwo_direct_url(row["rid"], deadline)
        except Exception:  # noqa: BLE001
            continue
        if url:
            urls[row["rid"]] = url

    songs = [_kuwo_song_from_row(row, urls.get(row["rid"], "")) for row in rows]
    LOG.info("kuwo 直连搜索 q=%r 命中 %d 条，其中 %d 条有直链，耗时 %.2fs",
             kw, len(songs), len(urls), time.time() - started)
    return songs


def search_one_source(class_name: str, keyword: str, limit: int):
    """在单个源上搜索，返回 SongInfo 列表。异常向上抛，由调用方归入 errors。"""
    kw = (keyword or "").strip()
    # 多词查询在 musicdl 的部分源上会走很慢的模糊匹配：
    # 实测酷我 "晴天 周杰伦" 25s 超时、"晴天周杰伦" 2~19s 稳定出结果。
    # 中文场景去掉空格不改变语义，命中率反而更高，所以这里统一压平空白。
    if any(ch.isspace() for ch in kw):
        kw = "".join(kw.split())
    # 酷我先走直连（老接口 + anti.s），命中就直接用；失败/空结果静默回落 musicdl。
    if class_name == KUWO_CLASS:
        try:
            direct = _kuwo_direct_search(kw, limit)
        except Exception as err:  # noqa: BLE001 - 直连只是加速通道，不能把搜索搞挂
            LOG.warning("kuwo 直连搜索失败，回落 musicdl: %s: %s", type(err).__name__, err)
            direct = []
        if direct:
            return direct
        LOG.info("kuwo 直连无结果，回落 musicdl: q=%r", kw)

    # 网易云同理：search/get + 批量 player/url 一次拿完，比 musicdl 逐条换直链快得多。
    if class_name == "NeteaseMusicClient":
        try:
            direct = _netease_direct_search(kw, limit)
        except Exception as err:  # noqa: BLE001
            LOG.warning("netease 直连搜索失败，回落 musicdl: %s: %s", type(err).__name__, err)
            direct = []
        if direct:
            return direct
        LOG.info("netease 直连无结果，回落 musicdl: q=%r", kw)

    client = get_client(class_name, limit)
    return client.search(
        keyword=kw,
        num_threadings=PER_SOURCE_THREADS,
        request_overrides=_request_overrides(),
        rule={},
        main_process_context=None,
        main_progress_id=None,
        main_progress_lock=None,
    )


def song_to_item(song, class_name: str) -> dict:
    def _text(value):
        if value is None:
            return ""
        return str(value)

    download_url = getattr(song, "download_url", None)
    if not isinstance(download_url, str):
        download_url = ""

    duration_text = _text(getattr(song, "duration", ""))
    duration_s = getattr(song, "duration_s", None)
    try:
        duration_s = int(duration_s) if duration_s is not None else None
    except (TypeError, ValueError):
        duration_s = None

    ext = _text(getattr(song, "ext", "")).lstrip(".")
    size = getattr(song, "file_size_bytes", None)
    try:
        size = int(size) if size is not None else None
    except (TypeError, ValueError):
        size = None

    def _clean(value):
        s = _text(value).strip()
        return "" if s.lower() in {"null", "none", "nan"} else s

    return {
        "source": alias_of(class_name),
        "id": _text(getattr(song, "identifier", "")),
        "token": token_put(song),
        "name": _clean(getattr(song, "song_name", "")),
        "singer": _clean(getattr(song, "singers", "")),
        "album": _clean(getattr(song, "album", "")),
        "duration": duration_text,
        "duration_s": duration_s,
        "ext": ext,
        "size": size,
        "url": download_url,
        "cover": _text(getattr(song, "cover_url", "")),
        "has_lyric": bool(str(getattr(song, "lyric", "") or "").strip()),
    }


def cache_put(class_name: str, songs: list) -> None:
    if SEARCH_CACHE_TTL <= 0:
        return
    now = time.time()
    with _CACHE_LOCK:
        for song in songs:
            sid = str(getattr(song, "identifier", "") or "")
            if not sid:
                continue
            _CACHE[(class_name, sid)] = (now, song)
            _CACHE.move_to_end((class_name, sid))
        while len(_CACHE) > _CACHE_MAX:
            _CACHE.popitem(last=False)


def cache_get(class_name: str, sid: str):
    if SEARCH_CACHE_TTL <= 0:
        return None
    key = (class_name, sid)
    with _CACHE_LOCK:
        entry = _CACHE.get(key)
        if not entry:
            return None
        ts, song = entry
        if time.time() - ts > SEARCH_CACHE_TTL:
            _CACHE.pop(key, None)
            return None
        _CACHE.move_to_end(key)
        return song


def cache_prune() -> None:
    if SEARCH_CACHE_TTL <= 0:
        return
    now = time.time()
    with _CACHE_LOCK:
        for key in [k for k, (ts, _) in _CACHE.items() if now - ts > SEARCH_CACHE_TTL]:
            _CACHE.pop(key, None)


def token_put(song) -> str:
    """为一条搜索结果发一个 token，/download 可凭 token 直接拿到 SongInfo。"""
    token = uuid.uuid4().hex
    with _TOKENS_LOCK:
        _TOKENS[token] = (time.time(), song)
        while len(_TOKENS) > _TOKENS_MAX:
            _TOKENS.popitem(last=False)
    return token


def token_get(token: str):
    token = (token or "").strip()
    if not token:
        return None
    with _TOKENS_LOCK:
        entry = _TOKENS.get(token)
        if not entry:
            return None
        ts, song = entry
        if time.time() - ts > TOKEN_TTL:
            _TOKENS.pop(token, None)
            return None
        return song


def tokens_prune() -> None:
    now = time.time()
    with _TOKENS_LOCK:
        for key in [k for k, (ts, _) in _TOKENS.items() if now - ts > TOKEN_TTL]:
            _TOKENS.pop(key, None)


# --------------------------------------------------------------------------
# 查询级缓存 + 单源冷却
# 实测：同一个关键词连搜几次就会把酷我/网易打到超时（25s 才回一个错误），
# 而失败过的源在几十秒内基本都不会恢复。所以两层都要有：
#   1. 相同「关键词+源集合+条数」10 分钟内直接回缓存，不再打源站；
#   2. 刚超时/报错的源进入冷却期，期间直接跳过并如实说明，不让用户干等 25 秒。
# --------------------------------------------------------------------------

SEARCH_QUERY_TTL = _env_float("SEARCH_QUERY_TTL", 600.0, 5.0)
SOURCE_COOLDOWN = _env_float("SOURCE_COOLDOWN", 20.0, 0.0)

_query_cache: dict[str, tuple[float, list, list]] = {}
_query_lock = threading.Lock()
_source_cd: dict[str, float] = {}
_source_cd_lock = threading.Lock()


def _query_key(keyword: str, classes: list[str], limit: int) -> str:
    kw = "".join((keyword or "").split()).lower()
    return f"{kw}|{','.join(sorted(classes))}|{int(limit)}"


def query_cache_get(key: str):
    with _query_lock:
        hit = _query_cache.get(key)
    if not hit:
        return None
    ts, items, errors = hit
    if time.time() - ts > SEARCH_QUERY_TTL:
        with _query_lock:
            _query_cache.pop(key, None)
        return None
    return items, errors


def query_cache_put(key: str, items: list, errors: list) -> None:
    if not items:
        return
    with _query_lock:
        _query_cache[key] = (time.time(), items, errors)
        if len(_query_cache) > 200:
            for k in [k for k, (ts, _, _) in _query_cache.items() if time.time() - ts > SEARCH_QUERY_TTL]:
                _query_cache.pop(k, None)


def source_cooldown_remaining(class_name: str) -> float:
    with _source_cd_lock:
        until = _source_cd.get(class_name, 0.0)
    return max(0.0, until - time.time())


def source_mark_failed(class_name: str) -> None:
    if SOURCE_COOLDOWN <= 0:
        return
    with _source_cd_lock:
        _source_cd[class_name] = time.time() + SOURCE_COOLDOWN


def source_mark_ok(class_name: str) -> None:
    with _source_cd_lock:
        _source_cd.pop(class_name, None)


# --------------------------------------------------------------------------
# 文件名处理
# --------------------------------------------------------------------------

_ILLEGAL_CHARS = re.compile(r'[\\/:*?"<>|\x00-\x1f\x7f]')
_RESERVED_NAMES = {
    "CON", "PRN", "AUX", "NUL",
    *(f"COM{i}" for i in range(1, 10)),
    *(f"LPT{i}" for i in range(1, 10)),
}


def sanitize_name(raw: str, fallback: str = "track", max_len: int = 120) -> str:
    """清洗文件名：非法字符、控制字符、前后空白点、Windows 保留名、超长。"""
    text = (raw or "").replace("\r", " ").replace("\n", " ").replace("\t", " ")
    text = _ILLEGAL_CHARS.sub("_", text)
    text = re.sub(r"\s+", " ", text).strip()
    text = text.strip(". ")
    if not text:
        text = fallback
    if text.upper().split(".")[0] in _RESERVED_NAMES:
        text = "_" + text
    if len(text) > max_len:
        text = text[:max_len].rstrip(". ")
    return text or fallback


def unique_path(directory: str, stem: str, ext: str) -> str:
    """在 directory 下取一个不冲突的文件路径（重名加 (n)，绝不覆盖）。"""
    ext = ("." + ext.lstrip(".")) if ext else ""
    candidate = os.path.join(directory, f"{stem}{ext}")
    index = 1
    while os.path.exists(candidate):
        candidate = os.path.join(directory, f"{stem} ({index}){ext}")
        index += 1
    return candidate


# --------------------------------------------------------------------------
# 业务逻辑
# --------------------------------------------------------------------------


class ApiError(Exception):
    def __init__(self, status: int, message: str):
        super().__init__(message)
        self.status = status
        self.message = message


def do_search(keyword: str, class_names: list[str], limit: int) -> dict:
    """并行搜索多个源；单源失败只进 errors。"""
    items: list[dict] = []
    errors: list[dict] = []
    if not class_names:
        return {"items": items, "errors": errors}

    qkey = _query_key(keyword, class_names, limit)
    cached = query_cache_get(qkey)
    if cached:
        LOG.info("search cache hit q=%r", keyword)
        return {"items": list(cached[0]), "errors": list(cached[1]), "cached": True}

    # 冷却中的源直接跳过，省掉 25 秒空等
    active: list[str] = []
    for name in class_names:
        rem = source_cooldown_remaining(name)
        if rem > 0:
            errors.append({"source": alias_of(name), "error": f"冷却中（{math.ceil(rem)}s 后重试）"})
            continue
        active.append(name)
    if not active:
        return {"items": items, "errors": errors}
    class_names = active

    results: dict[str, list] = {}
    # 注意：不能把 ThreadPoolExecutor 放进 with，否则超时后退出上下文会 wait=True，
    # 反而把请求拖到所有源跑完。
    pool = ThreadPoolExecutor(max_workers=min(SEARCH_WORKERS, len(class_names)))
    try:
        futures = {
            pool.submit(search_one_source, name, keyword, limit): name for name in class_names
        }
        # 每个源独立 25s watchdog：先到期的先判超时，已完成的照常返回。
        now = time.time()
        deadlines = {future: now + SEARCH_TIMEOUT for future in futures}
        pending = dict(futures)
        while pending:
            now = time.time()
            remaining = min(deadlines[f] - now for f in pending)
            if remaining <= 0:
                done = set()
            else:
                done, _ = wait(
                    list(pending),
                    timeout=min(remaining, 0.5),
                    return_when=FIRST_COMPLETED,
                )
            for future in done:
                name = pending.pop(future)
                try:
                    results[name] = future.result() or []
                    source_mark_ok(name)
                except Exception as err:  # noqa: BLE001 - 单源异常必须被隔离
                    LOG.warning("源 %s 搜索失败: %s", name, err)
                    source_mark_failed(name)
                    errors.append(
                        {"source": alias_of(name), "error": f"{type(err).__name__}: {err}"[:500]}
                    )
            now = time.time()
            for future, name in list(pending.items()):
                if now >= deadlines[future]:
                    pending.pop(future)
                    future.cancel()
                    LOG.warning("源 %s 搜索超时 (>%.0fs)", name, SEARCH_TIMEOUT)
                    source_mark_failed(name)
                    errors.append(
                        {"source": alias_of(name), "error": f"timeout after {SEARCH_TIMEOUT:.0f}s"}
                    )
    finally:
        # 不等迟到的线程，直接放行响应
        pool.shutdown(wait=False, cancel_futures=True)

    # 按请求里的源顺序输出，保证结果稳定
    for name in class_names:
        songs = results.get(name)
        if not songs:
            continue
        cache_put(name, songs)
        for song in songs:
            item = song_to_item(song, name)
            if not item["name"] and not item["id"]:
                continue
            items.append(item)
    cache_prune()
    tokens_prune()
    query_cache_put(qkey, items, errors)
    return {"items": items, "errors": errors}


def _netease_deep_song(sid: str, name: str = "", singer: str = "", album: str = "", cover: str = ""):
    """按 id 走 musicdl 的多中转站深度取链。

    网易云匿名访问现在拿不到 player/url（官方接口对未登录请求直接 404），
    直连搜索只能给出「有歌没直链」。musicdl 的 thirdparty 链路（海棠/长庆等
    十几个中转站 + 官方 eapi）仍能换到 ≥320kbps 的真文件，代价是单曲 20~40 秒。
    这里只在「直连和缓存都没直链」时才走，换来的是下载能成，而不是 502。
    """
    if not MUSICDL_OK or not sid:
        return None
    try:
        from musicdl.modules.sources.netease import NeteaseMusicClient  # noqa: F401
    except Exception:  # noqa: BLE001 - 没装/换版本都只是「深度取链不可用」
        return None

    client = get_client("NeteaseMusicClient", 1)
    row = {"id": str(sid)}
    if name:
        row["name"] = name
    if singer:
        row["ar"] = [{"name": singer}]
    if album or cover:
        row["al"] = {"name": album or "", "picUrl": cover or ""}
    # 注意：这里不能传 _request_overrides()。它给的是 (connect, read) 元组，
    # 是给 requests 用的；musicdl 的第三方站点取链把它当单值 timeout 传下去，
    # 实测会立刻失败（同一首歌 1.3s 拿不到 vs 不传 24.8s 拿到 jymaster），
    # 所以深度取链一律不传 override，改由外层线程的 DEEP_RESOLVE_TIMEOUT 兜底。
    overrides: dict = {}

    def _run():
        flac = client._parsewiththirdpartapis(search_result=row, request_overrides=overrides)
        return client._parsewithofficialapiv1(
            search_result=row,
            song_info_flac=flac,
            lossless_quality_is_sufficient=True,
            request_overrides=overrides,
        )

    # 单曲 20~40s，卡在 90s：超过就判定这条路这次走不通，交给调用方按原语义报错。
    pool = ThreadPoolExecutor(max_workers=1)
    try:
        song = pool.submit(_run).result(timeout=DEEP_RESOLVE_TIMEOUT)
    except Exception as err:  # noqa: BLE001 - 中转站全挂/超时都只是没拿到
        LOG.warning("netease 深度取链失败 %s: %s: %s", sid, type(err).__name__, err)
        return None
    finally:
        pool.shutdown(wait=False)

    if not getattr(song, "with_valid_download_url", False):
        LOG.info("netease 深度取链没拿到直链 %s", sid)
        return None
    if not str(getattr(song, "identifier", "") or ""):
        with suppress(Exception):
            song.identifier = str(sid)
    cache_put("NeteaseMusicClient", [song])
    LOG.info("netease 深度取链成功 %s quality=%s", sid, ((getattr(song, "raw_data", None) or {}).get("quality")))
    return song


def resolve_song(class_name: str, sid: str, name: str, singer: str) -> object:
    """拿到可用于下载的 SongInfo：先查缓存，再按 id 回源搜索，最后深度取链。"""
    sid = str(sid or "").strip()
    # 缓存里那条可能是在「当时换不到直链」时存下的：不能直接拿去下载，
    # 否则同一首歌在 TTL 内会稳定 502（用户看到的就是「明明别处能下」）。
    stale = None
    if sid:
        cached = cache_get(class_name, sid)
        if cached is not None:
            if getattr(cached, "with_valid_download_url", False):
                return cached
            stale = cached

    keyword_candidates = []
    for candidate in (name, f"{name} {singer}".strip(), singer):
        candidate = (candidate or "").strip()
        if candidate and candidate not in keyword_candidates:
            keyword_candidates.append(candidate)
    if not keyword_candidates:
        if sid and class_name == "NeteaseMusicClient":
            deep = _netease_deep_song(sid, name, singer)
            if deep is not None:
                return deep
        raise ApiError(400, "id/name 至少需要一个")

    for keyword in keyword_candidates:
        try:
            songs = search_one_source(class_name, keyword, max(LIMIT_DEFAULT, 10)) or []
        except Exception as err:  # noqa: BLE001
            raise ApiError(502, f"source search failed: {type(err).__name__}: {err}") from err
        cache_put(class_name, songs)
        if sid:
            for song in songs:
                if str(getattr(song, "identifier", "") or "") == sid:
                    if getattr(song, "with_valid_download_url", False):
                        return song
                    stale = song
                    break
        else:
            for song in songs:
                if getattr(song, "with_valid_download_url", False):
                    return song
    # 直连与缓存都没直链：网易云走一次深度取链（单曲 20~40s，比 502 强）。
    if sid and class_name == "NeteaseMusicClient":
        deep = _netease_deep_song(sid, name, singer)
        if deep is not None:
            return deep
    if stale is not None:
        # 交给 /download 的 with_valid_download_url 判据报 502，保持原有错误语义
        return stale
    if sid:
        raise ApiError(404, f"song {sid} not found on {alias_of(class_name)}")
    raise ApiError(404, f"no downloadable song found on {alias_of(class_name)}")


def _download_worker(song, class_name: str, staging: str) -> list:
    client = get_client(class_name, max(LIMIT_DEFAULT, 10))
    song.work_dir = staging
    song._save_path = None  # 让 save_path 重新按 staging 计算
    return client.download(
        song_infos=[song],
        num_threadings=1,
        request_overrides=_request_overrides(),
        auto_supplement_song=True,
    )


def do_download(payload: dict) -> dict:
    token = str(payload.get("token") or "").strip()
    sid = str(payload.get("id") or "").strip()
    name = str(payload.get("name") or "").strip()
    singer = str(payload.get("singer") or "").strip()
    album = str(payload.get("album") or "").strip()

    if token:
        # 首选路径：/search 下发的 token 直接换回 SongInfo，省一次回源搜索。
        song = token_get(token)
        if song is None:
            raise ApiError(404, "token expired or unknown, retry with source+id")
        # SongInfo.source 是别名（"netease"），_REGISTERED 的键是类名
        # （"NeteaseMusicClient"）。不归一化的话，凡是 a /search 下发的 token
        # 都会假报 source not available，整条「导入歌单」通道全灭。
        raw_src = str(getattr(song, "source", "") or "")
        class_name = normalize_source(raw_src) or raw_src
        if class_name not in _REGISTERED:
            raise ApiError(400, f"source not available: {alias_of(class_name)}")
        LOG.info("download by token %s... -> %s/%s", token[:8], alias_of(class_name), sid or "?")
        # token 里那条是 /search 时存下的：网易云常常「有歌没直链」。
        # 别直接判 502，先按 id 走一次深度取链（多中转站），能拿到就继续下。
        if not getattr(song, "with_valid_download_url", False) and class_name == "NeteaseMusicClient":
            deep = _netease_deep_song(
                sid or str(getattr(song, "identifier", "") or ""),
                name or str(getattr(song, "song_name", "") or ""),
                singer or str(getattr(song, "singers", "") or ""),
                album or str(getattr(song, "album", "") or ""),
                str(getattr(song, "cover_url", "") or ""),
            )
            if deep is not None:
                song = deep
    else:
        class_name = normalize_source(payload.get("source", ""))
        if class_name is None:
            raise ApiError(400, f"unknown source: {payload.get('source')!r}")
        if class_name not in _REGISTERED:
            raise ApiError(400, f"source not available: {alias_of(class_name)}")
        song = resolve_song(class_name, sid, name, singer)

    if not getattr(song, "with_valid_download_url", False):
        raise ApiError(502, "no valid download url resolved from source")

    os.makedirs(DOWNLOAD_DIR, exist_ok=True)
    staging = os.path.join(DOWNLOAD_DIR, ".incoming", uuid.uuid4().hex)
    os.makedirs(staging, exist_ok=True)

    acquired = DOWNLOAD_SEM.acquire(timeout=DOWNLOAD_TIMEOUT)
    if not acquired:
        shutil.rmtree(staging, ignore_errors=True)
        raise ApiError(503, "download queue timeout")
    try:
        # 同上：不能用 with，超时后必须立刻返回而不是等线程收尾
        pool = ThreadPoolExecutor(max_workers=1)
        try:
            future = pool.submit(_download_worker, song, class_name, staging)
            try:
                downloaded = future.result(timeout=DOWNLOAD_TIMEOUT) or []
            except Exception as err:  # noqa: BLE001
                raise ApiError(502, f"download failed: {type(err).__name__}: {err}") from err
        finally:
            pool.shutdown(wait=False, cancel_futures=True)

        source_path = ""
        for item in downloaded:
            path = getattr(item, "save_path", None)
            if path and os.path.isfile(path):
                source_path = path
                break
        if not source_path:
            # 兜底：musicdl 可能已经落盘但没回填对象
            for root, _dirs, files in os.walk(staging):
                for filename in files:
                    if os.path.getsize(os.path.join(root, filename)) > 0:
                        source_path = os.path.join(root, filename)
                        break
                if source_path:
                    break
        if not source_path:
            raise ApiError(502, "download produced no file")

        ext = os.path.splitext(source_path)[1].lstrip(".")
        if not ext:
            ext = str(getattr(song, "ext", "") or "").lstrip(".") or "mp3"
        base_name = f"{name or getattr(song, 'song_name', '') or sid or 'track'} - {singer or getattr(song, 'singers', '')}".strip(" -")
        if not base_name:
            base_name = f"{alias_of(class_name)}-{sid or uuid.uuid4().hex[:8]}"
        if album:
            base_name = f"{base_name} [{album}]"
        stem = sanitize_name(base_name, fallback=f"{alias_of(class_name)}-{sid or 'track'}")
        target = unique_path(DOWNLOAD_DIR, stem, ext)

        size = os.path.getsize(source_path)
        if size <= 0:
            raise ApiError(502, "downloaded file is empty")
        shutil.move(source_path, target)
        return {"saved": True, "path": target, "bytes": size}
    finally:
        DOWNLOAD_SEM.release()
        shutil.rmtree(staging, ignore_errors=True)
        try:
            incoming = os.path.join(DOWNLOAD_DIR, ".incoming")
            if os.path.isdir(incoming) and not os.listdir(incoming):
                os.rmdir(incoming)
        except OSError:
            pass


# --------------------------------------------------------------------------
# HTTP 层
# --------------------------------------------------------------------------



# ---------------------------------------------------------------------------
# 试听 / 歌单导入（后加能力，保持与现有契约风格一致）
# ---------------------------------------------------------------------------

_PREVIEW_UA = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/124.0 Safari/537.36"
)


# --------------------------------------------------------------------------
# 可播性探测：解析直链 → Range 0-1 探活 → 试听碎片/HTML 错误页判定
# 目的是让前端在渲染列表时就知道哪些歌点了也放不出来，
# 而不是等用户点了试听、等 20 秒、再拿到一个 502。
# --------------------------------------------------------------------------

PROBE_MIN_BYTES = _env_int("PROBE_MIN_BYTES", 200 * 1024, 1)
PROBE_TTL = _env_float("PROBE_TTL", 600.0, 5.0)
PROBE_WORKERS = _env_int("PROBE_WORKERS", 4, 1)
PROBE_MAX_ITEMS = 60

_probe_cache: dict[str, tuple[float, dict]] = {}
_probe_lock = threading.Lock()


def _prune_probe_cache() -> None:
    now = time.time()
    if len(_probe_cache) < 2000:
        return
    for key in [k for k, (ts, _) in _probe_cache.items() if now - ts > PROBE_TTL]:
        _probe_cache.pop(key, None)


def _total_size(headers) -> int:
    """从 Content-Range: bytes 0-1/12345 里取总长度；没有则退回 Content-Length。"""
    cr = (headers.get("Content-Range") or "").strip()
    if "/" in cr:
        total = cr.rsplit("/", 1)[-1].strip()
        if total.isdigit():
            return int(total)
    cl = (headers.get("Content-Length") or "").strip()
    if cl.isdigit():
        return int(cl)
    return 0


def probe_song(song) -> dict:
    """探活：能真的吐出字节、不是 HTML/JSON 错误页、不是试听碎片。"""
    import requests as _rq

    url = str(getattr(song, "download_url", "") or "").strip()
    if not url:
        return {"playable": False, "reason": "没有直链", "size": 0, "ctype": "", "ms": 0}
    headers = {"User-Agent": _PREVIEW_UA, "Accept": "*/*", "Range": "bytes=0-1"}
    extra = getattr(song, "default_download_headers", None)
    if isinstance(extra, dict):
        for k, v in extra.items():
            if isinstance(k, str) and isinstance(v, str):
                headers.setdefault(k, v)
    cookies = getattr(song, "default_download_cookies", None)
    started = time.time()
    try:
        resp = _rq.get(
            url, headers=headers,
            cookies=cookies if isinstance(cookies, dict) else None,
            stream=True, timeout=(6, 12), allow_redirects=True,
        )
    except Exception as err:  # noqa: BLE001
        return {"playable": False, "reason": f"连接失败 {type(err).__name__}", "size": 0,
                "ctype": "", "ms": int((time.time() - started) * 1000)}
    try:
        ctype = (resp.headers.get("Content-Type") or "").split(";")[0].strip().lower()
        size = _total_size(resp.headers)
        base = {"size": size, "ctype": ctype, "status": resp.status_code,
                "ms": int((time.time() - started) * 1000)}
        if resp.status_code not in (200, 206):
            return {**base, "playable": False, "reason": f"上游 {resp.status_code}"}
        if ctype.startswith("text/") or any(x in ctype for x in ("html", "json", "xml")):
            return {**base, "playable": False, "reason": f"返回的不是音频（{ctype or '未知类型'}）"}
        head = next(resp.iter_content(2), b"")
        if not head:
            return {**base, "playable": False, "reason": "空响应"}
        if size and size < PROBE_MIN_BYTES:
            return {**base, "playable": False, "reason": f"只有试听片段（{size} 字节）"}
        return {**base, "playable": True, "reason": ""}
    finally:
        resp.close()


def _probe_one(raw: dict) -> dict:
    tok = str(raw.get("token") or "").strip()
    song = token_get(tok) if tok else None
    if song is None:
        cls = normalize_source(str(raw.get("source") or ""))
        sid = str(raw.get("id") or "").strip()
        if not cls or not sid:
            return {"playable": False, "reason": "缺少 token 或 source+id", "size": 0, "ctype": "", "ms": 0}
        song = resolve_song(cls, sid, str(raw.get("name") or ""), str(raw.get("singer") or ""))
    return probe_song(song)


def do_probe(payload: dict) -> dict:
    from concurrent.futures import ThreadPoolExecutor, as_completed, TimeoutError as FuturesTimeout

    raw_items = payload.get("items")
    if not isinstance(raw_items, list) or not raw_items:
        raise ApiError(400, "items is required")
    try:
        budget = float(payload.get("budget") or 12)
    except (TypeError, ValueError):
        budget = 12.0
    budget = max(3.0, min(30.0, budget))
    deadline = time.time() + budget

    results: list[dict] = []
    pending: list[tuple[str, dict]] = []
    for raw in raw_items[:PROBE_MAX_ITEMS]:
        if not isinstance(raw, dict):
            continue
        key = str(raw.get("key") or "").strip() or f"{raw.get('source', '')}:{raw.get('id', '')}"
        with _probe_lock:
            hit = _probe_cache.get(key)
        if hit and time.time() - hit[0] <= PROBE_TTL:
            results.append({**hit[1], "key": key, "cached": True})
            continue
        pending.append((key, raw))

    if pending:
        pool = ThreadPoolExecutor(max_workers=min(PROBE_WORKERS, len(pending)))
        futures = {pool.submit(_probe_one, raw): key for key, raw in pending}
        try:
            for fut in as_completed(futures, timeout=max(1.0, deadline - time.time())):
                key = futures[fut]
                try:
                    res = fut.result()
                except Exception as err:  # noqa: BLE001
                    res = {"playable": False, "reason": f"{type(err).__name__}: {err}", "size": 0,
                           "ctype": "", "ms": 0}
                res = {**res, "key": key, "definitive": True}
                results.append(res)
                with _probe_lock:
                    _probe_cache[key] = (time.time(), res)
                    _prune_probe_cache()
        except FuturesTimeout:
            for fut, key in futures.items():
                if fut.done():
                    continue
                # 到点还没解析出来：对用户来说就是「点了也放不出来」，
                # 但这是超时而非确定结论，标 definitive=False，不进缓存。
                results.append({"key": key, "playable": False, "definitive": False,
                                "reason": f"解析超时（>{int(budget)} 秒）", "size": 0,
                                "ctype": "", "ms": 0})
        finally:
            pool.shutdown(wait=False, cancel_futures=True)

    LOG.info("probe items=%d pending=%d results=%d budget=%.1fs",
             len(raw_items), len(pending), len(results), budget)
    return {"items": results, "budget": budget}


class _BudgetExceeded(Exception):
    """内部预算耗尽（不是源站错误）：到点就放弃这一跳，继续走下一跳。"""


def _bounded_call(fn, timeout: float, label: str = ""):
    """在一次性线程里跑 fn，最多等 timeout 秒；超时抛 _BudgetExceeded，不阻塞调用方。

    不用 with ThreadPoolExecutor：退出上下文会 wait=True，等于把超时又等回来。
    """
    from concurrent.futures import ThreadPoolExecutor, TimeoutError as _FTimeout

    timeout = max(0.2, float(timeout))
    pool = ThreadPoolExecutor(max_workers=1, thread_name_prefix="budget")
    try:
        fut = pool.submit(fn)
        try:
            return fut.result(timeout=timeout)
        except _FTimeout:
            LOG.info("预算耗尽 %s (>%.1fs)", label or "call", timeout)
            raise _BudgetExceeded(label or "call") from None
    finally:
        pool.shutdown(wait=False, cancel_futures=True)


def resolve_pair(payload: dict, deadline: float | None = None):
    """返回 (song, class_name)：token 优先，其次 source+id；都拿不到就跨源按名字兜底。

    deadline 是整次 /resolve 的绝对截止时间（time.time() 口径）。本源回源与跨源兜底
    共用这一份预算，且本源回源本身也被 RESOLVE_PRIMARY_BUDGET 限时。
    """
    if deadline is None:
        deadline = time.time() + RESOLVE_BUDGET
    tok = str(payload.get("token") or "").strip()
    if tok:
        song = token_get(tok)
        if song is not None:
            return song, normalize_source(str(payload.get("source") or "")) or ""
    cls = normalize_source(str(payload.get("source") or ""))
    if not cls:
        raise ApiError(400, "token or source is required")
    sid = str(payload.get("id") or "").strip()
    if not sid:
        raise ApiError(400, "id is required when token is absent")
    song = None
    try:
        song = _bounded_call(
            lambda: resolve_song(cls, sid, str(payload.get("name") or ""),
                                 str(payload.get("singer") or "")),
            min(max(0.5, deadline - time.time()), RESOLVE_PRIMARY_BUDGET),
            f"resolve_song:{alias_of(cls)}",
        )
    except (ApiError, _BudgetExceeded):
        song = None
    if song is None or not str(getattr(song, "download_url", "") or "").strip():
        # 本源没有/拿不到直链 → 按名字去别的源找，别让用户直接撞 404
        left = deadline - time.time()
        alt, alt_cls = (None, "")
        if left > 0.8:
            alt, alt_cls = _fallback_resolve(str(payload.get("name") or ""),
                                             str(payload.get("singer") or ""), exclude=cls,
                                             budget=left)
        if alt is not None:
            return alt, alt_cls
    if song is None:
        raise ApiError(404, f"song {sid} not found on {alias_of(cls)}")
    return song, cls


def resolve_from_payload(payload: dict):
    return resolve_pair(payload)[0]


def _refresh_song(song):
    """直链为空或已失效时重新拿一条：先同源换链，再跨源兜底。

    在线结果的直链是带签名的临时地址（几小时就失效），而 token 里的 SongInfo
    是十分钟前搜出来的。用户过一会儿再点试听，就只剩一个 404。
    """
    cls = str(getattr(song, "source", "") or "")
    sid = str(getattr(song, "identifier", "") or "")
    name = str(getattr(song, "song_name", "") or "")
    singer = str(getattr(song, "singers", "") or "")

    # 网易云：player/url 直接换（不能走 cache，缓存里存的就是那条失效的）
    if cls == "netease" and sid:
        try:
            fresh = _netease_direct(sid, name, singer)
        except Exception:  # noqa: BLE001
            fresh = None
        if fresh is not None and str(getattr(fresh, "download_url", "") or "").strip():
            LOG.info("preview 重新换链成功 %s %s", cls, sid)
            return fresh

    # 其它源：按 id 回源（resolve_song 内部会查缓存，空直链不算命中）
    if cls and sid:
        try:
            fresh = resolve_song(cls, sid, name, singer)
            if fresh is not None and str(getattr(fresh, "download_url", "") or "").strip():
                LOG.info("preview 回源换链成功 %s %s", cls, sid)
                return fresh
        except Exception:  # noqa: BLE001
            pass

    # 最后按名字跨源兜底：VIP 歌在本源永远拿不到直链，只能换源播
    alt, alt_cls = _fallback_resolve(name, singer, exclude=cls, budget=8.0)
    if alt is not None:
        LOG.info("preview 跨源兜底成功 %s -> %s", cls, alt_cls)
        return alt
    return None


def stream_preview(song, handler) -> None:
    """把源站音频边下边转给客户端，支持 Range（拖动试听）。"""
    url = str(getattr(song, "download_url", "") or "").strip()
    if not url:
        fresh = _refresh_song(song)
        if fresh is not None:
            song = fresh
            url = str(getattr(fresh, "download_url", "") or "").strip()
    if not url:
        raise ApiError(404, "这首歌在源站没有可播放直链（VIP/下架），换一个源试试")

    def _open(target):
        h = {"User-Agent": _PREVIEW_UA, "Accept": "*/*"}
        extra = getattr(song, "default_download_headers", None)
        if isinstance(extra, dict):
            for k, v in extra.items():
                if isinstance(k, str) and isinstance(v, str):
                    h.setdefault(k, v)
        rng = handler.headers.get("Range")
        if rng:
            h["Range"] = rng
        cookies = getattr(song, "default_download_cookies", None)
        import requests as _rq
        return _rq.get(target, headers=h, cookies=cookies if isinstance(cookies, dict) else None,
                       stream=True, timeout=(10, max(20, int(HTTP_TIMEOUT))))

    resp = _open(url)
    if resp.status_code >= 400:
        # 直链过期：换一条再试一次，别把 404 直接扔给用户
        resp.close()
        fresh = _refresh_song(song)
        nurl = str(getattr(fresh, "download_url", "") or "").strip() if fresh is not None else ""
        if nurl and nurl != url:
            song, url = fresh, nurl
            resp = _open(url)
        if resp.status_code >= 400:
            handler._send_error_json(404, "源站直链已失效，且没能换到新链接，请重新搜索")
            resp.close()
            return
    try:
        status = 206 if resp.status_code == 206 else 200
        handler.send_response(status)
        ctype = resp.headers.get("Content-Type") or "audio/mpeg"
        handler.send_header("Content-Type", ctype)
        for name in ("Content-Length", "Content-Range", "Accept-Ranges"):
            val = resp.headers.get(name)
            if val:
                handler.send_header(name, val)
        handler.send_header("Cache-Control", "no-store")
        handler.end_headers()
        for chunk in resp.iter_content(chunk_size=64 * 1024):
            if not chunk:
                continue
            handler.wfile.write(chunk)
    except (BrokenPipeError, ConnectionResetError):
        return
    finally:
        resp.close()


# 歌单一次最多回多少首：够大（普通歌单几百首）又不至于把内存和界面拖垮。
PLAYLIST_MAX_TRACKS = int(_env_float("PLAYLIST_MAX_TRACKS", 1000.0, 30.0))
# 批量取单曲详情时每批多少个 id：URL 太长会被网关截断，100 实测稳。
_SONG_DETAIL_BATCH = 100


def _netease_song_row(t: dict, pl_cover: str = "") -> dict:
    """网易单曲 → 统一行。v6 接口给 ar/al/dt，老接口给 artists/album/duration。"""
    if not isinstance(t, dict):
        return {}
    ar = t.get("ar")
    if not isinstance(ar, list):
        ar = t.get("artists") or []
    al = t.get("al")
    if not isinstance(al, dict):
        al = t.get("album") or {}
    singers = ",".join([a.get("name", "") for a in ar if isinstance(a, dict)])
    dt = t.get("dt") or t.get("duration") or 0
    return {
        "source": "netease",
        "id": str(t.get("id") or ""),
        "name": t.get("name") or "",
        "singer": singers,
        "album": al.get("name") or "",
        # 单曲不一定带专辑图，退化成歌单封面，列表里至少不是空白
        "cover": al.get("picUrl") or pl_cover,
        "duration_s": int(dt / 1000),
        "has_lyric": True,
    }


def _netease_songs_by_ids(ids: list, pl_cover: str = "") -> list:
    """按 id 批量取单曲详情（歌单接口只回前 10 首时用来补齐）。单批失败不影响其它批。"""
    import json as _json
    import requests as _rq

    out: list = []
    for i in range(0, len(ids), _SONG_DETAIL_BATCH):
        # 接口要数字 id（带引号的字符串也能解析，但没必要冒这个险）
        chunk = [int(x) for x in ids[i:i + _SONG_DETAIL_BATCH] if str(x).isdigit()]
        if not chunk:
            continue
        api = ("https://music.163.com/api/song/detail?ids="
               + _json.dumps(chunk, separators=(",", ":")))
        try:
            resp = _rq.get(api, headers={"User-Agent": _PREVIEW_UA,
                                         "Referer": "https://music.163.com/"},
                           timeout=(10, max(20, int(HTTP_TIMEOUT))))
            data = resp.json() or {}
        except Exception as err:  # noqa: BLE001
            LOG.warning("[playlist] 补曲目详情失败 ids=%d: %s: %s",
                        len(chunk), type(err).__name__, err)
            continue
        for t in (data.get("songs") or []):
            row = _netease_song_row(t, pl_cover)
            if row.get("id"):
                out.append(row)
    return out


def do_playlist(raw: str, source: str = "netease") -> dict:
    """解析歌单链接/ID，支持 netease / kuwo。"""
    import re as _re
    import requests as _rq

    raw = (raw or "").strip()
    if not raw:
        raise ApiError(400, "url or id is required")
    m = _re.search(r"(\d{5,})", raw)
    if not m:
        raise ApiError(400, "cannot find playlist id in url")
    pid = m.group(1)
    if (normalize_source(source or "") or "") == "KuwoMusicClient":
        return _kuwo_playlist_detail(pid)
    if (normalize_source(source or "") or "") == "KugouMusicClient":
        # 酷狗歌单 id 是 6~8 位数字的 specialid；详情接口里只有 hash，够 Go 侧取链用
        return _kugou_playlist_detail(pid)
    api = f"https://music.163.com/api/v6/playlist/detail?id={pid}&n=1000&s=0"
    try:
        resp = _rq.get(api, headers={"User-Agent": _PREVIEW_UA, "Referer": "https://music.163.com/"},
                       timeout=(10, max(20, int(HTTP_TIMEOUT))))
        data = resp.json()
    except Exception as err:  # noqa: BLE001
        raise ApiError(502, f"playlist fetch failed: {type(err).__name__}: {err}")
    pl = (data or {}).get("playlist") or {}
    if not pl:
        raise ApiError(404, "playlist not found or private")
    pl_cover = pl.get("coverImgUrl") or ""
    tracks = [_netease_song_row(t, pl_cover) for t in (pl.get("tracks") or [])]
    tracks = [t for t in tracks if t.get("id")]
    # 普通歌单的 detail 接口只回前 10 首（trackIds / trackCount 才是全量），
    # 且 n=1000 这个参数早就不再生效；缺的部分按 id 批量补回来，否则界面永远只有 10 首。
    ids = [str(x.get("id") or "") for x in (pl.get("trackIds") or []) if isinstance(x, dict)]
    ids = [x for x in ids if x]
    want = int(pl.get("trackCount") or len(ids) or 0)
    if ids and len(tracks) < min(want or len(ids), PLAYLIST_MAX_TRACKS):
        have = {t["id"] for t in tracks}
        missing = [x for x in ids if x not in have][:max(0, PLAYLIST_MAX_TRACKS - len(tracks))]
        extra = _netease_songs_by_ids(missing, pl_cover)
        if extra:
            pos = {x: i for i, x in enumerate(ids)}
            tracks = sorted(tracks + extra, key=lambda t: pos.get(t["id"], len(pos)))
            LOG.info("[playlist] %s 详情只给 %d 首，已按 trackIds 补到 %d 首",
                     pid, len(have), len(tracks))
    return {"name": pl.get("name") or "", "cover": pl.get("coverImgUrl") or "",
            "count": len(tracks), "tracks": tracks}



# --------------------------------------------------------------------------
# 多源补全：歌词 / 封面 / 艺人图
# 思路：同一个「歌名+歌手」并行问几个源，谁先给出可用结果就用谁。
# 实测（2026-12-05）：酷狗歌词/封面、网易歌词/封面、酷我封面可用；
# 酷我歌词接口已失效、咪咕歌词为空、QQ 搜索需要 cookie。
# --------------------------------------------------------------------------

ENRICH_TTL = _env_float("ENRICH_TTL", 6 * 3600.0, 60.0)
ENRICH_BUDGET = _env_float("ENRICH_BUDGET", 8.0, 2.0)
_ENRICH_CACHE: dict[str, tuple[float, dict]] = {}
_ENRICH_LOCK = threading.Lock()

_KUGOU_UA = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
             "(KHTML, like Gecko) Chrome/124.0 Safari/537.36")


def _enrich_key(name: str, singer: str) -> str:
    return (name or "").strip().lower() + "|" + (singer or "").strip().lower()


def _enrich_cached(key: str):
    with _ENRICH_LOCK:
        hit = _ENRICH_CACHE.get(key)
    if not hit:
        return None
    ts, data = hit
    # 空结果只缓存 60 秒：源站抖动时别把「没歌词」钉死 6 小时
    ttl = ENRICH_TTL if (data.get("lyric") or data.get("cover")) else 60.0
    if time.time() - ts <= ttl:
        return data
    return None


def _enrich_store(key: str, data: dict) -> None:
    with _ENRICH_LOCK:
        _ENRICH_CACHE[key] = (time.time(), data)
        if len(_ENRICH_CACHE) > 500:
            for k in [k for k, (ts, _) in _ENRICH_CACHE.items() if time.time() - ts > ENRICH_TTL]:
                _ENRICH_CACHE.pop(k, None)


def _kw_for(name: str, singer: str) -> str:
    parts = [p for p in (name or "", singer or "") if p]
    return " ".join(parts).strip()


# ---- 歌词 ----

def _kugou_lyric(name: str, singer: str) -> str:
    import requests as _rq
    kw = _kw_for(name, singer)
    if not kw:
        return ""
    s = _rq.get("https://krcs.kugou.com/search",
                params={"ver": 1, "man": "yes", "client": "mobi", "keyword": kw,
                        "duration": "", "hash": ""},
                headers={"User-Agent": _KUGOU_UA}, timeout=(4, 8), proxies=_KUWO_NO_PROXY)
    if s.status_code != 200:
        return ""
    cand = ((s.json() or {}).get("candidates") or [])
    if not cand:
        return ""
    top = cand[0]
    d = _rq.get("https://lyrics.kugou.com/download",
                params={"ver": 1, "client": "pc", "id": top.get("id"),
                        "accesskey": top.get("accesskey"), "fmt": "lrc", "charset": "utf8"},
                headers={"User-Agent": _KUGOU_UA}, timeout=(4, 8), proxies=_KUWO_NO_PROXY)
    if d.status_code != 200:
        return ""
    content = (d.json() or {}).get("content") or ""
    if not content:
        return ""
    try:
        import base64 as _b64
        return _b64.b64decode(content).decode("utf-8", "ignore")
    except Exception:  # noqa: BLE001
        return ""


def _netease_song_id(name: str, singer: str) -> str:
    import requests as _rq
    kw = _kw_for(name, singer)
    if not kw:
        return ""
    r = _rq.get("https://music.163.com/api/search/get",
                params={"s": kw, "type": 1, "limit": 5, "offset": 0},
                headers={"User-Agent": _KUGOU_UA, "Referer": "https://music.163.com/"},
                timeout=(4, 8))
    songs = (((r.json() or {}).get("result") or {}).get("songs") or [])
    return str(songs[0].get("id")) if songs else ""


def _netease_lyric(name: str, singer: str) -> str:
    import requests as _rq
    sid = _netease_song_id(name, singer)
    if not sid:
        return ""
    r = _rq.get("https://music.163.com/api/song/lyric",
                params={"id": sid, "lv": -1, "kv": -1, "tv": -1},
                headers={"User-Agent": _KUGOU_UA, "Referer": "https://music.163.com/"},
                timeout=(4, 8))
    return str(((r.json() or {}).get("lrc") or {}).get("lyric") or "")


# ---- 封面 ----

def _kugou_cover(name: str, singer: str) -> str:
    import requests as _rq
    kw = _kw_for(name, singer)
    if not kw:
        return ""
    r = _rq.get("https://songsearch.kugou.com/song_search_v2",
                params={"keyword": kw, "page": 1, "pagesize": 3, "platform": "WebFilter",
                        "userid": -1, "clientver": 2000, "iscorrection": 1, "privilege_filter": 0},
                headers={"User-Agent": _KUGOU_UA, "Referer": "https://www.kugou.com/"},
                timeout=(4, 8), proxies=_KUWO_NO_PROXY)
    lists = (((r.json() or {}).get("data") or {}).get("lists") or [])
    if not lists:
        return ""
    img = str(lists[0].get("Image") or lists[0].get("AlbumImage") or "")
    return img.replace("{size}", "240") if img else ""


def _netease_cover(name: str, singer: str) -> str:
    import requests as _rq
    kw = _kw_for(name, singer)
    if not kw:
        return ""
    r = _rq.get("https://music.163.com/api/search/get",
                params={"s": kw, "type": 1, "limit": 3, "offset": 0},
                headers={"User-Agent": _KUGOU_UA, "Referer": "https://music.163.com/"},
                timeout=(4, 8))
    songs = (((r.json() or {}).get("result") or {}).get("songs") or [])
    if not songs:
        return ""
    album = songs[0].get("album") or {}
    return str(album.get("picUrl") or "")


def _kuwo_cover(name: str, singer: str) -> str:
    kw = _kw_for(name, singer)
    if not kw:
        return ""
    try:
        rows = _kuwo_old_search(kw, 3, time.time() + 6)
    except Exception:  # noqa: BLE001
        return ""
    for row in rows or []:
        cover = str(row.get("cover") or "")
        if cover:
            return cover
    return ""


def _artist_image(name: str) -> str:
    """酷狗歌手头像：拿来做播放页背景。"""
    import requests as _rq
    kw = (name or "").strip()
    if not kw:
        return ""
    try:
        r = _rq.get("http://m.kugou.com/app/i/getSongInfo.php",
                    params={"cmd": "playInfo", "hash": ""},
                    headers={"User-Agent": _KUGOU_UA}, timeout=(4, 6), proxies=_KUWO_NO_PROXY)
        _ = r  # 该接口要 hash，这里只保留占位：真正实现走搜索结果的 Singers
    except Exception:  # noqa: BLE001
        return ""
    try:
        r2 = _rq.get("https://songsearch.kugou.com/song_search_v2",
                     params={"keyword": kw, "page": 1, "pagesize": 1, "platform": "WebFilter",
                             "userid": -1, "clientver": 2000, "iscorrection": 1, "privilege_filter": 0},
                     headers={"User-Agent": _KUGOU_UA, "Referer": "https://www.kugou.com/"},
                     timeout=(4, 6), proxies=_KUWO_NO_PROXY)
        lists = (((r2.json() or {}).get("data") or {}).get("lists") or [])
        if not lists:
            return ""
        singers = lists[0].get("Singers") or []
        for s in singers:
            img = str(s.get("Image") or s.get("Avatar") or "")
            if img:
                return img.replace("{size}", "480")
    except Exception:  # noqa: BLE001
        return ""
    return ""


def _lookup_album(name: str, singer: str) -> str:
    """按歌名+歌手查专辑名（网易搜索第一条的 album.name）。

    下载回来的文件常常只有标题没有专辑标签，专辑墙就全成了「未知专辑」。
    """
    import requests as _rq

    kw = f"{name} {singer}".strip()
    if not kw:
        return ""
    try:
        resp = _rq.get("https://music.163.com/api/search/get",
                       params={"s": kw, "type": 1, "limit": 1, "offset": 0},
                       headers={"User-Agent": _PREVIEW_UA, "Referer": "https://music.163.com/"},
                       timeout=(4, 8))
        songs = ((resp.json().get("result") or {}).get("songs") or [])
        if not songs:
            return ""
        album = (songs[0].get("album") or {}).get("name") or ""
        album = str(album).strip()
        # 「未知专辑」这种占位没有意义，不要回写
        if album in ("", "未知专辑", "null", "None"):
            return ""
        return album
    except Exception:  # noqa: BLE001
        return ""


def do_enrich(payload: dict) -> dict:
    """并行补齐歌词/封面/艺人图；已有值优先，不重复打源站。"""
    from concurrent.futures import ThreadPoolExecutor

    name = str(payload.get("name") or "").strip()
    singer = str(payload.get("singer") or "").strip()
    album = str(payload.get("album") or "").strip()
    given_lyric = str(payload.get("lyric") or "")
    given_cover = str(payload.get("cover") or "")
    key = _enrich_key(name, singer)
    cached = _enrich_cached(key)
    if cached:
        out = dict(cached)
        out.setdefault("album", "")
        if given_lyric and not out.get("lyric"):
            out["lyric"] = given_lyric
        if given_cover and not out.get("cover"):
            out["cover"] = given_cover
        out["cached"] = True
        return out
    if not name:
        return {"lyric": given_lyric, "lyricSource": "", "cover": given_cover,
                "coverSource": "", "artistImg": "", "cached": False}

    result = {"lyric": given_lyric, "lyricSource": "source" if given_lyric else "",
              "cover": given_cover, "coverSource": "source" if given_cover else "",
              "album": album, "artistImg": "", "cached": False}

    jobs = {}
    pool = ThreadPoolExecutor(max_workers=4)
    try:
        if not result["lyric"]:
            jobs["lyric_kugou"] = pool.submit(_kugou_lyric, name, singer)
            jobs["lyric_netease"] = pool.submit(_netease_lyric, name, singer)
        if not result["cover"]:
            jobs["cover_kugou"] = pool.submit(_kugou_cover, name, singer)
            jobs["cover_netease"] = pool.submit(_netease_cover, name, singer)
            jobs["cover_kuwo"] = pool.submit(_kuwo_cover, name, singer)
        jobs["artist"] = pool.submit(_artist_image, singer or name)
        if not result["album"]:
            jobs["album"] = pool.submit(_lookup_album, name, singer)
        deadline = time.time() + ENRICH_BUDGET
        for key_name, fut in jobs.items():
            try:
                value = fut.result(timeout=max(0.5, deadline - time.time()))
            except Exception:  # noqa: BLE001
                continue
            if not value:
                continue
            if key_name.startswith("lyric_") and not result["lyric"]:
                result["lyric"] = value
                result["lyricSource"] = key_name.split("_", 1)[1]
            elif key_name.startswith("cover_") and not result["cover"]:
                result["cover"] = value
                result["coverSource"] = key_name.split("_", 1)[1]
            elif key_name == "artist" and not result["artistImg"]:
                result["artistImg"] = value
            elif key_name == "album" and not result.get("album"):
                result["album"] = value
    finally:
        pool.shutdown(wait=False, cancel_futures=True)

    _enrich_store(key, result)
    LOG.info("enrich name=%r singer=%r lyric=%s cover=%s artist=%s",
             name, singer, result["lyricSource"] or "-", result["coverSource"] or "-",
             bool(result["artistImg"]))
    return result


def _lyric_from_source(prefer_alias: str, name: str, singer: str, budget: float = 6.0) -> str:
    """复用现有跨源能力，从指定源取词。

    网易 / 酷狗有专门的歌词接口（_netease_lyric / _kugou_lyric，do_enrich 用的就是它们）；
    其它源走 search_one_source，取 SongInfo 自带的 lyric 字段。
    """
    prefer_alias = (prefer_alias or "").strip().lower()
    cls = normalize_source(prefer_alias)
    if not cls:
        return ""
    alias = alias_of(cls)
    direct_fn = {"netease": _netease_lyric, "kugou": _kugou_lyric}.get(alias)
    if direct_fn is not None:
        try:
            text = _bounded_call(lambda: direct_fn(name, singer), budget, f"lyric:{alias}")
        except Exception:  # noqa: BLE001 - 取词失败按“该源没有”处理
            text = ""
        if str(text or "").strip():
            return str(text)
        return ""
    kw = _kw_for(name, singer)
    if not kw or cls not in _REGISTERED:
        return ""
    try:
        songs = _bounded_call(lambda: search_one_source(cls, kw, 5), budget,
                              f"lyric_search:{alias}") or []
    except Exception:  # noqa: BLE001
        return ""
    for song in songs:
        if not _name_match(name, str(getattr(song, "song_name", "") or "")):
            continue
        if singer and not _artist_match(singer, str(getattr(song, "singers", "") or "")):
            continue
        text = str(getattr(song, "lyric", "") or "")
        if text.strip():
            return text
    return ""


def do_lyric(payload: dict) -> dict:
    """歌词：prefer 指定源优先 → 条目本源 → 自动多源补全。

    prefer ∈ netease|qq|kugou|kuwo|migu|auto；返回体额外带 lyricSource（词来自哪个源）。
    """
    name = str(payload.get("name") or "").strip()
    singer = str(payload.get("singer") or "").strip()
    prefer_raw = str(payload.get("prefer") or "").strip()
    prefer = ""
    if prefer_raw:
        prefer_cls = normalize_source(prefer_raw)
        if prefer_cls:
            prefer = alias_of(prefer_cls)
        elif prefer_raw.strip().lower() != "auto":
            raise ApiError(400, f"unknown prefer: {prefer_raw!r} (netease|qq|kugou|kuwo|migu|auto)")

    # 1) prefer 明确给出：先按 name+singer 去该源查词
    if prefer and prefer != "auto":
        text = _lyric_from_source(prefer, name, singer, budget=6.0)
        if str(text or "").strip():
            return {"lyric": text, "has_lyric": True, "source": prefer,
                    "lyricSource": prefer}

    # 2) 回落到 source 本条目的歌词
    song = None
    try:
        song = resolve_from_payload(payload)
    except Exception:  # noqa: BLE001 - id=0 / 本源不可用时继续走兜底
        song = None
    if song is not None:
        if not name:
            name = str(getattr(song, "song_name", "") or "")
        if not singer:
            singer = str(getattr(song, "singers", "") or "")
        text = str(getattr(song, "lyric", "") or "")
        if text.strip():
            song_src = str(getattr(song, "source", "") or "")
            return {"lyric": text, "has_lyric": True, "source": "source",
                    "lyricSource": alias_of(song_src) if song_src else ""}

    # 3) 自动兜底（酷狗 + 网易）
    en = do_enrich({"name": name, "singer": singer})
    text = str(en.get("lyric", "") or "")
    return {"lyric": text, "has_lyric": bool(text.strip()),
            "source": en.get("lyricSource", ""),
            "lyricSource": en.get("lyricSource", "")}



def _pl_int(value) -> int:
    """歌单接口的计数字段可能是 "177" 这种字符串，转不动就当 0。"""
    try:
        return int(value or 0)
    except (TypeError, ValueError):
        try:
            return int(float(str(value)))
        except (TypeError, ValueError):
            return 0


def _pl_text(value) -> str:
    """歌单接口里的作者/名字字段有时是 dict、有时是空串，统一取成字符串。"""
    if isinstance(value, str):
        return value
    if isinstance(value, dict):
        for key in ("nickname", "userName", "username", "name", "title"):
            got = value.get(key)
            if isinstance(got, str) and got:
                return got
        return ""
    if value is None:
        return ""
    return str(value)


def do_playlist_search(keyword: str, limit: int = 20, source: str = "netease") -> dict:
    """按关键词搜歌单，支持 netease / kuwo。"""
    import requests as _rq

    kw = (keyword or "").strip()
    if not kw:
        raise ApiError(400, "q is required")
    if len(kw) > 60:
        raise ApiError(400, "q is too long")
    limit = max(1, min(int(limit or 20), 50))
    src = normalize_source(source or "") or "NeteaseMusicClient"
    if src == "KuwoMusicClient":
        return _kuwo_playlist_search(kw, limit)
    if src == "KugouMusicClient":
        return _kugou_playlist_search(kw, limit)
    if src != "NeteaseMusicClient":
        raise ApiError(400, f"playlist search not supported for {source}")
    # /api/search/get/web 现在对 type=1000（歌单）会回一段字符串（风控页），
    # 换成 cloudsearch/pc 的 POST 才稳定给结构化结果。
    api = "https://music.163.com/api/cloudsearch/pc"
    headers = {"User-Agent": _PREVIEW_UA, "Referer": "https://music.163.com/",
               "Content-Type": "application/x-www-form-urlencoded"}
    form = {"s": kw, "type": "1000", "limit": str(limit), "offset": "0", "total": "true"}
    try:
        resp = _rq.post(api, data=form, headers=headers,
                        timeout=(10, max(20, int(HTTP_TIMEOUT))))
        data = resp.json()
    except Exception as err:  # noqa: BLE001
        raise ApiError(502, f"playlist search failed: {type(err).__name__}: {err}")
    # 源站偶尔回一段字符串（风控页/限流提示），json 解析成功但不是对象：
    # 直接 .get 会抛 AttributeError，前端只看到「internal error」。
    if not isinstance(data, dict):
        raise ApiError(502, "playlist search failed: 源站返回的不是 JSON 对象")
    result = data.get("result")
    if not isinstance(result, dict):
        result = {}
    items = []
    raw_pls = result.get("playlists")
    if isinstance(raw_pls, dict):
        raw_pls = raw_pls.get("list") or []
    if not isinstance(raw_pls, list):
        raw_pls = []
    for pl in raw_pls:
        if not isinstance(pl, dict):
            continue
        creator = _pl_text(pl.get("creator"))
        items.append({
            "id": str(pl.get("id") or ""),
            "name": _pl_text(pl.get("name")),
            "cover": _pl_text(pl.get("coverImgUrl")),
            "track_count": _pl_int(pl.get("trackCount")),
            "creator": creator,
        })
    return {"items": items, "count": len(items), "keyword": kw}



def do_search_stream(keyword: str, class_names: list, limit: int, handler) -> None:
    """边搜边推：每个源一返回就写一行 NDJSON，前端不必等最慢的源。
    行格式：
      {"type":"source","source":"netease","items":[...],"ms":1234}
      {"type":"error","source":"qq","error":"timeout after 25s"}
      {"type":"done","total":N}
    """
    import json as _json
    import threading as _th
    import time as _time
    from concurrent.futures import ThreadPoolExecutor

    handler.send_response(200)
    handler.send_header("Content-Type", "application/x-ndjson; charset=utf-8")
    handler.send_header("Cache-Control", "no-store")
    handler.send_header("X-Accel-Buffering", "no")
    # 流式响应没有 Content-Length，必须显式关连接：
    # 否则 keep-alive 下客户端读不到 EOF，会一直挂到 socket 超时（实测多等 20-25 秒）。
    handler.send_header("Connection", "close")
    handler.end_headers()
    handler.close_connection = True
    lock = _th.Lock()

    def emit(obj) -> bool:
        line = (_json.dumps(obj, ensure_ascii=False) + "\n").encode("utf-8")
        with lock:
            try:
                handler.wfile.write(line)
                handler.wfile.flush()
                return True
            except (BrokenPipeError, ConnectionResetError):
                return False

    total = 0
    started = _time.time()

    # fresh=1 表示用户主动点「刷新」，跳过查询缓存重新打源站
    fresh = str(handler.path).find("fresh=1") >= 0
    qkey = _query_key(keyword, class_names, limit)
    cached = None if fresh else query_cache_get(qkey)
    if cached:
        cached_items, cached_errors = cached
        if cached_items and not emit({"type": "source", "source": "cache",
                                     "items": cached_items, "ms": 0}):
            return
        for err in cached_errors:
            emit({"type": "error", "source": err.get("source", ""), "error": err.get("error", "")})
        emit({"type": "done", "total": len(cached_items), "ms": 0, "cached": True})
        return

    # 冷却中的源直接跳过，别让用户为同一个坏源反复等 25 秒
    active: list[str] = []
    for cls in class_names:
        rem = source_cooldown_remaining(cls)
        if rem > 0:
            if not emit({"type": "error", "source": alias_of(cls),
                         "error": f"冷却中（{math.ceil(rem)}s 后重试）"}):
                return
            continue
        active.append(cls)
    if not active:
        emit({"type": "done", "total": 0, "ms": int((_time.time() - started) * 1000)})
        return
    class_names = active

    collected: list[dict] = []
    collected_errors: list[dict] = []
    pool = ThreadPoolExecutor(max_workers=max(1, len(class_names)))
    futures = {pool.submit(search_one_source, cls, keyword, limit): cls for cls in class_names}
    try:
        from concurrent.futures import as_completed
        pending = set(futures.keys())
        try:
            for fut in as_completed(futures, timeout=SEARCH_TIMEOUT):
                pending.discard(fut)
                cls = futures[fut]
                alias = alias_of(cls)
                ms = int((_time.time() - started) * 1000)
                try:
                    songs = fut.result() or []
                    items = [song_to_item(s, cls) for s in songs]
                    cache_put(cls, songs)
                    source_mark_ok(cls)
                    total += len(items)
                    collected.extend(items)
                    if not emit({"type": "source", "source": alias, "items": items, "ms": ms}):
                        return
                except Exception as err:  # noqa: BLE001
                    source_mark_failed(cls)
                    collected_errors.append({"source": alias, "error": f"{type(err).__name__}: {err}"})
                    if not emit({"type": "error", "source": alias, "error": f"{type(err).__name__}: {err}"}):
                        return
        except Exception:  # as_completed 超时
            pass
        for fut in pending:
            cls = futures[fut]
            source_mark_failed(cls)
            collected_errors.append({"source": alias_of(cls),
                                     "error": f"timeout after {SEARCH_TIMEOUT}s"})
            if not emit({"type": "error", "source": alias_of(cls),
                         "error": f"timeout after {SEARCH_TIMEOUT}s"}):
                return
        query_cache_put(qkey, collected, collected_errors)
        emit({"type": "done", "total": total, "ms": int((_time.time() - started) * 1000)})
    finally:
        pool.shutdown(wait=False, cancel_futures=True)
        handler.close_connection = True



# 跨源兜底：某个源找不到/播不了这首，就按「歌名+歌手」去别的源再找，
# 而不是直接回 404（用户看到的「最快源找不到就不找了」就是这个）。
_FALLBACK_ORDER = ["NeteaseMusicClient", "KuwoMusicClient", "MiguMusicClient",
                   "QQMusicClient", "KugouMusicClient"]


_BRACKETS = re.compile(r"[（(\[【].*?[)）\]】]")
_TITLE_NOISE = re.compile(r"[\s\-_·、,，.。!！?？'\"“”‘’]+")


def _norm_title(text: str) -> str:
    """歌名归一化：去括号补充说明（原唱/伴奏/现场版…）、去空白与标点、转小写。"""
    s = _BRACKETS.sub("", str(text or ""))
    return _TITLE_NOISE.sub("", s).lower()


def _name_match(name: str, title: str) -> bool:
    """判断搜索结果是不是同一首歌：归一化后互相包含，且长度不能差太多。

    只用 name[:2] 判断会把「不存在的歌曲名」匹配到「不存在的」，兜底等于乱给歌。
    """
    a, b = _norm_title(name), _norm_title(title)
    if not a or not b:
        return False
    short, long_ = (a, b) if len(a) <= len(b) else (b, a)
    if short not in long_:
        return False
    return len(short) / len(long_) >= 0.5


def _artist_match(want: str, got: str) -> bool:
    """歌手是否对得上：归一化后互相包含（"周杰伦" vs "周杰伦 / 方文山" 算命中）。"""
    a, b = _norm_title(want), _norm_title(got)
    if not a or not b:
        return False
    return a in b or b in a


def _pick_fallback_song(songs, name: str, singer: str = ""):
    """从一堆搜索结果里挑第一首「有直链、歌名对得上、歌手也对得上」的。

    只校验歌名会让「水手」换到「水手 (Live)」甚至同名的别人翻唱——用户听到的
    就是货不对板。宁可这一首播不出来，也不要播错歌。
    """
    for s in songs or []:
        if not str(getattr(s, "download_url", "") or "").strip():
            continue
        if not _name_match(name, str(getattr(s, "song_name", "") or "")):
            continue
        if singer and not _artist_match(singer, str(getattr(s, "singers", "") or "")):
            continue
        return s
    return None


def _fallback_resolve(name: str, singer: str, exclude: str = "", budget: float = 12.0):
    """按名字在其他源里找一首能播的，返回 (song, class_name) 或 (None, "")。

    每个源单独限时（默认 3 秒），且整跳共用调用方给的 budget。
    注意不能直接调 resolve_song：它会按 name / "name singer" / singer 三个关键词
    各搜一遍（实测网易云那一跳要 30s），兜底的 3s 限时等于每次都白等。
    这里只搜一次 name，命中就直接用。
    """
    name = (name or "").strip()
    if not name:
        return None, ""
    per_source = float(os.environ.get("FALLBACK_PER_SOURCE", "3.0") or 3.0)
    deadline = time.time() + budget
    order = [c for c in _FALLBACK_ORDER if c != exclude]
    for cls in order:
        left = deadline - time.time()
        if left <= 0.5:
            break
        if source_cooldown_remaining(cls) >= 1:
            continue
        try:
            songs = _bounded_call(lambda c=cls: search_one_source(c, name, 5),
                                  min(per_source, left), f"fallback:{alias_of(cls)}") or []
        except _BudgetExceeded:
            LOG.info("fallback %s 超时（%.1fs）", alias_of(cls), min(per_source, left))
            continue
        except Exception:  # noqa: BLE001
            continue
        if songs:
            cache_put(cls, songs)  # 后面按 id 回源时能直接命中缓存
        song = _pick_fallback_song(songs, name, singer)
        if song is None and cls == "NeteaseMusicClient":
            # 网易云的 search 偶尔不带直链（VIP/版权），用 player/url 补一次再判
            for cand in (songs or [])[:2]:
                nid = str(getattr(cand, "identifier", "") or "")
                left = deadline - time.time()
                if not nid or left <= 0.8:
                    break
                if not _name_match(name, str(getattr(cand, "song_name", "") or "")):
                    continue
                try:
                    direct = _bounded_call(
                        lambda s=nid, c=cand: _netease_direct(
                            s, str(getattr(c, "song_name", "") or name),
                            str(getattr(c, "singers", "") or singer),
                            str(getattr(c, "album", "") or ""),
                            str(getattr(c, "cover_url", "") or "")),
                        min(left, 2.5), "netease_direct:fallback")
                except _BudgetExceeded:
                    direct = None
                if direct is not None:
                    song = direct
                    break
        if song is not None:
            source_mark_ok(cls)
            return song, cls
    return None, ""


# --------------------------------------------------------------------------
# 音质档位（/resolve?quality=）
# --------------------------------------------------------------------------

_QUALITY_RANK = {"128k": 0, "320k": 1, "lossless": 2}
_NETEASE_BR = {"lossless": 999000, "320k": 320000, "128k": 128000}
_LOSSLESS_EXT = {"flac", "wav", "ape", "alac", "aiff", "dsf", "dff"}


def _quality_plan(raw) -> "tuple[str, list[str]]":
    """把 quality 参数归一成 (目标档位, 依次尝试的档位链)。

    auto / 不传 = 保持原有行为（网易云按 320k 取，其它源用 musicdl 默认的最高可用）。
    """
    q = str(raw or "").strip().lower()
    if q in ("", "auto", "default", "best"):
        return "auto", ["320k"]
    if q in ("lossless", "flac", "sq", "hires", "hr"):
        return "lossless", ["lossless", "320k", "128k"]
    if q in ("320k", "320", "high", "hq", "exhigh"):
        return "320k", ["320k", "128k"]
    if q in ("128k", "128", "standard", "std", "low"):
        return "128k", ["128k"]
    raise ApiError(400, f"unknown quality: {raw!r} (lossless|320k|128k|auto)")


def _quality_from_bitrate(kbps: float) -> str:
    if kbps >= 900:
        return "lossless"
    if kbps >= 256:
        return "320k"
    return "128k"


def _achieved_quality(item: dict, ext: str = "", br: int = 0) -> str:
    """按 ext / 码率 / (体积÷时长) 推断实际拿到的档位。"""
    e = str(ext or item.get("ext") or "").strip().lower().lstrip(".")
    if e in _LOSSLESS_EXT:
        return "lossless"
    if br and br > 0:
        return _quality_from_bitrate(float(br) / 1000.0)
    try:
        size = int(item.get("size") or 0)
        duration_s = int(item.get("duration_s") or 0)
    except (TypeError, ValueError):
        size, duration_s = 0, 0
    if size > 0 and duration_s > 0:
        return _quality_from_bitrate(size * 8.0 / duration_s / 1000.0)
    # 源站没有暴露码率：有损格式按最高可用档位标注
    return "320k" if e in ("mp3", "m4a", "aac", "ogg", "opus") else "128k"


def _apply_quality(item: dict, requested: str, achieved: str | None = None) -> dict:
    """写入 item.quality / item.qualityDegraded（降级到低于所选档位时为 true）。"""
    q = achieved or _achieved_quality(item)
    item["quality"] = q
    if requested == "auto":
        item["qualityDegraded"] = False
    else:
        item["qualityDegraded"] = _QUALITY_RANK.get(q, -1) < _QUALITY_RANK[requested]
    return item


def do_resolve(payload: dict) -> dict:
    """把歌单里的 (source,id) 变成带 token 的可播条目；本源失败就跨源兜底。

    quality ∈ lossless|320k|128k|auto（flac 视为 lossless，auto/不传 = 现状）。
    拿不到所选档位时按档位链降级，item 里标 quality / qualityDegraded。
    """
    src = normalize_source(str(payload.get("source") or ""))
    sid = str(payload.get("id") or "").strip()
    requested, tiers = _quality_plan(payload.get("quality"))
    # 整次 /resolve 只有一个 deadline：主源、兜底、换源搜索都从这份预算里扣。
    deadline = time.time() + RESOLVE_BUDGET
    # 网易云优先直连，省掉一次搜索，且不依赖搜索能否匹配到同一个 id
    name = str(payload.get("name") or "")
    singer = str(payload.get("singer") or "")
    if src == "NeteaseMusicClient" and sid:
        direct = None
        # 按 quality 档位逐级回退：999000 无损 → 320000 → 128000
        for tier in tiers:
            left = deadline - time.time()
            if left <= 0.3:
                break
            try:
                direct = _bounded_call(
                    lambda t=tier: _netease_direct(
                        sid, name, singer, str(payload.get("album") or ""), "",
                        br=_NETEASE_BR[t]),
                    min(max(0.5, left), 3.0), f"netease_direct:resolve:{tier}")
            except _BudgetExceeded:
                direct = None
            if direct is not None and str(getattr(direct, "download_url", "") or "").strip():
                break
            direct = None
        if direct is not None:
            item = song_to_item(direct, src)
            achieved = _achieved_quality(item, ext=str(getattr(direct, "ext", "") or ""),
                                         br=int(getattr(direct, "bitrate", 0) or 0))
            return {"item": _apply_quality(item, requested, achieved)}
        # 网易云要 VIP/已下架 → 去别的源找同一首
        other, other_cls = _search_other_sources(
            name, singer,
            str(payload.get("prefer_source") or ""),
            str(payload.get("prefer_format") or ""),
            budget=max(1.0, deadline - time.time()))
        if other is not None:
            return {"item": _apply_quality(song_to_item(other, other_cls), requested),
                    "fallback": True}
    try:
        song, cls = resolve_pair(payload, deadline=deadline)
    except ApiError:
        # resolve_pair 内部已经按名字兜过一次（预算共用）；只有还剩预算时才再兜一次，
        # 不能两次各给 12s，否则一首找不到的歌要拖 24s+ 才回错。
        left = deadline - time.time()
        song, cls = (None, "")
        if left > 1.0:
            song, cls = _fallback_resolve(name, singer, exclude=src or "", budget=left)
        if song is None:
            raise
        return {"item": _apply_quality(song_to_item(song, cls), requested), "fallback": True}
    if not cls:
        cls = normalize_source(str(payload.get("source") or "")) or ""
    if not cls:
        # 用 song 自带的来源反推
        cls = str(getattr(song, "source", "") or "")
    return {"item": _apply_quality(song_to_item(song, cls), requested)}



def _size_text(size) -> str:
    """字节数转人类可读串。SongInfo 的 download_url_status["file_size"] 是字符串，
    而接口返回的是字节数，两者在 status 里必须同时给出（kuwo 那条路径写死 "0MB"）。"""
    try:
        n = int(size or 0)
    except (TypeError, ValueError):
        n = 0
    if n <= 0:
        return "0MB"
    if n >= 1024 ** 3:
        return f"{n / 1024 ** 3:.2f}GB"
    return f"{n / 1024 ** 2:.1f}MB"


def _netease_direct(sid: str, name: str = "", singer: str = "", album: str = "", cover: str = "",
                    br: int = 320000):
    """直接用网易云 player/url 接口拿直链，比回源搜索快且命中率高。
    br 决定音质档位（999000=无损 / 320000 / 128000）；返回 None 表示需要 VIP/已下架。"""
    import types
    import requests as _rq

    api = f"https://music.163.com/api/song/enhance/player/url?id={sid}&ids=[{sid}]&br={int(br)}"
    try:
        resp = _rq.get(api, headers={"User-Agent": _PREVIEW_UA, "Referer": "https://music.163.com/",
                                     "Cookie": NETEASE_COOKIE} if NETEASE_COOKIE else
                       {"User-Agent": _PREVIEW_UA, "Referer": "https://music.163.com/"},
                       cookies=_netease_cookies() or None,
                       timeout=(10, max(20, int(HTTP_TIMEOUT))))
        data = resp.json()
    except Exception:  # noqa: BLE001
        return None
    row = (data.get("data") or [{}])[0] if isinstance(data.get("data"), list) else {}
    url = row.get("url") or ""
    if not url:
        # 配了 cookie 还拿不到，多半是 cookie 过期：写一行日志，别让用户以为代码没生效。
        if NETEASE_COOKIE:
            LOG.warning("netease player/url 无直链 %s（cookie 已配置，可能已过期）code=%s",
                        sid, row.get("code"))
        return None
    ext = str(row.get("type") or "mp3").lstrip(".")
    size = row.get("size")
    try:
        size = int(size) if size is not None else 0
    except (TypeError, ValueError):
        size = 0
    dur_s = int((row.get("time") or 0) / 1000)
    br = int(row.get("br") or 0)
    headers = {"User-Agent": _PREVIEW_UA, "Referer": "https://music.163.com/"}

    # 必须返回真正的 musicdl SongInfo：/download 的准入判据是
    # `song.with_valid_download_url`（service.py:1092），而它是 SongInfo 的属性。
    # 原来这里返回裸 SimpleNamespace，那个属性不存在 → getattr 兜底 False →
    # 网易云直链明明拿到了也一律 502。同文件 _kuwo_song_from_row（:565）是正确样板。
    try:
        from musicdl.modules import SongInfo

        status = {"ok": True, "download_url": url, "ext": ext,
                  "file_size_bytes": size, "file_size": _size_text(size)}
        song = SongInfo(
            raw_data={"player_url": dict(row)},
            source="netease",
            root_source="netease",
            song_name=name or sid,
            singers=singer,
            album=album,
            ext=ext,
            duration_s=dur_s or None,
            duration=f"{dur_s // 60}:{dur_s % 60:02d}" if dur_s else "",
            lyric=None,
            cover_url=cover,
            download_url=url,
            download_url_status=status,
            default_download_headers=headers,
            identifier=sid,
        )
        # SongInfo 没在构造参数里声明的字段，能挂就挂（song_to_item 会读 bitrate）。
        for key, value in (("bitrate", br), ("file_size_bytes", size)):
            try:
                setattr(song, key, value)
            except Exception:  # noqa: BLE001 - 只读属性就跳过，不影响主流程
                pass
        return song
    except Exception as err:  # noqa: BLE001 - 库版本差异不该让整条链路崩掉
        LOG.warning("netease 直链构造 SongInfo 失败，退回轻量对象：%s", err)
        return types.SimpleNamespace(
            download_url=url,
            ext=ext,
            song_name=name or sid,
            singers=singer,
            album=album,
            cover_url=cover,
            duration_s=dur_s,
            duration=f"{dur_s // 60}:{dur_s % 60:02d}" if dur_s else "",
            file_size_bytes=size,
            bitrate=br,
            default_download_headers=headers,
            default_download_cookies={},
            identifier=sid,
            source="netease",
            # 兜底对象也把准入判据显式给出来，否则 /download 仍然 502。
            with_valid_download_url=bool(url),
        )


def _netease_urls(ids) -> dict:
    """批量换直链：id -> (url, ext, size, time_ms)。VIP/下架的行不会出现在结果里。"""
    import requests as _rq

    want = [str(i).strip() for i in (ids or []) if str(i or "").strip()]
    if not want:
        return {}
    api = "https://music.163.com/api/song/enhance/player/url"
    resp = _rq.get(api, params={"ids": "[" + ",".join(want) + "]", "br": 320000},
                   headers={"User-Agent": _PREVIEW_UA, "Referer": "https://music.163.com/"},
                   timeout=(4, 8))
    data = resp.json()
    out: dict = {}
    for row in (data.get("data") or []):
        sid = str(row.get("id") or "")
        url = row.get("url") or ""
        if sid and url:
            out[sid] = (url, str(row.get("type") or "").lstrip("."),
                        int(row.get("size") or 0), int(row.get("time") or 0))
    return out


def _netease_direct_search(keyword: str, limit: int) -> list:
    """网易云直连搜索：search/get 拿 id + 批量 player/url 拿直链。

    musicdl 的 NeteaseMusicClient.search 实测冷启动要 20s（每条都单独换直链），
    而这两个接口一次批量就能拿完，通常 0.5~1.5s。拿不到时调用方回落 musicdl。
    """
    import types
    import requests as _rq

    kw = (keyword or "").strip()
    if not kw:
        return []
    try:
        want = max(1, min(int(limit), 50))
    except (TypeError, ValueError):
        want = LIMIT_DEFAULT
    started = time.time()
    resp = _rq.get("https://music.163.com/api/search/get",
                   params={"s": kw, "type": 1, "limit": want, "offset": 0},
                   headers={"User-Agent": _PREVIEW_UA, "Referer": "https://music.163.com/"},
                   timeout=(4, 8))
    data = resp.json()
    rows = ((data.get("result") or {}).get("songs") or [])[:want]
    if not rows:
        return []
    urls = _netease_urls([r.get("id") for r in rows])
    out = []
    for r in rows:
        sid = str(r.get("id") or "")
        url, ext, size, ms = urls.get(sid, ("", "", 0, 0))
        album = r.get("album") or {}
        secs = int((ms or r.get("duration") or 0) / 1000)
        out.append(types.SimpleNamespace(
            download_url=url,
            ext=ext or "mp3",
            song_name=r.get("name") or "",
            singers=" / ".join(a.get("name") or "" for a in (r.get("artists") or []) if a),
            album=album.get("name") or "",
            cover_url=album.get("picUrl") or "",
            duration_s=secs,
            duration=f"{secs // 60}:{secs % 60:02d}" if secs else "",
            file_size_bytes=size or None,
            default_download_headers={},
            default_download_cookies={},
            identifier=sid,
            source="netease",
            # 搜索结果会进 token 缓存，用户随后点下载/试听时用的就是它：
            # 少了这个判据，/download 会把它当成「没换到直链」直接 502（同 :1092）。
            with_valid_download_url=bool(url),
        ))
    LOG.info("netease 直连搜索 q=%r 命中 %d 条，%d 条有直链，耗时 %.2fs",
             kw, len(out), sum(1 for s in out if s.download_url), time.time() - started)
    return out



_SRC_ORDER = {
    "netease": "NeteaseMusicClient",
    "kuwo": "KuwoMusicClient",
    "migu": "MiguMusicClient",
    "qq": "QQMusicClient",
    "kugou": "KugouMusicClient",
}


def _search_other_sources(name: str, singer: str, prefer_source: str = "", prefer_format: str = "",
                          budget: float = 12.0):
    """原源拿不到（VIP/下架）时，换其他源按歌名+歌手找一首可播的。
    prefer_source 决定先试哪个源，prefer_format 决定只要 flac 还是 mp3。
    budget 是这一跳的总预算（秒），由调用方从 /resolve 的 deadline 里扣出来传进来。"""
    kw = f"{name} {singer}".strip()
    if not kw:
        return None, None
    import time as _time
    started = _time.time()
    deadline = started + max(1.0, float(budget))
    order = ["KuwoMusicClient", "MiguMusicClient", "QQMusicClient", "KugouMusicClient"]
    first = _SRC_ORDER.get((prefer_source or "").lower())
    if first and first in order:
        order.remove(first)
        order.insert(0, first)
    for cls in order:
        left = deadline - _time.time()
        if left <= 0.5:  # 兜底也要有预算，不然一首坏歌能拖两分钟
            break
        try:
            # 单个源也限时：只检查循环入口的话，最后一个慢源照样能超预算。
            songs = _bounded_call(
                lambda c=cls: search_one_source(c, kw, 3),
                min(left, 4.0),
                f"other_source:{alias_of(cls)}",
            ) or []
        except _BudgetExceeded:
            continue
        except Exception:  # noqa: BLE001
            continue
        for s in songs:
            url = str(getattr(s, "download_url", "") or "")
            if not url:
                continue
            # 歌名要大致对得上，避免张冠李戴
            if not _name_match(name, str(getattr(s, "song_name", ""))):
                continue
            ext = str(getattr(s, "ext", "") or "").lower().lstrip(".")
            pf = (prefer_format or "").lower()
            if pf == "flac" and ext != "flac":
                continue
            if pf.startswith("mp3") and ext not in ("mp3", "m4a", "aac"):
                continue
            return s, cls
    return None, None



def _kuwo_playlist_search(keyword: str, limit: int) -> dict:
    import requests as _rq
    api = "http://search.kuwo.cn/r.s"
    params = {"all": keyword, "ft": "playlist", "rn": limit, "pn": 0, "rformat": "json", "encoding": "utf8"}
    try:
        resp = _rq.get(api, params=params, headers={"User-Agent": _PREVIEW_UA},
                       timeout=(10, max(20, int(HTTP_TIMEOUT))), proxies=_KUWO_NO_PROXY)
        # 酷我返回的是单引号伪 JSON，先按 Python 字面量解析
        import ast as _ast
        data = _ast.literal_eval(resp.text)
    except Exception as err:  # noqa: BLE001
        raise ApiError(502, f"kuwo playlist search failed: {type(err).__name__}: {err}")
    if not isinstance(data, dict):
        raise ApiError(502, "kuwo playlist search failed: 源站返回的不是对象")
    items = []
    for pl in (data.get("abslist") or []):
        if not isinstance(pl, dict):
            continue
        # 老接口里曲目数字段叫 songnum（字符串），个别结果只给 total，统一兜一遍。
        track_count = _kuwo_int(pl.get("songnum") or pl.get("total") or pl.get("musicnum")
                                or pl.get("songcount") or pl.get("count"))
        items.append({
            "id": str(pl.get("playlistid") or pl.get("DC_TARGETID") or pl.get("id") or ""),
            "name": _pl_text(pl.get("name")),
            "cover": _pl_text(pl.get("pic") or pl.get("hts_pic")),
            "track_count": track_count,
            # 前端读 track_count，这里同时给一个 count 别名，免得两边字段名对不上
            "count": track_count,
            "creator": _pl_text(pl.get("nickname") or pl.get("userName")),
        })
    return {"items": items, "count": len(items),
            "total": _kuwo_int(data.get("TOTAL") or data.get("HIT")), "keyword": keyword}


def _kuwo_playlist_detail(pid: str) -> dict:
    import requests as _rq
    api = "http://nplserver.kuwo.cn/pl.svc"
    base = {"op": "getlistinfo", "pid": pid, "encode": "utf8", "keyset": "pl2012",
            "identity": "kuwo", "pcmp4": 1, "vipver": "MUSIC_9.1.0"}
    page_size = 200
    tracks, seen = [], set()
    title, pl_cover, total = "", "", 0
    # 接口一次最多回 page_size 首（rn 再大也不生效），超过就按 pn 翻页；
    # 翻页语义不确定时靠「这一页没带来新歌」兜底退出，不会打成死循环。
    for pn in range(0, 20):
        params = dict(base, pn=pn, rn=page_size)
        try:
            resp = _rq.get(api, params=params, headers={"User-Agent": _PREVIEW_UA},
                           timeout=(10, max(20, int(HTTP_TIMEOUT))), proxies=_KUWO_NO_PROXY)
            try:
                data = resp.json()
            except Exception:  # noqa: BLE001
                import ast as _ast
                data = _ast.literal_eval(resp.text)
        except Exception as err:  # noqa: BLE001
            if pn == 0:
                raise ApiError(502, f"kuwo playlist fetch failed: {type(err).__name__}: {err}")
            LOG.warning("[playlist] 酷我翻页失败 pn=%d：%s: %s", pn, type(err).__name__, err)
            break
        if not isinstance(data, dict):
            break
        if pn == 0:
            title = data.get("title") or ""
            pl_cover = data.get("pic") or ""
            total = int(data.get("total") or 0)
        before = len(tracks)
        for m in (data.get("musiclist") or []):
            if not isinstance(m, dict):
                continue
            sid = str(m.get("id") or m.get("rid") or m.get("musicrid") or "")
            if not sid or sid in seen:
                continue
            seen.add(sid)
            tracks.append({
                "source": "kuwo",
                "id": sid,
                "name": m.get("name") or "",
                "singer": m.get("artist") or "",
                "album": m.get("album") or "",
                # nplserver 的单曲没有 pic 字段，真正的专辑图在 albumpic（musicPic 常为空串）
                "cover": m.get("pic") or m.get("albumpic") or m.get("musicPic") or pl_cover,
                "duration_s": int(m.get("duration") or 0),
                "has_lyric": True,
            })
        if len(tracks) == before or (total and len(tracks) >= total):
            break
    return {"name": title, "cover": pl_cover, "count": len(tracks), "tracks": tracks,
            "total": total}


# 酷狗歌单：mobilecdn 的两个老接口至今还开着，不需要登录，也不需要 cookie。
# 搜索给的封面是模板串 http://imge.kugou.com/soft/collection/{size}/….jpg，{size} 要换成像素。
_KUGOU_PL_UA = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
                "(KHTML, like Gecko) Chrome/120.0 Safari/537.36")


def _kugou_pl_cover(url: str, size: int = 400) -> str:
    u = str(url or "")
    return u.replace("{size}", str(size)) if u else ""


def _kugou_playlist_search(keyword: str, limit: int) -> dict:
    import requests as _rq
    api = "http://mobilecdn.kugou.com/api/v3/search/special"
    params = {"format": "json", "keyword": keyword, "page": 1, "pagesize": max(1, min(int(limit or 20), 50))}
    try:
        resp = _rq.get(api, params=params, headers={"User-Agent": _KUGOU_PL_UA, "Referer": "https://www.kugou.com/"},
                       timeout=(10, max(20, int(HTTP_TIMEOUT))))
        data = resp.json()
    except Exception as err:  # noqa: BLE001
        raise ApiError(502, f"kugou playlist search failed: {type(err).__name__}: {err}")
    body = data.get("data") if isinstance(data, dict) else None
    if not isinstance(body, dict):
        body = {}
    items = []
    for pl in (body.get("info") or []):
        if not isinstance(pl, dict):
            continue
        sid = str(pl.get("specialid") or "")
        if not sid:
            continue
        count = _pl_int(pl.get("songcount"))
        items.append({
            "id": sid,
            "name": _pl_text(pl.get("specialname")),
            "cover": _kugou_pl_cover(_pl_text(pl.get("imgurl") or pl.get("img"))),
            "track_count": count,
            "count": count,
            "creator": _pl_text(pl.get("nickname")),
            "play_count": _pl_int(pl.get("playcount")),
        })
    return {"items": items, "count": len(items), "total": _pl_int(body.get("total")), "keyword": keyword}


def _kugou_split_filename(name: str) -> tuple[str, str]:
    """酷狗歌单只给「歌手 - 歌名」的 filename，拆成 (歌名, 歌手)。"""
    text = str(name or "").strip()
    for sep in (" - ", " – ", "-"):
        if sep in text:
            left, right = text.split(sep, 1)
            left, right = left.strip(), right.strip()
            if left and right:
                return right, left
    return text, ""


def _kugou_playlist_detail(pid: str, limit: int = 200) -> dict:
    import requests as _rq
    api = "http://mobilecdn.kugou.com/api/v3/special/song"
    page_size = max(1, min(int(limit or 200), 500))
    tracks, seen = [], set()
    total = 0
    # 与酷我同理：一次最多 page_size 首，超出按 page 翻页，没新歌就停。
    for page in range(1, 21):
        params = {"format": "json", "specialid": pid, "page": page, "pagesize": page_size,
                  "version": 9108, "area_code": 1, "plat": 0}
        try:
            resp = _rq.get(api, params=params,
                           headers={"User-Agent": _KUGOU_PL_UA, "Referer": "https://www.kugou.com/"},
                           timeout=(10, max(20, int(HTTP_TIMEOUT))))
            data = resp.json()
        except Exception as err:  # noqa: BLE001
            if page == 1:
                raise ApiError(502, f"kugou playlist fetch failed: {type(err).__name__}: {err}")
            LOG.warning("[playlist] 酷狗翻页失败 page=%d：%s: %s", page, type(err).__name__, err)
            break
        body = (data or {}).get("data") or {}
        if page == 1:
            total = int(body.get("total") or 0)
        before = len(tracks)
        for m in (body.get("info") or []):
            if not isinstance(m, dict):
                continue
            h = str(m.get("hash") or "")
            if not h or h in seen:
                continue
            seen.add(h)
            title, singer = _kugou_split_filename(m.get("filename") or m.get("songname") or "")
            tracks.append({
                # Go 侧酷狗取链只认 hash（kgcloudv2 的 key 是 md5(hash + "kgcloudv2")），所以 id 直接给 hash
                "source": "kugou",
                "id": h,
                "name": title,
                "singer": singer or str(m.get("singername") or ""),
                "album": str(m.get("album_name") or ""),
                "cover": "",
                "duration_s": int(m.get("duration") or 0),
                "has_lyric": True,
                "ext": str(m.get("extname") or ""),
            })
        if len(tracks) == before or (total and len(tracks) >= total):
            break
    return {"name": "", "cover": "", "count": len(tracks), "tracks": tracks, "total": total}


class Handler(BaseHTTPRequestHandler):
    server_version = "musicdl-sidecar/1.0"
    protocol_version = "HTTP/1.1"
    # 每个连接最多占用这么久，避免慢客户端把线程挂死
    timeout = max(5, int(HTTP_TIMEOUT))

    # 统一 JSON 输出
    def _send_json(self, status: int, payload: dict) -> None:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def _send_error_json(self, status: int, message: str) -> None:
        self._send_json(status, {"error": message})

    def _authorized(self) -> bool:
        if not API_TOKEN:
            return True
        header = self.headers.get("Authorization", "") or ""
        prefix = "Bearer "
        if not header.startswith(prefix):
            return False
        return header[len(prefix):].strip() == API_TOKEN

    def _guard(self) -> bool:
        if self._authorized():
            return True
        self._send_error_json(401, "unauthorized")
        return False

    def _read_json_body(self) -> dict:
        try:
            length = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            raise ApiError(400, "invalid Content-Length")
        if length <= 0:
            return {}
        if length > 1024 * 1024:
            raise ApiError(413, "request body too large")
        raw = self.rfile.read(length)
        try:
            data = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as err:
            raise ApiError(400, f"invalid json body: {err}")
        if not isinstance(data, dict):
            raise ApiError(400, "json body must be an object")
        return data

    def log_message(self, fmt: str, *args) -> None:  # noqa: A003
        LOG.info("%s - %s", self.address_string(), fmt % args)

    def handle_one_request(self) -> None:
        # 客户端（尤其 keep-alive 连接池）先断开时会抛 ConnectionResetError，
        # 这不是服务错误，静默关闭连接即可。
        try:
            super().handle_one_request()
        except (ConnectionResetError, BrokenPipeError):
            self.close_connection = True

    def do_GET(self) -> None:  # noqa: N802
        try:
            parsed = urlparse(self.path)
            route = parsed.path.rstrip("/") or "/"
            if route == "/healthz":
                if not self._guard():
                    return
                self._send_json(200, {"ok": True, "musicdl": MUSICDL_VERSION})
                return
            if route == "/setup/status":
                if not self._guard():
                    return
                self._send_json(200, setup_status())
                return
            if route in NEED_MUSICDL_ROUTES:
                if not self._guard():
                    return
                require_musicdl()
            if route == "/search/stream":
                if not self._guard():
                    return
                q = parse_qs(parsed.query, keep_blank_values=True)
                keyword = (q.get("q", [""])[0] or q.get("keyword", [""])[0] or "").strip()
                if not keyword:
                    raise ApiError(400, "q is required")
                raw_limit = (q.get("limit", [""])[0] or "").strip()
                limit = LIMIT_DEFAULT
                if raw_limit:
                    limit = max(1, min(int(raw_limit), 50))
                sources_raw = q.get("sources", [""])[0]
                class_names, errors = parse_sources(sources_raw, default_sources())
                do_search_stream(keyword, class_names, limit, self)
                return
            if route == "/search":
                if not self._guard():
                    return
                self._handle_search(parse_qs(parsed.query, keep_blank_values=True))
                return
            if route == "/resolve":
                if not self._guard():
                    return
                payload = {k: (v[0] if v else "") for k, v in parse_qs(parsed.query, keep_blank_values=True).items()}
                self._send_json(200, do_resolve(payload))
                return
            if route == "/lyric":
                if not self._guard():
                    return
                payload = {k: (v[0] if v else "") for k, v in parse_qs(parsed.query, keep_blank_values=True).items()}
                self._send_json(200, do_lyric(payload))
                return
            if route == "/enrich":
                if not self._guard():
                    return
                payload = {k: (v[0] if v else "") for k, v in parse_qs(parsed.query, keep_blank_values=True).items()}
                self._send_json(200, do_enrich(payload))
                return
            if route == "/preview":
                if not self._guard():
                    return
                payload = {k: (v[0] if v else "") for k, v in parse_qs(parsed.query, keep_blank_values=True).items()}
                stream_preview(resolve_from_payload(payload), self)
                return
            if route == "/playlist/search":
                if not self._guard():
                    return
                q = parse_qs(parsed.query, keep_blank_values=True)
                self._send_json(200, do_playlist_search(
                    q.get("q", [""])[0] or "",
                    int(q.get("limit", ["20"])[0] or 20),
                    q.get("source", ["netease"])[0] or "netease"))
                return
            if route == "/playlist":
                if not self._guard():
                    return
                q = parse_qs(parsed.query, keep_blank_values=True)
                self._send_json(200, do_playlist(
                    (q.get("url", [""])[0] or q.get("id", [""])[0]),
                    q.get("source", ["netease"])[0] or "netease"))
                return
            if route == "/":

                self._send_json(200, {"service": "musicdl-sidecar", "musicdl": MUSICDL_VERSION})
                return
            self._send_error_json(404, f"no route for {route}")
        except ApiError as err:
            self._send_error_json(err.status, err.message)
        except Exception as err:  # noqa: BLE001
            LOG.error("GET %s 处理失败: %s\n%s", self.path, err, traceback.format_exc())
            self._send_error_json(500, f"internal error: {type(err).__name__}: {err}")

    def do_POST(self) -> None:  # noqa: N802
        try:
            parsed = urlparse(self.path)
            route = parsed.path.rstrip("/") or "/"
            if route == "/setup/install":
                if not self._guard():
                    return
                self._send_json(200, start_install())
                return
            if route not in ("/download", "/probe"):
                self._send_error_json(404, f"no route for {route}")
                return
            if not self._guard():
                return
            require_musicdl()
            payload = self._read_json_body()
            result = do_download(payload) if route == "/download" else do_probe(payload)
            self._send_json(200, result)
        except ApiError as err:
            self._send_error_json(err.status, err.message)
        except Exception as err:  # noqa: BLE001
            LOG.error("POST %s 处理失败: %s\n%s", self.path, err, traceback.format_exc())
            self._send_error_json(500, f"internal error: {type(err).__name__}: {err}")

    def _handle_search(self, query: dict) -> None:
        # 兼容两种写法：q= / keyword=
        keyword = (query.get("q", [""])[0] or query.get("keyword", [""])[0] or "").strip()
        if not keyword:
            raise ApiError(400, "q is required")
        if len(keyword) > 200:
            raise ApiError(400, "q is too long")

        raw_limit = (query.get("limit", [""])[0] or "").strip()
        limit = LIMIT_DEFAULT
        if raw_limit:
            try:
                limit = int(raw_limit)
            except ValueError:
                raise ApiError(400, "limit must be an integer")
            limit = max(1, min(LIMIT_MAX, limit))

        classes, errors = parse_sources(query.get("sources", [""])[0], default_sources())
        if not classes and not errors:
            raise ApiError(400, "no source available")

        started = time.time()
        result = do_search(keyword, classes, limit)
        result["errors"] = errors + result["errors"]
        LOG.info(
            "search q=%r sources=%d limit=%d -> %d items, %d errors, %.1fs",
            keyword, len(classes), limit, len(result["items"]), len(result["errors"]),
            time.time() - started,
        )
        self._send_json(200, result)


def main() -> None:
    logging.basicConfig(
        level=os.environ.get("LOG_LEVEL", "INFO").upper(),
        format="%(asctime)s %(levelname)s %(name)s %(message)s",
        stream=sys.stderr,
    )
    os.makedirs(DOWNLOAD_DIR, exist_ok=True)
    os.makedirs(WORK_DIR, exist_ok=True)
    if not API_TOKEN and not ALLOW_NO_TOKEN:
        LOG.error(
            "拒绝启动：未设置 API_TOKEN。这个进程能往曲库写文件，"
            "无鉴权等于同网段任意进程都能调用 /download 与 /search。"
            "请设 API_TOKEN（并与主程序 -online-token 一致）；"
            "仅本机调试可设 ALLOW_NO_TOKEN=1。"
        )
        sys.exit(2)
    # musicdl 的 rich 进度条会往 stdout 画，服务场景下丢弃，日志走 stderr
    if os.environ.get("MUSICDL_SILENT", "1") not in {"0", "false", "False"}:
        sys.stdout = open(os.devnull, "w", encoding="utf-8")  # noqa: SIM115

    init_musicdl()
    sources = default_sources()
    LOG.info(
        "启动 sidecar: %s:%d download_dir=%s sources=%d token=%s",
        LISTEN_HOST, LISTEN_PORT, DOWNLOAD_DIR, len(sources), "on" if API_TOKEN else "off",
    )
    httpd = ThreadingHTTPServer((LISTEN_HOST, LISTEN_PORT), Handler)
    httpd.daemon_threads = True
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        LOG.info("收到中断，退出")
    finally:
        httpd.server_close()


if __name__ == "__main__":
    main()
