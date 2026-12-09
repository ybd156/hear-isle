# -*- coding: utf-8 -*-
"""酷我直连搜索 / 歌单封面的自测（纯 python，不依赖 pytest）。

跑法：
    D:\\Documents\\飞牛音乐\\online\\.venv\\Scripts\\python.exe online\\test_kw_search.py

三段：
  1. 离线解析：用一段**真实录制**的 search.kuwo.cn 响应（单引号伪 JSON）走解析链路，
     断言 identifier / name / singer / ext / download_url 形状齐全。
  2. SongInfo 形状：确认直连结果能喂给现成的 song_to_item() / token_get()，
     且「有直链 → 可播、没直链 → 字段仍在但判不可播」。
  3. 联网冒烟（3 秒预算）：真打一次酷我。网络不通只打印 SKIP，不算失败。
  4. 歌单封面：拉一次真实酷我歌单，确认单曲封面不再全是歌单封面（网络不通则 SKIP）。

退出码：0 = 没有 FAIL（SKIP 不算失败），1 = 有断言失败。
"""

from __future__ import annotations

import os
import sys
import time
import traceback

# 本机有 http_proxy=127.0.0.1:10808（海外源需要它），但本机回环必须绕开代理。
_no_proxy = os.environ.get("NO_PROXY") or os.environ.get("no_proxy") or ""
if "127.0.0.1" not in _no_proxy:
    os.environ["NO_PROXY"] = ",".join(
        part for part in (_no_proxy, "127.0.0.1", "localhost", "::1") if part
    )

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import service  # noqa: E402  (必须在 sys.path 调整之后导入)


