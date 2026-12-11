# 提交前清单（tingyu）

> 每次改动后端/前端后按顺序跑一遍。任一步非 0 退出即停，不要「先提交再说」。
> 最后一步是人工确认，机器替代不了。

## 0. 版本控制（2026-12-09 起生效）

仓库根是**工作区根** `D:\Documents\飞牛音乐`（不是 `tingyu\`），本机 git 在 `D:\AItool\git\cmd\git.exe`（MinGit 2.56.1，无 bash）。

```powershell
cd D:\Documents\飞牛音乐
& 'D:\AItool\git\cmd\git.exe' status --short      # 只该有你刚改的文件
& 'D:\AItool\git\cmd\git.exe' add -A
& 'D:\AItool\git\cmd\git.exe' commit -m "说明"
```

- **只进源码**：`tingyu/` Go 与 web 源码、`online/service.py`、`deploy-tingyu/`、`docs/`、`lxhost/`。
- **不进库**：`tingyu/data-real/`（含 `library.json` 口令密文与 `secret.key`）、`media-test/` 曲库夹具、`online/.venv/`、`.gocache/`、`.tmp/`、`dist/`、`*.exe`、`*.log`。判断标准：能重新生成/下载/扫描出来的都不进。
- **行尾固定 LF**：`.gitattributes` 是 `* text=auto eol=lf`，仓库配置 `core.autocrlf=false`。不要改这两处，否则 Windows 检出会把整文件判成改写。
- `deploy-tingyu/online/service.py` **是受版本控制的生成物**：`build.bat` 从 `online/service.py` 覆盖它，所以改 sidecar 后跑一次构建，提交里只会看到这一个副本同步。

## 1. 机器检查（约 40 秒）

```powershell
cd D:\Documents\飞牛音乐\tingyu
$env:GOROOT='D:\AItool\go'; $env:GOPATH='D:\AItool\go\gopath'
$env:GOCACHE='D:\AItool\go\cache'; $env:PATH="D:\AItool\go\bin;$env:PATH"

gofmt -l .                 # 必须无输出
go vet ./...               # 必须 0
go build ./...
go test -count=1 ./...     # tingyu / tingyu/sources 都要 ok
node --check web/app.js    # 语法
node tools/gates/run.mjs   # 资产版本 + API 契约 + 验收自检 + 发布副本同步 + 代码地图计数，5/5
```

改过在线搜索/列表渲染时，再补跑一条（要真起服务、真打在线源，约 15 秒）：

```powershell
# token 从 data-real/library.json 里取一个未过期的（tokens 的键就是 token，值是 {user, expiresAt}，expiresAt 是 Unix 秒）
$env:TY_TOKEN='<登录 token>'
node tools\acceptance\check_stream_paint.mjs   # 重绘次数、出数据后不擦空、翻页后域名仍在
```

改过刮削页或 `/api/scrape` 时，补跑这两条：

```powershell
$env:TY_TOKEN='<管理员 token>'                # 刮削页要管理员才装得上列表
node tools\acceptance\check_scrape_page.mjs    # 六字段勾选、列表装上、勾选计数、每行缺什么、缺失汇总、按缺失筛选、空字段 400、上次勾选沿用（8 条）
```

`check_scrape_page.mjs` 的第二条断言（`#scrList .scr-row > 0`）同时守着**「管理员标记只在设置页赋值」**那个老 bug：修之前 F5 直接进刮削页，管理员被判成普通用户，列表根本不渲染。反向验证法是把它依赖的 `web/app.js:6047` 那行 `S.admin = !!me.admin;` 注释掉再重建，会看到列表空、勾选/缺失标注几条一起红（不是单条 8/8 里的孤例）。

第四条断言（每行标出缺什么）会**自己再拉一次 `/api/tracks`** 按同一口径重算应有的标注，与 DOM 逐行比对；取不到曲目数据时它会直接判红（`比过=0`），不会因为「比不了」而假绿。

第八条断言（上次勾的字段自动回勾）会**写一次 `settings.scrapeFields`**：先 `PUT ['year','genre']`、刷新页面读勾选状态，跑完再 `PUT []` 清回默认。所以跑过这条脚本后设置页的字段选择就是「封面+专辑」，不是脚本污染数据，是默认值。

五道门禁各管什么：

| 门禁 | 抓什么 |
|---|---|
| `check_assets.mjs` | index.html 引用的文件是否都在、`?v=` 是否只有一个值且是 `__ASSET_V__` 占位符、有没有外链 |
| `check_api_contract.mjs` | 后端注册的路由与前端的调用点是否对得上（改了路由名这里会红） |
| `check_acceptance.mjs` | `tools/acceptance/*.mjs` 是否都还能被解析、断言是否还在 |
| `check_deploy_sync.mjs` | `deploy-tingyu/online/service.py` 与 `online/service.py` 是否逐字节相同、`deploy-tingyu/lxhost` 与 `lxhost` 是否双向一致 |
| `check_docs_counts.mjs` | `docs/tingyu/code-map.md` 的计数块与源码实际是否一致（漂移时跑 `--fix` 重算，别手改） |

