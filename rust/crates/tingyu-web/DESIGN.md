# 听屿 · Workbench 重做规范（音乐库管理风格）

> 目标：把**整个 Web 界面**重做成 **桌面音乐资料库管理器**（参考 foobar2000 / Swinsian / iTunes 资料库 / Roon / MusicBrainz Picard 的资料库视图）。
> 关键词：克制、信息密度高、对齐精确、1px 线条分层、可扫读的表格、紧凑工具条。
> **不要**：海报 / hero 大牌 / 描边大字 / 深色大色块 / 发光 / 渐变 / 玻璃拟态 / 大圆角（>8px）/ 大阴影 / emoji / 衬线展示字体。

## 1. 设计变量（foundation 重写 `assets/css/tokens.css`；其他成员一律用变量，不写死色值）

浅色（`html[data-theme="light"]` / 默认）：
- `--surface:#f4f5f7` `--surface-raised:#ffffff` `--surface-sunken:#ebedf1` `--surface-overlay:#ffffff`
- `--content:#171a1f` `--content-secondary:#5b6472`
- `--accent:#2563eb` `--accent-fill:#2563eb` `--accent-ink:#ffffff`
- `--accent-wash:rgba(37,99,235,.08)` `--accent-wash-strong:rgba(37,99,235,.14)` `--accent-soft:rgba(37,99,235,.16)` `--accent-ring:rgba(37,99,235,.50)`
- `--line:#dde1e7` `--line-strong:#b4bcc8` `--row-hover:rgba(17,24,39,.045)` `--row-active:rgba(17,24,39,.08)` `--track:rgba(17,24,39,.12)` `--thumb-halo:#ffffff`
- `--veil:rgba(244,245,247,.92)` `--veil-raised:rgba(255,255,255,.96)` `--scrim:rgba(15,20,30,.40)`
- `--shadow-1:0 1px 2px rgba(16,24,40,.06)` `--shadow-2:0 4px 14px rgba(16,24,40,.10)` `--shadow-3:0 16px 40px rgba(16,24,40,.18)`
- 语义色保持可读：`--signal:#c62828` `--success:#16794a` `--warn:#a15c00`

深色（`html.dark` / `html[data-theme="dark"]`）：
- `--surface:#131519` `--surface-raised:#1a1d22` `--surface-sunken:#0e1013` `--surface-overlay:#1f232a`
- `--content:#e9ecf1` `--content-secondary:#9aa3b0`
- `--accent:#7aa7ff` `--accent-fill:#3b82f6` `--accent-ink:#ffffff`
- `--accent-wash:rgba(122,167,255,.12)` `--accent-wash-strong:rgba(122,167,255,.20)` `--accent-soft:rgba(122,167,255,.24)` `--accent-ring:rgba(122,167,255,.55)`
- `--line:#262b33` `--line-strong:#475060` `--row-hover:rgba(255,255,255,.05)` `--row-active:rgba(255,255,255,.09)` `--track:rgba(255,255,255,.16)` `--thumb-halo:#131519`
- `--veil:rgba(19,21,25,.92)` `--veil-raised:rgba(26,29,34,.96)` `--scrim:rgba(0,0,0,.5)`
- `--shadow-1:0 1px 2px rgba(0,0,0,.5)` `--shadow-2:0 6px 18px rgba(0,0,0,.45)` `--shadow-3:0 20px 48px rgba(0,0,0,.6)`
- `--signal:#ff7b72` `--success:#3fb950` `--warn:#d29922`

字体 / 字号 / 几何：
- `--font-ui` 保持系统无衬线栈；`--font-display: var(--font-ui)`；`--font-num: ui-monospace,"Cascadia Mono","SF Mono",Consolas,monospace`
- `--fs-display:22px` `--fs-title:17px` `--fs-body:14px` `--fs-label:13px` `--fs-caption:11.5px`
- `--ls-display:-0.01em`
- `--r-xs:3px` `--r-sm:5px` `--r-md:6px` `--r-lg:8px` `--r-pill:999px`
- `--sidebar-w:224px` `--topbar-h:52px` `--player-h:68px` `--player-inset:0px` `--content-max:1320px` `--hit:30px` `--row-h:38px`
- 保留 `small/large` 字号档、`compact/cozy` 密度档、`prefers-contrast` 覆盖（值按新体系微调）。
- 保留 `data-accent` 五档预设机制（blue 用上面新蓝；cyan/indigo/teal/slate 保持可用即可）。

## 2. 外壳（`app.rs` + `app.css` 由 foundation 负责）

