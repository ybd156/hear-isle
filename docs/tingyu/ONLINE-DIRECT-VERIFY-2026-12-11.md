# 在线播放直连（OnlineDirect）部署与真链路验收

> 历史档案：本文的 Go 行号引用指向已移除的 Go 实现，原文见 3bfb1a0（归档复算命令见 docs/README.md）。
> 本文验收 Go 实现 + Go 二进制；Rust 侧验收见 `docs/rust-e2e-acceptance.md` 与 `docs/rust-parity-matrix.md`。

- 验收对象：`HEAD=23219ea` 之上的**未提交工作树**（`tingyu/{api,model,lx,online,online_stream}.go`、`tingyu/web/js/views-settings.js`、`tingyu/online_direct_test.go`、`docs/tingyu/code-map.md`）
- 部署目标：`192.168.150.100`（Debian 12，systemd 原生部署，非 docker；系统时区 PST=UTC-8，比 HKT 慢 16 小时）
- 本地环境：`D:\Documents\飞牛音乐\tingyu`，go1.27.4 windows/amd64
- 验收时间：2026-12-11 23:19–23:45（HKT）
- 结论速览：**部署与本地复核全绿（7/7）；直连在「解析出 Go 源直链」的路径上真机生效（302）；但前端播放实际请求带 `url=` 自定义源参数，走的是服务端 200 代理，直连在用户路径上不生效 —— 与 reviewer P0-1 的结论一致，需 t3 修复后由 t4 复验。**

---

## 1. 本地复核

| 项 | 结论 | 证据 |
|---|---|---|
| `go build ./...` | PASS | exit 0，无输出 |
| `go vet ./...` | PASS | exit 0，无输出 |
| `go test ./...` | PASS | `ok  tingyu  43.919s`（sources cached），`online_direct_test.go` 4 用例在内 |
| `node tools/gates/run.mjs` | PASS | **5/5**：`check_assets` / `api_contract` / `acceptance` / `deploy_sync` / `docs_counts` 全过（code-map 计数：生产 Go 63 文件 25866 行、测试 27/9295、web 23/12969、service.py 2918、tools .mjs 37） |

## 2. 交叉编译

```
$env:GOOS='linux'; $env:GOARCH='amd64'; $env:CGO_ENABLED='0'
go build -trimpath -ldflags '-s -w' -o ..\deploy-tingyu\tingyu-linux-amd64 .
```

- size：**11227296** 字节
- sha256：**`4a4a63f3e19bafaac8c4761850e7eed2f78ab994693861bf86c1c878eb41a6fc`**
- 产物即 Dockerfile 的 COPY 源，已同步更新

## 3. 部署

| 步骤 | 结论 | 证据 |
|---|---|---|
| 旧二进制记录 | PASS | `/opt/tingyu/tingyu` sha256=`7a3ee37653a34e3e26d9e7ad5c9ff49eb9b097421896390c73d75dbbe94c7fd9`，11223200 B |
| 备份 | PASS | **`/opt/tingyu/tingyu.prev-20261211-2325`** |
| 传输校验 | PASS | scp → `/opt/tingyu/tingyu.new`，`sha256sum` 与本地一致 `4a4a63f3…` |
| 停服/替换/起服 | PASS | `systemctl stop tingyu` → `mv tingyu.new tingyu` → `systemctl start tingyu`；`/opt/tingyu/tingyu` sha256=`4a4a63f3…` |
| 服务状态 | PASS | `systemctl is-active tingyu` = active；`tingyu-online` = active |
| 52100 健康检查 | PASS | `curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:52100/healthz` → **200** |
| 52101 健康检查 | PASS | 52101 是 TLS 端口，`curl -k https://127.0.0.1:52101/healthz` → **200**（明文请求会得到 400 + `TLS handshake error … client sent an HTTP request to an HTTPS server`，属预期） |
| 启动日志 | PASS | `[boot] 听屿 v1.2.8 已启动 http://0.0.0.0:52100 （库=/music 数据=/opt/tingyu/data）`、`[boot] HTTPS 已启动 https://0.0.0.0:52101/music`；部署后无新增 error（仅历史 06:56 的 `[lxhost]` 错误与 1 条 TLS 提示） |

