# 听屿后端代码地图

> 自动生成于 2026-12-08（合并整理后）。全部 Go 文件同属 `package main`——Go 要求同包同目录，故用文件名域前缀表达分层。
>
> **下面的数字由门禁维护，不要手改**：数字对不上时 `node tools/gates/check_docs_counts.mjs` 会红，跑 `node tools/gates/check_docs_counts.mjs --fix` 重算。

<!-- counts:begin -->
生产 Go 55 文件 / 20840 行；测试 16 文件 / 7420 行；web/app.js 5763 行、style.css 4109 行、index.html 184 行；online/service.py 2869 行；tools 下 .mjs 36 个。
<!-- counts:end -->

> 下表的「域 → 文件 → 行数」是 **2026-12-08 人工划分的快照**，只覆盖当时的主干文件；此后新增的 `netguard.go` `pathsafe.go` `gosafe.go` `secret.go` `password.go` `atomicfile.go` `restart.go` `assets_test.go` 等未重排域归属。要看当前真实文件与行数，以顶部计数块为准。

| 域 | 文件 | 行数 | 文件清单 |
|---|---:|---:|---|
| 在线音源 | 2 | 3149 | `online.go` `sidecar.go` |
| 洛雪/Subsonic 兼容层 | 1 | 2540 | `compat.go` |
| 洛雪进程与自定义源 | 3 | 1715 | `lx.go` `lx_proc_windows.go` `lx_proc_other.go` |
| HTTP API 层 | 1 | 1560 | `api.go` |
| 媒体元数据 | 2 | 1116 | `meta.go` `lyricfetch.go` |
| 下载/分享/导入导出 | 4 | 1103 | `share.go` `backup.go` `download_meta.go` `download_verify.go` |
| 数据层（SQLite） | 2 | 1075 | `store.go` `db_reload.go` |
| 扫描入库与后处理 | 4 | 1029 | `scan.go` `postprocess.go` `pending.go` `dedupe.go` |
| 通用与运维 | 4 | 968 | `tee.go` `logfile.go` `basepath.go` `filename_rule.go` |
| 缓存与封面 | 6 | 938 | `cover_enrich.go` `cachegc.go` `cover.go` `imageproxy.go` `cachegc_windows.go` `cachegc_other.go` |
| 进程与启动 | 6 | 704 | `main.go` `procwin_windows.go` `restart.go` `detach_windows.go` `procwin_other.go` `detach_other.go` |
| 其他 | 2 | 544 | `subsonic.go` `transcode_policy.go` |
| 用户与权限管理 | 2 | 476 | `users_admin.go` `admin_handlers.go` |
| 回收站 | 2 | 424 | `trash.go` `trash_hook.go` |
| 网络与反代 | 2 | 375 | `netinfo.go` `proxytrust.go` |
| 模型与类型 | 1 | 174 | `model.go` |
| 开机自启 | 3 | 150 | `autostart.go` `autostart_windows.go` `autostart_other.go` |
| 配置 | 1 | 84 | `settings_defaults.go` |
| 鉴权与安全 | 1 | 81 | `selfsign.go` |

## 平台分片（不可合并）

`*_windows.go` / `*_other.go` 由 build tag 强制分离：autostart、cachegc、detach、lx_proc、procwin，共 5 对 10 个文件。
