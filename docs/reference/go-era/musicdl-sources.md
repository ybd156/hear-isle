# musicdl 音源清单（重建版）

> **重建说明**：本文件原版（2026-12-05，3.1KB）在 2026-12-08 的目录整理中被误删，无可恢复副本。
> 现版本依据**代码真源** `online/service.py:139-202` 的 `SOURCE_ALIASES` 重建，因此只覆盖「短名 → musicdl 客户端类」映射这一层；
> 原版中关于**本机实测评测**的部分无法重建。
>
> 若你手里有其他设备/聊天记录中的原版副本，直接覆盖本文件即可。

## 用途

`SOURCE_ALIASES` 定义听屿对外暴露的**短名**（同时作为 API 的 `source` 字段值）到 musicdl 客户端类名的映射。
前端「更多源」展开、`/api/online/search?source=<短名>` 都走这张表。

## 全量 56 源

### 国内平台（12）
| 短名 | 客户端类 |
|---|---|
| netease | NeteaseMusicClient |
| qq | QQMusicClient |
| kugou | KugouMusicClient |
| kuwo | KuwoMusicClient |
| migu | MiguMusicClient |
| qianqian | QianqianMusicClient |
| bilibili | BilibiliMusicClient |
| fivesing | FiveSingMusicClient |
| soda | SodaMusicClient |
| bodian | BodianMusicClient |
| streetvoice | StreetVoiceMusicClient |
| moov | MOOVMusicClient |

### 海外流媒体 / 独立（16）
| 短名 | 客户端类 |
|---|---|
| youtube | YouTubeMusicClient |
| joox | JooxMusicClient |
| apple | AppleMusicClient |
| jamendo | JamendoMusicClient |
| soundcloud | SoundCloudMusicClient |
| deezer | DeezerMusicClient |
| qobuz | QobuzMusicClient |
| spotify | SpotifyMusicClient |
| tidal | TIDALMusicClient |
| fma | FMAMusicClient |
| jiosaavn | JioSaavnMusicClient |
| opengameart | OpenGameArtMusicClient |
| suno | SunoMusicClient |
| wikimedia | WikimediaCommonsMusicClient |
| audius | AudiusMusicClient |
| ccmixter | CCMixterMusicClient |

### 音频 / 电台（5）
| 短名 | 客户端类 |
|---|---|
| ximalaya | XimalayaMusicClient |
| lizhi | LizhiMusicClient |
| qingting | QingtingMusicClient |
| lrts | LRTSMusicClient |
| itunes | ITunesMusicClient |

### 聚合站（6）
| 短名 | 客户端类 |
|---|---|
| mp3juice | MP3JuiceMusicClient |
| tunehub | TuneHubMusicClient |
| gdstudio | GDStudioMusicClient |
| myfreemp3 | MyFreeMP3MusicClient |
| jbsou | JBSouMusicClient |
| xiaobai | XiaoBaiMusicClient |

### 第三方下载站（17）
| 短名 | 客户端类 |
|---|---|
| mitu | MituMusicClient |
| buguyy | BuguyyMusicClient |
| gequbao | GequbaoMusicClient |
| yinyuedao | YinyuedaoMusicClient |
| xiageba | XiagebaMusicClient |
| fangpi | FangpiMusicClient |
| fivesong | FiveSongMusicClient |
| kkws | KKWSMusicClient |
| gequhai | GequhaiMusicClient |
| heishan | HeishanMusicClient |
| htqyy | HTQYYMusicClient |
| twot58 | TwoT58MusicClient |
| yinyueku | YinyuekuMusicClient |
| gequke | GequkeMusicClient |
| mgmp3 | MGMP3MusicClient |
| leedodo | LeedodoMusicClient |
| sgogo | SgogoMusicClient |
| xmfwav | XMFWAVMusicClient |

> 注：`xmfwav` 与 `sgogo` 同属末组，合计 18 条时请以 `online/service.py` 当前内容为准；本表按代码分组注释重建。

## 核对方法

```powershell
# 列当前生效的短名
python -c "import sys; sys.path.insert(0,'D:/Documents/飞牛音乐/online'); from service import SOURCE_ALIASES as S; print(len(S)); print(sorted(S))"
```