**门禁已接进构建**：`tingyu\build.bat` 的第 1 步先把 `lxhost` 与 `online\service.py` 同步进 `deploy-tingyu\`（那是 Docker 构建上下文），第 2 步才是 `call node tools\gates\run.mjs`；红门禁直接 `BUILD FAILED` 退出 1，不会再产出 exe。注意必须带 `call`——本机 `node` 是 `node.cmd` 垫片，直接调用会把控制权交出去，脚本从此不往下走（连失败原因都不会打印）。

验证接线是否真有牙：把 `web\index.html` 临时改名后跑 `build.bat`，应看到 `4/5 通过` + `BUILD FAILED` + 退出码 1，且完全不出现 `[3/5]`（即没进编译）。发布副本那道的验证法是改 `deploy-tingyu\online\service.py` 一行再单跑 `node tools\gates\check_deploy_sync.mjs`，应红；代码地图那道的验证法是改计数块里一个数字，`node tools\gates\check_docs_counts.mjs` 应红，再 `--fix` 回绿。

前端资产版本不用手改：`index.html` 里写的是 `?v=__ASSET_V__`，`main.go` 的 `serveIndex` 出网时替换成 `appVersion-batchStamp`（构建戳由 `build.bat` 用 `-ldflags -X main.buildStamp=...` 注入）。所以**每次重建都会自动击穿缓存**，改前端只需重建，不要再去改版本字符串。

## 2. 数据安全（只在上线/迁移时做）

- `library.json` 与 **`secret.key` 必须一起备份**：库里的口令字段是用 secret.key 加密的，只拷 json 换台机器就全解不开。
- 写库现在会留 `library.json.bak`（上一版）；解析失败时自动从 `.bak` 恢复，并把坏文件另存 `library.json.broken-<时间戳>`。看到 `.broken-` 文件说明发生过一次写坏，先把它和日志留下来再排查。
- 删除曲目现在会立刻落盘，不再等「攒够 200 条改动」。
- 密码现在是 PBKDF2-HMAC-SHA256（21 万轮，随机盐）；老库里的 sha1 口令首次登录时自动升级，`compat`/`subsonic` 两条链路口令校验也走同一套。

## 3. 人工确认（机器查不出来的）

1. 首页能出歌、能播放、进度条与音量条能拖动（移动端宽度 375px 再看一遍）。
2. 文件夹页：进子目录、返回上级、面包屑与列表一致。
3. 设置页：改一项设置 → 刷新 → 值还在（历史上出现过「启动时被整体覆盖」）。
4. 删除一首歌 → 重启服务 → 它没有回来（历史上出现过「只改内存不落盘」）。
5. 用非管理员账号登录：看不到用户管理、改不了设置、加不了曲库目录。
6. 刮削页：刷新后**直接**进刮削页（别先点设置页），列表应有歌、按钮不灰；每行末尾应写清「缺年份」「缺曲风」这类缺项（齐全的写「齐全」），顶部有 `缺X n` 汇总，点一下只剩缺该项的歌；勾一首、只勾「封面」、不开覆盖 → 回执里只出现 `cover`，已有的专辑/歌手出现在 `skipped` 里。

## 4. 已知未修（提交说明里要写清楚）

- **版本号仍是两套语义**：`main.go` 的 `appVersion`（产品版本，1.2.8）与 `compat.go` 的 compat 三段常量（1.9.9，可被 `SY_COMPAT_*` 覆盖）刻意分开——前者是我们自己的版本，后者是「让官方 App 别判版本过低」的协议版本。前端资产版本已收敛成 `appVersion-batchStamp`，不再是第三套。
- **发布副本只有一份源**：`deploy-tingyu/online/service.py` 与 `deploy-tingyu/lxhost/*` 由 `build.bat` 从 `online/service.py` 与 `lxhost/` 覆盖生成，`check_deploy_sync.mjs` 守着不许手改；改 sidecar 只改 `online/service.py`。
- **`tools/acceptance` 里那批老脚本已有退出码**，但 `check_acceptance.mjs` 只做静态形状检查（有没有失败即退出的表达式），不证明断言逻辑对；它们算冒烟，不算门禁。
- 目录校验已统一到 `pathsafe.go`（`sanitizeSub` / `joinUnder` / `withinAnyRoot` / `plausibleLibraryRoot`），新代码禁止再自己拼 `filepath.Join(root, sub)`。
- 对外 HTTP 一律走 `netguard.go`（`checkPublicURL` + `guardedDial` + `redirectGuard`），新加的出站请求（图片、歌词、直链、封面）不要自己 `http.Client{...}` 裸奔。
