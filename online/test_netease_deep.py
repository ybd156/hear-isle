"""网易云「没直链」的兜底：缓存/直连都拿不到时按 id 深度取链。

背景（线上实测）：网易云匿名访问已经拿不到 player/url——连十年前的老歌都返回
404，musicdl 的官方 eapi 那条也一样。所以「搜索有歌、下载必 502」。
musicdl 自己还有一条多中转站链路（海棠/长庆等十几个站点），能换到 ≥320kbps
的真文件，代价是单曲 20~40 秒。

这里锁住三条契约：
1. 缓存里那条「当时没换到直链」的歌不能再被直接拿去下载（原来就是这么 502 的）；
2. 直连与缓存都没直链时，网易云走深度取链，成功就用它的结果；
3. 深度取链也失败时，仍然把手上那条没直链的歌交回去，保持 /download 的 502 语义。

跑法：cd online && python test_netease_deep.py
"""

import unittest
from unittest import mock

import service


class _Song:
    """SongInfo 的最小替身：只复刻 resolve_song / download 用到的形状。"""

    def __init__(self, sid="2662577418", url="", name="游京 (奋斗进行曲)", singers="DJ筱轩"):
        self.identifier = sid
        self.download_url = url
        self.song_name = name
        self.singers = singers
        self.album = ""
        self.cover_url = ""
        self.download_url_status = {"ok": bool(url)}

    @property
    def with_valid_download_url(self):
        return bool(self.download_url) and bool(self.download_url_status.get("ok"))


class ResolveSongDeepTest(unittest.TestCase):
    def test_cached_song_without_url_is_not_returned(self):
        """缓存里没直链的那条必须绕过——它正是线上稳定 502 的来源。"""
        stale = _Song(url="")
        fresh = _Song(url="http://m801.music.126.net/a.flac")
        with mock.patch.object(service, "cache_get", return_value=stale), mock.patch.object(
            service, "search_one_source", return_value=[stale]
        ), mock.patch.object(service, "_netease_deep_song", return_value=fresh) as deep:
            got = service.resolve_song("NeteaseMusicClient", "2662577418", "游京", "DJ筱轩")
        self.assertIs(got, fresh)
        deep.assert_called_once()

    def test_deep_failure_keeps_original_502_semantics(self):
        """深度取链也失败：把没直链的那条交回去，由 /download 报 502，而不是换成 404。"""
        stale = _Song(url="")
        with mock.patch.object(service, "cache_get", return_value=stale), mock.patch.object(
            service, "search_one_source", return_value=[stale]
        ), mock.patch.object(service, "_netease_deep_song", return_value=None):
            got = service.resolve_song("NeteaseMusicClient", "2662577418", "游京", "DJ筱轩")
        self.assertIs(got, stale)
        self.assertFalse(got.with_valid_download_url)

    def test_deep_only_for_netease(self):
        """别的源没有这条中转站链路，不能白等 40 秒。"""
        stale = _Song(url="")
        with mock.patch.object(service, "cache_get", return_value=stale), mock.patch.object(
            service, "search_one_source", return_value=[stale]
        ), mock.patch.object(service, "_netease_deep_song", return_value=None) as deep:
            got = service.resolve_song("KuwoMusicClient", "228908", "晴天", "周杰伦")
        self.assertIs(got, stale)
        deep.assert_not_called()

    def test_cached_song_with_url_is_returned_directly(self):
        """缓存命中且带直链时不得多做一次深度取链（那是 40 秒的浪费）。"""
        fresh = _Song(url="http://m801.music.126.net/a.flac")
        with mock.patch.object(service, "cache_get", return_value=fresh), mock.patch.object(
            service, "_netease_deep_song", return_value=None
        ) as deep:
            got = service.resolve_song("NeteaseMusicClient", "2662577418", "游京", "DJ筱轩")
        self.assertIs(got, fresh)
        deep.assert_not_called()


class DownloadTokenPathTest(unittest.TestCase):
    """token 通道（/search 下发的 SongInfo）也要能补一次深度取链。"""

    def test_token_path_has_deep_guard(self):
        src = (service.__file__ or "")
        with open(src, "r", encoding="utf-8") as fh:
            text = fh.read()
        # 只做机械守门：token 分支里必须出现深度取链调用，否则那条路又回到「有歌没直链 → 502」
        idx = text.find("download by token")
        self.assertGreater(idx, 0, "找不到 token 下载分支")
        window = text[idx : idx + 2000]
        self.assertIn("_netease_deep_song", window, "token 分支缺少深度取链兜底")


if __name__ == "__main__":
    unittest.main(verbosity=2)
