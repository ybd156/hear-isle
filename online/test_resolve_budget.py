"""离线回归：/resolve 的整体预算 + 兜底选歌的匹配规则。

不起网络：把 search_one_source / resolve_song / _netease_direct 全部替换成桩。
跑法：.venv\\Scripts\\python.exe test_resolve_budget.py
"""

import time
import types
import unittest

import service


def _song(name, url="http://example.com/a.mp3", sid="1", ext="mp3", singer="测试歌手"):
    return types.SimpleNamespace(
        download_url=url,
        ext=ext,
        song_name=name,
        singers=singer,
        album="测试专辑",
        cover_url="",
        duration_s=200,
        duration="3:20",
        file_size_bytes=None,
        default_download_headers={},
        default_download_cookies={},
        identifier=sid,
        source="test",
    )


class NameMatchTest(unittest.TestCase):
    def test_same_song_with_suffix(self):
        self.assertTrue(service._name_match("晴天", "晴天 (原唱 周杰伦)"))
        self.assertTrue(service._name_match("稻香", "稻香 (DJ Ray版)"))
        self.assertTrue(service._name_match("漠河舞厅 (Live)", "漠河舞厅"))

    def test_unrelated_name_is_blocked(self):
        # 旧规则只看 name[:2]，会把这条判成命中，兜底就等于乱给歌
        self.assertFalse(service._name_match("不存在的歌曲名zzzq", "不存在的"))
        self.assertFalse(service._name_match("晴天", "雨天"))
        self.assertFalse(service._name_match("", "晴天"))

    def test_pick_skips_song_without_url(self):
        songs = [_song("晴天", url=""), _song("晴天", url="http://x/b.mp3", sid="2")]
        picked = service._pick_fallback_song(songs, "晴天")
        self.assertIsNotNone(picked)
        self.assertEqual(picked.identifier, "2")


class BudgetTest(unittest.TestCase):
    def setUp(self):
        self._orig_search = service.search_one_source
        self._orig_resolve = service.resolve_song
        self._orig_direct = service._netease_direct
        service.source_mark_ok("NeteaseMusicClient")

    def tearDown(self):
        service.search_one_source = self._orig_search
        service.resolve_song = self._orig_resolve
        service._netease_direct = self._orig_direct

    def test_fallback_never_exceeds_budget(self):
        def slow(cls, kw, limit):
            time.sleep(30)
            return []

        service.search_one_source = slow
        started = time.time()
        song, cls = service._fallback_resolve("任意歌", "任意人", budget=1.5)
        spent = time.time() - started
        self.assertIsNone(song)
        self.assertEqual(cls, "")
        self.assertLess(spent, 2.5, f"兜底超预算：{spent:.2f}s")

    def test_fallback_hits_first_source_with_url(self):
        calls = []

        def fake(cls, kw, limit):
            calls.append(cls)
            # 夹具的歌手必须和查询的歌手对得上：_pick_fallback_song 会校验歌手，
            # 给个不相干的歌手会被正确滤掉，这条用例测的就不是「命中」了。
            return [_song("晴天", sid="9", singer="周杰伦")]

        service.search_one_source = fake
        song, cls = service._fallback_resolve("晴天", "周杰伦", budget=5.0)
        self.assertIsNotNone(song)
        self.assertEqual(cls, "NeteaseMusicClient")
        self.assertEqual(len(calls), 1, "命中后不应继续打后面的源")

    def test_fallback_skips_wrong_singer(self):
        """同名不同人必须跳过：只校验歌名会把别人的翻唱塞给用户。"""
        service.search_one_source = lambda cls, kw, limit: [_song("晴天", sid="1", singer="翻唱歌手")]
        song, cls = service._fallback_resolve("晴天", "周杰伦", budget=5.0)
        self.assertIsNone(song)
        self.assertEqual(cls, "")

    def test_do_resolve_bounded_when_everything_fails(self):
        def slow_search(cls, kw, limit):
            time.sleep(30)
            return []

        def slow_resolve(cls, sid, name, singer):
            time.sleep(30)
            return None

        service.search_one_source = slow_search
        service.resolve_song = slow_resolve
        service._netease_direct = lambda *a, **k: None
        started = time.time()
        with self.assertRaises(service.ApiError):
            service.do_resolve({"source": "kuwo", "id": "999", "name": "不存在的歌", "singer": "x"})
        spent = time.time() - started
        # 预算 8s + 单跳尾巴，超过就说明又出现「主源 12s + 兜底 12s」的叠加
        self.assertLess(spent, service.RESOLVE_BUDGET + 2.5, f"resolve 超预算：{spent:.2f}s")

    def test_do_resolve_uses_single_deadline(self):
        """主源吃满份额后，兜底只拿剩余预算，不能再单独拿满额。"""
        def slow_resolve(cls, sid, name, singer):
            time.sleep(service.RESOLVE_PRIMARY_BUDGET + 5)
            return None

        service.resolve_song = slow_resolve
        service.search_one_source = lambda cls, kw, limit: []
        service._netease_direct = lambda *a, **k: None
        started = time.time()
        with self.assertRaises(service.ApiError):
            service.do_resolve({"source": "kuwo", "id": "1", "name": "歌", "singer": "人"})
        self.assertLess(time.time() - started, service.RESOLVE_BUDGET + 2.5)


if __name__ == "__main__":
    unittest.main(verbosity=2)
