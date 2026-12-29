# 听屿 Web（Rust 重写版）全站巡检

> **历史说明**：本文记录的 `tingyu.exe`、Windows 临时目录与 PowerShell 清理命令属于 2026-12 的 Windows 实测快照；现行浏览器探针为 `node tools/verify/ui_favorite_probe.mjs`，通过 `python3 tools/verify/run-e2e.py --ui-probe` 调用。

> 巡检对象：`rust/crates/tingyu-web`（Leptos 0.7 CSR + trunk）构建出的 `dist/`，由 `tingyu-server` 的 `-web` 直接托管。
> 巡检时间：2026-12-14。巡检人：web（AgentTeams 成员）。
> 结论先说：**19 个页面全部能渲染**；发现 **3 个「功能点直接不可用」级缺陷（登录、收藏、加歌单）**，均已定位到具体文件与行，且都已按「1~2 行笔误」范围修掉并复验；另有 6 条只报未改的建议。

## 1. 环境与方法

| 项 | 值 |
|---|---|
| 服务端 | 现场构建（独立 target）：`CARGO_TARGET_DIR=%TEMP%\t41\target cargo build -p tingyu-server --offline` → `Finished dev profile in 58.87s` |
| 启动命令 | `tingyu.exe -data %TEMP%\t41\data -addr 127.0.0.1:61987 -music %TEMP%\t41\music -web <repo>/rust/crates/tingyu-web/dist` |
| 数据 | 2 首同源 mp3（`01 - 稻香(治愈版).mp3`、`02 - 晴天 测试曲.mp3`，**标签为空**）、1 个歌单「巡检歌单」(2 首)、1 个分享链接 |
| 浏览器 | 系统 Chrome 158（`--headless=new --remote-debugging-port=9341`），Node + CDP 真点击/真输入（`Input.dispatchMouseEvent` / `Input.insertText`），并强制 `Network.setCacheDisabled` |
| 每页采集 | `location.hash`、`<h1>` 文本、`.ty-main` 文本长度、表格行数、`img` 完整率、`dialog[open]`、运行时异常、`console.error/warning`、所有 `/api/*` 的 4xx/5xx、全页截图 |

踩坑记录（供后续复用）：

1. `bcdp_*` 托管浏览器在本机起不来 —— `local-launch-exited: chrome exited before opening the debugging port (pid 24352/36936/22392)`，`bcdp_doctor` 同时显示 `browser.json port=57046 pid=24176 alive=false`、57046 无监听、无 `Singleton*` 锁、无 `--class=ego-lite` 进程（过期元数据）。改用自建 Chrome + CDP 走完全程。
2. 登录页 DOM 里 `input[type=search]`（顶栏搜索）排在用户名输入框之前，用 `input:not([type=password])` 会把账号打进搜索框 —— 选择器要写 `.ty-login-form input[type=text]`。
3. 前端是机构化 SPA + `Network` 缓存，改完 `trunk build` 后必须 `setCacheDisabled`，否则验证的还是旧 wasm。

## 2. 页面清单