# --------------------------------------------------------------------------
# 录制 fixture：GET http://search.kuwo.cn/r.s?all=晴天&ft=music&itemset=web_2013
#                  &client=kt&pn=0&rn=2&rformat=json&encoding=utf8  的原样响应
# 注意：服务端把 & 转义成了四层反斜杠 + u0026，ast 解析后仍剩两层，解析层要还原。
# --------------------------------------------------------------------------
FIXTURE = r"""{'ARTISTPIC':'','HIT':'3597','HITMODE':'song','HIT_BUT_OFFLINE':'0','MSHOW':'0','NEW':'0','PN':'0','RN':'2','SHOW':'2','TOTAL':'3597','UK':'018b6aef-0a2f-438c-97e1-e662d081085a','abslist':[{'AARTIST':'Jay&nbsp;Chou','ALBUM':'','ALBUMID':'0','ARTIST':'周杰伦','ARTISTID':'336','COPYRIGHT':'0','CanSetRing':'1','CanSetRingback':'1','DC_TARGETID':'51685512','DC_TARGETTYPE':'music','DURATION':'269','FORMATS':'AAC48|MP3128|MP3H|WMA128|WMA96','HASECHO':'0','IS_POINT':'0','MINFO':'level:p,bitrate:320,format:mp3,size:10.3Mb;level:s,bitrate:48,format:aac,size:1.54Mb;level:h,bitrate:128,format:mp3,size:4.12Mb','MKVRID':'MV_0','MP3NSIG1':'2780682814','MP3NSIG2':'932515054','MP3RID':'MP3_51685512','MUSICRID':'MUSIC_51685512','MUTI_VER':'0','MVFLAG':'0','MVPIC':'','NAME':'晴天&nbsp;(KTV版伴奏)','NEW':'0','NSIG1':'1713720326','NSIG2':'3738038695','N_MINFO':'level:p,bitrate:320,format:mp3,size:10.3Mb;level:h,bitrate:128,format:mp3,size:4.12Mb;level:s,bitrate:48,format:aac,size:1.54Mb;level:zp,bitrate:20000,format:zp,size:zpMb','ONLINE':'1','PAY':'0','PICPATH':'','PLAYCNT':'235','SCORE100':'40','SIG1':'1713720326','SIG2':'3738038695','SONGNAME':'晴天&nbsp;(KTV版伴奏)','SUBLIST':[],'SUBTITLE':'','TAG':'http://61.152.103.208/mp3/290196420.wma','TMEMINFO':'','ad_subtype':'','ad_type':'','allartistid':'336','audiobookpayinfo':{'download':'0','play':'0'},'barrage':'0','bitSwitch':0,'cache_status':'1','content_type':'0','fpay':'0','hts_MVPIC':'','info':'xxxx','iot_info':'','isRedSong':0,'isdownload':'0','isshowtype':'0','isstar':'0','mp4sig1':'0','mp4sig2':'0','mvpayinfo':{'down':'0','download':'0','play':'0','vid':'0'},'originalsongtype':'0','payInfo':{'cannotDownload':'0','cannotOnlinePlay':'0','down':'0000','download':'0000','extendAttr':0,'feeType':{'album':'0','bookvip':'0','song':'0','vip':'0'},'limitfree':'0','listen_fragment':'0','local_encrypt':'0','ndown':'000000000000','nplay':'000000000000','overseas_ndown':'0','overseas_nplay':'0','paytagindex':{'AR501':8,'DB':7,'F':3,'H':1,'HR':4,'L':0,'S':2,'ZP':6,'ZPGA201':9,'ZPGA501':10,'ZPLY':11},'paytype':0,'play':'0000','refrain_end':'0','refrain_start':'0','tips_intercept':'0'},'signal':'','spPrivilege':'0','subsStrategy':'0','subsText':'','svip_preview':'0','terminal':'','terminalOnline':'','tme_musician_adtype':'0','tpay':'0','web_albumpic_short':'','web_artistpic_short':'120/s4s56/58/291211030.jpg','web_timingonline':''},{'AARTIST':'何世','ALBUM':'曲动人心','ALBUMID':'23151039','ARTIST':'DJ杨洋\\\\u0026何友\\\\u0026酒乐\\\\u0026DJ','ARTISTID':'3110998','COPYRIGHT':'0','CanSetRing':'1','CanSetRingback':'1','DC_TARGETID':'192580353','DC_TARGETTYPE':'music','DURATION':'255','FORMATS':'AAC48|ALFLAC|MP3128|MP3H|WMA128|WMA96|OGG192|OGG96','HASECHO':'0','IS_POINT':'0','MINFO':'level:ff,bitrate:2000,format:flac,size:33.52Mb;level:p,bitrate:192,format:ogg,size:6.59Mb;level:h,bitrate:100,format:ogg,size:3.11Mb;level:p,bitrate:320,format:mp3,size:9.74Mb;level:s,bitrate:48,format:aac,size:1.48Mb;level:h,bitrate:128,format:mp3,size:3.9Mb','MKVRID':'MV_0','MP3NSIG1':'512101998','MP3NSIG2':'3138921339','MP3RID':'MP3_192580353','MUSICRID':'MUSIC_192580353','MUTI_VER':'0','MVFLAG':'0','MVPIC':'','NAME':'晴天','NEW':'0','NSIG1':'2412278202','NSIG2':'2395230491','N_MINFO':'level:ff,bitrate:2000,format:flac,size:33.52Mb;level:p,bitrate:192,format:ogg,size:6.59Mb;level:h,bitrate:100,format:ogg,size:3.11Mb;level:p,bitrate:320,format:mp3,size:9.74Mb;level:h,bitrate:128,format:mp3,size:3.9Mb;level:s,bitrate:48,format:aac,size:1.48Mb;level:zp,bitrate:20000,format:zp,size:zpMb','ONLINE':'1','PAY':'0','PICPATH':'','PLAYCNT':'12','SCORE100':'20','SIG1':'2412278202','SIG2':'2395230491','SONGNAME':'晴天&nbsp;(抖音Remix版)','SUBLIST':[],'SUBTITLE':'','TAG':'http://www.yb983.net/music/470756324.wma','TMEMINFO':'','ad_subtype':'','ad_type':'','allartistid':'3110998\\\\u00264704310\\\\u00263847478\\\\u002644934','audiobookpayinfo':{'download':'0','play':'0'},'barrage':'0','bitSwitch':0,'cache_status':'1','content_type':'0','fpay':'0','hts_MVPIC':'','info':'xxxx','iot_info':'A_5,B_5,C_5,D_5,E_5,F_5,G_5,H_5,K_5','isRedSong':0,'isdownload':'0','isshowtype':'0','isstar':'0','mp4sig1':'0','mp4sig2':'0','mvpayinfo':{'down':'0','download':'0','play':'0','vid':'0'},'originalsongtype':'0','payInfo':{'cannotDownload':'0','cannotOnlinePlay':'0','down':'0000','download':'0000','extendAttr':0,'feeType':{'album':'0','bookvip':'0','song':'0','vip':'0'},'limitfree':'0','listen_fragment':'0','local_encrypt':'0','ndown':'000000000000','nplay':'000000000000','overseas_ndown':'000000000000','overseas_nplay':'000000000000','paytagindex':{'AR501':8,'DB':7,'F':3,'H':1,'HR':4,'L':0,'S':2,'ZP':6,'ZPGA201':9,'ZPGA501':10,'ZPLY':11},'paytype':0,'play':'0000','refrain_end':'62000','refrain_start':'2000','tips_intercept':'0'},'signal':'','spPrivilege':'0','subsStrategy':'0','subsText':'','svip_preview':'0','terminal':'','terminalOnline':'','tme_musician_adtype':'0','tpay':'0','web_albumpic_short':'120/s4s62/73/3496301654.jpg','web_artistpic_short':'120/47/12/854808001.jpg','web_timingonline':'2021-09-19&nbsp;00:00:00'}],'searchgroup':'englishcorrect'}"""