回滚命令（一条块）：

```bash
systemctl stop tingyu
cp -a /opt/tingyu/tingyu.prev-20261211-2325 /opt/tingyu/tingyu
systemctl start tingyu
sha256sum /opt/tingyu/tingyu   # 期望 7a3ee376…c7fd9
```

## 4. 真链路 E2E（服务器本机 127.0.0.1:52100，token 取自 `/opt/tingyu/data/library.json` 的 `tokens`，前 8 位 `1d8837d3`）

| 用例 | 结论 | 证据 |
|---|---|---|
| `preview?source=netease&id=2611250028`（`Authorization: Bearer`） | **PASS** | `302`，`Location: http://m801.music.126.net/20261211235104/…mp3`；日志 `07:26:04 [preview] netease/2611250028 直连模式：302 交给客户端拉流` |
| `preview?…&id=2662577418` | FAIL（非本次回归） | `502`，body：`{"code":502,"message":"源站返回 522 Connection Timeout with Origin Server: ；Go 源：no downloadable url: netease:2662577418 no downloadable url"}`；另一轮为 `源站返回 404 … song 2662577418 not found on netease；自定义源：脚本 非常刀 调用失败：context deadline exceeded`。**判定：不是参数错误，是该曲在服务端取链阶段就失败**（源站 521/522/404 + 自定义源超时），302 无从发生，与 P0-1 同族 |
| 历史 400 的真实来源 | 已定位 | 06:56 那批 `400` 出现在**旧二进制**上（调用点尚未换成 `a.directAllowed`），`url=` 自定义源域名 `yinyue.haitangw.net` 不在白名单 → `online.go:974 writeErr(400, "直链不可用：…")`；换新二进制后同一 id 变 502，400 消失 |

## 5. 关闭态回归

| 步骤 | 结论 | 证据 |
|---|---|---|
| `PUT /api/settings {"onlineDirect":false}` | PASS | `200`，`data.onlineDirect=false` |
| 关闭态同一 preview | PASS | `200`、`Content-Type: audio/mpeg`、body 以 `ID3` 开头（服务端代理拉流，非 302） |
| `PUT {"onlineDirect":true}` | PASS | `200` |
| 恢复后同一 preview | PASS | 回到 `302` |

## 6. probe

| 场景 | 结论 | 证据 |
|---|---|---|
| 直连开启，`items=[netease:1(带 token), netease:2(无 token)]` | PASS | `200`，两条均 `playable=true`、`definitive=true`、`reason="直连模式：由客户端拉流，不做服务端探活"` |
| 关闭态对照 | 参考 | `netease:2` → `playable=null / unknown=true / reason="未探测：点开才知道能不能播"`；`netease:1` → `playable=false / reason="ApiError: id/name 至少需要一个"` |

## 7. 前端真渲染（headless Chrome CDP `127.0.0.1:9282`，`localStorage.ty_token` + 强制 reload）

| 项 | 结论 | 证据 |
|---|---|---|
| `#setOnlineDirect` 复选框存在 | **PASS** | `#sec-sources` 内 `<input type="checkbox" id="setOnlineDirect">` |
| 在线源面板可见 | PASS | 点 `#secNav [data-setgroup="sources"]` 后 `#sec-sources` 无 `hidden`，`data-setpane=sources` |
| 初始勾选态与服务端一致 | PASS | `checked=true`，`GET /api/settings` → `data.settings.onlineDirect=true` |
| 取消勾选 → 保存 | PASS | `#setSaveSources` → Network `PUT /api/settings` **200** → 回读 `onlineDirect=false` → 重渲染仍为未勾选 |
| 恢复勾选 → 保存 | PASS | 回读 `onlineDirect=true`，重渲染为已勾选 |
| 在线搜索渲染 | PASS | 搜「鸳鸯戏」30 行，目标行 `{id:2611250028, name:鸳鸯戏, singer:DJ阿布}` |
| 播放：audio 元素与请求 | PASS | `audio.src=/api/online/preview?token=1d8837d3…&source=netease&id=2611250028&…&url=http%3A%2F%2Fyinyue.haitangw.net%2Fwy%2Fwy.php%3F…` |
| 播放：Network 出现 302 到源站 | **FAIL** | 实际得到 `200 audio/mpeg`（`Content-Length: 9273513`），无 302；服务端日志对应行为 `[preview] netease/2611250028 改用 Go 源直链` → 跨源失败 → 走代理 |
| 浏览器直接访问 preview（不带 `url=`） | PASS | 落在 `m801.music.126.net`，`200`/`206`、`Content-Length: 9273513` → 302 在浏览器端可正常跟随 |
| `audio.currentTime` 前进 | 未判定（环境限制） | headless 无用户手势，`play()` 被自动播放策略拦下：`paused=true`，曾达 `readyState=4`、`duration=231.78s`，`currentTime` 停在 0 |