图例：✅ 通过 ｜ ⚠️ 可用但有瑕疵 ｜ ❌ 功能点不可用。截图文件名对应 `%TEMP%\t41\shots\`。

| # | 路由 | 页面 | 状态 | 依据 |
|---|---|---|---|---|
| 1 | `#/login` | 登录 | ✅（修复后） | `01-login.png`；修前见 §3.1 |
| 2 | `#/home` | 首页 | ⚠️ | `20-home.png`；空态「还没有收藏，点曲目右侧的心形收藏」，2 条 Leptos 警告 |
| 3 | `#/albums` | 专辑 | ✅ | `03-albums.png`、`05-albums-sort-name.png` |
| 4 | `#/albums?sort=recent` | 最近添加 | ✅ | `04-albums-recent.png`，标题「最近添加」 |
| 5 | `#/artists` | 艺术家 | ✅ | `06-artists.png` |
| 6 | `#/genres` | 风格 | ✅ | `07-genres.png` |
| 7 | `#/tracks` | 曲目 | ✅ | `08-tracks.png`，2 行，行内播放按钮可用 |
| 8 | `#/favorites` | 收藏 | ✅（修复后） | `47-favorites.png`，修前见 §3.2 |
| 9 | `#/history` | 最近播放 | ✅ | `10-history.png` |
| 10 | `#/folders` | 文件夹 | ✅ | `11-folders.png` |
| 11 | `#/album/:id` | 专辑详情 | ✅ | `12-album-detail.png`（未知专辑，3 行） |
| 12 | `#/artist/:id` | 艺术家详情 | ✅ | `13-artist-detail.png` |
| 13 | `#/playlist/:id` | 歌单详情 | ✅ | `44-playlist.png`，「巡检歌单 / 2 首」，播放/重命名/删除/添加收藏齐全 |
| 14 | `#/search/:q` | 搜索结果 | ✅ | `42-search.png`，搜「稻香」→ 1 条 |
| 15 | `#/scrape` | 刮削 | ⚠️ | `22-scrape.png`，未选专辑时页面几乎空白，没有引导文案 |
| 16 | `#/online` | 在线 | ✅ | `43-online-search.png`，搜「周杰伦」→ **4 条真实结果**（酷我/多源聚合） |
| 17 | `#/downloads` | 下载 | ✅ | `23-downloads.png`，空态「没有进行中的任务」 |
| 18 | `#/logs` | 日志 | ⚠️ | `24-logs.png`；`GET /api/logs?tail=500&` → 400「日志文件未配置」 |
| 19 | `#/settings/{general,playback,appearance,sources,users,network,storage,about}` | 设置 8 个 tab | ✅ | `25-set-general.png` … `32-set-about.png`，均无 4xx/异常 |
| 20 | `/s/:token`（服务端直出 HTML） | 分享页 | ✅ | `45-share.png`：「分享歌单 / 共 2 首 / 晴天 测试曲 — / 稻香(治愈版) —」 |
| 21 | 顶栏主题切换 | 交互 | ✅ | `46-theme.png`，`<html data-theme>` 由 light → `dark` |

## 3. 缺陷（按「影响面 × 严重度」排序）

### 3.1 ❌ 登录按钮点了没反应（已修）

- **现象**：用户名/密码都填对，点「登录」页面毫无变化，没有任何错误提示，`localStorage.ty_token` 一直为空，随后所有页面都停在登录卡。
- **复现**：打开 `#/login` → 填 admin/admin → 点「登录」。
- **证据**（CDP 网络日志）：请求体是**双重编码的 JSON 字符串**，且字段名不是服务端要的：

  ```
  POST /api/auth/login  body = "{\"user\":\"admin\",\"password\":\"admin\"}"   → 400
  ```
  ```
  $ curl -d '{"user":"admin","password":"admin"}'        → {"code":401,"message":"用户名或密码错误"}
  $ curl -d '{"username":"admin","pw":"admin"}'          → {"code":0,"data":{"token":"...","user":"admin"}}
  ```
- **两处根因**（都在前端）：
  1. `src/logic/account.rs:24` 用了 `{"user":…,"password":…}`，服务端 `LoginBody`（`tingyu-server/src/api/auth_api.rs:29-33`）只认 `username` / `pw`；
  2. 同一行把已序列化好的字符串交给 `api::post`（`src/api.rs:119`，内部 `body_json()` 再序列化一次）→ 实际发出的是**字符串再包一层**，即 `"{\"user\":\"admin\"}"`。
     `src/api.rs:927` 的 `login()` 也有同样的字段名问题（该函数当前无调用方，一并改正）。
- **修复**：
  - `src/api.rs:927`：`{"user","password"}` → `{"username","pw"}`
  - `src/logic/account.rs:24`：字段名同上；`:25` 由 `api::post` 改为 `api::post_json`（把已序列化字符串直接当 body，与 `state.rs:215`、`dialog.rs:41` 的既有写法一致）
- **复验**：修后 UI 登录 → `POST /api/auth/login` 200，`/api/history`、`/api/favorites` 均 200，`.ty-login` 消失并跳 `#/home`。

