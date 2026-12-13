"""网易歌单「只显示 10 首」的离线回归。

问题：`/api/v6/playlist/detail` 对普通歌单只回前 10 首（trackIds / trackCount 才是全量），
`n=1000` 这个参数早就不生效 —— 界面因此永远只有 10 首。
修法：按 trackIds 找出缺的 id，用 `/api/song/detail?ids=[...]` 批量补，再按 trackIds 顺序合并。

跑法：cd online && python test_playlist_fill.py
"""

import json
import unittest
from unittest import mock

import service

IDS = [str(900000 + i) for i in range(22)]


def _v6_track(sid: str) -> dict:
    return {"id": int(sid), "name": "v6-" + sid,
            "ar": [{"name": "歌手" + sid}], "al": {"name": "专辑" + sid, "picUrl": ""},
            "dt": 200000}


def _legacy_song(sid: str) -> dict:
    """老接口形状：artists/album/duration，字段名和 v6 完全不同。"""
    return {"id": int(sid), "name": "legacy-" + sid,
            "artists": [{"name": "老歌手" + sid}],
            "album": {"name": "老专辑" + sid, "picUrl": "https://p2.example/" + sid + ".jpg"},
            "duration": 231127}


class _Resp:
    def __init__(self, payload):
        self._payload = payload

    def json(self):
        return self._payload


def _detail(tracks, track_ids=IDS, count=None):
    return {"code": 200, "playlist": {
        "name": "同花顺进行曲",
        "coverImgUrl": "https://p1.example/cover.jpg",
        "trackCount": len(IDS) if count is None else count,
        "tracks": tracks,
        "trackIds": [{"id": int(x)} for x in track_ids],
    }}


class PlaylistFillTest(unittest.TestCase):
    def test_fills_truncated_playlist_in_order(self):
        """详情只给 10 首、trackIds 有 22 首 → 补到 22 首且顺序按 trackIds。"""
        detail = _detail([_v6_track(x) for x in IDS[:10]])
        legacy = {"code": 200, "songs": [_legacy_song(x) for x in IDS[10:]]}

        def fake_get(url, **_kw):
            if "playlist/detail" in url:
                return _Resp(detail)
            if "song/detail" in url:
                sent = json.loads(url.split("ids=", 1)[1])
                self.assertEqual(sent, [int(x) for x in IDS[10:]])
                return _Resp(legacy)
            raise AssertionError("意外的请求：" + url)

        with mock.patch("requests.get", side_effect=fake_get):
            out = service.do_playlist("17863784050", "netease")

        self.assertEqual(out["count"], 22)
        self.assertEqual([t["id"] for t in out["tracks"]], IDS)
        filled = out["tracks"][-1]
        self.assertEqual(filled["name"], "legacy-" + IDS[-1])
        self.assertEqual(filled["singer"], "老歌手" + IDS[-1])
        self.assertEqual(filled["album"], "老专辑" + IDS[-1])
        self.assertEqual(filled["duration_s"], 231)
        self.assertEqual(filled["cover"], "https://p2.example/" + IDS[-1] + ".jpg")
        # 前 10 首仍走 v6 字段，没被老接口覆盖
        self.assertEqual(out["tracks"][0]["singer"], "歌手" + IDS[0])

    def test_no_extra_request_when_detail_is_complete(self):
        """详情已经是全量时不该多打一次 song/detail。"""
        detail = _detail([_v6_track(x) for x in IDS])
        calls = []

        def fake_get(url, **_kw):
            calls.append(url)
            return _Resp(detail)

        with mock.patch("requests.get", side_effect=fake_get):
            out = service.do_playlist("17863784050", "netease")

        self.assertEqual(out["count"], 22)
        self.assertEqual(len(calls), 1, calls)

    def test_batch_failure_keeps_partial_list(self):
        """补详情的接口挂了就退回 10 首，不能整个歌单报错。"""
        detail = _detail([_v6_track(x) for x in IDS[:10]])

        def fake_get(url, **_kw):
            if "playlist/detail" in url:
                return _Resp(detail)
            raise RuntimeError("boom")

        with mock.patch("requests.get", side_effect=fake_get):
            out = service.do_playlist("17863784050", "netease")

        self.assertEqual(out["count"], 10)
        self.assertEqual([t["id"] for t in out["tracks"]], IDS[:10])

    def test_legacy_row_mapping(self):
        row = service._netease_song_row(_legacy_song("42"))
        self.assertEqual(row["id"], "42")
        self.assertEqual(row["duration_s"], 231)
        self.assertEqual(row["singer"], "老歌手42")
        self.assertEqual(row["source"], "netease")
        self.assertTrue(row["has_lyric"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
