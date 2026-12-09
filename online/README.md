# musicdl HTTP sidecar（听屿 · 在线搜索/下载）

> **许可证提醒（必读）**
> 本服务在运行时通过 `pip install musicdl` 使用 [musicdl](https://github.com/CharlesPikachu/musicdl)，
> 该项目采用 **PolyForm-Noncommercial-1.0.0**：**仅限自用/学习研究，禁止商业使用，禁止再分发**
> （包括把 musicdl 源码或其打包产物随本项目一起分发）。
> 因此本目录**不包含任何 musicdl 源码副本**，只保留 sidecar 自身的 `service.py`；
> 部署时由 pip 在容器内安装。若要把本项目交付给第三方，请先确认 musicdl 的许可条款。

一个独立的 HTTP sidecar，把 musicdl 的搜索/下载能力包成 JSON 接口，供 Go 主服务（听屿）调用。
Web 层只用 Python 标准库（`http.server` + `ThreadingHTTPServer`），零第三方 Web 框架依赖。

```
online/
├── service.py        # sidecar 本体（标准库 HTTP + musicdl 调用）
├── requirements.txt  # 只有 musicdl==2.14.2
├── Dockerfile        # python:3.12-slim + 可选 ffmpeg
└── README.md
```

---

## 1. 接口契约

所有响应均为 `application/json; charset=utf-8`。

### GET /healthz

```json
{"ok": true, "musicdl": "2.14.2"}
```

`musicdl` 取的是 `musicdl.__version__`；导入失败时进程不会起来，因此正常情况不会是 `unknown`。

### GET /search?q=&sources=&limit=

| 参数 | 必填 | 说明 |
| --- | --- | --- |
| `q` | 是 | 关键词，最长 200 字符 |
| `sources` | 否 | 逗号分隔；短名/类名/大小写/分隔符都容错：`netease`、`NeteaseMusicClient`、`NETEASE`、`netease_music_client` 等价。缺省用 `SOURCES`，再缺省用内置白名单 |
| `limit` | 否 | 每源返回条数，1–50，缺省 `LIMIT_DEFAULT`(10) |

响应：

```json
{
  "items": [
    {
      "source": "netease",
      "id": "2668397359",
      "token": "0f3c…（32 位 hex，进程内一次性凭据，默认 10 分钟有效）",
      "name": "晴天 (原唱 周杰伦)",
      "singer": "RyaVocal",
      "album": "晴天",
      "duration": "00:04:30",
      "duration_s": 270,
      "ext": "mp3",
      "size": 10831725,
      "url": "http://m801.music.126.net/…/xxx.mp3?vuutv=…"
    }
  ],
  "errors": [
    {"source": "spotify", "error": "timeout after 25s"}
  ]
}
```

- **单源失败不会整体 500**：异常进 `errors[]`，其余源照常返回。
- 每个源独立 **25s watchdog**（`SEARCH_TIMEOUT`）：到点先把已完成部分返回，未完成的源记 `timeout after 25s`。
- `sources` 里无法识别的名字也会进 `errors[]`（`"unknown source"`），不中断请求。
- `url` 是 musicdl 当次解析出的直链，**会过期**；下载请优先用 `token` 或 `source+id`，让服务端重新解析。

### POST /download

请求体（两种方式二选一，`token` 优先）：

```json
{"token": "0f3c…"}
```

```json
{"source": "netease", "id": "2668397359", "name": "晴天", "singer": "RyaVocal", "album": "晴天"}
```

- `token`：`/search` 下发，服务端直接换回 musicdl 的 `SongInfo`（含已解析直链），最快。
  token 过期/未知返回 `404 {"error": "token expired or unknown, retry with source+id"}`，调用方可回退到 `source+id`。
- `source+id`：服务端按 `name`（其次 `name+singer`、`singer`）回源搜索一次，用 `id` 匹配 `SongInfo`；
  匹配不到返回 `404 {"error": "song <id> not found on <source>"}`。
- 成功：

```json
{"saved": true, "path": "/downloads/晴天 - 周杰伦 [叶惠美].mp3", "bytes": 10898897}
```

落盘规则：

- 目标目录 `DOWNLOAD_DIR`（默认 `/downloads`）。
- 文件名 `"<歌名> - <歌手> [<专辑>].<ext>"`，经 `sanitize_name()` 清洗
  `\ / : * ? " < > |` 与控制字符（`\x00-\x1f\x7f`）、折叠空白、去首尾点号、规避 Windows 保留名（CON/PRN/COM1…）、截断到 120 字符。
- **重名不覆盖**：自动加 ` (1)`、` (2)` 后缀。
- 先下到 `DOWNLOAD_DIR/.incoming/<uuid>/`，成功后再 `shutil.move` 到最终名，失败不留半截文件。
- 并发受 `MAX_CONCURRENCY` 信号量限制；单次下载整体预算 `DOWNLOAD_TIMEOUT`（默认 300s）。

### 错误码

| 状态 | 场景 |
| --- | --- |
| 400 | `q` 为空 / `limit` 非整数 / 未知 source / 请求体不是合法 JSON / `id` 与 `name` 都缺 |
| 401 | 配了 `API_TOKEN` 但 `Authorization: Bearer` 不匹配（**所有**接口都校验，含 `/healthz`） |
| 404 | 路由不存在 / token 失效 / 源上找不到该 id |
| 502 | 源解析不出直链 / musicdl 下载抛错 / 下载产物为空 |
| 503 | 下载排队超时（等信号量超过 `DOWNLOAD_TIMEOUT`） |
| 500 | 未预期异常（兜底，正常不应出现） |

---

## 2. 环境变量

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `DOWNLOAD_DIR` | `/downloads` | 下载落盘目录 |
| `SOURCES` | 空 | 默认搜索源（逗号分隔，短名/类名）。设置后覆盖白名单 |
| `DEFAULT_SOURCES` | `migu,netease,kuwo,qianqian` | 未设 `SOURCES` 时的内置白名单 |
| `ENABLE_KUGOU` | 空 | 设为 `1` 把 kugou 加回默认白名单（kugou 已知常挂，见 §6） |
| `LIMIT_DEFAULT` | `10` | `limit` 缺省值 |
| `HTTP_TIMEOUT` | `30` | 注入 musicdl 的 requests 超时（read 超时；connect 取 `min(10, HTTP_TIMEOUT)`） |
| `MAX_CONCURRENCY` | `4` | 同时进行的下载数（信号量） |
| `API_TOKEN` | 空 | 设置后要求 `Authorization: Bearer <token>` |
| `SEARCH_TIMEOUT` | `25` | 每源搜索 watchdog（秒） |
| `DOWNLOAD_TIMEOUT` | `300` | 单次下载整体预算（秒） |
| `SEARCH_WORKERS` | `8` | 搜索时并发的源数 |
| `PER_SOURCE_THREADS` | `2` | 每个源内部并发抓取线程数 |
| `SEARCH_CACHE_TTL` | `1800` | `(source,id) → SongInfo` 缓存 TTL（秒），供 `source+id` 下载复用 |
| `TOKEN_TTL` | `600` | `/search` 下发 token 的有效期（秒） |
| `WORK_DIR` | 临时目录 | musicdl 自己写 pkl/日志的目录，与 `DOWNLOAD_DIR` 隔离 |
| `LISTEN_HOST` / `PORT` | `0.0.0.0` / `53000` | 监听地址与端口 |

**超时是硬要求**：所有对源站的请求都通过 `requests_overrides={"timeout": (connect, read)}` 注入
（musicdl 的 `BaseMusicClient.get/post` 会把该 dict 直接展开给 `requests`）；HTTP 层再加
`Handler.timeout`、每源 watchdog、下载预算三层保护，不存在无限挂住的路径。

---

## 3. 本地运行

```bash
cd online
python -m venv .venv
# Windows
.venv\Scripts\python.exe -m pip install -r requirements.txt -i https://pypi.tuna.tsinghua.edu.cn/simple
# Linux/macOS
.venv/bin/pip install -r requirements.txt -i https://pypi.tuna.tsinghua.edu.cn/simple

DOWNLOAD_DIR=./downloads API_TOKEN=testtoken PORT=53000 .venv/bin/python service.py
```

Windows PowerShell：

```powershell
$env:DOWNLOAD_DIR="D:\data\downloads"; $env:API_TOKEN="testtoken"; $env:PORT="53000"
.\.venv\Scripts\python.exe service.py
```

## 4. Docker

```bash
docker build -t musicdl-sidecar ./online
docker run -d --name musicdl-sidecar -p 53000:53000 \
  -v /srv/music:/downloads \
  -e API_TOKEN=change-me \
  -e SOURCES=netease,kuwo,migu,qianqian \
  musicdl-sidecar
```

- 基础镜像 `python:3.12-slim`，`pip install -r requirements.txt`（锁定 `musicdl==2.14.2`）。
- 默认安装 ffmpeg（musicdl 处理 HLS 转封装 / 写音频标签要用）；不需要时 `--build-arg WITH_FFMPEG=0`。
- `EXPOSE 53000`。
- **注**：本机没有 docker，Dockerfile 未做构建验证，仅按 Python 3.12 + pip 安装路径编写。

---

## 5. 自测记录

环境：Windows 10 / Python 3.12.14（venv）/ musicdl 2.14.2 / 2026-12-05。
pip 走清华镜像：`pip install musicdl==2.14.2 -i https://pypi.tuna.tsinghua.edu.cn/simple`（安装成功，57 个源注册）。

启动（`API_TOKEN=testtoken`、`DOWNLOAD_DIR=./_test_downloads`、`PORT=53000`）后：

### 5.1 /healthz

```bash
curl -s -H "Authorization: Bearer testtoken" http://127.0.0.1:53000/healthz
```

```json
{"ok": true, "musicdl": "2.14.2"}
```

### 5.2 /search 五源

```bash
curl -s -H "Authorization: Bearer testtoken" \
  "http://127.0.0.1:53000/search?q=%E6%99%B4%E5%A4%A9&sources=netease,qq,kugou,kuwo,migu&limit=2"
```

真实响应（7 条，`url` 与 `token` 做了截断；token 每次搜索都会重新生成）：

```json
{
  "items": [
    {"source":"netease","id":"2668397359","token":"<32-hex>","name":"晴天 (原唱 周杰伦)","singer":"RyaVocal","album":"晴天","duration":"00:04:30","duration_s":270,"ext":"mp3","size":10831725,"url":"http://m801.music.126.net/…/39c5dfb981f46982085157a170b08ed4.mp3?vuutv=…"},
    {"source":"netease","id":"3465688742","token":"<32-hex>","name":"晴天","singer":"Lucky小爱","album":"晴天","duration":"00:04:38","duration_s":278,"ext":"mp3","size":11161644,"url":"http://m701.music.126.net/…/6af37b62cd8f756e2f7bebba39afd867.mp3?vuutv=…"},
    {"source":"kugou","id":"48C685F679FFC7CF08B8A8341CA9DB44","token":"<32-hex>","name":"晴天","singer":"蓝心羽","album":"","duration":"00:03:01","duration_s":181,"ext":"mp3","size":2829338,"url":"http://…/48C685F679FFC7CF08B8A8341CA9DB44.mp3"},
    {"source":"kuwo","id":"228908","token":"<32-hex>","name":"晴天","singer":"周杰伦","album":"叶惠美","duration":"00:04:29","duration_s":269,"ext":"flac","size":55397039,"url":"http://kw-er.kuwo.cn/…/F000000bYDlc2XxKLs.flac"},
    {"source":"kuwo","id":"80456317","token":"<32-hex>","name":"晴天 (Live)","singer":"周杰伦","album":"周杰伦地表最强世界巡回演唱会","duration":"00:04:09","duration_s":249,"ext":"flac","size":54393782,"url":"http://kw-lw.kuwo.cn/…/F000001vwcsa4g39ZD.flac"},
    {"source":"migu","id":"600902000006889366","token":"<32-hex>","name":"晴天","singer":"周杰伦","album":"叶惠美","duration":"00:04:29","duration_s":269,"ext":"mp3","size":10792962,"url":"http://…/600902000006889366.mp3"},
    {"source":"migu","id":"600913000007163534","token":"<32-hex>","name":"晴天 (Live)","singer":"周杰伦","album":"叶惠美","duration":"00:04:29","duration_s":269,"ext":"mp3","size":9994661,"url":"http://…/600913000007163534.mp3"}
  ],
  "errors": []
}
```

耗时 7.0s；本次命中 **netease / kugou / kuwo / migu 四源**，qq 当次返回 0 条（未报错）。
另一次 `sources=netease,qq,kugou,kuwo,migu&limit=3` 的请求 12 条全命中
（netease 3、qq 2、kugou 1、kuwo 3、migu 3，14.4s）。

### 5.3 /download 走 token

```bash
curl -s -X POST http://127.0.0.1:53000/download \
  -H "Authorization: Bearer testtoken" -H "Content-Type: application/json" \
  -d '{"token":"<5.2 里 migu 那条的 token>","name":"晴天","singer":"周杰伦","album":"叶惠美"}'
```

```json
{"saved": true, "path": "D:\\Documents\\飞牛音乐\\online\\_test_downloads\\晴天 - 周杰伦 [叶惠美] (2).mp3", "bytes": 10898897}
```

0.70s 完成（`(2)` 是重名序号，说明未覆盖已有文件）。

### 5.4 /download 走 source+id（token 缺失时回退）

服务重启（缓存清空）后直接 POST，服务端回源搜索并匹配 id：

```bash
curl -s -X POST http://127.0.0.1:53000/download -H "Authorization: Bearer testtoken" \
  -H "Content-Type: application/json" \
  -d '{"source":"migu","id":"600902000006889366","name":"晴天","singer":"周杰伦","album":"叶惠美"}'
```

```json
{"saved": true, "path": "D:\\Documents\\飞牛音乐\\online\\_test_downloads\\晴天 - 周杰伦 [叶惠美] (1).mp3", "bytes": 10898897}
```

6.78s（多了一次回源搜索）。错误 id 的行为：

```json
{"error": "song 999999999999999999 not found on migu"}
```

### 5.5 单源失败 / 超时不影响整体

```bash
curl -s -H "Authorization: Bearer testtoken" \
  "http://127.0.0.1:53000/search?q=%E6%99%B4%E5%A4%A9&sources=kuwo,spotify&limit=2"
```

25.0s 返回，HTTP 200：

```json
{
  "items": [
    {"source":"kuwo","id":"228908","token":"<32-hex>","name":"晴天","singer":"周杰伦","album":"叶惠美","duration":"00:04:29","duration_s":269,"ext":"flac","size":55397039,"url":"http://kw-er.kuwo.cn/…/F000000bYDlc2XxKLs.flac"},
    {"source":"kuwo","id":"80456317","token":"<32-hex>","name":"晴天 (Live)","singer":"周杰伦","album":"周杰伦地表最强世界巡回演唱会","duration":"00:04:09","duration_s":249,"ext":"flac","size":54393782,"url":"http://kw-lw.kuwo.cn/…/F000001vwcsa4g39ZD.flac"}
  ],
  "errors": [{"source": "spotify", "error": "timeout after 25s"}]
}
```

（spotify 需要登录 cookie，无 cookie 时请求会挂到 watchdog 到点；这正是"先返回已完成部分 + errors"的场景。）

未知源：

```bash
curl -s "http://127.0.0.1:53000/search?q=%E8%B5%B7%E9%A3%8E%E4%BA%86&sources=bogus" -H "Authorization: Bearer testtoken"
```

```json
{"items": [], "errors": [{"source": "bogus", "error": "unknown source"}]}
```

### 5.6 文件名清洗与重名

`name` 传 `a/b\c:d*e?f"g<h>i|j` 时落盘为：

```json
{"saved": true, "path": "…\\_test_downloads\\a_b_c_d_e_f_g_h_i_j - S.mp3", "bytes": 20227403}
```

同一首歌连续下载两次：

```json
{"saved": true, "path": "…\\起风了 - 冯沁苑(买辣椒也用券) [起风了].mp3", "bytes": 20227403}
{"saved": true, "path": "…\\起风了 - 冯沁苑(买辣椒也用券) [起风了] (1).mp3", "bytes": 20227403}
```

### 5.7 鉴权与参数校验

```
GET  /healthz                  （无 token）      -> 401 {"error": "unauthorized"}
GET  /search?q=x               （错误 token）    -> 401 {"error": "unauthorized"}
GET  /search?q=                （空 q）          -> 400 {"error": "q is required"}
GET  /search?q=test&limit=abc                    -> 400 {"error": "limit must be an integer"}
GET  /nope                                       -> 404 {"error": "no route for /nope"}
POST /download {"source":"nope"}                 -> 400 {"error": "unknown source: 'nope'"}
POST /download {"source":"kuwo"}                 -> 400 {"error": "id/name 至少需要一个"}
POST /download "not-json"                        -> 400 {"error": "invalid json body: Expecting value: line 1 column 1 (char 0)"}
POST /download {"token":"deadbeef…"}             -> 404 {"error": "token expired or unknown, retry with source+id"}
```

不设 `API_TOKEN` 时同一套接口匿名可用（已用第二个实例在 53001 端口验证过 `/healthz` 与 `/search`）。

---

## 6. 已知问题 / 取舍

1. **kugou 不稳定**：musicdl issue #118 记录 kugou 经常整段挂起。默认白名单已排除 kugou，
   需要时用 `ENABLE_KUGOU=1` 或请求里显式 `sources=kugou`。
2. **源站限流会"静默返回 0 条"**：musicdl 的 `BaseMusicClient.search` 内部对单页失败只写日志、
   不抛异常，所以某些源偶发 `items` 为空但 `errors` 也为空（实测 qq 在部分关键词/limit 下如此）。
   sidecar 无法把它区分成错误——这是 musicdl 的行为，不是本服务的吞错。
3. **qq / kugou 结果波动**：同一关键词不同 limit 可能返回 0 条或若干条（源站反爬），
   重试或换 `limit` 通常恢复。
4. **token 只在进程内有效**：sidecar 重启后旧 token 全部失效，调用方需回退到 `source+id`。
5. **Dockerfile 未构建验证**：本机无 docker，仅按标准路径编写。
6. **musicdl 的 rich 进度条**：默认把 stdout 重定向到 `/dev/null`（`MUSICDL_SILENT=0` 可关掉重定向），
   服务日志走 stderr。