### 3.2 ❌ 收藏按钮报「缺少 trackGUID」（已修）

- **现象**：曲目行点心形 → toast「缺少 trackGUID」，收藏不生效。
- **复现**：`#/tracks` → 第一行心形按钮。
- **证据**：`POST /api/favorite` 请求体 `{"trackId":"33ed…","on":true}`；服务端 `tingyu-server/src/api/collections_api.rs:18-19` 的字段是 `track_id`（只给了 `trackGUID` 别名），`body` 解析后为空 → `:51` 直接 `400 缺少 trackGUID`。
- **修复**：`src/state.rs:214` `{"trackId": …}` → `{"track_id": …}`；`src/api.rs:978` 同改。
- **复验**：修后点收藏无 toast，`GET /api/favorites` 返回 1 条，`#/favorites` 显示「晴天 测试曲」（`47-favorites.png`）。

### 3.3 ❌ 加入歌单 / 新建歌单并加入 传不进曲目（已修）

- **现象**：曲目「加入歌单」看似成功但歌单里没有增加；「新建歌单并加入」建出来的歌单是空的。
- **证据**：前端发 `{"trackIds":[…]}` / `{"name":…,"trackIds":[…]}`；服务端 `TracksBody`（`collections_api.rs:171`）与 `PlaylistBody`（`:72`）字段名为 `track_ids`，别名只有 `ids` / `trackGUIDs` → 数组被解析成空。
- **修复**：`src/components/dialog.rs:37`、`:150` 改为 `track_ids`。
- **复验**：`POST /api/playlist/:id/tracks` 200，歌单页行数由 0 → 2（`44-playlist.png`）。

### 3.4 ⚠️ 日志页请求参数名不一致（已修，但仍报 400）

- `src/api.rs:1143` 用 `?tail=N`，服务端 `library_api.rs:482` 读的是 `lines` → 参数永远被忽略（服务端 fallback `lines=200`）。已改为 `lines=`。
- 但本实例没配置日志文件，`/api/logs` 无论如何都 `400 {"message":"日志文件未配置"}`，页面只显示空态、不解释原因。**建议**：日志页把该 400 的 `message` 显示成一行提示（改 `views/logs.rs` 的空态分支），本次未改。

### 3.5 ⚠️ 空封面渲染成「破图」（只报未改）

- 所有列表卡片/详情页在 `cover` 为空时会渲染 `<img src="">`（`components/cards.rs:36/91/120/148` 等，`img_src("")` 返回空串），浏览器显示破图标；`#/tracks`、详情页因此出现 1~4 个破图。
- **建议**：`cover` 为空时不渲染 `<img>`，改渲染占位块（或 `onerror` 隐藏）。涉及 `components/cards.rs`、`views/album.rs:75`、`views/artist.rs:75`。

### 3.6 ⚠️ 刮削页空态缺引导（只报未改）

- `#/scrape` 未选专辑时只有标题 + 字段勾选，正文几乎空白（`text=100`）。建议加「先在专辑/曲目页选择条目，或在此选择专辑」空态文案（`views/scrape.rs`）。

### 3.7 ⚠️ Leptos 反应式警告（只报未改）

- 每次冷启动固定 2 条：`state.rs:150:28 … RwSignal<Vec<Track>> outside a reactive tracking context`、`state.rs:151:29 … RwSignal<i32>`。属于写法问题（在 `Effect` 外读信号），不影响功能，但会持续污染控制台。

### 3.8 ⚠️ 标签为空的曲目在 UI 上表现为「—」

- 种子 mp3 无 ID3，`album=""`/`artist=""` → 详情页艺术家行显示「—」，分享页「晴天 测试曲 —」。属数据问题，不是前端缺陷；但可考虑把空字段渲染为「未知艺术家/未知专辑」保持一致。

## 4. 本次改动的代码（全部为「字段名/参数名」级笔误，未动结构）