## 8. 关键判断（给 t3/t4）

1. **直连在「netease Go 源解析出直链」这条路上是真生效的**：服务器 curl 与浏览器直访都拿到 302 → `m801.music.126.net`，9.27 MB 音频完整可取。
2. **但用户实际播放路径不生效**：前端把搜索结果里的自定义源 `url` 一起带给 `/api/online/preview`，命中自定义源分支后直接**服务端代理 200**，不进直连 302 分支。这与 reviewer P0-1「直连在目标场景下不生效」的结论方向一致（P0-1 指 `mk` 的 direct 校验 `dropDirect` 路径；本条是 `url=` 参数分支绕过），**待 t3 修复后由 t4 复验**。
3. `id=2662577418` 的 502 是取链阶段失败（源站 521/522/404 + 自定义源超时），与直连改动无关，属既有曲库可用性问题。

## 9. 遗留问题

| # | 问题 | 级别 | 说明 |
|---|---|---|---|
| 1 | 前端播放请求带 `url=` → 200 代理，直连不生效 | P0 | 见 §7/§8，需 t3 决定：直连下忽略 `url=` 走解析 302，或对自定义源直链同样 302 |
| 2 | 部分曲目取链失败（521/522/404、脚本超时）→ 502 | P1 | 服务端出海网络问题，非本次改动引入 |
| 3 | headless 无法验证 `currentTime` 前进 | P2 | 需 `--autoplay-policy=no-user-gesture-required` 或真实用户手势 |
| 4 | `52101` 为 TLS 端口 | 说明 | 健康检查需 `https://`，明文访问报 400 属预期 |
| 5 | 前端模块逐个加载，外网首屏约 20s | P2 | 不影响功能，影响体感 |

## 10. 探针与证据

- 探针脚本只落在系统临时目录（`%TEMP%\ty_direct_ui.mjs`、`ty_direct_br.mjs`、`ty_play.mjs`、`ty_dbg*.mjs`），验收结束已删除；服务器侧仅留 `/tmp/ty_tok.py`、`/tmp/ty_probe*.py`、`/tmp/ty_url_probe.py`。
- 截图与 `report.json` 证据目录：`%TEMP%\ty-direct-ui-*`、`%TEMP%\ty-direct-br-*`、`%TEMP%\ty-direct-play-*`。
- 未改动任何源码；`tingyu/tools/gates` 未触碰；未执行 git commit/push。

---

# 终验（t4）：t3 修复版重部署 + 双 origin 真链路复验

> 上一章（§1–§10）是 t1 对 **旧二进制**（`4a4a63f3…`）的验收记录，保留原样。
> 本章针对 **t3 修复后的工作树** 重新复核、重新部署、重新验收；结论以本章为准。

## 11. 本地复核（t3 工作树）

| 项 | 命令 | 结果 |
|---|---|---|
| 编译 | `go build ./...` | PASS（exit 0） |
| 静态检查 | `go vet ./...` | PASS（exit 0） |
| 格式 | `gofmt -l .` | PASS（无输出） |
| 单测 | `go test -count=1 ./...` | PASS（`ok tingyu 44.705s`、`ok tingyu/sources 0.414s`） |
| 门禁 | `node tools/gates/run.mjs` | PASS 5/5（code-map 计数：生产 Go 63 文件 25987 行 / 测试 27 文件 9429 行 / web 23 文件 12969 行 / service.py 2918 行 / tools .mjs 37 个） |