- `.ty-shell`：rail 224px + top 52px + main。侧栏 `surface-sunken` + 右侧 1px `line`。
- 侧栏 `.ty-rail`：brand 行用 BrandDot(22px) + 「听屿」600 15px + 小字「音乐库」caption；导航按组：**资料库**（首页、专辑、艺术家、曲目、收藏、歌单、最近播放、文件夹）、**在线**（在线）、**管理**（刮削、下载、日志、设置，仅管理员段可见）。组标题 11px secondary、letter-spacing .08em、margin 14px 8px 4px。
  - `.ty-nav-item`：高 32px、圆角 5px、padding 0 8px、gap 8px、13px；hover `row-hover`；`.on`：`accent-wash` 底 + accent 文字/图标 + 600 + 左侧 2px accent 竖条（`::before`）。
  - 侧栏底部保留主题切换按钮（同 nav-item 样式）。
  - 加分项：曲目/专辑/艺术家三个导航项右侧显示数量（`--font-num` 11px secondary，来自 `/api/stats`；登录后拉一次、`s.reload` 时刷新）。
- `.ty-top`：`surface` 底、底边 1px `line`、无毛玻璃、无阴影；高 52px；左右 padding 24px。搜索框 `.ty-search` 高 30px、白底、1px `line`、圆角 5px，focus 边框 accent。用户区头像 22px、名字 13px、退出文字按钮。
- `.ty-main`：`surface` 底；padding `20px 28px calc(player-h + 24px)`；滚动容器不变。
- `.player`：停靠底部整条（`left: var(--sidebar-w); right:0; bottom:0`），无圆角、无阴影、无毛玻璃，`surface-raised` 底 + 顶部 1px `line`；高 68px；左侧封面 44px + 曲名/艺人 + 收藏，中间上一首/播放/下一首 + 进度条 + 时间，右侧歌词/队列/音量。按 `player_bar.rs` 现有结构微调排版。移动端（responsive.css）保持可用。

## 3. 通用组件（foundation 写入新文件 `assets/css/workbench.css`，index.html 最后加载）

- `.ty-page`：flex column，gap 18px，宽 100%。
- `.ty-page-head`：h1 20px/600、sub 12.5px secondary、底部 1px `line` + padding-bottom 10px；操作按钮右对齐。
- `.ty-card`：raised 底、1px `line`、圆角 6px、padding 16px、无阴影。
- `.ty-btn`：高 30px、padding 0 12px、圆角 5px、1px `line-strong` 边框、raised 底、13px、gap 6px；hover `surface-sunken`；`.primary` = accent-fill 底 + accent-ink 字；`.ghost` 透明边框 + hover `row-hover`；`.danger` 红色系。`.icon-btn` 28×28 圆角 5。
- 输入：`.ty-input/.ty-select/.ty-textarea` 高 30px、padding 0 10px、1px `line`、圆角 5px、raised 底、13px；focus `outline: 2px solid var(--accent-ring)`，边框 accent。checkbox 用 accent-color。
- `.ty-tabs`：底部 1px 线；`.ty-tab` 去掉胶囊，改成下划线 tab：padding 8px 12px、透明底、13px secondary、border-bottom 2px transparent；`.on`：content 色 + 600 + border-bottom accent。
- `.ty-chip`：高 24px、padding 0 9px、圆角 4px、1px `line`、raised 底、12px；`.on`/选中：accent 文字 + accent 边框 + `accent-wash` 底。
- `.ty-sec-head`：h2 15px/600 + 右侧 link/meta；下边 1px `line`、padding-bottom 8px、margin-bottom 10px。
- `.ty-stat-row`：1px `line` 圆角 6px raised 底；每格 padding 12px 16px、右分隔线；`.num` 20px/600 `font-num`；`.lbl` 11px secondary、大写/字距 .06em。
- 表格 `.tracks`（`components/tracklist.rs`）：宽 100%、13px；`thead th` 高 32px、11px/600 secondary、letter-spacing .06em、`surface-sunken` 底、sticky top 0、`border-bottom: 1px solid var(--line-strong)`；行高 36px、底部 hairline、hover `row-hover`；td padding 0 8px；序号/时长 `font-num` 12px secondary 右对齐；`.act` 操作区常显 opacity .55、行 hover 升 1；`.playing` 行：`accent-wash` 底 + accent 主文字。
- `.tracks-wrap`：1px `line`、圆角 6px、raised 底、overflow auto。
- 卡片 `.card/.album-card/.artist-card`：透明底、无边框阴影、无 padding；封面方形圆角 4px + 1px hairline；名字 13px/600 ellipsis，副标题 12px secondary；hover 封面轻微提亮（只动 opacity/filter 不行 → 用 transform/opacity 的遮罩）。`.grid-cards` gap 16、最小列宽 150px。
- `.modal-card`：圆角 8px、1px `line`、shadow-3；`.modal-head` 15px/600。`.drawer`：380px、raised 底、左侧 1px `line`、无圆角；`.toast`：底部居中、深墨底、白字、12.5px、圆角 6px、padding 8px 14px。