```
src/api.rs                 927  {"user","password"} → {"username","pw"}
src/api.rs                 978  {"trackId"} → {"track_id"}
src/api.rs                1143  /api/logs?tail= → /api/logs?lines=
src/logic/account.rs        24  {"user","password"} → {"username","pw"}
src/logic/account.rs        25  api::post → api::post_json（避免二次序列化）
src/state.rs               214  {"trackId"} → {"track_id"}
src/components/dialog.rs    37  {"trackIds"} → {"track_ids"}
src/components/dialog.rs   150  {"trackIds"} → {"track_ids"}
```

构建与产物（`cargo`/`trunk` 均为 `--offline`）：

```
$ cargo check -p tingyu-web --offline
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 2.36s      # errors: 0

$ trunk build
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 8.81s
    2026-12-14T11:38:55.907419Z  INFO success

dist/index.html          14,053 B
dist/tingyu-web_bg.wasm  79,899,347 B
dist/tingyu-web.js           53,055 B
```

> `dist/` 是构建产物，按 `.gitignore:12` 不入库，本次未 `git add -f`。

## 5. 截图清单（`%TEMP%\t41\shots\`）

`01-login.png`、`03-albums.png`、`04-albums-recent.png`、`05-albums-sort-name.png`、`06-artists.png`、`07-genres.png`、`08-tracks.png`、`09-favorites.png`、`10-history.png`、`11-folders.png`、`12-album-detail.png`、`13-artist-detail.png`、`14-playlist-detail.png`、`15-search-page.png`、`16-search-header.png`、`20-home.png`、`21-online.png`、`22-scrape.png`、`23-downloads.png`、`24-logs.png`、`25-set-general.png`、`26-set-playback.png`、`27-set-appearance.png`、`28-set-sources.png`、`29-set-users.png`、`30-set-network.png`、`31-set-storage.png`、`32-set-about.png`、`40-play.png`、`41-fav.png`、`42-search.png`、`43-online-search.png`、`44-playlist.png`、`45-share.png`、`46-theme.png`、`47-favorites.png`

结构化证据：`%TEMP%\t41\walk1.json`（登录 + 16 页）、`walk2.json`（设置/在线/刮削/下载/日志 13 页）、`walk3.json`（播放/收藏/搜索/在线/歌单/分享/主题）。

## 6. 结论

- 渲染层面：**19 个页面 + 分享页全部可用**，无白屏、无 5xx、无 JS 异常。
- 功能层面：登录、收藏、加歌单三个「主链路」缺陷都是**前端 JSON 字段名与序列化方式**错，已修并复验；其余 6 条为体验/文案/警告类，建议后续单独立项。
- 遗留风险：`/api/scrape` 与前端 `scrape()`（`api.rs:1553`，发 `{ids,fields,overwrite,dryRun}`）疑似不是同一契约（服务端该路由是「歌单链接解析」），本次未验证，建议 captain 另派一人核对。

## 7. 接口契约复核（t48，2026-12-14）

范围：`api::post/post_json/put` 全部调用点 × 服务端 `Deserialize` 结构体，逐一比对字段名与序列化方式。

**结论一：双重编码已清零。** `api.rs:119` 的 `post<B: Serialize>` 走 `body_json(b)`，`api.rs:156` 的 `post_json(&str)` 直传字符串；所有调用点传 `&json!({..})` 或 `&Value`，没有「把 JSON 再序列化成字符串」的路径。

**结论二：8 处字段名错配（snake_case 服务端 vs camelCase 前端），只改前端（服务端已按 Go 契约定稿）：**

| 前端函数（行号） | 旧字段 → 新字段 | 服务端真值 | 是否在跑 |
|---|---|---|---|
| `add_history` 972 | `trackId` → `track_id` | `collections_api.rs:225 HistoryBody` | 死代码 |
| `create_playlist` 992 | `trackIds` → `track_ids` | `:67 PlaylistBody`（注：`trackGUIDs`/`ids` 有别名，`trackIds` 没有） | **是**（`logic/playlists.rs:18`） |
| `playlist_add` 1012 | `{trackId}` → `{track_ids:[id]}` | `:170 TracksBody` | **是**（`logic/playlists.rs:76`） |
| `delete_tracks` 1111 | `{ids}` → `{track_ids}` | `library_api.rs:551 BatchBody`（无别名） | **是**（`logic/library.rs:115,121`） |
| `cache_prune` 1209 | `maxMB/minAgeMin` → `max_mb/min_age_min` | `system_api.rs:677` | 设置页未接 |
| `cache_tee_clean` 1215 | `olderMin` → `older_min` | `:716` | 设置页未接 |
| `create_user` 1225 | `password` → `pw` | `auth_api.rs:50 UserBody` | 设置页未接 |
| `set_user_pw` 1233 | `password` → `pw` | `:36 PwBody` | 设置页未接 |