# 真实歌单（「长城」），用来验证单曲封面不再全是歌单封面
PLAYLIST_ID = "3692755292"
PLAYLIST_EXPECT_TRACKS = 20


# --------------------------------------------------------------------------
# 1. 离线解析
# --------------------------------------------------------------------------
def test_parse_fixture() -> None:
    data = service._kuwo_parse_pseudo_json(FIXTURE)
    assert isinstance(data, dict) and data.get("TOTAL") == "3597", data.get("TOTAL")

    rows = service._kuwo_rows_from_old(data)
    assert len(rows) == 2, f"期望解析出 2 条，实际 {len(rows)}"

    first, second = rows
    # identifier / name / singer / duration / cover
    assert first["rid"] == "51685512", first["rid"]
    assert first["name"] == "晴天 (KTV版伴奏)", first["name"]          # &nbsp; 归一成空格
    assert first["singer"] == "周杰伦", first["singer"]
    assert first["duration_s"] == 269, first["duration_s"]
    assert first["cover"] == "", first["cover"]                        # 这首没有专辑图

    assert second["rid"] == "192580353", second["rid"]
    assert second["name"] == "晴天 (抖音Remix版)", second["name"]
    # 四层反斜杠 + u0026 要还原成 &
    assert second["singer"] == "DJ杨洋&何友&酒乐&DJ", second["singer"]
    assert second["album"] == "曲动人心", second["album"]
    assert second["duration_s"] == 255, second["duration_s"]
    assert second["cover"] == (
        "http://img3.kuwo.cn/star/albumcover/120/s4s62/73/3496301654.jpg"
    ), second["cover"]

    # 形状检查：每条都得有这五个键，且都是字符串/整数
    for row in rows:
        for key in ("rid", "name", "singer", "album", "cover"):
            assert isinstance(row[key], str), (key, type(row[key]))
        assert isinstance(row["duration_s"], int), row["duration_s"]
        assert row["rid"].isdigit(), row["rid"]
        assert not row["rid"].startswith("MUSIC_"), "MUSIC_ 前缀必须去掉"


# --------------------------------------------------------------------------
# 2. SongInfo / song_to_item 形状
# --------------------------------------------------------------------------
def test_song_shape() -> None:
    rows = service._kuwo_rows_from_old(service._kuwo_parse_pseudo_json(FIXTURE))

    song = service._kuwo_song_from_row(rows[0], "https://kw-bj.kuwo.cn/x/y.mp3")
    assert song.identifier == "51685512"
    assert song.song_name == "晴天 (KTV版伴奏)"
    assert song.singers == "周杰伦"
    assert song.ext == "mp3"
    assert song.source == service.KUWO_CLASS
    assert str(song.download_url).startswith("https://")
    assert song.with_valid_download_url is True, "有直链时必须判可播"

    item = service.song_to_item(song, service.KUWO_CLASS)
    assert item["source"] == "kuwo", item["source"]
    assert item["id"] == "51685512"
    assert item["name"] and item["singer"] == "周杰伦"
    assert item["ext"] == "mp3"
    assert item["url"].startswith("https://")
    assert item["duration_s"] == 269
    assert item["has_lyric"] is False
    assert item["token"], "必须下发 token 给 /download"
    assert service.token_get(item["token"]) is song, "token 要能换回同一个 SongInfo"

    # 拿不到直链：download_url 留空，字段仍在，但判不可播（下游 /probe 会这么用）
    bare = service._kuwo_song_from_row(rows[0], "")
    assert bare.download_url == ""
    assert bare.with_valid_download_url is False
    bare_item = service.song_to_item(bare, service.KUWO_CLASS)
    assert bare_item["url"] == ""
    assert bare_item["id"] == "51685512" and bare_item["ext"] == "mp3"
    assert bare_item["token"]


