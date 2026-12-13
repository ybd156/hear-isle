"""网易云直链换取的离线回归（审计 P0-5）。

问题：/download 的准入判据是 `song.with_valid_download_url`（service.py:1092），
而这个属性属于 musicdl 的 SongInfo。`_netease_direct` 原来返回裸 SimpleNamespace，
属性不存在 → getattr 兜底 False → 直链明明拿到了也一律回 502。

musicdl 只在 sidecar 镜像里装着，所以这里用一个假 SongInfo 桩住它，
验的是「换链函数返回的对象必须带可播判据」这条契约，而不是库本身的实现。

跑法：cd online && python test_netease_direct.py
"""

import sys
import types
import unittest
from unittest import mock
from pathlib import Path

import service

URL = "https://m8.music.126.net/a.mp3"


class _FakeSongInfo:
    """最小可用的 SongInfo 替身：只复刻 /download 用到的属性形状。"""

    def __init__(self, **kw):
        self.__dict__.update(kw)
        self.download_url_status = kw.get("download_url_status") or {}

    @property
    def with_valid_download_url(self):
        st = self.download_url_status or {}
        return bool(self.download_url) and bool(st.get("ok"))


class _BrokenSongInfo:
    """模拟「镜像里的 musicdl 版本与代码假设不一致」：构造直接抛。"""

    def __init__(self, **_kw):
        raise TypeError("unexpected keyword argument")


def _payload(**row):
    base = {"url": URL, "type": "mp3", "time": 269000, "size": 8388608, "br": 320000}
    base.update(row)
    return {"data": [base]}


class _Resp:
    def __init__(self, payload):
        self._payload = payload

    def json(self):
        return self._payload


def _stub(cls):
    top = types.ModuleType("musicdl")
    sub = types.ModuleType("musicdl.modules")
    sub.SongInfo = cls
    top.modules = sub
    return {"musicdl": top, "musicdl.modules": sub}


class NeteaseDirectTest(unittest.TestCase):
    def _call(self, payload, cls=_FakeSongInfo):
        with mock.patch.dict(sys.modules, _stub(cls)), \
                mock.patch("requests.get", return_value=_Resp(payload)):
            return service._netease_direct("51685512", "晴天", "周杰伦", "叶惠美", "")

    def test_returns_song_that_passes_download_guard(self):
        song = self._call(_payload())
        self.assertIsNotNone(song)
        # 这条就是 P0-5 的根因：没有它，/download 必 502
        self.assertIs(song.with_valid_download_url, True)
        self.assertEqual(song.download_url, URL)
        self.assertEqual(song.ext, "mp3")
        self.assertEqual(song.duration_s, 269)
        self.assertEqual(song.duration, "4:29")
        self.assertEqual(song.file_size_bytes, 8388608)
        self.assertEqual(song.bitrate, 320000)
        self.assertEqual(song.identifier, "51685512")
        self.assertEqual(song.source, "netease")
        # 直链要带 Referer：网易云图床/音频对空 Referer 会 403
        self.assertIn("Referer", song.default_download_headers)

    def test_empty_url_returns_none(self):
        self.assertIsNone(self._call(_payload(url="")))

    def test_library_mismatch_still_yields_valid_flag(self):
        """库版本不符时退回轻量对象，但可播判据必须显式给出来（否则又是 502）。"""
        song = self._call(_payload(), cls=_BrokenSongInfo)
        self.assertIsNotNone(song)
        self.assertIs(song.with_valid_download_url, True)
        self.assertEqual(song.download_url, URL)
        self.assertEqual(song.ext, "mp3")

    def test_size_text(self):
        self.assertEqual(service._size_text(0), "0MB")
        self.assertEqual(service._size_text(None), "0MB")
        self.assertEqual(service._size_text(8388608), "8.0MB")
        self.assertEqual(service._size_text(3 * 1024 ** 3), "3.00GB")

    def test_no_song_object_misses_the_download_guard(self):
        """机械守门：凡是带 download_url= 的轻量歌曲对象，必须同时给出可播判据。

        这类对象有两处（直链换取与搜索结果），漏一个就是一条必然 502 的路径；
        靠人眼复查顶不住，所以在测试里扫源码。
        """
        src = Path(service.__file__).with_name("service.py").read_text(encoding="utf-8")
        bad = []
        idx = 0
        while True:
            start = src.find("SimpleNamespace(", idx)
            if start < 0:
                break
            end = src.find("))", start)
            block = src[start:end if end > 0 else len(src)]
            idx = start + 1
            if "download_url=" in block and "with_valid_download_url" not in block:
                line = src.count("\n", 0, start) + 1
                bad.append(line)
        self.assertEqual(bad, [], f"这些行的歌曲对象缺 with_valid_download_url：{bad}")

    def test_netease_cookie_parsing(self):
        """NETEASE_COOKIE 既可以是整串 `MUSIC_U=x; os=pc`，也可以只给值。"""
        old = service.NETEASE_COOKIE
        try:
            service.NETEASE_COOKIE = ""
            self.assertEqual(service._netease_cookies(), {})
            service.NETEASE_COOKIE = "MUSIC_U=abc"
            self.assertEqual(service._netease_cookies(), {"MUSIC_U": "abc"})
            service.NETEASE_COOKIE = " MUSIC_U=abc ; os=pc ; NMTID=1 "
            self.assertEqual(
                service._netease_cookies(),
                {"MUSIC_U": "abc", "os": "pc", "NMTID": "1"},
            )
        finally:
            service.NETEASE_COOKIE = old


if __name__ == "__main__":
    unittest.main(verbosity=2)