未改、只记入报告的三处语义级差异：`share_create` 发的 `{kind,id,ttlHours}` 与服务端 `ShareBody{track_ids,playlist_id,ttl_days}` 结构不同（无调用方）；`playlist_add_online` 发 `{track:{…}}` 而服务端要 `source/id/name(…)` 平铺（无调用方）；`trash_restore` 的 `{id}` vs `TrashRestoreBody{paths,path,all}`（无调用方）。

**结论三：`/api/scrape` 不是「歌单解析」，本次已实测。** `POST /api/scrape {"ids":[],"fields":["cover"],"dryRun":true}` → **400 `没有选中曲目`**（空列表不当全库）；传真实 id → `code 0`：

```json
{"changed":0,"dryRun":true,"fields":["cover"],
 "items":[{"applied":["cover"],"artist":"","candidate":"unknown","changed":0,"error":"",
           "errors":[],"id":"…","name":"…","skipped":[],"title":"…"}],
 "results":[…],"stopped":false,"total":2,"touched":0}
```

与前端 `ScrapeResp{items,changed,dry_run(rename dryRun),rest}` 及 `views/scrape.rs` 读取的 `title|name / changed / error / applied / skipped / candidate` 完全一致。因此 `views/scrape.rs` 的旧文案「留空 = 全库」是错的，已改为必填粘贴 ID。

**结论四：4 条 UI 缺陷已修。** 空封面落到 `data:` 灰底占位（`util.rs` 的 `COVER_PLACEHOLDER`，三处空值统一替换）；`#/scrape` 增加「还没指定范围」初始空态；`state.rs::current()` 改 `get_untracked()` 并在 `player_bar.rs:11`、`tracklist.rs:88` 显式建依赖（浏览器 console 的 `reactive_graph` 警告归零）；`#/settings/sources` 在无宿主后端/路径时不再渲染两条「—」。

**复跑证据（Chrome 158 headless + CDP，脚本 `%TEMP%\t48\*.mjs`，截图 `%TEMP%\t48\shots\04..06`）：** 登录 HTTP 200（`code 0`、token 下发）→ 注入 token 后 `#/tracks` 渲染 2 行 → `POST /api/playlists` 200、`POST /api/playlist/<id>/tracks` 200 `added:1` → `POST /api/favorite` 200 且 `GET /api/favorites` count=1；console `reactiveWarnings` 与 `consoleErrors` 均为空。

**遗留疑点（如实记录）**：headless 下点击 `#/login` 表单提交按钮，`submit` 事件触发（`__submits=1`）、页面未重载（`__alive` 存活）、Network 无 `/api/` 请求、无 toast、无异常。t41 用同样手法完成过 UI 登录，故暂判为「headless 合成输入的触发异常」；三条主链路的写接口均以「同一 token + 前端实际 body」在页面内 `fetch` 验证为 200。

## 8. 登录「点提交没反应」定位 + 三条写链路（t53，2026-12-14）

**结论一（优先）：不是产品缺陷，是 headless/CDP 合成输入没落进 input。**