## 4. 页面级要求

- **首页**（home）：PageHead「资料库」；统计条（曲目/专辑/艺术家 + 操作按钮）；「最近播放」「最常听」用紧凑表格（不用大卡片 rail，两列并排、窄屏单列）；「最近添加」专辑网格；「继续听」紧凑表格；收藏表格；漫游按钮组；系统状态面板保持折叠。
- **曲库**（library/album/artist/search/playlists/playlist/tracklist/cards）：工具栏紧凑；曲目/专辑/艺术家/搜索结果表格化或紧凑网格；专辑详情 = 左封面 168px + 右元数据（艺术家/年份/曲目数/总时长）+ 操作按钮，下面曲目表；艺术家详情同样紧凑头部；搜索页结果直接表格。
- **在线**（online）：彻底去掉深色海报/描边大字/调频刻度/STANDBY 大字。改成管理式：PageHead + 一行搜索框 + 下划线模式 tab（搜索/榜单/搜歌单/歌单链接）+ 来源 chips + 最近搜索 chips；搜索结果按源分组的紧凑表格（序号/小封面/曲名+歌手/专辑/时长/来源/操作 试听·收藏·加入歌单·下载）；榜单与歌单紧凑卡片网格；歌单详情 = 紧凑头部 + 表格。
- **在线源设置**（settings/sources.rs + lx-sources.css）：去掉墨牌 hero，改成紧凑管理页：策略卡（三开关 + 其它偏好）→ 取链跑道（表格感）→ 匹配机制（紧凑说明/量表）→ 已安装脚本表 → 添加脚本 → 搜索与来源偏好 → 运行环境。
- **设置总页**（settings/mod.rs）：改成桌面「偏好设置」式：左侧 176px 竖向分组导航 + 右侧内容面板；各子页沿用 `.ty-card`/`.ty-field` 样式。
- **其他**：登录页（干净居中卡片，不要海报）；Now 播放页（两列：大封面 + 曲目信息/歌词，浅/深主题都正常）；下载、刮削、日志（等宽日志面板）、文件夹、历史、收藏、最近播放、歌单页统一到同一体系。

## 5. 分工与文件所有权（不要动别人的文件）

| 成员 | 源码 | CSS |
|---|---|---|
| foundation | `src/app.rs`、`src/components/player_bar.rs`、`index.html`、`tokens.css` | `assets/css/workbench.css`（新）、`app.css`、`ios.css`、`layout.css`、`components.css`、`responsive.css`、`base.css`、`themes.css` |
| home | `src/views/home.rs` | `assets/css/wb-home.css`（新） |
| library | `src/views/library.rs`、`album.rs`、`artist.rs`、`search.rs`、`playlists.rs`、`playlist.rs`、`src/components/tracklist.rs`、`cards.rs`、`pager.rs`、`highlight.rs` | `assets/css/wb-library.css`（新） |
| online | `src/views/online.rs`、`src/views/settings/sources.rs` | `assets/css/online-page.css`、`assets/css/lx-sources.css` |
| misc | `src/views/login.rs`、`now.rs`、`downloads.rs`、`scrape.rs`、`logs.rs`、`src/views/settings/mod.rs` 及除 sources.rs 外的子页、`src/components/drawers.rs`、`dialog.rs`、`state_view.rs`、`play_info.rs`、`toast.rs` | `assets/css/wb-misc.css`（新） |
| verify | 不改业务代码；只跑验证、审查、报 findings | — |

index.html 只在 foundation 任务里改：加入 `/css/workbench.css` 与 `/css/wb-home.css`、`/css/wb-library.css`、`/css/wb-misc.css` 链接（顺序：旧 CSS → workbench.css → wb-home.css → wb-library.css → wb-misc.css；online-page.css / lx-sources.css 保留原位；workbench.css 必须在旧文件之后）。foundation 先建好空的占位 wb-*.css 文件避免 404。

## 6. 构建与验收环境（Windows PowerShell）

