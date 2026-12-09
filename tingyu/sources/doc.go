// Package sources 的上游对照表与移植策略。
//
// 上游仓库：https://github.com/CharlesPikachu/musicdl
// 本地副本：D:\Documents\飞牛音乐\online\.venv\Lib\site-packages\musicdl
// 上游规模：modules/ 下 49 个可注册 client（sources 21 + audiobooks 5 + common 6 + thirdpartysites 18），
// 另有 utils 里的签名/解密实现（kuwoutils、kugouutils、qqutils、tidalutils、appleutils …）。
//
// 一、为什么不能「一源一文件全搬」
//
//	49 个 client 里，真正值得搬进 Go 的只有三类：
//	  1) 直连官方 API、不要登录、签名弱或没有签名 → 中文曲库的主干
//	  2) 网关型（一个接口后面挂了 8~10 个平台）→ 用 1 个文件换 10 个平台
//	  3) 配置驱动的盗链站（18 个站结构高度同质）→ 1 个引擎 + N 行站点配置
//	其余的（Spotify/TIDAL/Qobuz/Apple/Deezer/YouTube/SoundCloud）要 OAuth、要 client_secret、
//	要 PO Token 或要浏览器指纹，搬过来是长期负债：这些平台用网关代理就够了，不做原生。
//
// 二、分层
//
//	L0 直连（无凭据）：kuwo / netease / migu / qianqian / kugou / qq / bodian / fivesing
//	L1 网关（一个文件覆盖多平台）：gdstudio（netease·tencent·kuwo·joox·tidal·qobuz·apple·bilibili·ytmusic·embeat）
//	L2 盗链站（配置驱动）：gequbao / htqyy / yinyueku / gequke / 2t58 / kkws / mitu / sgogo …
//	L3 需凭据，仅做 Resolve 兜底：spotify / tidal / qobuz / apple / deezer / soundcloud / youtube
//	L4 有声书（独立包，不进音乐搜索链）：ximalaya / lizhi / qingting / lrts / itunes
//
// 三、上游 → 本包 对照表（上游路径相对 musicdl/modules/）
//
//	sources/kuwo.py        312 行  → kuwo.go      Search 用 search.kuwo.cn/r.s（伪 JSON）
//	                                              Resolve 用 antiserver.kuwo.cn/anti.s
//	sources/netease.py     740 行  → netease.go   Search/Resolve 用 music.163.com/api/*
//	sources/migu.py        163 行  → migu.go      Search 用 c.musicapp.migu.cn/v1.0/content/search_all.do
//	                                              Resolve 用 /strategy/listen-url/h5/v2.4（响应可能异或加密）
//	sources/qianqian.py    161 行  → qianqian.go  Search/Resolve 用 music.91q.com/v1/*（md5 签名）
//	sources/kugou.py       413 行  → 待移植      Search 用 songsearch.kugou.com，Resolve 用 m.kugou.com/app/i/getSongInfo.php
//	sources/qq.py          513 行  → 待移植      Search 用 u.y.qq.com/cgi-bin/musicu.fcg（需 sign）
//	sources/bodian.py      251 行  → 待移植      kuwo 系的 bodian 接口
//	sources/fivesing.py    138 行  → 待移植      mobileapi.5sing.kugou.com
//	sources/joox.py        242 行  → 待移植      api.joox.com（港澳台/东南亚）
//	sources/moov.py        203 行  → 待移植      moov.hk
//	sources/streetvoice.py 156 行  → 待移植      街声
//	sources/bilibili.py    111 行  → 待移植      api.bilibili.com（视频转音频）
//	sources/soda.py        264 行  → 待移植      汽水音乐/抖音
//	common/gdstudio.py     180 行  → gdstudio.go  ← 已实现，一次覆盖 10 个平台（仅默认 4 个 root）
//	common/tunehub.py      134 行  → 待移植      qq/kuwo 中转池
//	common/mp3juice.py     100 行  → 待移植      YouTube 系中转
//	common/myfreemp3.py    104 行  → 待移植
//	common/jbsou.py         95 行  → 待移植
//	common/xiaobai.py       87 行  → 待移植
//	thirdpartysites/*.py  82~150 行 → scraper.go + 站点配置（每个站 10 行左右）
//	audiobooks/*.py      112~238 行 → 独立包（本包不做）
//
// 四、跟版流程（上游更新时）
//
//  1. tools/upstream_sha.ps1 记录每个上游 .py 的 sha256；变了才看。
//  2. 只看变化文件里被改的 URL 常量与字段名（grep 'http' 与 .get(' 即可定位）。
//  3. 改对应 Go 文件里唯一那处常量/字段，跑 go test ./sources -run Live 直接打真接口。
//  4. 字段一致率回归：tools/oracle 用 sidecar 的 Python client 跑同关键词，比对条数与专辑/时长字段。
//
// 五、错误约定
//
//	Search 报错 = 该源这次不可用（网络/风控），调用方继续下一个源；
//	Resolve 返回 ErrNoURL = 源认得但没版权，调用方应换源而不是重试同一首。
//
// 六、不做的事
//
//	不在源里做歌词/封面补全（属于 enrich 层）；不在源里做重试与代理池（属于调用方）；
//	不把上游的 curl_cffi 指纹伪装搬进来（Go 侧用标准 UA 即可，遇到硬风控就降级到网关）。
//
// 七、实测状态与由此定下的策略（2026-12-06 真打接口）
//
//	探针：go test ./sources -run TestLiveSources -v（LIVE_SOURCES=1 才跑，LIVE_NAMES 选源）
//
//	migu   ✓ 可用。搜索单页硬上限 20 条（pageSize 传 50/100 都只回 20），且排序是「综合相关」：
//	         搜「七里香」时同名曲在 page1 第 10 位、前 9 位是同专辑其它歌。策略：按 want=limit*3
//	         （20~60）翻页抓取，再用公共 Sort 按标题命中重排，最后截 limit。取链 200 内 300ms 完成。
//	         注意：咪咕缺部分专辑曲目版权（如「七里香」只有 Live 版），这不是 bug。
//	qianqian ✓ 可用。搜索实测按「模糊相关」排：搜「弱水三千」前三条是软弱/示弱/等你三千年，
//	         total 1923 却没有同名曲——91q 是太合曲库，缺主流华语版权。同样先多取再 Sort。
//	         参数名是 word（不是 keyword，传 keyword 直接 errno=23001）；data 里是 typeTrack 数组。
//	gdstudio ✗ 本网络下 music.gdstudio.xyz 整段不可达（直连与本地 10808 代理都超时）。
//	         因此坚持用独立的 gdClient（8s / 拨号 4s）并在失败后冷却 90s，
//	         避免四个 root 各超时一次、把「并发多源搜索」拖成串行等待。签名算法本身按上游实现，
//	         等目标网络能通时再回归——不要因为本机不通就删掉这个源。
package sources