- 成功样本（有头 Chrome，先 `focus()` 再 `Input.insertText`）→ `POST /api/auth/login`，body `{"pw":"admin","username":"admin"}` → **200** → token 落 `localStorage.ty_token` → 路由跳 `#/home`。证据 `%TEMP%\t53\login7.json`，截图 `%TEMP%\t53\shots\51-filled.png`、`52-after-submit.png`。
- 对照：输入为空时点提交，Leptos 守卫分支命中（`.ty-err` 文案「请输入用户名和密码」；该节点带 `class:hidden`，`innerText` 读不到，要读 `textContent`），**不发请求** —— 与 t48「submit 触发、无请求」的观测完全吻合，t48 的结论据此修正。
- 手法更正：`Input.dispatchKeyEvent{type:'char'}` / 未 `focus()` 的 `insertText` 都不会写进 input（`typed:["",""]`）；可用「`Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set` + 派发 `input` 事件」或「显式 focus + `insertText`」。注意 CDP `insertText` 是**光标处插入**，重复调用会累加（`admin`→`adminadmin`），这也是中途几次 401 的原因。

**结论二：登录接口本身要 4.2 秒。** curl 三次 4355 / 4200 / 4259 ms，同机 `/api/tracks`、`/api/favorites` 只有 1–3 ms。根因：`tingyu-core/src/infra/password.rs:15` `PBKDF2_ITERATIONS = 210_000` + 纯 Rust PBKDF2，在 **debug 构建**下极慢（release 应降到百毫秒级）。另 `tingyu-server/src/api/auth_api.rs:95` 的 `password::verify` 在 async handler 里**同步**执行，会占住 tokio worker 4 秒，建议 `spawn_blocking` 包一层（不属前端范围，转 t34）。

**结论三：查询串拼接丢 `?`，已修 3 处。** `format!("/api/albums{query}")` + `query="sort=recent&limit=12"` 会得到 `/api/albumssort=recent&limit=12`，首页「最近添加」因此一直 404（正文报「接口不存在」）。修法：`api.rs` 新增 `with_query()` 统一规范化（空→空；缺 `?` 自动补；空格当 `&`），并把 `logic/library.rs:87`、`views/home.rs:36`、`views/library.rs:49` 三处调用点改成规范写法。审计：全仓 `/api/` 带参常量 44 处逐条核对，只有这 3 处（含 1 处空格拼参）有问题，其余 `?` 位置正确。

**结论四：三条写链路实测（有头窗口 + 真实鼠标点击）。**

| 链路 | 操作路径 | 发出的请求 | 结果 |
| --- | --- | --- | --- |
| 收藏（加） | 曲目行「收藏」图标 | `POST /api/favorite {"on":true,"track_id":"ac685cada20e7dc2"}` | `GET /api/favorites` 0→1；`#/favorites` 渲染 1 行「稻香(治愈版) · MP3 · 2:00」 |
| 新建歌单并加入 | 行「加入歌单」→ 选择器「新建歌单并加入」→ 填名「T53 测试歌单」→ 创建 | `POST /api/playlists {"name":"T53 测试歌单","track_ids":["33edc81df55aa5fb"]}` | 200；`GET /api/playlists` 出现该歌单（曲目数 0 —— 该曲目随后被删除链路移出库） |
| 删除曲目 | 行内垃圾桶 → 确认框「删除曲目/确定删除《…》？」→ 删除 | `DELETE /api/track/33edc81df55aa5fb?mode=trash` | 行数 2→1 |

**结论五（新疑点，如实记录）：真实鼠标点击「收藏」图标偶发不触发。** `elementFromPoint` 已命中按钮内 `<svg>`（`hitInside:true`）却无任何 POST；同一节点改用 `el.click()` 立即发请求成功。4 次尝试 2 次成功，失败均发生在页面刚加载、封面图仍在载入（行正在重渲染）时。怀疑**行重渲染使 mousedown/mouseup 落在不同节点，click 未派发**——少见但真实的 UX 竞态，未改代码，留待评估。

---

## 9. 「收藏偶发不触发」复核：不是产品缺陷，是诊断探针自伤（t65，2026-12-14）

**结论六：结论五已推翻。** 同一条链路（`views/tracks` → 行内收藏图标）在**去掉所有探针**后，用 CDP 真鼠标事件（`mouseMoved → mousePressed → +40ms → mouseReleased`）交替点击 **20/20 全部成功**：