工作树变更（未提交，`git status` 复核）：`tingyu/{api,compat,lx,model,online,online_stream,online_warm}.go`、`tingyu/web/js/views-settings.js`、`docs/tingyu/code-map.md`，新增 `tingyu/online_direct_test.go` 与两份 docs。
`git status --short -- tingyu/tools/gates` 为空 → **门禁文件未被改动**。

## 12. 交叉编译与部署（PASS）

| 项 | 值 |
|---|---|
| 构建 | `GOOS=linux GOARCH=amd64 go build -trimpath -ldflags '-s -w' -o ..\deploy-tingyu\tingyu-linux-amd64 .` |
| size | `11227296` 字节 |
| sha256 | `ddc20be3a28396a508e223f1604bf97fcb611cbf3b225a046146f56656cbf39e` |
| 上一版（t1 部署） | sha256 `4a4a63f3e19bafaa…` |
| 备份 | `/opt/tingyu/tingyu.prev-20261211-2349` |
| 部署后校验 | `/opt/tingyu/tingyu` sha256 = `ddc20be3…`（与本地一致）；`tingyu`、`tingyu-online` 双 `active`；`h52100=200`、`h52101=200`；启动日志 `[boot] 听屿 v1.2.8 已启动 http://0.0.0.0:52100`、`HTTPS 已启动 https://0.0.0.0:52101/music`，无 error |

二进制内已确认含 t3 新增字符串（`未探测，点开才知道能不能播`、`X-Forwarded-Proto`、`Cache-Control`），即部署物确实是 t3 版本。

**回滚命令**

```bash
ssh -i ~/.ssh/id_ed25519 root@192.168.150.100 '
  systemctl stop tingyu &&
  cp -a /opt/tingyu/tingyu.prev-20261211-2349 /opt/tingyu/tingyu &&
  systemctl start tingyu &&
  sleep 2 && systemctl is-active tingyu tingyu-online &&
  curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:52100/healthz'
```

（`deploy-tingyu/tingyu-linux-amd64` 同步为新版，如需回滚 Docker 构建源也要一并还原到 t1 版本。）

## 13. 真链路 E2E（服务器本机 127.0.0.1，避开代理；token 前缀 `1d8837d3`）

| # | 请求 | 实测 | 结论 |
|---|---|---|---|
| A1 | `preview?source=netease&id=2611250028`（不带 `url=`） | `302` + `Cache-Control: no-store` + `Location: http://m801.music.126.net/…mp3` | PASS |
| B1 | `preview?…&url=http://yinyue.haitangw.net/kw/…`（带自定义源 `url=`） | `200`、`Content-Length: 0`、无 `Content-Type` | **FAIL → G2** |
| C1 | `https://:52101/api/online/preview?…`（不带 `url=`） | `302` + `no-store` + `Location: https://m701.music.126.net/…mp3` | PASS（https 升级生效） |
| D1 | `PUT /api/settings {"onlineDirect":false}` 后同一请求（不带 `url=`） | `200` + `audio/mpeg` + `Content-Length: 9273513`，body 以 `ID3` 开头 | PASS（关闭态回退代理） |
| D2 | 关闭态下带 `url=` 请求 | `400` + `{"code":400,"message":"直链不可用：域名 yinyue.haitangw.net 不在直链白名单"}` | PASS（关闭态白名单行为符合预期） |
| D3 | `PUT {"onlineDirect":true}` | `200` | PASS（已复原） |
| E1 | `POST /api/online/probe`（netease:1 带 token、netease:2 不带） | 两条 `playable=null`、`definitive=false`、`unknown=true`，`reason="直连模式：未探测，点开才知道能不能播"` | PASS（**口径变更**：t3 采纳 t2 finding E，直连下不再做服务端探活；t1 章节写的 `playable=true` 已过时） |

### 13.1 G2 定性：空 `200` 不是 t3 逻辑错误，是上游 522 + 错误处理缺口

服务器侧直连上游实测：

| 上游 | 实测 |
|---|---|
| `http://yinyue.haitangw.net/wy/wy.php?type=mp3&id=2611250028&level=standard` | `HTTP/1.1 522 Connection Timeout with Origin Server`（TencentEdgeOne）、`Content-Length: 0` |
| `http://yinyue.haitangw.net/kw/kw.php?type=mp3&id=444811574&level=lossless` | 同样 `522`、`Content-Length: 0` |

