# 听屿原生 API 精简决策

> 历史档案：本文的 Go 行号引用指向已移除的 Go 实现，原文见 3bfb1a0（归档复算命令见 docs/README.md）。

> 依据：`api-routes.csv`（从 `tingyu/api.go` 机械提取，122 条）+ 前端 `tingyu/web/js/*.js` 全部 174 处调用点比对 + 全仓库引用检索。
> 结论：**122 → 117 条**。Rust 版只实现这 117 条。

## 一、删除：5 条纯重复别名

| 路由 | 实际 handler | 与谁重复 | 证据 |
|---|---|---|---|
| `GET /api/track/list` | `handleTracks` | `GET /api/tracks` | 全仓库仅 `api.go:275` 注册，前端零调用 |
| `GET /api/album/list` | `handleAlbums` | `GET /api/albums` | 全仓库仅 `api.go:276` 注册 |
| `GET /api/artist/list` | `handleArtists` | `GET /api/artists` | 全仓库仅 `api.go:277` 注册 |
| `GET /api/lyric/get` | `handleLyricQuery` | `GET /api/lyric/{id}` | 全仓库仅 `api.go:278` 注册 |
| `GET /api/cover/get` | `handleCoverQuery` | `GET /api/cover/{key}` | 仅 `api.go:279` + `cover_auth_test.go:32`（测试自己也该跟着删） |

判定：路径不同、handler 相同、参数语义一致，属于早期路径命名迁移后的残留。飞牛 App 走 `/music/api/v1/*`，不依赖这 5 条。

## 二、保留：有明确外部消费者

| 路由 | 理由 |
|---|---|
| `GET/DELETE /api/online/downloads` | `api.go:213` 原文注释：「保留 `/api/online/downloads` 别名，官方 App 与老前端仍在用。」虽与 `/api/downloads` 同 handler，但存在已声明在用的外部消费者，**不动**。 |
| `GET /s/{token}`、`GET /api/share/{token}`、`GET /api/share/{token}/stream/{trackId}` | 分享页是独立 HTML 入口，不走 SPA 前端 JS，grep 前端查不到属正常。 |
| `POST /api/online/cover-backfill`、`GET /api/online/cover-backfill` | 有后台 goroutine 常驻（`cover_backfill.go:93` `logPanic("cover-backfill", …)`），HTTP 只是手动触发 + 查状态。 |
| `POST /api/artists/renormalize` | 运维接口，`store.go:374` 注明用途是「改规则不必重启进程」。 |

## 三、保留：功能存在但前端未做 UI（不是死代码）

| 路由 | 现状 | 处置 |
|---|---|---|
| `POST /api/auth/logout` | 前端无登出按钮 | 保留。Rust 版**顺手补前端入口**（登出是基础能力，缺 UI 是缺陷不是冗余） |
| `PATCH /api/playlist/{id}` | 前端只做创建/删除，无改名 | 保留。Rust 版补「重命名歌单」交互 |
| `DELETE /api/playlist/{id}/tracks/{trackId}` | 前端无「从歌单移除单曲」 | 保留。Rust 版补该交互 |

这三条是「后端能力已备、前端没接」，删掉等于主动砍功能。

## 四、实现约束

1. Rust 版 `tingyu-server` 只注册上述 **117 条**，5 条别名一律不实现，也不做 301 兼容跳转（没有消费者，跳转只是噪音）。
2. 响应信封保持 `{code, message, data}`，与 `writeJSON`/`writeErr` 逐字段一致。
3. 分页统一 `{total, items}`；`size=-1` 全量返回（FNOS 层要求，原生层同步支持）。
4. `cover_auth_test.go` 里针对 `/api/cover/get` 的用例，Rust 版改写为 `/api/cover/{key}`。