| 轮次 | profile | 点击 | `POST /api/favorite` | `aria-pressed` | 控制台 panic |
| --- | --- | --- | --- | --- | --- |
| 1 | 复用（封面已缓存）`%TEMP%\t65\chromeB` | 20 | 20（每次恰好 1 条，`on` 交替 true/false） | 每次翻转 | 0 |
| 2 | 全新（封面未缓存）`%TEMP%\t65\chromeC` | 20 | 20（同上） | 每次翻转 | 0 |

（两轮各 1 条点击前的 `GET /api/favorites` 是页面自身加载时发的，不是点击产生。）

**真正的原因：探针本身把点击路径打 trap 了。** 排查期为了定位「点了没反应」，在 `components/tracklist.rs` 的收藏按钮上加了 3 个处理器（`on:mousedown` / `on:mouseup` / `on:click`）并调用 `util::ev_probe()`（内部 `element.tag_name()` / `element.get_attribute("class")` / `closest("[data-row-id]")`）与 `util::dbglog()`。结果是**每次点击都稳定刷出**：

```
panicked at D:\AItool\rust\cargo\registry\...\wasm-bindgen-0.2.130\src\rt\mod.rs:843:5:
assertion failed: old_size > 0
RuntimeError: unreachable  ← __rust_abort ← __rust_start_panic ← panic_fmt ← __wbindgen_realloc
```

`__wbindgen_realloc` 是 JS→wasm **字符串回传**的唯一通道（`passStringToWasm0`），debug 构建的 `debug_assert!(old_size > 0)` 一旦被以 `old_size = 0` 调用即 trap，wasm 实例当场中断 —— handler 被打断，**既不写日志、也不发请求、更不改 `aria-pressed`**，外部表现和「按钮没接上事件」完全一致。这解释了 t53 的「4 次坏 2 次」：坏的那几次都发生在探针还挂着的会话里。对照实验：同一个按钮、同一套 CDP 输入，点「播放」和侧栏路由链接全程 0 panic，说明不是 Leptos 派发整体失效。

**处置**：`util.rs` 的 `dbglog` / `ev_probe` 已删除，只留一段警示注释；`tracklist.rs` 的收藏按钮恢复成 `on:click=move |_| s.toggle_fav(&id)`（`<tr>` 上的静态 `data-row-id` 保留，作为可观测钩子，不参与逻辑）。`trunk build` 产物：`tingyu-web_bg.wasm` 84,529,296 B / `tingyu-web.js` 55,116 B / `index.html` 14,053 B；`cargo check -p tingyu-web --offline` 0 error（仅 `lyrics.rs:23 field source never read`、`views/library.rs:16 fn load never used` 两条既有 warning）。

### 9.1 固化为两条检查项（回归时必跑）

1. **事件处理器必须保持纯净（无 DOM 字符串读取探针）。**
   `grep -rn "on:click\|on:mousedown\|on:mouseup\|on:pointerdown" src/` 命中的闭包体内，不得出现 `get_attribute(` / `tag_name(` / `closest(` / `class_name(` / `console::log`。要观测点击，用 CDP 侧手段：`Network.requestWillBeSent`、`DOM.getEventListeners`、`Page.captureScreenshot`、或给元素加**静态** `data-*` 属性后在页面里只读一次。
   判据：点击任意交互控件后控制台不得出现 `assertion failed: old_size > 0` / `RuntimeError: unreachable`。

   2. **收藏链路 20 连击回归（真鼠标、交替态）。**
   脚本：`%TEMP%\t65\base.mjs`（复用 profile）/ `%TEMP%\t65\fresh.mjs`（全新 profile，验证封面未缓存场景），服务端需在 `127.0.0.1:62231` 并指向最新 `dist`。
   判据（三条全中才算过）：①`POST /api/favorite` 条数 == 点击次数（20）；②每次点击后 `aria-pressed` 都翻转；③20 次点击期间无 `old_size > 0` panic。

### 9.2 CDP 验收的进程与磁盘卫生（2026-12-14 定规，后续所有 UI 验收照此执行）