即自定义源站当前整体不可用（EdgeOne 回源超时）。服务端在「客户端给了 `url=` 但上游拿不到音频」时，把空响应**以 `200` 透传**，客户端只能看到「无音频」而无法区分是源站故障还是直连未生效。

对照：同一 handler 在**能解析出真实 CDN 直链**时完全正常 —— `preview?source=kuwo&id=444811574&url=…` 实测 `206 Partial Content`、`audio/mpeg`、`Content-Length: 3319213`、`Cache-Control: no-store`，冷启动（重启服务后首请求）与热缓存均一致。

**G2 建议（不改源码，仅记录）**：取链/代理失败时应返回 `502/504` + 业务 `code`，而不是空 `200`。

### 13.2 `/api/stream` 对在线曲目 302 到自定义源域名（G3）

| 请求 | 实测 |
|---|---|
| `GET /api/stream/on63687192abcf49`（netease 2662577418，冷启动） | 首请求 **>45s 无字节**（`curl (28)` 超时） |
| 同上，热后重试 | `10.8s` → `302` + `Location: http://yinyue.haitangw.net/wy/wy.php?type=mp3&id=2662577418&level=standard` |
| 日志 | `[preview] netease/2662577418 直连模式：302 交给客户端拉流` |
| 同一 id 走 `preview`（不带 `url=`） | `302` → `http://m701.music.126.net/…mp3`（真实 CDN，可取） |

即：`serveOnline` 把 **LX 自定义源解析结果（wy.php）** 优先 302 给了客户端，而不是真实 CDN 直链；而该域名当前 522。浏览器侧实测该 URL **`TypeError: Failed to fetch`**（fetch 跨域跟随被 CORS 拦）+ `audio` 元素 `error.code=4`。

影响面：**库内 10 首全部是在线曲目**（`id` 均以 `on` 开头、`path` 为空），所以「音乐库/收藏里点播」与 Subsonic `/rest/stream` 全部走这条 302，当前**均不可播**。属 P1，需 t5 决定「直连下是否应优先 302 真实 CDN」。

## 14. 前端真渲染（headless Chrome CDP，自建实例 `--ignore-certificate-errors --autoplay-policy=no-user-gesture-required`）

用隔离探针（页面内 `fetch` + `new Audio()`，绕开应用播放器逻辑）在 **http :52100** 与 **https :52101** 两个 origin 各跑一遍，token 前缀 `475e73e4`：

| 项 | http origin | https origin | 结论 |
|---|---|---|---|
| `preview?…&url=kw.php`（自定义源） | `206 audio/mpeg` `3319213` B，ID3 头，**耗时 37.0s** | `206 audio/mpeg` `3319213` B，**耗时 27.9s** | PASS（能拿到音频） |
| 同上 `new Audio()` 播放 | `loadedmetadata`、`duration=207.37`、`currentTime=2.89` | `loadedmetadata`、`duration=207.37`、`currentTime=2.91` | PASS（**能播**） |
| `preview?source=netease&id=2611250028`（不带 `url=`，直连 302） | 跟随到 `http://m701.music.126.net/…mp3`，`206` `9273513` B，`audio/mpeg`，1.4s | 跟随到 `https://m701…`，`206` `9273513` B，3.6s | PASS（**直连链路浏览器可播，https 下 Location 已升级为 https，无 Mixed Content**） |
| `fetch('/api/stream/on63687192abcf49')` | `TypeError: Failed to fetch`（319ms） | 同上（1.5s） | **FAIL → G3** |
| 同上 `new Audio()` | `error.code=4` | `error.code=4` | **FAIL → G3** |
| https 页面 Console | — | 无 `Mixed Content` 告警 | PASS |
| 应用内点「试听」（`#/online` 搜索「鸳鸯戏」→ 首行 kuwo 444811574） | 12–22s 内无音频（探针窗口内响应未回） | 26s 内 `currentTime=1.55`、`duration=207.4` | 说明：**首播等待 28–37s**，短窗口探针会误判为失败 |
| 设置页 `#setOnlineDirect` | 复选框存在、勾选态与服务端一致、保存后 `PUT` 生效并回读 | 同 | PASS（t1 已验 12 项，本次复核一致） |

