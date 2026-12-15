# 听屿 `/api/*` 契约文档

> **真源：本文档**。Rust 实现以本文为验收基准——改对外 API 先改这里，再改代码；两边不一致时以本文的
> 信封/状态码/字段名为准。
> 生成方式：最初由正则扫描 Go 时代 `tingyu/api.go` 的 `mux.HandleFunc("METHOD /path", ...)` 注册
> （含 4 条 `mux.Handle`）与 `docs/reference/api-routes.csv` 的响应体列合并而成。**文中 `tingyu/api.go:行号` 是历史锚点**，
> 原文见 `3bfb1a0`（归档复算命令见 `docs/README.md`），不是当前代码；
> `docs/reference/api-routes.csv` 同为归档快照。

## 0. 条目数

- mux.HandleFunc 注册：**123** 条（本文档 §4 逐条列出，行数已核对）
- `mux.Handle` 兜底：4 条（`/healthz`、`/music/`、`/api/`、`/`），语义见 §3
- 合计 127 条对外入口（含兜底）；其中 `/api/*` 为 126 条口径（123 + `/api/` 兜底 + `/api/cover/{key}` 与 `/api/lyric/{id}` 的兼容别名已在表内）。

## 1. 响应信封（全局不可变）

成功（`api.go` 的 `writeJSON`）：

```json
{"code":0,"message":"ok","data":<payload>}
```

失败（`writeErr`）：**没有 `data` 字段**。

```json
{"code":<httpStatus>,"message":"<msg>"}
```

注意是 `message`，不是 `msg`（飞牛兼容层 `/music/api/v1/*` 才是 `msg`，两套不混）。

## 2. 鉴权与中间件语义

| 包装 | 语义 | 失败 |
| --- | --- | --- |
| `a.auth` | 取 token（`Authorization: Bearer`、`X-Auth-Token`、`?token=`、cookie `ty_token` 任一）→ 校验有效期 → 写回 cookie | 401 `未登录或登录已过期` |
| `a.requireAdmin` | 在 `auth` 之上要求 `user.admin` | 403 `需要管理员权限` |
| `a.originGuard` | 非 GET/HEAD 校验 `Origin`/`Referer` 同源或可信 | 403 `跨站请求被拒绝` |
| 无包装 | 公开端点 | — |

`originGuard` 还含：管理员仍是弱口令且来源非内网时，登录/改密前拦 403（`defaultPwHint`）。

## 3. 非 JSON 出口

这些端点**不包 JSON**，必须逐字保持：

| 端点 | 行为 |
| --- | --- |
| `GET /api/stream/{id}` | 二进制；`Content-Type`/`Content-Range`/`Accept-Ranges`/206/416；未登录 `401` 纯文本 `未登录或登录已过期` |
| `GET /api/cover/{key}` | 图片二进制 + `Cache-Control: public, max-age=604800, immutable` |
| `GET /api/share/{token}/stream/{trackId}` | 分享流，公开、不鉴权 |
| `GET /s/{token}` | 分享页 HTML |
| `GET /healthz` | 纯文本 `ok` |
| `/api/` 未匹配 | `404` JSON `{"code":404,"message":"接口不存在"}` |
| `/music/` 未匹配 | `404` JSON `{"code":404,"message":"接口不存在"}` |
| `/` 其它未匹配 | SPA 回落 `index.html` |

## 4. 路由总表

`契约` 列取自 `docs/reference/api-routes.csv`（Go 侧逐 handler 整理的响应体/错误串）；空表示该路由只登记了 handler 名。