```powershell
$env:CARGO_HOME='D:\AItool\rust\cargo'; $env:RUSTUP_HOME='D:\AItool\rust\rustup'; $env:CARGO_TARGET_DIR='D:\AItool\rust\target'
$env:Path="C:\Users\Z\.cargo\bin;$env:Path"
Set-Location 'D:\Documents\飞牛音乐\rust'
D:\AItool\rust\cargo\bin\cargo.exe check -p tingyu-web --target wasm32-unknown-unknown --offline
```
- 发布构建：`$env:TEMP\trunkbin\trunk.exe build --release`（workdir `rust\crates\tingyu-web`，PATH 需加 `%TEMP%\trunkbin` 与 `%TEMP%\trunkbin\wasm-bindgen-0.2.130-x86_64-pc-windows-msvc`）。
- 端到端：仓库根 `pwsh -File tools\verify\run-e2e.ps1`（含 purity 闸门：`PURITY hits=0`）。
- **不要启动 headless Chrome / 浏览器探针**（用户明确禁止残留进程）。不 git commit（由 captain 统一提交）。

## 7. 布局定稿：N2「四栏工作台」（用户 2026-12-18 选定，**覆盖第 2 节的外壳与侧栏布局**）

> 第 1、3 节（变量、组件）仍有效。外壳从「224px 文字侧栏 + 52 顶栏 + 全宽内容 + 底部播放条」改为四栏：
> **48px 图标轨 | 216px 资料库浏览器 | 自适应内容区 | 284px 检查器**，顶部 44px 面包屑工具条只在内容区+检查器之上，底部 64px 播放条从浏览器面板起向右铺满。

- `.ty-shell`（桌面 ≥1280px）：`display:grid; grid-template-columns:48px 216px minmax(0,1fr) 284px; grid-template-rows:44px minmax(0,1fr) 64px; height:100vh; width:100vw; overflow:hidden; background:var(--surface)`。
  - `nav.ty-rail`：col 1 / row 1/-1。48px，`surface-sunken`，右 1px `line`。品牌 BrandDot 22px 在顶部 44px 格内居中；导航项 32×32 图标按钮居中（`title` + `aria-label` 给文字，无文字标签）；分组间 1px hairline；`.on`：accent-wash 底 + accent 图标 + 左 2px accent 竖条；底部主题切换按钮。管理员项继续只在 `s.admin` 时显示。
  - `aside.ty-browse`：col 2 / row 1/3。216px，`surface-raised` 底、右 1px `line`。自上而下：标题行「资料库」（11px secondary、大写距、高 34px、底 1px line）；筛选输入框（高 28px，过滤下方专辑列表）；导航行列表（首页/专辑/艺术家/曲目/收藏/歌单/最近播放/文件夹/在线，高 30px、13px、左侧 15px 小图标；当前路由 `.on` = accent-wash + accent 600）；分节行「专辑」+ 数量；可滚动专辑列表（每行 28px：14px 封面方块 `api::album_cover`/`a.cover`（无封面用 `surface-sunken` 底 + `i-album` 灰图标）+ 名称 ellipsis 12.5px + 右侧曲目数 11px `font-num` secondary；数据来自 `api::albums("")`，登录后与 `s.reload` 刷新，最多取前 60 张，按名称排序；点击 `navigate("#/album/{enc(id)}")`）；底部 footer 高 28px、上 1px line、11px secondary：「{tracks} 首 · {albums} 张专辑」。
  - `header.ty-top`：col 3/5 / row 1。高 44px、`surface` 底、底 1px `line`、padding 0 16px；左侧面包屑 = 当前路由中文名（`route_title`：首页/专辑/艺术家/曲目/收藏/歌单/最近播放/文件夹/在线/刮削/下载/日志/设置/正在播放/搜索…，13px；父级 12.5px secondary + `/` + 当前 13px 600 content）；中间全局搜索框（flex 1、max-width 360px、高 28px）；右侧用户区（保留现有 `UserMenu`）。不再显示旧 burger（嵌在浏览器面板头部或窄屏才显示）。
  - `main.ty-main`：col 3 / row 2。`surface` 底、overflow-y auto、padding `16px 22px 24px`；内容不再限制 1320px（`--content-max:none` 语义），页面 `.ty-page` gap 14px。
  - `aside.ty-inspector`：col 4 / row 2。284px、`surface-raised` 底（或 surface）、左 1px `line`、overflow-y auto、padding 14px。新组件 `src/components/inspector.rs`（`Inspector`，在 `components/mod.rs` 导出，app.rs 挂载）。内容跟随当前播放曲目（`s.queue` 的 `s.qindex` 取 `Track`）+ `s.now_info`：
    1. 头行：「正在播放」caption（11px secondary 大写距）+ 右侧状态（加载中 `loading`/播放中 accent 小点）。
    2. 封面：本地 `album_cover(t, 76)`；在线 `t.online_cover`（空则 `t.cover_key` 拼 `/api/cover/…` 或占位方块）——76×76 圆角 4px、1px `line`，居中。
    3. 标题 14px/600 居中或左对齐两行 ellipsis；副标题「歌手 · 专辑」12.5px secondary。
    4. 在线曲目（`crate::util::is_online_track`）：用同一 `track_id` 的 `NowInfo` 显示一组 `.insp-kv` 行：平台（中文名，`crate::source::label`）/ 来源（`script` 非空→「LX 脚本 {script} v{script_version}」，空→「原生源」）/ 音质 `quality` / 大小（`size` → MB）/ 方式（`direct`→「LX 直链 · 可下载」，否则「服务端代理播放」）。`pending` 时显示「正在解析音源…」；`error` 时用 `--signal` 文案单行 ellipsis + title。
    5. 本地曲目：`.insp-kv` 行：格式（大写 `format`）/ 码率（`bitrate/1000` kbps）/ 采样率（`sample_rate/1000` kHz · `bits_per_sample` bit · `channels` ch）/ 大小（MB 两位小数）/ 时长 / 曲目号（`disc_no`-`track_no`）/ 年份 / 路径（`rel_path`，空用 `path`；单行 ellipsis + title 全文）。
    6. 操作行（2×2 `.insp-actions`）：收藏（`api::set_favorite(&t.id, true)` → 成功 toast「已收藏」失败 `toast_err`）；加入歌单（`s.pl_pick.set(Some(vec![t.id.clone()]))`；在线虚拟曲目不出现）；复制链接（`util::copy_text(&abs_url)`，本地 = `location.origin + util::play_src(&t)`，在线优先 `now_info.url` 否则 `play_src`）；重新解析（仅在线：调 `crate::online_info::load(s, &t)` 或切歌重试）。
    7. 空态（无曲目）：「未在播放」+ 一行 secondary「从曲库挑一首开始」。
  - `PlayerBar`：固定底部 `left: calc(48px + 216px) = 264px; right:0; height: var(--player-h) (64px)`；保留 `pl-cur/pl-dur/pl-vol`，内部左侧封面 40px，进度条一行。栅格 row 3 用一个空占位或 `.ty-shell` padding 让 main/inspector 不被遮住（fixed 播放条方案：main padding-bottom = 64+16px；inspector 同）。`--player-h:64px`，`--sidebar-w` 旧别名保留但外壳不使用。