**结论**：直连 302 在 http/https 双 origin 的浏览器里都真能播（`m701/m801` CDN，9.27 MB）；自定义源链路能播但**首播 28–37s**；`/api/stream`（库内在线曲目）当前不可播。

## 15. 关键判断

1. **直连主链路（netease 解析 → 302 真实 CDN）已真生效**：http/https 双 origin、`curl` 与浏览器、`no-store`、https Location 升级全部符合预期，是 t3 的核心目标，**达成**。
2. **G1（前端带 `url=` 绕过 302）在 t3 后仍未改前端**：前端仍把自定义源 `url` 传给 `preview`，服务端在 `url=` 分支走代理；直连模式下这条路径不产生 302。t1 已记录，t5 承接。
3. **G2（空 200）根因在上游 522 + 错误处理**：不是 t3 合成响应逻辑写错；但缺 `502/504` 语义，客户端无法区分「源站挂了」与「直连没生效」，属 P1。
4. **G3（`/api/stream` 302 到自定义源域名）**：直连下把不可用的自定义源域名交给客户端，导致库内 10 首在线曲目与 Subsonic 全部不可播，属 P1。
5. **口径变更需同步给前端/文档**：probe 直连分支返回 `unknown=true` + `playable=null`（t2 finding E 的修复），t1 章节的 `playable=true` 表述作废。

## 16. 遗留问题（t4 视角，按优先级）

| # | 问题 | 级别 | 证据 | 建议归属 |
|---|---|---|---|---|
| 1 | 前端仍带 `url=` → 直连不生效（G1） | P0 | §14 行 3、§13 B1 | t5 |
| 2 | 取链/代理失败返回空 `200`（G2） | P1 | §13.1（上游 522 → `Content-Length: 0`） | t5 |
| 3 | `/api/stream` 302 到自定义源域名，库内在线曲目不可播（G3） | P1 | §13.2、§14 | t5 |
| 4 | 自定义源首播 28–37s（LX 脚本冷解析） | P1 | §14 行 1（37.0s / 27.9s） | 性能线 |
| 5 | `preview` 冷启动偶发 >45s 超时（`/api/stream` 首请求无字节） | P1 | §13.2 | 性能线 |
| 6 | Subsonic `/rest/stream` 活体验收未做 | P2 | `library.json` 只有 `admin`（pbkdf2 + `enc`），无明文口令，无法构造 `t/s` 或 `p=` 认证 | 需产品给测试账号 |
| 7 | 自定义源域名 `yinyue.haitangw.net` 整体 522 | 外部 | §13.1 | 源站侧 |

## 17. 探针与证据（t4）

- 本机探针只落系统临时目录：`%TEMP%\ty_t4_ui.mjs`、`ty_t4_ui2.mjs`、`ty_t4_cap.mjs`、`ty_t4_iso.mjs`，验收后已删除；截图与 JSON 证据在 `%TEMP%\ty-t4*-*`。
- 服务器侧：`/tmp/ty_t4_e2e.py` 与 `curl` 临时产物（`/tmp/{b,h,p1,p2,s1,wy,kw}.*`），验收后已删除。
- 探针 token 只记录前 8 位（`1d8837d3` / `475e73e4`），未落全量。
- 未改动任何源码；`tingyu/tools/gates` 未触碰；未执行 git commit/push。
- 所有浏览器与 HTTP 验证都打 `192.168.150.100:52100` / `:52101`，未连本机 `127.0.0.1:52100`（本机无听屿监听）。
- **本机残留检查：剩余 headless chrome 0 个 / 临时 profile 目录 0 个**（自检命令 `Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | ? { $_.CommandLine -match 'headless' }`；同时清掉了遗留的 `D:\Documents\飞牛音乐\.tmp\cdp-profile` 与 `%TEMP%\ty_{t4_b.py,t4_e2e.py,t4.json}`）。
- 过程教训（下一轮照做）：**一个 Chrome 实例 + 新建标签页**跑完全部用例，不要为每个用例新起实例；本次为隔离 http/https 各起过实例（均已 `chrome.kill()`），属可优化项。