上一轮验收累积了 **202 个 chrome 测试进程 + 4 个临时 profile 目录**（t41/t50/t53/t65），成因是「每轮自建 Chrome + 独立 `--user-data-dir`，从不回收」——每个 Chrome 实例会带约 8 个子进程（renderer/GPU/utility/zygote），每个 profile 另占几十 MB。三条硬规矩：

1. **必须 try/finally 收尾**：脚本主体包 `try { … } finally { await Browser.close(); process.kill(pid) }`；`Browser.close()` 关不掉 Orphaned child 时补 `taskkill /PID <pid> /T /F`（`/T` 连子进程）。
2. **profile 一次性**：目录用 `%TEMP%\tNN-<随机>`，结束时递归删；**不要跨轮复用同名目录**——复用会把上一轮的 Cookie / Service Worker / 图片缓存带进本轮结论（t65 的两轮对比正是在排除这个变量，所以那两轮刻意用了两个不同目录，收尾时一并删）。需要"已缓存/未缓存"对照时，在同一次运行里建两个目录，而不是留到下一轮。
3. **端口不要写死**：`--remote-debugging-port=0` 让 Chrome 自选，再从 profile 下的 `DevToolsActivePort` 文件（首行=端口）读实际端口。写死端口会撞上"端口无监听 / 被别人占用"，t41 的 `browser.json` 指向死端口 57046 就是这么来的。
4. **只杀自己起的**：清理判据看命令行里的 `--user-data-dir` 是否落在自己的 `%TEMP%\tNN*` 下，**不要按 `chrome.exe` 名字一把梭**——本机默认 profile 的 Chrome 与 DSH 托管浏览器进程都不能碰。

### 9.3 固化规则：异步块里读信号一律 `get_untracked()`（2026-12-15，t83）

**规则（给下一个人）：`spawn_local` / `spawn_local_scoped` / 纯 `async` 块里读信号一律 `get_untracked()`；要响应式就显式建 `Effect::new` / `Memo::new` 依赖。** `view!` 里的 `move || …get()` 与 `on:*` 事件闭包保持不变——前者本来就是响应式绑定，后者由 Leptos 分发时带 owner。

判据：操作（点收藏、切页签、提交表单）之后，控制台 `outside a reactive tracking context` **必须为 0**。页面加载时就该是 0（`state.rs:150/151` 在 t48 已修），所以这条只看「交互时新增」。

失效代价（t83 实测，`#/tracks` 真鼠标点收藏 10 次）：

| 状态 | `outside a reactive tracking context` | `POST /api/favorite` | `aria-pressed` |
| --- | --- | --- | --- |
| 改前 `state.rs:220` `me.favs.get()`（在 `spawn_local` 内） | **10**（每条都指向 `state.rs:220:43`，信号定义在 `state.rs:123:19`） | 10 条，全 200 | 每击翻转 |
| 改后 `me.favs.get_untracked()` | **0** | 10 条，全 200 | 每击翻转 |

同类扫描口径（`src/**`，脚本按 `spawn_local` / `on:*=move |…|` / `Effect::new|Memo::new` 划区间后统计区间内裸 `.get()`，共 392 行）：**`spawn_local` 5 行 → 改 1 保留 4**（`api.rs:1635/1642/1663/1713` 的 `my_dead.get()` 是 `Rc<Cell<bool>>`，Cell 不是信号）；**`Effect`/`Memo` 内 31 行保留**（真响应式上下文，改了会丢依赖）；**事件闭包 27 行保留**（实测 `#/scrape`「全选 / 反选」`on:click` 读 `picked.get()`：chips 6→0 证明 handler 执行，警告 delta = 0）；**其余 329 行为 `view!` 响应式绑定，保留**。

- **DTO 对齐前先 curl 真实响应**（t150）：`/api/trash.deletedAt`、`/api/shares.createdAt/expiresAt`、`/api/backup/list.createdAt` 都是秒级 i64；前端把时间戳写成 String 会让整页红条（`invalid type: integer …, expected a string`）。时间戳字段一律 i64 + `deserialize_with = "de_ts"`，字段名变更用 `#[serde(alias)]` 兼容新旧两版。