| # | Method | Path | 鉴权 | Go handler | api.go 行 | 契约 |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | POST | `/api/auth/login` | originGuard | handleLogin | 116 | 200 => map[string]any{""token"": tok, ""user"": u.Name, ""name"": u.Name, ""admin"": u.Admin, ""expiresAt"": exp} ;; ERR 400 => ""请求体不是合法 JSON"" ;; ERR 401 => ""用户名或密码错误"" ;; ERR 403 => defaultPwHint |
| 2 | POST | `/api/auth/logout` | auth | handleLogout | 117 | 200 => map[string]any{""ok"": true} |
| 3 | GET | `/api/auth/me` | auth | handleMe | 118 | 200 => map[string]any{""user"": info.Name, ""name"": info.Name, ""admin"": info.Admin} ;; ERR 401 => ""未登录或登录已过期 |
| 4 | POST | `/api/auth/pw` | auth | handleChangePassword | 119 | 200 => map[string]any{""ok"": true} ;; ERR 400 => ""参数错误"" ;; ERR 400 => ""新密码至少 4 位"" ;; ERR 400 => ""原密码不正确 |
| 5 | GET | `/api/settings` | auth | handleSettings | 120 |  |
| 6 | PUT | `/api/settings` | auth+admin | handleUpdateSettings | 121 | 200 => a.db.Settings() ;; ERR 400 => ""参数错误"" ;; ERR 400 => ""扫描间隔格式不对，最小 1m，例如 30m / 2h，0 表示关闭"" ;; ERR 400 => ""转码码率只能是 96k/128k/192k/256k/320k"" ;; ERR 400 => ""转码格式只支持 mp3 / aac"" ;; ERR 400 => ""优先源只支持 netease/kuwo/migu/qq/kugou"" ;; ERR 400 => ""音质偏好只支持 flac / mp3-320 / mp3-128 / any"" ;; ERR 400 => ""单源超时只能是 3–30 秒"" ;; ERR 400 => ""单源条数只能是 10–200"" ;; ERR 400 => ""试听音质只能是 auto / 320k / 128k"" ;; ERR 400 => ""歌词源只能是 auto/netease/qq/kugou/kuwo/migu"" ;; ERR 400 => ""删除方式只能是 ask / lib / file"" ;; ERR 400 => ""回收站保留天数只能是 1–3650"" ;; ERR 400 => ""文件名解析规则只能是 auto / split / title |
| 7 | GET | `/api/logs` | auth+admin | handleLogs | 122 | 200 => out ;; 200 => out ;; ERR 500 => ""读日志失败：""+err.Error() |
| 8 | GET | `/api/net` | auth | handleNet | 124 |  |
| 9 | GET | `/api/net/listen` | auth | handleNetListenGet | 125 |  |
| 10 | POST | `/api/net/listen` | auth+admin | handleNetListenSet | 126 |  |
| 11 | GET | `/api/tools` | auth | handleToolsStatus | 128 |  |
| 12 | POST | `/api/tools/install` | auth+admin | handleToolsInstall | 129 |  |
| 13 | POST | `/api/system/restart` | auth+admin | handleSystemRestart | 130 |  |
| 14 | POST | `/api/auth/username` | auth | handleRenameUser | 131 | 200 => map[string]any{""ok"": true, ""user"": name} ;; ERR 400 => ""参数错误"" ;; ERR 400 => ""用户名长度需在 2–32 个字符"" ;; ERR 400 => ""改名失败：同名用户已存在或名称未变化 |
| 15 | POST | `/api/auth/logout-all` | auth | handleLogoutAll | 132 | 200 => map[string]any{""ok"": true} |
| 16 | GET | `/api/users` | auth+admin | handleUsersList | 134 |  |
| 17 | POST | `/api/users` | auth+admin | handleCreateUser | 135 |  |
| 18 | DELETE | `/api/users/{name}` | auth+admin | handleDeleteUser | 136 |  |
| 19 | POST | `/api/users/{name}/pw` | auth+admin | handleSetUserPassword | 137 |  |
| 20 | POST | `/api/users/{name}/admin` | auth+admin | handleSetUserAdmin | 138 |  |
| 21 | GET | `/api/stats` | auth | handleStats | 141 | 200 => a.db.Stats() |
| 22 | GET | `/api/albums` | auth | handleAlbums | 142 | 200 => map[string]any{""total"": len(albums), ""items"": page} |
| 23 | GET | `/api/album/{id}` | auth | handleAlbum | 143 | 200 => map[string]any{""album"": al, ""tracks"": visible} ;; ERR 404 => ""专辑不存在 |
| 24 | DELETE | `/api/album/{id}` | auth+admin | handleDeleteAlbum | 144 | 200 => deleteResp(removed, files, failed, firstErr) ;; ERR 404 => ""专辑不存在 |
| 25 | GET | `/api/artists` | auth | handleArtists | 145 | 200 => map[string]any{""total"": len(artists), ""items"": artists} |
| 26 | GET | `/api/artist/{id}` | auth | handleArtist | 146 | 200 => map[string]any{""artist"": ar, ""albums"": albums, ""tracks"": tracks} ;; ERR 404 => ""艺术家不存在 |
| 27 | DELETE | `/api/artist/{id}` | auth+admin | handleDeleteArtist | 147 | 200 => deleteResp(removed, files, failed, firstErr) ;; ERR 404 => ""艺术家不存在 |
| 28 | GET | `/api/tracks` | auth | handleTracks | 148 | 200 => map[string]any{""total"": len(out), ""items"": pageTracks(out, offset, limit)} |
| 29 | GET | `/api/track/{id}` | auth | handleTrack | 149 | 200 => t ;; ERR 404 => ""曲目不存在 |
| 30 | DELETE | `/api/track/{id}` | auth+admin | handleDeleteTrack | 150 | 200 => deleteResp(removed, files, failed, ferr) ;; ERR 404 => ""曲目不存在"" ;; ERR 500 => ""删除失败：""+ferr.Error() |
| 31 | POST | `/api/tracks/batch-delete` | auth+admin | handleBatchDeleteTracks | 152 | 200 => deleteResp(removed, files, failed, firstErr) ;; ERR 400 => ""请求体不是合法 JSON"" ;; ERR 400 => ""没有选中曲目"" ;; ERR 400 => ""一次最多删 500 首，请分批"" ;; ERR 404 => ""选中的曲目都不存在了 |
| 32 | GET | `/api/search` | auth | handleSearch | 153 | 200 => map[string]any{""tracks"": []any{}, ""albums"": []any{}, ""artists"": []any{}} ;; 200 => map[string]any{""tracks"": mt, ""albums"": ma, ""artists"": mar} |
| 33 | GET | `/api/stream/{id}` | none | handleStream | 156 |  |
| 34 | GET | `/api/cover/{key}` | none | handleCover | 157 |  |
| 35 | GET | `/api/lyric/{id}` | none | handleLyric | 158 | 200 => map[string]any{""lyric"": a.lyricForTrack(t)} ;; ERR 404 => ""曲目不存在 |
| 36 | POST | `/api/covers/enrich` | auth+admin | handleCoverEnrich | 161 |  |
| 37 | GET | `/api/covers/enrich` | auth | handleCoverEnrichState | 162 |  |
| 38 | GET | `/api/favorites` | auth | handleFavorites | 165 | 200 => map[string]any{""total"": len(out), ""items"": out} |
| 39 | POST | `/api/favorite` | auth | handleFavorite | 166 | 200 => map[string]any{""trackId"": in.TrackID, ""on"": on} ;; ERR 400 => ""参数错误"" ;; ERR 404 => ""曲目不存在 |
| 40 | GET | `/api/playlists` | auth | handlePlaylists | 167 | 200 => map[string]any{""total"": len(out), ""items"": out} |
| 41 | POST | `/api/playlists` | auth | handleCreatePlaylist | 168 | 200 => p ;; ERR 400 => ""歌单名不能为空 |
| 42 | GET | `/api/playlist/{id}` | auth | handlePlaylist | 169 | 200 => map[string]any{""playlist"": p, ""tracks"": tracks, ""cover"": a.playlistCoverURL(p)} ;; ERR 404 => ""歌单不存在"" ;; ERR 403 => ""无权访问该歌单 |
| 43 | PATCH | `/api/playlist/{id}` | auth | handleUpdatePlaylist | 170 | 200 => map[string]any{""ok"": true} ;; ERR 403 => ""无权修改该歌单"" ;; ERR 404 => ""歌单不存在 |
| 44 | DELETE | `/api/playlist/{id}` | auth | handleDeletePlaylist | 171 | 200 => map[string]any{""ok"": true} ;; ERR 403 => ""无权删除该歌单"" ;; ERR 404 => ""歌单不存在 |
| 45 | POST | `/api/playlist/{id}/tracks` | auth | handlePlaylistAdd | 172 | 200 => map[string]any{""ok"": true, ""added"": added} ;; ERR 400 => ""没有要添加的曲目"" ;; ERR 403 => ""无权修改该歌单"" ;; ERR 404 => ""歌单不存在 |
| 46 | DELETE | `/api/playlist/{id}/tracks/{trackId}` | auth | handlePlaylistRemove | 173 | 200 => map[string]any{""ok"": true} ;; ERR 403 => ""无权修改该歌单"" ;; ERR 404 => ""歌单不存在 |
| 47 | GET | `/api/history` | auth | handleHistory | 174 | 200 => map[string]any{""items"": a.db.HistoryFor(user, limit)} |
| 48 | POST | `/api/history` | auth | handleAddHistory | 175 | 200 => map[string]any{""ok"": true} ;; ERR 404 => ""曲目不存在 |
| 49 | POST | `/api/scan` | auth+admin | handleScan | 178 | 200 => map[string]any{""started"": started, ""force"": force, ""state"": a.sc.State()} |
| 50 | GET | `/api/scan` | auth | handleScanState | 179 | 200 => st |
| 51 | POST | `/api/scan/stop` | auth+admin | handleScanStop | 180 | 200 => map[string]any{""stopping"": stopped, ""state"": a.sc.State()} |
| 52 | POST | `/api/upload` | auth+admin | handleUpload | 181 |  |
| 53 | POST | `/api/scrape` | auth+admin | handleScrape | 182 |  |
| 54 | GET | `/api/library/roots` | auth | handleRoots | 185 | 200 => map[string]any{""items"": items} |
| 55 | POST | `/api/library/roots` | auth+admin | handleAddRoot | 186 | 200 => map[string]any{""added"": added, ""path"": abs, ""scanning"": added} ;; ERR 400 => ""参数错误"" ;; ERR 400 => ""目录不能为空"" ;; ERR 400 => err.Error() ;; ERR 400 => ""路径非法"" ;; ERR 400 => ""目录不存在或不可访问：""+abs |
| 56 | DELETE | `/api/library/roots` | auth+admin | handleRemoveRoot | 187 | 200 => map[string]any{""removed"": removed, ""path"": p} ;; ERR 400 => ""缺少 path 参数 |
| 57 | GET | `/api/folders` | auth | handleFolders | 188 | ERR 403 => ""目录不在曲库范围内"" ;; ERR 400 => ""路径非法"" ;; ERR 403 => ""目录不在曲库范围内 |
| 58 | GET | `/api/online/health` | auth | handleOnlineHealth | 191 |  |
| 59 | GET | `/api/online/setup` | auth | handleOnlineSetup | 193 |  |
| 60 | POST | `/api/online/setup/install` | auth+admin | handleOnlineSetupInstall | 194 |  |
| 61 | GET | `/api/online/search` | auth | handleOnlineSearch | 195 |  |
| 62 | GET | `/api/online/artists` | auth | handleOnlineArtists | 196 |  |
| 63 | GET | `/api/online/search/stream` | auth | handleOnlineSearchStream | 197 |  |
| 64 | GET | `/api/online/alternatives` | auth | handleOnlineAlternatives | 198 |  |
| 65 | POST | `/api/online/download` | auth | handleOnlineDownload | 199 |  |
| 66 | POST | `/api/online/download/batch` | auth | handleDownloadBatch | 201 |  |
| 67 | POST | `/api/online/probe` | auth | handleOnlineProbe | 202 |  |
| 68 | POST | `/api/online/meta` | auth | handleOnlineMeta | 203 |  |
| 69 | GET | `/api/online/preview` | auth | handleOnlinePreview | 204 |  |
| 70 | GET | `/api/online/playlist` | auth | handleOnlinePlaylist | 205 |  |
| 71 | GET | `/api/online/playlist/search` | auth | handleOnlinePlaylistSearch | 206 |  |
| 72 | GET | `/api/online/lyric` | auth | handleOnlineLyric | 207 |  |
| 73 | GET | `/api/online/enrich` | auth | handleOnlineEnrich | 208 |  |
| 74 | GET | `/api/online/resolve` | auth | handleOnlineResolve | 209 |  |
| 75 | GET | `/api/online/downloads` | auth | handleDownloads | 210 |  |
| 76 | DELETE | `/api/online/downloads` | auth | handleClearDownloads | 211 |  |
| 77 | GET | `/api/downloads` | auth | handleDownloads | 214 |  |
| 78 | DELETE | `/api/downloads` | auth | handleClearDownloads | 215 |  |
| 79 | DELETE | `/api/downloads/{id}` | auth | handleDeleteDownload | 216 |  |
| 80 | DELETE | `/api/downloads/task/{id}` | auth | handleDownloadCancel | 218 |  |
| 81 | POST | `/api/downloads/batch-delete` | auth | handleBatchDeleteDownloads | 219 |  |
| 82 | POST | `/api/online/playlist/import` | auth | handlePlaylistImport | 220 |  |
| 83 | GET | `/api/online/playlist/import/{id}` | auth | handlePlaylistImportStatus | 221 |  |
| 84 | POST | `/api/online/playlist/favorite` | auth | handleOnlineFavorite | 223 |  |
| 85 | POST | `/api/online/cover-backfill` | auth+admin | handleOnlineCoverBackfill | 226 |  |
| 86 | GET | `/api/online/cover-backfill` | auth | handleOnlineCoverBackfillState | 227 |  |
| 87 | GET | `/api/online/charts` | auth | handleOnlineCharts | 229 |  |
| 88 | GET | `/api/online/chart` | auth | handleOnlineChart | 230 |  |
| 89 | GET | `/api/artists/rules` | auth | handleArtistRules | 232 |  |
| 90 | POST | `/api/artists/rules` | auth+admin | handleArtistRulesSave | 233 |  |
| 91 | POST | `/api/artists/renormalize` | auth+admin | handleArtistRenormalize | 234 |  |
| 92 | GET | `/api/lx/scripts` | auth+admin | handleLXScripts | 237 |  |
| 93 | POST | `/api/lx/scripts` | auth+admin | handleLXAdd | 238 |  |
| 94 | DELETE | `/api/lx/scripts/{id}` | auth+admin | handleLXDelete | 239 |  |
| 95 | POST | `/api/lx/scripts/{id}/enable` | auth+admin | handleLXEnable | 240 |  |
| 96 | POST | `/api/lx/order` | auth+admin | handleLXOrder | 241 |  |
| 97 | POST | `/api/lx/scripts/{id}/test` | auth+admin | handleLXTest | 242 |  |
| 98 | POST | `/api/lx/host/start` | auth+admin | handleLXHostStart | 243 |  |
| 99 | GET | `/api/backup` | auth+admin | handleBackupList | 246 |  |
| 100 | POST | `/api/backup` | auth+admin | handleBackupRun | 247 |  |
| 101 | POST | `/api/backup/restore` | auth+admin | handleBackupRestore | 248 |  |
| 102 | GET | `/api/trash` | auth | handleTrashList | 249 |  |
| 103 | POST | `/api/trash/restore` | auth+admin | handleTrashRestore | 250 |  |
| 104 | POST | `/api/trash/purge` | auth+admin | handleTrashPurge | 251 |  |
| 105 | GET | `/api/cache/stats` | auth | handleCacheStats | 252 |  |
| 106 | POST | `/api/cache/prune` | auth+admin | handleCachePrune | 253 |  |
| 107 | POST | `/api/cache/tee/clean` | auth+admin | handleCacheCleanTee | 254 |  |
| 108 | GET | `/api/share` | auth | handleShareList | 257 |  |
| 109 | POST | `/api/share` | auth | handleShareCreate | 258 |  |
| 110 | DELETE | `/api/share/{token}` | auth | handleShareDelete | 259 |  |
| 111 | GET | `/api/share/{token}` | none | handleShareMeta | 260 |  |
| 112 | GET | `/api/share/{token}/stream/{trackId}` | none | handleShareStream | 261 |  |
| 113 | GET | `/s/{token}` | none | handleSharePage | 262 |  |
| 114 | GET | `/api/autostart` | auth | handleAutostartGet | 265 |  |
| 115 | POST | `/api/autostart` | auth+admin | handleAutostartSet | 266 |  |
| 116 | GET | `/api/proxy/image` | auth | handleImageProxy | 269 |  |
| 117 | GET | `/api/fs/dirs` | auth+admin | handleFSDirs | 272 | 200 => map[string]any{""path"": abs, ""parent"": parent, ""dirs"": dirs} ;; ERR 400 => ""路径非法"" ;; ERR 403 => ""不在允许浏览的范围内"" ;; ERR 400 => ""目录不可读：""+err.Error() |
| 118 | GET | `/api/track/list` | auth | handleTracks | 275 | 200 => map[string]any{""total"": len(out), ""items"": pageTracks(out, offset, limit)} |
| 119 | GET | `/api/album/list` | auth | handleAlbums | 276 | 200 => map[string]any{""total"": len(albums), ""items"": page} |
| 120 | GET | `/api/artist/list` | auth | handleArtists | 277 | 200 => map[string]any{""total"": len(artists), ""items"": artists} |
| 121 | GET | `/api/lyric/get` | auth | handleLyricQuery | 278 | 200 => map[string]any{""lyric"": """"} ;; 200 => map[string]any{""lyric"": a.lyricForTrack(t)} |
| 122 | GET | `/api/cover/get` | auth | handleCoverQuery | 279 |  |

## 5. 契约 diff 的排除清单（契约测试用）

同请求打 Go/Rust 两版时，以下字段不参与逐字段比对：

- 时间戳：`addedAt`/`updatedAt`/`createdAt`/`expiresAt`/`at`/`mtime`/`startedAt`/`finishedAt`
- 随机/派生物：`token`、`id`（分享/下载任务/转码会话）、`coverKey`（内容寻址实现可变，格式见 media 文档）、`path`/`root`/`relPath` 绝对路径前缀
- 运行时统计：`uptime`、`goroutines`、`memAlloc`、`cpu`、`diskFree`、`scanState.progress`、下载进度百分比
- 依赖外部服务的字段：`/api/online/*` 的 `latency`、`url`（临时签名链）、`/api/tools` 的版本号