# --------------------------------------------------------------------------
# 3. 联网冒烟（3 秒预算，失败只 SKIP）
# --------------------------------------------------------------------------
def test_network_smoke() -> None:
    old_budget = service.KUWO_DIRECT_BUDGET
    service.KUWO_DIRECT_BUDGET = 3.0
    started = time.time()
    try:
        songs = service._kuwo_direct_search("晴天", 3)
    except Exception as err:  # noqa: BLE001 - 网络不通只跳过
        print(f"  SKIP 联网冒烟：{type(err).__name__}: {err}")
        return
    finally:
        elapsed = time.time() - started
        service.KUWO_DIRECT_BUDGET = old_budget

    if not songs:
        print(f"  SKIP 联网冒烟：直连没有返回结果（{elapsed:.2f}s）")
        return

    print(f"  直连返回 {len(songs)} 条，耗时 {elapsed:.2f}s，"
          f"有直链 {sum(1 for s in songs if s.download_url)} 条")
    for s in songs:
        print(f"    {s.identifier} | {s.song_name} | {s.singers} | {s.ext} | "
              f"{'url ok' if str(s.download_url).startswith('http') else 'url 空'}")

    assert elapsed <= 6.0, f"3 秒预算的直连不该跑 {elapsed:.2f}s"
    first = songs[0]
    assert first.identifier and first.song_name and first.ext == "mp3"
    assert first.source == service.KUWO_CLASS
    # 至少第一条要能拿到直链，否则说明 anti.s 换链整段失效
    assert str(first.download_url).startswith("http"), "第一条没换到直链"
    assert first.with_valid_download_url is True


# --------------------------------------------------------------------------
# 4. 歌单封面（单曲封面不该全等于歌单封面）
# --------------------------------------------------------------------------
def test_playlist_covers() -> None:
    try:
        detail = service._kuwo_playlist_detail(PLAYLIST_ID)
    except Exception as err:  # noqa: BLE001 - 网络不通只跳过
        print(f"  SKIP 歌单封面：{type(err).__name__}: {err}")
        return

    tracks = detail.get("tracks") or []
    if not tracks:
        print("  SKIP 歌单封面：接口没返回曲目")
        return

    covers = [t["cover"] for t in tracks]
    unique = len({c for c in covers if c})
    not_pl_cover = sum(1 for c in covers if c and c != detail.get("cover"))
    print(f"  歌单《{detail.get('name')}》{len(tracks)} 首，不同封面 {unique} 个，"
          f"不等于歌单封面的 {not_pl_cover} 条")
    for t in tracks[:3]:
        print(f"    {t['name']} | {t['singer']} | {t['cover']}")

    assert len(tracks) == PLAYLIST_EXPECT_TRACKS, f"曲目数变了：{len(tracks)}"
    # 同专辑的多首曲目本来就共用一张专辑图，所以只要求「不再全部等于歌单封面」：
    # 修之前 20 条 cover 全是歌单封面（unique == 1），修之后是各专辑自己的图。
    assert all(covers), "有曲目没取到封面"
    assert unique >= 3, f"封面还是几乎全相同（{unique}/{len(tracks)}）"
    assert not_pl_cover >= len(tracks) // 2, (
        f"仍有 {len(tracks) - not_pl_cover} 条在用歌单封面")
    # 前 3 条必须互不相同（三首分属不同专辑），否则说明还回落到歌单封面
    assert len(set(covers[:3])) == 3, covers[:3]


def main() -> int:
    cases = [
        ("fixture 解析（离线）", test_parse_fixture),
        ("SongInfo / item 形状（离线）", test_song_shape),
        ("联网冒烟 3s 预算", test_network_smoke),
        ("歌单单曲封面", test_playlist_covers),
    ]
    failures = 0
    for name, fn in cases:
        started = time.time()
        try:
            fn()
        except AssertionError as err:
            failures += 1
            print(f"FAIL {name} ({time.time() - started:.2f}s): {err}")
        except Exception as err:  # noqa: BLE001
            failures += 1
            print(f"FAIL {name} ({time.time() - started:.2f}s): {type(err).__name__}: {err}")
            traceback.print_exc()
        else:
            print(f"PASS {name} ({time.time() - started:.2f}s)")

    print("---")
    print("OK" if not failures else f"{failures} 个用例失败")
    return 0 if not failures else 1


if __name__ == "__main__":
    sys.exit(main())
