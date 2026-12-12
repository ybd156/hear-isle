# 听屿后端代码地图

> 自动生成于 2026-12-08（合并整理后）。全部 Go 文件同属 `package main`——Go 要求同包同目录，故用文件名域前缀表达分层。
>
> **下面的数字由门禁维护，不要手改**：数字对不上时 `node tools/gates/check_docs_counts.mjs` 会红，跑 `node tools/gates/check_docs_counts.mjs --fix` 重算。
>
> **web 口径**：`tingyu/web` 下**递归**的 `*.js` / `*.css` / `*.html` 文件数与总行数（模块化后 `web/js/*.js`、`web/css/*.css` 一并计入）；**排除** `sw.js`（Service Worker，不属于应用打包体）、`node_modules` 与隐藏目录、临时探针文件（文件名以 `_` 开头或含 `.probe.` / `.tmp.`）。
>
> **模块链门禁（`tools/gates/check_assets.mjs`）**：① **入口唯一** —— `web/index.html` 里带 `src` 的 `<script>` 与 `rel="stylesheet"` 的 `<link>` 各恰好 1 个，且都带 `?v=__ASSET_V__`（分片一律由 `app.js` 的加载器与 `style.css` 的 `@import` 拉进来）；② **模块内禁止再套加载器** —— `web/js/*.js` 不得 `document.createElement('script')`、不得 `document.write`、不得 `import()` 动态加载、不得对 script 元素赋 `.src`、不得把 `/js/` 分片路径赋给任何 `.src`（加载器只允许存在于 `app.js`）；`web/js/` 不存在时该判据跳过、不报错。`audio.src = nextSrc`（换源/播放）、模板字符串内联的 `onerror="…this.src=this.dataset.raw…"`（封面回填兜底）属合法用法，不判红。门禁不解析 `const MODULES = [`、也不硬编码 css/js 文件数（计数一致性由 `check_docs_counts.mjs` 负责）。

<!-- counts:begin -->
生产 Go 65 文件 / 26967 行；测试 37 文件 / 10333 行；web 递归 *.js/*.css/*.html（不含 sw.js 与临时探针）25 文件 / 13664 行；online/service.py 2983 行；tools 下 .mjs 42 个。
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

## 前端单测（web/test）

前端不是「只有门禁查字符串」了。`web/test/harness.mjs` 用 `node:vm` 起一个上下文、喂一套 Proxy 万能 DOM 桩，按浏览器里的顺序把 `web/js/*.js` 这类「经典脚本 + IIFE」灌进去，然后直接调挂在 `window.TY` 上的函数——零 npm 依赖，不引 jsdom。

| 用例 | 覆盖 |
|---|---|
| `core_urls.test.mjs` | 媒体地址一律同源且不带 token；`coverURL`/`imgSrc`/`streamURL`/`mediaURL` 的编码与空值；`trackCoverSrc` 的「本地封面 > 源站封面 > 空」优先级；`esc`/`fmtDur` |
| `queue_prune.test.mjs` | `pruneQueue` 状态机：当前曲目存活时 qi 重算不跳歌、当前曲目被删时 qi=-1 并复位播放条、接口失败保留原队列、无变化不重写存储、空队列不打接口 |

跑法：`npm run test:web`，`build.bat` 第 3 步也会跑（红了不出包）。新增前端逻辑时优先往这两个文件里加断言；要测新模块，先 `loadInto(sandbox, 'xxx.js')` 再调 `window.TY` 上的导出。