- 断点（更新 `responsive.css` 或 workbench.css 末尾）：
  - ≤1280px：隐藏 inspector，列 `48px 216px minmax(0,1fr)`；topbar col 2/4；player `left:264px`。
  - ≤980px：隐藏 browser 面板改为抽屉（列 `48px minmax(0,1fr)`；`.ty-shell.side-open .ty-browse{display:flex;position:fixed;left:48px;top:0;bottom:64px;z-index:40;box-shadow:var(--shadow-2)}`）；topbar 左侧显示 burger 切 `s.sidebar`（`s.sidebar=false` 时抽屉收起）；player `left:48px`。
  - ≤620px：rail 收起为顶部 44px 横条（或隐藏），topbar 贴顶，player `left:0;height:56px`；页面表格按 library 的窄屏列规则。
- 页面成员适配（t2–t5 必须遵守）：
  - 内容列宽 = 视口 − 548（1440 屏 ≈892px；1280 屏 ≈732px；≤1280 隐藏检查器后 ≈1016px）。表格列宽用弹性 `minmax(0,fr)`，总固定列宽不超过约 380px；`.tracks` 建议列：# 28px / 标题 minmax(0,2.2fr) / 艺术家 minmax(0,1.2fr) / 专辑 minmax(0,1.4fr) / 时长 52px / 格式 64px / 大小 72px / 操作 108px；容器窄时隐藏「专辑」或「大小」列（媒体查询 ≤1500px 隐藏 .col-album，≤1360px 隐藏 .col-size 等，由 library 统一处理）。
  - 页面根 `.ty-page` 不要写死 max-width；不要页内 `position:fixed` 顶栏/侧栏；不要自带用户区/主题切换；PageHead（h1）继续保留在内容区顶部（可与 topbar 面包屑重复，可接受，PageHead 简化成一行即可）。
