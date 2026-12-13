package main

import (
	"context"
	"crypto/sha1"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"log"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

type API struct {
	db     *DB
	sc     *Scanner
	covers *CoverStore
	web    http.Handler
	ffmpeg string
	online *onlineClient
	// 洛雪自定义源（脚本仓库 + 宿主进程），首次取链才拉起 node
	lx *lxRuntime

	// 日志文件（-log-file，缺省 <data>/tingyu.log）：设置页「日志与诊断」要看尾部。
	// 可能为 nil（打开失败时只写 stderr），handler 里按空处理。
	logFile *LogFile
	logPath string

	// 最近完成的写任务（删除/恢复），给 /task/list 用：官方 App 走的是「提交任务 +
	// 轮询 task/list」的模型，只回结果不给任务会让它以为服务端不支持这个操作。
	taskMu     sync.Mutex
	recentTask []map[string]any

	// 监听地址：设置页「局域网访问」要用它拼出可访问的 URL
	httpAddr string

	// 反代子路径前缀（main 在启动时注入，缺省为空 = 根路径）。
	// 服务端回环请求（虚拟曲目取流、后台预热）必须带上它，否则挂在 /tingyu 下时
	// 回环会 404，表现就是「在线曲目点了没声音」。
	basePath string

	// 回环基地址的测试钩子：只有 httptest 环境会填，生产永远走监听配置。
	// 见 loopbackBase —— 回环地址绝不能来自请求头（那是客户端可控的）。
	loopbackOverride string

	// 登录失败限速（按 IP + 账号，进程级）。见 login_guard.go。
	limitOnce sync.Once
	limit     *loginLimiter

	// 分享链接仓库（<data>/shares.json），首次用接口时懒加载
	shareOnce  sync.Once
	shareMu    sync.Mutex
	shareStore *shareStore

	// 退出 / 重启前回收：main 在启动阶段注入（停自动拉起的 sidecar）。
	// 重启时先跑它，把端口与子进程让出来，再拉新实例。
	shutdownMu sync.Mutex
	onShutdown func()
}

// SetListen 由 main 在启动时调用，把实际监听地址告诉 API 层。
func (a *API) SetListen(httpAddr string) {
	a.httpAddr = httpAddr
}

// SetBasePath 由 main 在启动时注入反代子路径前缀（如 /tingyu），留空表示根路径。
func (a *API) SetBasePath(prefix string) {
	a.basePath = NormalizeBasePath(prefix)
}

// SetShutdown 由 main 注入退出回收动作（例如停掉自动拉起的 sidecar）。
func (a *API) SetShutdown(fn func()) {
	a.shutdownMu.Lock()
	a.onShutdown = fn
	a.shutdownMu.Unlock()
}

// runShutdown 执行回收：注入的动作 + 自定义源 node 宿主，可重复调用。
func (a *API) runShutdown() {
	a.shutdownMu.Lock()
	fn := a.onShutdown
	a.shutdownMu.Unlock()
	if fn != nil {
		fn()
	}
	a.StopLX()
}

func NewAPI(db *DB, sc *Scanner, covers *CoverStore, web http.Handler, ffmpeg string, online *onlineClient) *API {
	a := &API{db: db, sc: sc, covers: covers, web: web, ffmpeg: ffmpeg, online: online}
	// 数据目录就是 -data：library.json 所在目录（与 covers/lyrics 同级）
	a.lx = newLXRuntime(filepath.Dir(db.path))
	// 删除文件默认进回收站（设置里可关），并顺带定期清理过期项。
	a.installTrashHook()
	return a
}

func (a *API) Routes() http.Handler {
	mux := http.NewServeMux()

	// ---- 飞牛音乐官方协议兼容层（/music/api/v1/*，给官方 App / 第三方客户端用）----
	a.compatRoutes(mux)

	// ---- 认证 ----
	// 登录也校验 Origin：否则攻击者页面可以让受害者静默登进攻击者的账号（login CSRF）。
	mux.HandleFunc("POST /api/auth/login", a.originGuard(a.handleLogin))
	mux.HandleFunc("POST /api/auth/logout", a.auth(a.handleLogout))
	mux.HandleFunc("GET /api/auth/me", a.auth(a.handleMe))
	mux.HandleFunc("POST /api/auth/pw", a.auth(a.handleChangePassword))
	mux.HandleFunc("GET /api/settings", a.auth(a.handleSettings))
	mux.HandleFunc("PUT /api/settings", a.auth(a.requireAdmin(a.handleUpdateSettings)))
	mux.HandleFunc("GET /api/logs", a.auth(a.requireAdmin(a.handleLogs)))
	// 局域网接入：地址探测 / 监听地址在线修改
	mux.HandleFunc("GET /api/net", a.auth(a.handleNet))
	mux.HandleFunc("GET /api/net/listen", a.auth(a.handleNetListenGet))
	mux.HandleFunc("POST /api/net/listen", a.auth(a.requireAdmin(a.handleNetListenSet)))
	// 可选组件：ffmpeg 不随镜像分发（GPL 二进制），用户在设置页点了才装到 <data>/tools
	mux.HandleFunc("GET /api/tools", a.auth(a.handleToolsStatus))
	mux.HandleFunc("POST /api/tools/install", a.auth(a.requireAdmin(a.handleToolsInstall)))
	mux.HandleFunc("POST /api/system/restart", a.auth(a.requireAdmin(a.handleSystemRestart)))
	mux.HandleFunc("POST /api/auth/username", a.auth(a.handleRenameUser))
	mux.HandleFunc("POST /api/auth/logout-all", a.auth(a.handleLogoutAll))
	// 用户管理（仅管理员；非管理员 403）
	mux.HandleFunc("GET /api/users", a.auth(a.requireAdmin(a.handleUsersList)))
	mux.HandleFunc("POST /api/users", a.auth(a.requireAdmin(a.handleCreateUser)))
	mux.HandleFunc("DELETE /api/users/{name}", a.auth(a.requireAdmin(a.handleDeleteUser)))
	mux.HandleFunc("POST /api/users/{name}/pw", a.auth(a.requireAdmin(a.handleSetUserPassword)))
	mux.HandleFunc("POST /api/users/{name}/admin", a.auth(a.requireAdmin(a.handleSetUserAdmin)))

	// ---- 曲库 ----
	mux.HandleFunc("GET /api/stats", a.auth(a.handleStats))
	mux.HandleFunc("GET /api/albums", a.auth(a.handleAlbums))
	mux.HandleFunc("GET /api/album/{id}", a.auth(a.handleAlbum))
	mux.HandleFunc("DELETE /api/album/{id}", a.auth(a.requireAdmin(a.handleDeleteAlbum)))
	mux.HandleFunc("GET /api/artists", a.auth(a.handleArtists))
	mux.HandleFunc("GET /api/artist/{id}", a.auth(a.handleArtist))
	mux.HandleFunc("DELETE /api/artist/{id}", a.auth(a.requireAdmin(a.handleDeleteArtist)))
	mux.HandleFunc("GET /api/tracks", a.auth(a.handleTracks))
	mux.HandleFunc("GET /api/track/{id}", a.auth(a.handleTrack))
	mux.HandleFunc("DELETE /api/track/{id}", a.auth(a.requireAdmin(a.handleDeleteTrack)))
	// 勾选后批量删：语义与单曲删除一致（同一首歌整组删，mode 决定索引/回收站/永久）
	mux.HandleFunc("POST /api/tracks/batch-delete", a.auth(a.requireAdmin(a.handleBatchDeleteTracks)))
	mux.HandleFunc("GET /api/search", a.auth(a.handleSearch))

	// ---- 媒体 ----
	mux.HandleFunc("GET /api/stream/{id}", a.handleStream)
	mux.HandleFunc("GET /api/cover/{key}", a.handleCover)
	mux.HandleFunc("GET /api/lyric/{id}", a.handleLyric)

	// ---- 封面补全（给没有内嵌封面的曲目从在线源补一张） ----
	mux.HandleFunc("POST /api/covers/enrich", a.auth(a.requireAdmin(a.handleCoverEnrich)))
	mux.HandleFunc("GET /api/covers/enrich", a.auth(a.handleCoverEnrichState))

	// ---- 收藏 / 歌单 / 历史 ----
	mux.HandleFunc("GET /api/favorites", a.auth(a.handleFavorites))
	mux.HandleFunc("POST /api/favorite", a.auth(a.handleFavorite))
	mux.HandleFunc("GET /api/playlists", a.auth(a.handlePlaylists))
	mux.HandleFunc("POST /api/playlists", a.auth(a.handleCreatePlaylist))
	mux.HandleFunc("GET /api/playlist/{id}", a.auth(a.handlePlaylist))
	mux.HandleFunc("PATCH /api/playlist/{id}", a.auth(a.handleUpdatePlaylist))
	mux.HandleFunc("DELETE /api/playlist/{id}", a.auth(a.handleDeletePlaylist))
	mux.HandleFunc("POST /api/playlist/{id}/tracks", a.auth(a.handlePlaylistAdd))
	mux.HandleFunc("DELETE /api/playlist/{id}/tracks/{trackId}", a.auth(a.handlePlaylistRemove))
	mux.HandleFunc("GET /api/history", a.auth(a.handleHistory))
	mux.HandleFunc("POST /api/history", a.auth(a.handleAddHistory))

	// ---- 扫描 ----
	mux.HandleFunc("POST /api/scan", a.auth(a.requireAdmin(a.handleScan)))
	mux.HandleFunc("GET /api/scan", a.auth(a.handleScanState))
	mux.HandleFunc("POST /api/scan/stop", a.auth(a.requireAdmin(a.handleScanStop)))
	mux.HandleFunc("POST /api/upload", a.auth(a.requireAdmin(a.handleUpload)))
	mux.HandleFunc("POST /api/scrape", a.auth(a.requireAdmin(a.handleScrape)))

	// ---- 曲库目录 / 文件夹浏览 ----
	mux.HandleFunc("GET /api/library/roots", a.auth(a.handleRoots))
	mux.HandleFunc("POST /api/library/roots", a.auth(a.requireAdmin(a.handleAddRoot)))
	mux.HandleFunc("DELETE /api/library/roots", a.auth(a.requireAdmin(a.handleRemoveRoot)))
	mux.HandleFunc("GET /api/folders", a.auth(a.handleFolders))

	// ---- 在线搜歌（musicdl sidecar 代理） ----
	mux.HandleFunc("GET /api/online/health", a.auth(a.handleOnlineHealth))
	// 内置源组件（musicdl）是按需安装的：查状态 / 触发安装，都转发给 sidecar
	mux.HandleFunc("GET /api/online/setup", a.auth(a.handleOnlineSetup))
	mux.HandleFunc("POST /api/online/setup/install", a.auth(a.requireAdmin(a.handleOnlineSetupInstall)))
	mux.HandleFunc("GET /api/online/search", a.auth(a.handleOnlineSearch))
	mux.HandleFunc("GET /api/online/artists", a.auth(a.handleOnlineArtists))
	mux.HandleFunc("GET /api/online/search/stream", a.auth(a.handleOnlineSearchStream))
	mux.HandleFunc("GET /api/online/alternatives", a.auth(a.handleOnlineAlternatives))
	mux.HandleFunc("POST /api/online/download", a.auth(a.handleOnlineDownload))
	// 整单下载：先把每首都登记成「排队中」，再由固定数量的 worker 依次开始。
	mux.HandleFunc("POST /api/online/download/batch", a.auth(a.handleDownloadBatch))
	mux.HandleFunc("POST /api/online/probe", a.auth(a.handleOnlineProbe))
	mux.HandleFunc("POST /api/online/meta", a.auth(a.handleOnlineMeta))
	mux.HandleFunc("GET /api/online/preview", a.auth(a.handleOnlinePreview))
	mux.HandleFunc("GET /api/online/playlist", a.auth(a.handleOnlinePlaylist))
	mux.HandleFunc("GET /api/online/playlist/search", a.auth(a.handleOnlinePlaylistSearch))
	mux.HandleFunc("GET /api/online/lyric", a.auth(a.handleOnlineLyric))
	mux.HandleFunc("GET /api/online/enrich", a.auth(a.handleOnlineEnrich))
	mux.HandleFunc("GET /api/online/resolve", a.auth(a.handleOnlineResolve))
	mux.HandleFunc("GET /api/online/downloads", a.auth(a.handleDownloads))
	mux.HandleFunc("DELETE /api/online/downloads", a.auth(a.handleClearDownloads))
	// 下载页用的独立入口（同一套处理器）：/api/downloads 带任务实时状态与计数。
	// 保留 /api/online/downloads 别名，官方 App 与老前端仍在用。
	mux.HandleFunc("GET /api/downloads", a.auth(a.handleDownloads))
	mux.HandleFunc("DELETE /api/downloads", a.auth(a.handleClearDownloads))
	mux.HandleFunc("DELETE /api/downloads/{id}", a.auth(a.handleDeleteDownload))
	// 取消排队中/下载中的任务（记录删除走上面那条，id 前缀不同）
	mux.HandleFunc("DELETE /api/downloads/task/{id}", a.auth(a.handleDownloadCancel))
	mux.HandleFunc("POST /api/downloads/batch-delete", a.auth(a.handleBatchDeleteDownloads))
	mux.HandleFunc("POST /api/online/playlist/import", a.auth(a.handlePlaylistImport))
	mux.HandleFunc("GET /api/online/playlist/import/{id}", a.auth(a.handlePlaylistImportStatus))
	// 在线歌单直接收藏：只登记虚拟曲目（不下载），播放时实时取流。
	mux.HandleFunc("POST /api/online/playlist/favorite", a.auth(a.handleOnlineFavorite))
	// 老数据补封面：虚拟曲目早期没记 OnlineCover，歌单里全是灰占位。
	// 启动要回源站搜全库（后台跑），只给管理员；进度用 GET 查。
	mux.HandleFunc("POST /api/online/cover-backfill", a.auth(a.requireAdmin(a.handleOnlineCoverBackfill)))
	mux.HandleFunc("GET /api/online/cover-backfill", a.auth(a.handleOnlineCoverBackfillState))
	// 排行榜：热歌/新歌/飙升/原创，点开即可播、可整榜存成歌单。
	mux.HandleFunc("GET /api/online/charts", a.auth(a.handleOnlineCharts))
	mux.HandleFunc("GET /api/online/chart", a.auth(a.handleOnlineChart))
	// 艺术家归一化：改完 data 目录的 artist-alias.json 后 POST 一次即生效。
	mux.HandleFunc("GET /api/artists/rules", a.auth(a.handleArtistRules))
	mux.HandleFunc("POST /api/artists/rules", a.auth(a.requireAdmin(a.handleArtistRulesSave)))
	mux.HandleFunc("POST /api/artists/renormalize", a.auth(a.requireAdmin(a.handleArtistRenormalize)))

	// ---- 洛雪音乐（LX Music）自定义源 ----
	mux.HandleFunc("GET /api/lx/scripts", a.auth(a.requireAdmin(a.handleLXScripts)))
	mux.HandleFunc("POST /api/lx/scripts", a.auth(a.requireAdmin(a.handleLXAdd)))
	mux.HandleFunc("DELETE /api/lx/scripts/{id}", a.auth(a.requireAdmin(a.handleLXDelete)))
	mux.HandleFunc("POST /api/lx/scripts/{id}/enable", a.auth(a.requireAdmin(a.handleLXEnable)))
	mux.HandleFunc("POST /api/lx/order", a.auth(a.requireAdmin(a.handleLXOrder)))
	mux.HandleFunc("POST /api/lx/scripts/{id}/test", a.auth(a.requireAdmin(a.handleLXTest)))
	mux.HandleFunc("POST /api/lx/host/start", a.auth(a.requireAdmin(a.handleLXHostStart)))

	// ---- 维护：备份 / 回收站 / 缓存清理 ----
	mux.HandleFunc("GET /api/backup", a.auth(a.requireAdmin(a.handleBackupList)))
	mux.HandleFunc("POST /api/backup", a.auth(a.requireAdmin(a.handleBackupRun)))
	mux.HandleFunc("POST /api/backup/restore", a.auth(a.requireAdmin(a.handleBackupRestore)))
	mux.HandleFunc("GET /api/trash", a.auth(a.handleTrashList))
	mux.HandleFunc("POST /api/trash/restore", a.auth(a.requireAdmin(a.handleTrashRestore)))
	mux.HandleFunc("POST /api/trash/purge", a.auth(a.requireAdmin(a.handleTrashPurge)))
	mux.HandleFunc("GET /api/cache/stats", a.auth(a.handleCacheStats))
	mux.HandleFunc("POST /api/cache/prune", a.auth(a.requireAdmin(a.handleCachePrune)))
	mux.HandleFunc("POST /api/cache/tee/clean", a.auth(a.requireAdmin(a.handleCacheCleanTee)))

	// ---- 分享链接（生成/管理需登录，访问不需要）----
	mux.HandleFunc("GET /api/share", a.auth(a.handleShareList))
	mux.HandleFunc("POST /api/share", a.auth(a.handleShareCreate))
	mux.HandleFunc("DELETE /api/share/{token}", a.auth(a.handleShareDelete))
	mux.HandleFunc("GET /api/share/{token}", a.handleShareMeta)
	mux.HandleFunc("GET /api/share/{token}/stream/{trackId}", a.handleShareStream)
	mux.HandleFunc("GET /s/{token}", a.handleSharePage)

	// ---- 开机自启（Windows 写 HKCU Run，其他系统只回不支持）----
	mux.HandleFunc("GET /api/autostart", a.auth(a.handleAutostartGet))
	mux.HandleFunc("POST /api/autostart", a.auth(a.requireAdmin(a.handleAutostartSet)))

	// ---- 图片代理（在线封面防盗链） ----
	mux.HandleFunc("GET /api/proxy/image", a.auth(a.handleImageProxy))

	// ---- 目录浏览（设置页选目录用） ----
	mux.HandleFunc("GET /api/fs/dirs", a.auth(a.requireAdmin(a.handleFSDirs)))

	// ---- 兼容风格别名（第三方客户端按这些路径写的，顺手兼容） ----
	mux.HandleFunc("GET /api/track/list", a.auth(a.handleTracks))
	mux.HandleFunc("GET /api/album/list", a.auth(a.handleAlbums))
	mux.HandleFunc("GET /api/artist/list", a.auth(a.handleArtists))
	mux.HandleFunc("GET /api/lyric/get", a.auth(a.handleLyricQuery))
	mux.HandleFunc("GET /api/cover/get", a.auth(a.handleCoverQuery))

	mux.HandleFunc("GET /healthz", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, 200, map[string]any{"ok": true, "time": time.Now().Unix()})
	})

	// ---- Subsonic 兼容（音流/Symfonium 等直接可用） ----
	a.mountSubsonic(mux)

	// ---- 内置 Web ----
	// 注意：/music/ 下未匹配的路径不能落到 SPA，否则客户端拿到一整页 HTML，
	// 会把它当成「服务端不支持这个接口」——实测 App 就是这样判定「版本过低」的。
	mux.Handle("/music/", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		compatErr(w, http.StatusNotFound, 404, "接口不存在："+r.Method+" "+r.URL.Path)
	}))
	// 顶层的 /api/ 同样不能落 SPA：官方 App 有几条接口在 /api/v1/*（如 check-update），
	// 200 + HTML 会被客户端当成「服务端不支持」。
	mux.Handle("/api/", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		writeErr(w, http.StatusNotFound, "接口不存在："+r.Method+" "+r.URL.Path)
	}))
	// 根路径兜底：只有单页入口与真正的静态资源交给 SPA。其余未注册路径一律
	// 返回 JSON 404 —— 200 + 一整页 HTML 会被官方 App 当成「服务端不支持这个能力」，
	// 表现为点删除直接弹「音乐应用版本过低」。前端用 hash 路由（#/home），
	// 不需要服务端为子路径回落 index.html。
	mux.Handle("/", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		p := r.URL.Path
		if isWebPath(p) {
			a.web.ServeHTTP(w, r)
			return
		}
		writeErr(w, http.StatusNotFound, "接口不存在："+r.Method+" "+p)
	}))
	return logMiddleware(securityHeaders(mux))
}

// securityHeaders 给所有响应补最小安全头。
//
// CSP 里 script-src 必须留 'unsafe-inline'：首页首帧前有内联主题脚本
// （web/index.html:9），模板里也大量用 onclick/onerror 内联处理器，收紧会直接白屏。
// 所以真正的注入防线是「属性值一律 esc()」（tools/gates/check_js_attrs.mjs 守），
// 这里挡的是外部脚本、iframe 嵌套与数据外带这类别的面。
func securityHeaders(h http.Handler) http.Handler {
	const csp = "default-src 'self'; " +
		"img-src 'self' data: blob: https:; " +
		"media-src 'self' blob: https:; " +
		"style-src 'self' 'unsafe-inline'; " +
		"script-src 'self' 'unsafe-inline'; " +
		"font-src 'self' data:; " +
		"connect-src 'self'; " +
		"frame-ancestors 'self'; " +
		"base-uri 'none'; " +
		"object-src 'none'; " +
		"form-action 'self'"
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hd := w.Header()
		hd.Set("X-Content-Type-Options", "nosniff")
		hd.Set("Referrer-Policy", "no-referrer")
		hd.Set("X-Frame-Options", "SAMEORIGIN")
		hd.Set("Content-Security-Policy", csp)
		h.ServeHTTP(w, r)
	})
}

func logMiddleware(h http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		p := r.URL.Path
		// 官方协议层全量记录：客户端报「版本过低」这类问题时，只有这条日志能说清
		// 它到底调了哪个接口、服务端回了什么。token 打码，别把凭据写进日志。
		if strings.HasPrefix(p, "/music/") {
			lw := &statusWriter{ResponseWriter: w, status: 200}
			start := time.Now()
			h.ServeHTTP(lw, r)
			q := redactQuery(r.URL.RawQuery)
			logf("[compat] %s %s -> %d %dms%s ua=%q", r.Method, p, lw.status,
				time.Since(start).Milliseconds(), q, r.UserAgent())
			return
		}
		// 官方顶层接口（/api/v1/*）：全量记录。调用量很小，但是排查
		// 「版本过低」这类问题的唯一证据源——之前只记 >=400，200 的成功调用看不见。
		if strings.HasPrefix(p, "/api/v1/") {
			lw := &statusWriter{ResponseWriter: w, status: 200}
			start := time.Now()
			h.ServeHTTP(lw, r)
			q := redactQuery(r.URL.RawQuery)
			logf("[fnapi] %s %s -> %d %dms%s ua=%q", r.Method, p, lw.status,
				time.Since(start).Milliseconds(), q, r.UserAgent())
			return
		}
		if strings.HasPrefix(p, "/api/") || strings.HasPrefix(p, "/rest/") {
			lw := &statusWriter{ResponseWriter: w, status: 200}
			h.ServeHTTP(lw, r)
			if lw.status >= 400 && lw.status != 401 {
				logf("%s %s -> %d", r.Method, p, lw.status)
			}
			return
		}
		// 其余路径也必须记录。官方 App 可能在 /music 之外探接口；未注册路径落到
		// SPA 会返回 200+HTML，客户端把它当「服务端不支持这个能力」，直接报
		// 「音乐应用版本过低」——而不记录就等于把唯一的证据源丢掉。
		// 静态资源（网页自身的 js/css/图片）不记，避免刷屏。
		if !isStaticPath(p) {
			peek := ""
			if r.Body != nil && r.Method != http.MethodGet && r.Method != http.MethodHead {
				b, _ := io.ReadAll(io.LimitReader(r.Body, 8192))
				peek = string(b)
				r.Body = io.NopCloser(strings.NewReader(peek))
				if len(peek) > 240 {
					peek = peek[:240] + "…"
				}
				peek = redactBody(peek)
			}
			lw := &statusWriter{ResponseWriter: w, status: 200}
			start := time.Now()
			h.ServeHTTP(lw, r)
			if peek != "" {
				logf("[other] %s %s -> %d %dms body=%q", r.Method, redactURI(r.URL.RequestURI()),
					lw.status, time.Since(start).Milliseconds(), peek)
			} else {
				logf("[other] %s %s -> %d %dms ua=%q", r.Method, redactURI(r.URL.RequestURI()),
					lw.status, time.Since(start).Milliseconds(), r.UserAgent())
			}
			return
		}
		h.ServeHTTP(w, r)
	})
}

// isStaticPath 判断是否网页自身的静态资源（这些不记日志，免得刷屏）。
func isStaticPath(p string) bool {
	i := strings.LastIndexByte(p, '.')
	if i < 0 || i < strings.LastIndexByte(p, '/') {
		return false
	}
	switch strings.ToLower(p[i:]) {
	case ".js", ".css", ".png", ".jpg", ".jpeg", ".svg", ".ico", ".webp",
		".woff", ".woff2", ".ttf", ".map", ".gif":
		return true
	}
	return false
}

// isWebPath 判断一个路径该交给内置网页，还是回 JSON 404。
// 只有单页入口、站点图标、PWA 清单与真正的静态资源放行；其余路径（尤其
// /music/* 与 /api/*）必须 404——200+HTML 会被官方 App 当成「服务端不支持」。
func isWebPath(p string) bool {
	switch p {
	case "/", "/index.html", "/favicon.ico", "/manifest.json":
		return true
	}
	return isStaticPath(p)
}

// redactQuery 把 query 里的 token/stoken 换成 ***，其余原样保留。
func redactQuery(raw string) string {
	if raw == "" {
		return ""
	}
	parts := strings.Split(raw, "&")
	for i, kv := range parts {
		k := kv
		if j := strings.IndexByte(kv, '='); j >= 0 {
			k = kv[:j]
		}
		switch strings.ToLower(k) {
		case "token", "stoken", "password", "pw", "authx":
			parts[i] = k + "=***"
		}
	}
	return "?" + strings.Join(parts, "&")
}

// redactBody 给「未知路径请求体落盘」用：那里原本整段写日志，
// 一旦客户端把口令/token 放在 body 里（登录、改密、第三方回调都这么干），
// 凭据就永久留在日志文件里。这里按字段名把值打码，保留结构便于排错。
//
// 两趟替换：先处理带引号的值（可能含空格，如 "pw":"a b"），再处理表单式
// 无引号的值。只用一个字符类覆盖两种写法会漏掉带空格的引号值。
// 键名务必含 `pw`/`pass`：本项目的登录体就是 {"name":..,"pw":..}，
// 早先只列了 `pwd`，真实登录口令照样明文落盘。
const bodySecretKeys = `password|passwd|passphrase|pwd|pass|pw|token|stoken|authx|authorization|cookie|secret|client_secret|sessionid|session|apikey|api_key`

var (
	bodySecretQuoted = regexp.MustCompile(`(?i)("?(?:` + bodySecretKeys + `)"?\s*[:=]\s*")([^"]*)(")`)
	bodySecretBare   = regexp.MustCompile(`(?i)("?(?:` + bodySecretKeys + `)"?\s*[:=]\s*)([^"&,;}\s]+)`)
)

func redactBody(s string) string {
	if s == "" {
		return ""
	}
	s = bodySecretQuoted.ReplaceAllString(s, "${1}***${3}")
	return bodySecretBare.ReplaceAllString(s, "${1}***")
}

// logSecretParams 是「进了日志就等于泄露」的查询参数：
// token 是 30 天有效的会话凭证（老分享链接/书签还在用它），stoken/password/pw/authx
// 是 Subsonic 与改密接口的明文口令。
var logSecretParams = map[string]bool{
	"token": true, "stoken": true, "password": true, "pw": true, "authx": true, "p": true,
}

// redactURI 给访问日志用：敏感查询值打码、超长 URL 截断。
// 访问日志会长期留存，也会被用户整段贴进工单/截图里——原样记 ?token= 就是把凭证写进日志。
// 解析失败时退回正则替换，宁可多打一层码也不漏。
func redactURI(raw string) string {
	if raw == "" {
		return ""
	}
	out := raw
	if u, err := url.ParseRequestURI(raw); err == nil && u.RawQuery != "" {
		q := u.Query()
		changed := false
		for k := range q {
			if logSecretParams[strings.ToLower(k)] {
				q.Set(k, "***")
				changed = true
			}
		}
		if changed {
			u.RawQuery = q.Encode()
			out = u.RequestURI()
		}
	} else {
		out = uriSecretRe.ReplaceAllString(out, "${1}***")
	}
	if len(out) > 200 {
		out = out[:200] + "…"
	}
	return out
}

var uriSecretRe = regexp.MustCompile(`(?i)([?&](?:token|stoken|password|pw|authx|p)=)[^&]*`)

type statusWriter struct {
	http.ResponseWriter
	status int
}

func (s *statusWriter) WriteHeader(code int) { s.status = code; s.ResponseWriter.WriteHeader(code) }

// Unwrap/Flush 让 http.ResponseController 与 SSE 的 Flusher 断言仍能穿透这层包装。
func (s *statusWriter) Unwrap() http.ResponseWriter { return s.ResponseWriter }

func (s *statusWriter) Flush() {
	if f, ok := s.ResponseWriter.(http.Flusher); ok {
		f.Flush()
	}
}

// ---------- 认证 ----------

type ctxKey string

const userKey ctxKey = "user"

func hashPassword(salt, pw string) string {
	h := sha1.Sum([]byte(salt + ":" + pw))
	return hex.EncodeToString(h[:])
}

func tokenFrom(r *http.Request) string {
	if h := r.Header.Get("Authorization"); strings.HasPrefix(h, "Bearer ") {
		return strings.TrimSpace(strings.TrimPrefix(h, "Bearer "))
	}
	if t := r.Header.Get("X-Auth-Token"); t != "" {
		return t
	}
	if t := r.URL.Query().Get("token"); t != "" {
		return t
	}
	if c, err := r.Cookie("ty_token"); err == nil {
		return c.Value
	}
	return ""
}

// originOK 给「浏览器带来的跨站写请求」设防。
// 只检查带 Origin 头的非安全方法：Origin 的主机必须等于请求 Host（反代场景可等于
// X-Forwarded-Host）。curl / 官方 App / 服务端互调不带 Origin，不受影响。
func originOK(r *http.Request) bool {
	switch r.Method {
	case http.MethodGet, http.MethodHead, http.MethodOptions:
		return true
	}
	origin := strings.TrimSpace(r.Header.Get("Origin"))
	if origin == "" {
		return true
	}
	// "null" 来自 sandbox iframe / file://，一律不认
	u, err := url.Parse(origin)
	if err != nil || u.Host == "" {
		return false
	}
	if strings.EqualFold(u.Host, r.Host) {
		return true
	}
	if fh := strings.TrimSpace(r.Header.Get("X-Forwarded-Host")); fh != "" && strings.EqualFold(u.Host, fh) {
		return true
	}
	return false
}

func (a *API) auth(h http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		if !originOK(r) {
			writeErr(w, 403, "跨站请求被拒绝")
			return
		}
		user, ok := a.db.TokenUser(tokenFrom(r))
		if !ok {
			writeErr(w, 401, "未登录或登录已过期")
			return
		}
		h(w, r.WithContext(context.WithValue(r.Context(), userKey, user)))
	}
}

// originGuard 只做跨站写保护。给「还没有 token」的接口用（登录）。
func (a *API) originGuard(h http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		if !originOK(r) {
			writeErr(w, 403, "跨站请求被拒绝")
			return
		}
		h(w, r)
	}
}

func (a *API) handleLogin(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Username string `json:"username"`
		Pw       string `json:"pw"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "请求体不是合法 JSON")
		return
	}
	// 限速在验证之前：sleep 300ms 只能拖慢单连接，挡不住并行爆破，
	// 所以按 IP 与账号分别计数，超限直接 429（见 login_guard.go）。
	ip := ClientIP(r)
	lim := a.loginGuard()
	if wait := lim.check(ip, in.Username); wait > 0 {
		writeRetryAfter(w, wait)
		return
	}
	u := a.db.User(strings.TrimSpace(in.Username))
	if u == nil || !verifyPassword(u, in.Pw) {
		lim.fail(ip, in.Username)
		time.Sleep(300 * time.Millisecond) // 抑制暴力尝试
		writeErr(w, 401, "用户名或密码错误")
		return
	}
	// 默认/弱口令的管理员账号只许内网登录：公网上拿默认口令进来等于直接交出管理员。
	// 提示语只在「口令确实正确」之后给，不会变成探测工具。
	if u.Admin && !isLocalIP(ip) && a.weakAdminPassword() {
		lim.fail(ip, in.Username)
		writeErr(w, 403, defaultPwHint)
		return
	}
	lim.reset(ip, in.Username)
	// 旧库里的口令摘要是单轮 sha1，登录成功时透明升级成 PBKDF2：用户不用改密。
	if passwordNeedsUpgrade(u) {
		up := *u
		up.setPassword(in.Pw)
		a.db.PutUser(&up)
	}
	// token 必须是不可预测的：旧实现是 sha1(用户名+纳秒时间戳)，可从响应时间反推。
	tok := randomHex(32)
	exp := time.Now().Add(30 * 24 * time.Hour).Unix()
	a.db.PutToken(tok, Token{User: u.Name, ExpiresAt: exp})
	http.SetCookie(w, &http.Cookie{Name: "ty_token", Value: tok, Path: "/", HttpOnly: true, SameSite: http.SameSiteLaxMode, MaxAge: 30 * 24 * 3600})
	writeJSON(w, 200, map[string]any{"token": tok, "user": u.Name, "name": u.Name, "admin": u.Admin, "expiresAt": exp})
}

func (a *API) handleLogout(w http.ResponseWriter, r *http.Request) {
	// 登出必须让服务端 token 立即失效，否则抓到的 token 在 30 天有效期内一直能用
	if tok := tokenFrom(r); tok != "" {
		a.db.DeleteToken(tok)
	}
	http.SetCookie(w, &http.Cookie{Name: "ty_token", Value: "", Path: "/", HttpOnly: true, SameSite: http.SameSiteLaxMode, MaxAge: -1})
	writeJSON(w, 200, map[string]any{"ok": true})
}

func (a *API) handleMe(w http.ResponseWriter, r *http.Request) {
	name, _ := r.Context().Value(userKey).(string)
	info, ok := a.db.UserInfoOf(name)
	if !ok {
		writeErr(w, 401, "未登录或登录已过期")
		return
	}
	// user 是网页端沿用的字段名，name/admin 是多用户新增的规范字段
	writeJSON(w, 200, map[string]any{"user": info.Name, "name": info.Name, "admin": info.Admin})
}

// handleChangePassword 改密码：旧密码校验 → 重新生成 salt/hash/enc。
// enc 是 base64(明文)，只用于 Subsonic token 认证，改密码时必须同步。
func (a *API) handleChangePassword(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Old string `json:"old"`
		New string `json:"new"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	if len(strings.TrimSpace(in.New)) < 4 {
		writeErr(w, 400, "新密码至少 4 位")
		return
	}
	name, _ := r.Context().Value(userKey).(string)
	u := a.db.User(name)
	if u == nil || !verifyPassword(u, in.Old) {
		writeErr(w, 400, "原密码不正确")
		return
	}
	nu := &User{Name: u.Name, Admin: u.Admin, CreatedAt: u.CreatedAt}
	nu.setPassword(in.New)
	a.db.PutUser(nu)
	// 改密必须吊销其它会话：否则改密前泄漏出去的 token 仍能用满 30 天。
	// 当前这次请求的 token 保留，免得用户刚改完就被踢下线。
	if n := a.db.DeleteTokensOf(u.Name, tokenFrom(r)); n > 0 {
		log.Printf("[auth] 改密后吊销了 %s 的 %d 个会话", u.Name, n)
	}
	// 管理员已改成强口令：清掉设置页的弱口令横幅
	if u.Admin && !isWeakPassword(in.New) {
		weakAdminPassword.Store(false)
	}
	writeJSON(w, 200, map[string]any{"ok": true})
}

// handleSettings 给设置页用的只读快照：服务端能力 + 目录 + 在线服务状态。
// weakAdminPassword 判断是否还有管理员在用默认/弱口令。
// 启动时从 flag/env 拿到的判定（main.go）是兜底，正常运行以库里的实际口令为准。
func (a *API) weakAdminPassword() bool {
	if weakAdminPassword.Load() {
		return true
	}
	for _, u := range a.db.Users() {
		if u == nil || !u.Admin {
			continue
		}
		if u.WeakPassword {
			return true
		}
		plain, ok := openSecret(u.Enc)
		if !ok {
			continue // 没有可还原的口令（例如从别处导入的账号）就不下结论
		}
		if isWeakPassword(plain) {
			return true
		}
	}
	return false
}

func (a *API) handleSettings(w http.ResponseWriter, r *http.Request) {
	tracks, albums, artists := a.db.Snapshot()
	online := map[string]any{"configured": a.online != nil}
	if a.online != nil {
		var h map[string]any
		if err := a.online.do(r.Context(), "GET", "/healthz", nil, nil, &h); err == nil {
			online["healthy"] = true
			online["musicdl"] = h["musicdl"]
		} else {
			online["healthy"] = false
			online["error"] = err.Error()
		}
	}
	roots := make([]map[string]any, 0)
	count := map[string]int{}
	for _, t := range tracks {
		if t.Hidden {
			continue // 重复副本不计入目录曲目数，避免和首页数字对不上
		}
		count[t.Root]++
	}
	for _, root := range a.db.Roots() {
		st, err := os.Stat(root)
		roots = append(roots, map[string]any{
			"path":       root,
			"trackCount": count[root],
			"available":  err == nil && st.IsDir(),
		})
	}
	writeJSON(w, 200, map[string]any{
		"version":  appVersion,
		"user":     r.Context().Value(userKey),
		"roots":    roots,
		"settings": a.db.Settings(),
		// 管理员仍在用默认/弱口令时前端显示改密横幅。
		// 直接从库里算而不是只信启动时的一次判定：管理员改了别人的密码、
		// 或直接改 data 目录换库，这个值都要跟着变。
		"weakPassword": a.weakAdminPassword(),
		"dataDir":      a.db.Dir(),
		"ffmpeg":       a.ff(),
		"transcode":    a.ff() != "",
		"online":       online,
		"stats": map[string]any{
			"tracks": len(tracks), "albums": len(albums), "artists": len(artists),
			"hidden": func() int {
				n := 0
				for _, t := range tracks {
					if t.Hidden {
						n++
					}
				}
				return n
			}(),
		},
	})
}

// handleUpdateSettings 只接受白名单字段，避免把整份设置写坏。
func (a *API) handleUpdateSettings(w http.ResponseWriter, r *http.Request) {
	var in struct {
		ScanInterval     *string `json:"scanInterval"`
		Dedupe           *bool   `json:"dedupe"`
		TranscodeBitrate *string `json:"transcodeBitrate"`
		TranscodeFormat  *string `json:"transcodeFormat"`
		PreferSource     *string `json:"preferSource"`
		PreferFormat     *string `json:"preferFormat"`
		// 边听边存开关；指针语义，不带这个字段的 PUT 不会改动它。
		AutoSavePreview *bool `json:"autosave_preview"`
		// 在线源与跨源兜底
		CrossOff       *bool     `json:"crossOff"`
		CrossOrder     *[]string `json:"crossOrder"`
		SourceTimeout  *int      `json:"sourceTimeout"`
		SourceLimit    *int      `json:"sourceLimit"`
		PreviewQuality *string   `json:"previewQuality"`
		LyricPrefer    *string   `json:"lyricPrefer"`
		// 删除与回收站
		DeleteMode *string `json:"deleteMode"`
		TrashOff   *bool   `json:"trashOff"`
		TrashDays  *int    `json:"trashDays"`
		// 入库与刮削
		FilenameRule   *string `json:"filenameRule"`
		CoverEnrichOff *bool   `json:"coverEnrichOff"`
		LyricEnrichOff *bool   `json:"lyricEnrichOff"`
		// 刮削页上次勾选的字段（空数组=恢复默认）
		ScrapeFields *[]string `json:"scrapeFields"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	st := a.db.Settings()
	if in.ScanInterval != nil {
		v := strings.TrimSpace(*in.ScanInterval)
		if v != "" && v != "0" {
			if d, err := time.ParseDuration(v); err != nil || d < time.Minute {
				writeErr(w, 400, "扫描间隔格式不对，最小 1m，例如 30m / 2h，0 表示关闭")
				return
			}
		}
		st.ScanInterval = v
	}
	if in.Dedupe != nil {
		st.Dedupe = *in.Dedupe
	}
	if in.AutoSavePreview != nil {
		st.AutoSavePreview = *in.AutoSavePreview
	}
	if in.TranscodeBitrate != nil {
		v := strings.TrimSpace(*in.TranscodeBitrate)
		switch v {
		case "96k", "128k", "192k", "256k", "320k":
			st.TranscodeBitrate = v
		default:
			writeErr(w, 400, "转码码率只能是 96k/128k/192k/256k/320k")
			return
		}
	}
	if in.TranscodeFormat != nil {
		v := strings.ToLower(strings.TrimSpace(*in.TranscodeFormat))
		if v != "mp3" && v != "aac" {
			writeErr(w, 400, "转码格式只支持 mp3 / aac")
			return
		}
		st.TranscodeFormat = v
	}
	if in.PreferSource != nil {
		v := strings.ToLower(strings.TrimSpace(*in.PreferSource))
		switch v {
		case "netease", "kuwo", "migu", "qq", "kugou":
			st.PreferSource = v
		default:
			writeErr(w, 400, "优先源只支持 netease/kuwo/migu/qq/kugou")
			return
		}
	}
	if in.PreferFormat != nil {
		v := strings.ToLower(strings.TrimSpace(*in.PreferFormat))
		switch v {
		case "flac", "mp3-320", "mp3-128", "any":
			st.PreferFormat = v
		default:
			writeErr(w, 400, "音质偏好只支持 flac / mp3-320 / mp3-128 / any")
			return
		}
	}
	if in.CrossOff != nil {
		st.CrossOff = *in.CrossOff
	}
	if in.CrossOrder != nil {
		st.CrossOrder = sanitizeCrossOrder(*in.CrossOrder)
	}
	if in.SourceTimeout != nil {
		v := *in.SourceTimeout
		if v < 3 || v > 30 {
			writeErr(w, 400, "单源超时只能是 3–30 秒")
			return
		}
		st.SourceTimeout = v
	}
	if in.SourceLimit != nil {
		v := *in.SourceLimit
		if v < 10 || v > 200 {
			writeErr(w, 400, "单源条数只能是 10–200")
			return
		}
		st.SourceLimit = v
	}
	if in.PreviewQuality != nil {
		v := strings.ToLower(strings.TrimSpace(*in.PreviewQuality))
		switch v {
		case "auto", "320k", "128k":
			st.PreviewQuality = v
		default:
			writeErr(w, 400, "试听音质只能是 auto / 320k / 128k")
			return
		}
	}
	if in.LyricPrefer != nil {
		v := strings.ToLower(strings.TrimSpace(*in.LyricPrefer))
		switch v {
		case "auto", "netease", "qq", "kugou", "kuwo", "migu":
			st.LyricPrefer = v
		default:
			writeErr(w, 400, "歌词源只能是 auto/netease/qq/kugou/kuwo/migu")
			return
		}
	}
	if in.DeleteMode != nil {
		v := strings.ToLower(strings.TrimSpace(*in.DeleteMode))
		switch v {
		case "ask", "lib", "file":
			st.DeleteMode = v
		default:
			writeErr(w, 400, "删除方式只能是 ask / lib / file")
			return
		}
	}
	if in.TrashOff != nil {
		st.TrashOff = *in.TrashOff
	}
	if in.TrashDays != nil {
		v := *in.TrashDays
		if v < 1 || v > 3650 {
			writeErr(w, 400, "回收站保留天数只能是 1–3650")
			return
		}
		st.TrashDays = v
	}
	if in.FilenameRule != nil {
		v := strings.ToLower(strings.TrimSpace(*in.FilenameRule))
		if v != "auto" && v != "split" && v != "title" {
			writeErr(w, 400, "文件名解析规则只能是 auto / split / title")
			return
		}
		st.FilenameRule = v
	}
	if in.CoverEnrichOff != nil {
		st.CoverEnrichOff = *in.CoverEnrichOff
	}
	if in.LyricEnrichOff != nil {
		st.LyricEnrichOff = *in.LyricEnrichOff
	}
	if in.ScrapeFields != nil {
		// 只收己知字段并去重：这条分支不能让脏值进库，下次进页面会拿着它去勾选
		st.ScrapeFields = sanitizeScrapeFields(*in.ScrapeFields)
	}
	a.db.SetSettings(st)
	writeJSON(w, 200, a.db.Settings())
}

func (a *API) handleRenameUser(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Name string `json:"name"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	name := strings.TrimSpace(in.Name)
	if len(name) < 2 || len(name) > 32 {
		writeErr(w, 400, "用户名长度需在 2–32 个字符")
		return
	}
	old, _ := r.Context().Value(userKey).(string)
	if !a.db.RenameUser(old, name) {
		writeErr(w, 400, "改名失败：同名用户已存在或名称未变化")
		return
	}
	writeJSON(w, 200, map[string]any{"ok": true, "user": name})
}

func (a *API) handleLogoutAll(w http.ResponseWriter, r *http.Request) {
	// 多用户下只踢自己：别人的设备不能被顺手登出
	if name, ok := r.Context().Value(userKey).(string); ok {
		a.db.ClearTokensFor(name)
	}
	writeJSON(w, 200, map[string]any{"ok": true})
}

// ---------- 曲库 ----------

func (a *API) handleStats(w http.ResponseWriter, r *http.Request) {
	writeJSON(w, 200, a.db.Stats())
}

func (a *API) handleAlbums(w http.ResponseWriter, r *http.Request) {
	_, albums, _ := a.db.Snapshot()
	sortBy := r.URL.Query().Get("sort")
	switch sortBy {
	case "name":
		sort.Slice(albums, func(i, j int) bool { return albums[i].Name < albums[j].Name })
	case "artist":
		sort.Slice(albums, func(i, j int) bool { return albums[i].Artist < albums[j].Artist })
	case "recent": // 首页「最近添加专辑」用：新入库的排在前面
		sort.SliceStable(albums, func(i, j int) bool {
			if albums[i].AddedAt != albums[j].AddedAt {
				return albums[i].AddedAt > albums[j].AddedAt
			}
			return strings.ToLower(albums[i].Name) < strings.ToLower(albums[j].Name)
		})
	}
	limit, offset := pageParams(r, 200)
	page := sliceAlbums(albums, offset, limit)
	// 本地有封面走 /api/cover/<key>；全是在线虚拟曲目的专辑没有 CoverKey，
	// 回落到第一首的源站封面（经图片代理中转，绕开防盗链）。
	for _, al := range page {
		if al.CoverKey != "" {
			continue
		}
		if u := a.db.AlbumOnlineCover(al.ID); u != "" {
			al.Cover = "/api/proxy/image?url=" + url.QueryEscape(u)
		}
	}
	writeJSON(w, 200, map[string]any{"total": len(albums), "items": page})
}

func sliceAlbums(as []*Album, offset, limit int) []*Album {
	if offset >= len(as) {
		return []*Album{}
	}
	end := offset + limit
	if end > len(as) {
		end = len(as)
	}
	return as[offset:end]
}

func (a *API) handleAlbum(w http.ResponseWriter, r *http.Request) {
	al, tracks := a.db.Album(r.PathValue("id"))
	if al == nil {
		writeErr(w, 404, "专辑不存在")
		return
	}
	visible := make([]*Track, 0, len(tracks))
	for _, t := range tracks {
		if !t.Hidden {
			visible = append(visible, t)
		}
	}
	writeJSON(w, 200, map[string]any{"album": al, "tracks": visible})
}

func (a *API) handleArtists(w http.ResponseWriter, r *http.Request) {
	_, _, artists := a.db.Snapshot()
	writeJSON(w, 200, map[string]any{"total": len(artists), "items": artists})
}

func (a *API) handleArtist(w http.ResponseWriter, r *http.Request) {
	ar, tracks, albums := a.db.Artist(r.PathValue("id"))
	if ar == nil {
		writeErr(w, 404, "艺术家不存在")
		return
	}
	writeJSON(w, 200, map[string]any{"artist": ar, "albums": albums, "tracks": tracks})
}

func (a *API) handleTracks(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	tracks, _, _ := a.db.Snapshot()
	albumID := q.Get("albumId")
	artistID := q.Get("artistId")
	format := strings.ToLower(q.Get("format"))
	keyword := strings.ToLower(strings.TrimSpace(q.Get("q")))
	showDup := q.Get("dup") == "1"

	out := make([]*Track, 0, len(tracks))
	for _, t := range tracks {
		if t.Hidden && !showDup {
			continue
		}
		if albumID != "" && t.AlbumID != albumID {
			continue
		}
		if artistID != "" && t.ArtistID != artistID {
			continue
		}
		if format != "" && t.Format != format {
			continue
		}
		if keyword != "" && !matchTrack(t, keyword) {
			continue
		}
		out = append(out, t)
	}
	switch q.Get("sort") {
	case "title":
		sort.Slice(out, func(i, j int) bool { return strings.ToLower(out[i].Title) < strings.ToLower(out[j].Title) })
	case "recent":
		sort.Slice(out, func(i, j int) bool { return out[i].AddedAt > out[j].AddedAt })
	case "album":
		sortTracks(out)
	default:
		sortTracks(out)
	}
	limit, offset := pageParams(r, 500)
	writeJSON(w, 200, map[string]any{"total": len(out), "items": pageTracks(out, offset, limit)})
}

func pageTracks(ts []*Track, offset, limit int) []*Track {
	if offset >= len(ts) {
		return []*Track{}
	}
	end := offset + limit
	if end > len(ts) {
		end = len(ts)
	}
	return ts[offset:end]
}

func matchTrack(t *Track, keyword string) bool {
	return strings.Contains(strings.ToLower(t.Title), keyword) ||
		strings.Contains(strings.ToLower(t.Artist), keyword) ||
		strings.Contains(strings.ToLower(t.Album), keyword)
}

func (a *API) handleTrack(w http.ResponseWriter, r *http.Request) {
	t := a.db.Track(r.PathValue("id"))
	if t == nil {
		writeErr(w, 404, "曲目不存在")
		return
	}
	writeJSON(w, 200, t)
}

// deleteResp 把「删了几个、几个文件没删掉」如实拼出来。
// 文件删失败时不能只回 files=0，否则界面显示「已彻底删除（0 个文件）」，
// 而文件还在盘上、重扫又回来，用户只会觉得这功能坏了。
func deleteResp(removed, files, failed int, ferr error) map[string]any {
	out := map[string]any{"ok": true, "removed": removed, "files": files}
	if failed > 0 {
		out["failed"] = failed
		if ferr != nil {
			out["error"] = ferr.Error()
		}
	}
	return out
}

// 删除类操作只动索引，不删磁盘文件（除非显式 ?file=1，这里不开放）。
func (a *API) handleDeleteTrack(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	// 按"同一首歌"整组删：曲库里常有内容相同的重复文件，扫描时只显示一条，
	// 删掉可见那条后下一条会顶上来（看起来像删不掉）。这里一次删干净。
	// ?files=1 时连磁盘文件一起删（默认只动索引）。
	mode := a.deleteModeOf(r)
	withFiles := mode != "lib"
	removed, files, failed, ferr := a.db.DeleteTrackGroupFilesOptEx(id, withFiles, mode == "purge")
	if removed == 0 && errors.Is(ferr, ErrTrackNotFound) {
		writeErr(w, 404, "曲目不存在")
		return
	}
	if removed == 0 && ferr != nil {
		writeErr(w, 500, "删除失败："+ferr.Error())
		return
	}
	writeJSON(w, 200, deleteResp(removed, files, failed, ferr))
}

// maxBatchDelete 一次批量删除的上限。前端「全选」可能勾到上千条，
// 但逐条删文件是同步磁盘操作，太大容易把请求拖到超时。
const maxBatchDelete = 500

// handleBatchDeleteTracks 批量删曲目（POST /api/tracks/batch-delete?mode=...）。
// 语义与单曲删除完全一致：按「同一首歌」整组删，mode 决定只动索引 / 进回收站 / 永久删。
// 单条失败不影响其余条目，最后汇总返回。
func (a *API) handleBatchDeleteTracks(w http.ResponseWriter, r *http.Request) {
	var in struct {
		IDs []string `json:"ids"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 4<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "请求体不是合法 JSON")
		return
	}
	if len(in.IDs) == 0 {
		writeErr(w, 400, "没有选中曲目")
		return
	}
	if len(in.IDs) > maxBatchDelete {
		writeErr(w, 400, "一次最多删 500 首，请分批")
		return
	}
	mode := a.deleteModeOf(r)
	withFiles := mode != "lib"
	removed, files, failed := 0, 0, 0
	var firstErr error
	for _, id := range in.IDs {
		n, f, bad, ferr := a.db.DeleteTrackGroupFilesOptEx(id, withFiles, mode == "purge")
		removed += n
		files += f
		failed += bad
		if firstErr == nil && ferr != nil && !errors.Is(ferr, ErrTrackNotFound) {
			firstErr = ferr
		}
	}
	if removed == 0 && firstErr == nil {
		writeErr(w, 404, "选中的曲目都不存在了")
		return
	}
	a.db.Reindex()
	writeJSON(w, 200, deleteResp(removed, files, failed, firstErr))
}

func (a *API) handleDeleteAlbum(w http.ResponseWriter, r *http.Request) {
	al, tracks := a.db.Album(r.PathValue("id"))
	if al == nil {
		writeErr(w, 404, "专辑不存在")
		return
	}
	mode := a.deleteModeOf(r)
	withFiles := mode != "lib"
	removed, files, failed := 0, 0, 0
	var firstErr error
	for _, t := range tracks {
		n, f, bad, ferr := a.db.DeleteTrackGroupFilesOptEx(t.ID, withFiles, mode == "purge")
		removed += n
		files += f
		failed += bad
		if firstErr == nil && ferr != nil {
			firstErr = ferr
		}
	}
	a.db.Reindex()
	writeJSON(w, 200, deleteResp(removed, files, failed, firstErr))
}

func (a *API) handleDeleteArtist(w http.ResponseWriter, r *http.Request) {
	ar, tracks, _ := a.db.Artist(r.PathValue("id"))
	if ar == nil {
		writeErr(w, 404, "艺术家不存在")
		return
	}
	mode := a.deleteModeOf(r)
	withFiles := mode != "lib"
	removed, files, failed := 0, 0, 0
	var firstErr error
	for _, t := range tracks {
		n, f, bad, ferr := a.db.DeleteTrackGroupFilesOptEx(t.ID, withFiles, mode == "purge")
		removed += n
		files += f
		failed += bad
		if firstErr == nil && ferr != nil {
			firstErr = ferr
		}
	}
	a.db.Reindex()
	writeJSON(w, 200, deleteResp(removed, files, failed, firstErr))
}

func (a *API) handleSearch(w http.ResponseWriter, r *http.Request) {
	keyword := strings.ToLower(strings.TrimSpace(r.URL.Query().Get("q")))
	tracks, albums, artists := a.db.Snapshot()
	if keyword == "" {
		writeJSON(w, 200, map[string]any{"tracks": []any{}, "albums": []any{}, "artists": []any{}})
		return
	}
	var mt []*Track
	for _, t := range tracks {
		if !t.Hidden && matchTrack(t, keyword) {
			mt = append(mt, t)
		}
	}
	var ma []*Album
	for _, al := range albums {
		if strings.Contains(strings.ToLower(al.Name), keyword) || strings.Contains(strings.ToLower(al.Artist), keyword) {
			ma = append(ma, al)
		}
	}
	var mar []*Artist
	for _, ar := range artists {
		if strings.Contains(strings.ToLower(ar.Name), keyword) {
			mar = append(mar, ar)
		}
	}
	if len(mt) > 100 {
		mt = mt[:100]
	}
	writeJSON(w, 200, map[string]any{"tracks": mt, "albums": ma, "artists": mar})
}

// ---------- 媒体 ----------

func (a *API) handleStream(w http.ResponseWriter, r *http.Request) {
	if _, ok := a.db.TokenUser(tokenFrom(r)); !ok {
		http.Error(w, "unauthorized", http.StatusUnauthorized)
		return
	}
	id := r.PathValue("id")
	if id == "" {
		id = r.URL.Query().Get("trackId")
	}
	t := a.db.Track(id)
	if t == nil {
		http.NotFound(w, r)
		return
	}
	a.serveFile(w, r, t)
}

// localForOnline 返回可以顶替这条在线曲目的本地曲目（没有就 nil）。
//
// 判据只有两条：同源同 id（下载时记下的映射，不做标题猜测），以及文件确实还在。
// 文件被删掉/移动后必须回落到在线取流，否则用户点到的是 404。
func (a *API) localForOnline(t *Track) *Track {
	if t == nil || t.OnlineSource == "" {
		return nil
	}
	local := a.db.LocalTrackForOnline(t.OnlineSource, t.OnlineID)
	if local == nil {
		return nil
	}
	if fi, err := os.Stat(local.Path); err != nil || fi.IsDir() {
		return nil
	}
	return local
}

// serveFile 输出音频本体，走 http.ServeContent：
// Range / If-Range / 206 分段全部由标准库处理，播放器拖动进度条才能秒响应。
func (a *API) serveFile(w http.ResponseWriter, r *http.Request, t *Track) {
	// 在线虚拟曲目没有本地文件，播放（含 Range）走在线取流回环代理。
	if t.OnlineSource != "" {
		// 但这首已经下载过时优先放本地文件：同一首（同源同 id）在库里就不要再走在线。
		// 走本地才能享受 Range/转码/离线可用，也省掉一次回环代理。
		if local := a.localForOnline(t); local != nil {
			a.serveFile(w, r, local)
			return
		}
		a.serveOnline(w, r, t)
		return
	}
	// 浏览器放不了的格式（ape/wma/dsf…）可请求 ?format=mp3 走 ffmpeg 实时转码
	if f := r.URL.Query().Get("format"); f != "" && a.ff() != "" && !strings.EqualFold(f, t.Format) {
		a.serveTranscode(w, r, t, f)
		return
	}
	// 没点名格式时按容器自动判断：源文件原样发给能放的浏览器，
	// 浏览器放不了的（ape/wma/dsf/dff/wv/tak）现场转成 mp3 再发。
	// 下载（download=1）永远给原文件，转码只服务于「播放」。
	if a.ff() != "" && r.URL.Query().Get("download") != "1" && !webPlayableFormat(t.Path, t.Format) {
		if _, ok := a.db.TokenUser(tokenFrom(r)); ok {
			logf("[transcode] %s 是 %s，浏览器放不了，按播放转码", t.Title, firstNonEmpty(t.Format, filepath.Ext(t.Path)))
		}
		a.serveTranscode(w, r, t, a.playbackTranscodeFormat())
		return
	}
	f, err := os.Open(t.Path)
	if err != nil {
		http.Error(w, "文件不可读", http.StatusNotFound)
		return
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil {
		http.Error(w, "stat 失败", 500)
		return
	}
	w.Header().Set("Content-Type", mimeForExt(filepath.Ext(t.Path)))
	w.Header().Set("Accept-Ranges", "bytes")
	if r.URL.Query().Get("download") == "1" {
		w.Header().Set("Content-Disposition", "attachment; filename=\""+sanitizeFilename(t.Artist+" - "+t.Title+filepath.Ext(t.Path))+"\"")
	}
	http.ServeContent(w, r, t.Title, st.ModTime(), f)
}

// transcodeSem 限制同时运行的 ffmpeg 进程数。
//
// 每个转码请求都会 fork 一个 ffmpeg，一首 flac 转 320k 就吃掉一整个核；以前没有上限，
// 客户端反复拖进度条（每次拖动都是一条新的 /stream?format= 请求）就能把机器打满，
// 表现是「拖动几次之后整台机器卡住」。等不到槽位的请求宁可快速失败让播放器退避。
var transcodeSem = make(chan struct{}, transcodeMax())

// transcodeMax 取并发上限，缺省 3（够两三个客户端同时听，又不至于吃满四核）。
func transcodeMax() int {
	if v := strings.TrimSpace(os.Getenv("SY_TRANSCODE_MAX")); v != "" {
		if n, err := strconv.Atoi(v); err == nil && n > 0 {
			return n
		}
	}
	return 3
}

// serveTranscode 用 ffmpeg 边转边发（无 Range，播放器会按顺序拉流）。
func (a *API) serveTranscode(w http.ResponseWriter, r *http.Request, t *Track, format string) {
	st := a.db.Settings()
	bitrate := firstNonEmpty(r.URL.Query().Get("bitrate"), st.TranscodeBitrate, "192k")
	var codec, mime, container string
	switch strings.ToLower(format) {
	case "mp3":
		codec, mime, container = "libmp3lame", "audio/mpeg", "mp3"
	case "aac", "m4a":
		codec, mime, container = "aac", "audio/aac", "adts"
	case "opus", "ogg":
		codec, mime, container = "libopus", "audio/ogg", "ogg"
	default:
		writeErr(w, 400, "不支持的转码格式："+format)
		return
	}
	args := []string{"-hide_banner", "-loglevel", "error", "-nostdin", "-i", t.Path,
		"-vn", "-c:a", codec, "-b:a", bitrate, "-f", container, "pipe:1"}

	// 先抢一个槽位：最多等 3 秒，等不到就 503（带上 Retry-After 让播放器自己退避）。
	timer := time.NewTimer(3 * time.Second)
	defer timer.Stop()
	select {
	case transcodeSem <- struct{}{}:
		defer func() { <-transcodeSem }()
	case <-timer.C:
		w.Header().Set("Retry-After", "2")
		writeErr(w, http.StatusServiceUnavailable, "转码并发已满，请稍后重试")
		return
	case <-r.Context().Done():
		return
	}

	cmd := exec.CommandContext(r.Context(), a.ff(), args...)
	var stderr strings.Builder
	cmd.Stderr = &stderr
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		writeErr(w, 500, "转码初始化失败")
		return
	}
	w.Header().Set("Content-Type", mime)
	w.Header().Set("Cache-Control", "no-store")
	if err := cmd.Start(); err != nil {
		writeErr(w, 500, "转码进程启动失败")
		return
	}
	// 不管正常结束、客户端断开还是写失败，都必须回收子进程：
	// 以前写失败那条分支直接 return，Wait 从不执行，僵尸进程会一路攒到重启。
	defer func() {
		if werr := cmd.Wait(); werr != nil {
			logf("[transcode] %s -> %s 失败: %v %s", t.Title, format, werr, strings.TrimSpace(stderr.String()))
		}
	}()
	buf := make([]byte, 64<<10)
	for {
		n, rerr := stdout.Read(buf)
		if n > 0 {
			if _, werr := w.Write(buf[:n]); werr != nil {
				cmd.Process.Kill()
				return
			}
			if f, ok := w.(http.Flusher); ok {
				f.Flush()
			}
		}
		if rerr != nil {
			break
		}
	}
}

func sanitizeFilename(s string) string {
	rep := strings.NewReplacer("\"", "", "\\", "", "/", "-", "\n", "", "\r", "")
	return rep.Replace(s)
}

func mimeForExt(ext string) string {
	switch strings.ToLower(ext) {
	case ".mp3":
		return "audio/mpeg"
	case ".flac":
		return "audio/flac"
	case ".m4a", ".mp4":
		return "audio/mp4"
	case ".aac":
		return "audio/aac"
	case ".ogg":
		return "audio/ogg"
	case ".opus":
		return "audio/opus"
	case ".wav":
		return "audio/wav"
	}
	return "application/octet-stream"
}

func (a *API) serveCoverKey(w http.ResponseWriter, r *http.Request, key string) {
	if key == "" {
		w.WriteHeader(404)
		return
	}
	p, ok := a.covers.Path(key)
	if !ok {
		w.WriteHeader(404)
		return
	}
	w.Header().Set("Cache-Control", "public, max-age=604800, immutable")
	http.ServeFile(w, r, p)
}

// 封面以前是匿名可取的：key 是内容哈希，虽然不好猜，但拿到一次就能无限次
// 从公网拉取（还会被搜索引擎/图床缓存）。网页端的 <img> 本来就带 ?token=，
// Subsonic 那条链路有自己的 u/t/s 认证并直接调 serveCoverKey，不受这里影响。
func (a *API) handleCover(w http.ResponseWriter, r *http.Request) {
	if _, ok := a.db.TokenUser(tokenFrom(r)); !ok {
		http.Error(w, "unauthorized", http.StatusUnauthorized)
		return
	}
	a.serveCoverKey(w, r, r.PathValue("key"))
}

func (a *API) handleCoverQuery(w http.ResponseWriter, r *http.Request) {
	if _, ok := a.db.TokenUser(tokenFrom(r)); !ok {
		http.Error(w, "unauthorized", http.StatusUnauthorized)
		return
	}
	a.serveCoverKey(w, r, r.URL.Query().Get("key"))
}

func (a *API) handleLyric(w http.ResponseWriter, r *http.Request) {
	if _, ok := a.db.TokenUser(tokenFrom(r)); !ok {
		http.Error(w, "unauthorized", 401)
		return
	}
	t := a.db.Track(r.PathValue("id"))
	if t == nil {
		writeErr(w, 404, "曲目不存在")
		return
	}
	writeJSON(w, 200, map[string]any{"lyric": a.lyricForTrack(t)})
}

func (a *API) handleLyricQuery(w http.ResponseWriter, r *http.Request) {
	if _, ok := a.db.TokenUser(tokenFrom(r)); !ok {
		http.Error(w, "unauthorized", 401)
		return
	}
	t := a.db.Track(r.URL.Query().Get("trackId"))
	if t == nil {
		writeJSON(w, 200, map[string]any{"lyric": ""})
		return
	}
	writeJSON(w, 200, map[string]any{"lyric": a.lyricForTrack(t)})
}

// ---------- 收藏 ----------

func (a *API) handleFavorites(w http.ResponseWriter, r *http.Request) {
	user, _ := r.Context().Value(userKey).(string)
	favs := a.db.FavoriteIDsFor(user)
	tracks, _, _ := a.db.Snapshot()
	out := make([]*Track, 0, len(favs))
	for _, t := range tracks {
		if _, ok := favs[t.ID]; ok && !t.Hidden {
			out = append(out, t)
		}
	}
	sort.Slice(out, func(i, j int) bool { return favs[out[i].ID] > favs[out[j].ID] })
	writeJSON(w, 200, map[string]any{"total": len(out), "items": out})
}

func (a *API) handleFavorite(w http.ResponseWriter, r *http.Request) {
	var in struct {
		TrackID string `json:"trackId"`
		On      *bool  `json:"on"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	on := true
	if in.On != nil {
		on = *in.On
	}
	user, _ := r.Context().Value(userKey).(string)
	if !a.db.SetFavoriteFor(user, in.TrackID, on) {
		writeErr(w, 404, "曲目不存在")
		return
	}
	writeJSON(w, 200, map[string]any{"trackId": in.TrackID, "on": on})
}

// ---------- 歌单 ----------

func (a *API) handlePlaylists(w http.ResponseWriter, r *http.Request) {
	user, _ := r.Context().Value(userKey).(string)
	isAdmin := a.db.IsAdmin(user)
	ps := a.db.Playlists()
	out := make([]map[string]any, 0, len(ps))
	for _, p := range ps {
		// 自己的 + owner 为空的历史歌单；管理员可以看全部
		if !isAdmin && p.Owner != "" && p.Owner != user {
			continue
		}
		out = append(out, map[string]any{"id": p.ID, "name": p.Name, "comment": p.Comment, "trackCount": len(p.TrackIDs), "updatedAt": p.UpdatedAt, "cover": a.playlistCoverURL(p)})
	}
	writeJSON(w, 200, map[string]any{"total": len(out), "items": out})
}

// playlistCoverURL 给前端一个能直接塞进 <img src> 的地址：
// 「从在线歌单导入」的歌单用源封面，走 /api/proxy/image 代取（图床有防盗链）；
// 本地歌单没有源封面，就用第一首曲目的封面——歌单一首歌都没有时返回空串，
// 前端画占位图标。以前歌单卡片根本没图，看起来像「图片没同步」。
func (a *API) playlistCoverURL(p *Playlist) string {
	if p == nil {
		return ""
	}
	if strings.TrimSpace(p.Cover) != "" {
		return "/api/proxy/image?url=" + url.QueryEscape(strings.TrimSpace(p.Cover))
	}
	_, tracks := a.db.Playlist(p.ID)
	for _, t := range tracks {
		if t != nil && t.CoverKey != "" {
			return "/api/cover/" + t.CoverKey
		}
	}
	// 全是虚拟曲目时本地没有任何 CoverKey，退到第一首在源站的封面地址。
	for _, t := range tracks {
		if t != nil && strings.TrimSpace(t.OnlineCover) != "" {
			return "/api/proxy/image?url=" + url.QueryEscape(strings.TrimSpace(t.OnlineCover))
		}
	}
	return ""
}

func (a *API) handleCreatePlaylist(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Name     string   `json:"name"`
		TrackIDs []string `json:"trackIds"`
	}
	json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in)
	if strings.TrimSpace(in.Name) == "" {
		writeErr(w, 400, "歌单名不能为空")
		return
	}
	user, _ := r.Context().Value(userKey).(string)
	p := a.db.CreatePlaylist(strings.TrimSpace(in.Name), user)
	if len(in.TrackIDs) > 0 {
		a.db.UpdatePlaylist(p.ID, func(pl *Playlist) bool {
			pl.TrackIDs = append(pl.TrackIDs, in.TrackIDs...)
			return true
		})
	}
	writeJSON(w, 200, p)
}

func (a *API) handlePlaylist(w http.ResponseWriter, r *http.Request) {
	p, tracks := a.db.Playlist(r.PathValue("id"))
	if p == nil {
		writeErr(w, 404, "歌单不存在")
		return
	}
	if !a.canEditPlaylist(r, p) {
		writeErr(w, 403, "无权访问该歌单")
		return
	}
	writeJSON(w, 200, map[string]any{"playlist": p, "tracks": tracks, "cover": a.playlistCoverURL(p)})
}

// canEditPlaylist 歌单归属校验：owner 为空的历史歌单人人可用，
// 否则只有 owner 本人和管理员能读改。
func (a *API) canEditPlaylist(r *http.Request, p *Playlist) bool {
	user, _ := r.Context().Value(userKey).(string)
	if p.Owner == "" || p.Owner == user {
		return true
	}
	return a.db.IsAdmin(user)
}

func (a *API) handleUpdatePlaylist(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Name    string `json:"name"`
		Comment string `json:"comment"`
	}
	json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in)
	if p, _ := a.db.Playlist(r.PathValue("id")); p != nil && !a.canEditPlaylist(r, p) {
		writeErr(w, 403, "无权修改该歌单")
		return
	}
	ok := a.db.UpdatePlaylist(r.PathValue("id"), func(p *Playlist) bool {
		if in.Name != "" {
			p.Name = in.Name
		}
		p.Comment = in.Comment
		return true
	})
	if !ok {
		writeErr(w, 404, "歌单不存在")
		return
	}
	writeJSON(w, 200, map[string]any{"ok": true})
}

func (a *API) handleDeletePlaylist(w http.ResponseWriter, r *http.Request) {
	if p, _ := a.db.Playlist(r.PathValue("id")); p != nil && !a.canEditPlaylist(r, p) {
		writeErr(w, 403, "无权删除该歌单")
		return
	}
	if !a.db.DeletePlaylist(r.PathValue("id")) {
		writeErr(w, 404, "歌单不存在")
		return
	}
	writeJSON(w, 200, map[string]any{"ok": true})
}

func (a *API) handlePlaylistAdd(w http.ResponseWriter, r *http.Request) {
	var in struct {
		TrackIDs []string `json:"trackIds"`
		TrackID  string   `json:"trackId"`
		// 在线搜索结果的那一行没有本地文件：前端把 source/id/名字一起带上来，
		// 这里先登记成「虚拟曲目」再进歌单。不然 UpdatePlaylist 收尾会把 byID
		// 里查不到的 id 当成脏数据当场剪掉——表现就是「提示加入成功、歌单还是空的」。
		Track *importTrack `json:"track"`
	}
	json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in)
	ids := in.TrackIDs
	if in.TrackID != "" {
		ids = append(ids, in.TrackID)
	}
	if t := in.Track; t != nil && strings.TrimSpace(t.Source) != "" && strings.TrimSpace(t.ID) != "" {
		id := onlineTrackID(t.Source, t.ID)
		if a.db.Track(id) == nil {
			a.db.AddOnlineTrack(&Track{
				ID:           id,
				Title:        t.Name,
				Artist:       NormalizeArtistField(a.db.DataDir(), t.Singer),
				Album:        t.Album,
				Duration:     int(t.DurationS),
				Format:       "mp3",
				Size:         int64(t.DurationS * 16000),
				AddedAt:      nowUnix(),
				OnlineSource: t.Source,
				OnlineID:     t.ID,
				// 虚拟曲目没有本地文件，封面只能靠源站地址记住：
				// 漏了这个字段，从「加入歌单」进来的歌全是灰占位（与收藏链路不一致）。
				OnlineCover: strings.TrimSpace(t.Cover),
			})
		}
		ids = append(ids, id)
	}
	if len(ids) == 0 {
		writeErr(w, 400, "没有要添加的曲目")
		return
	}
	if p, _ := a.db.Playlist(r.PathValue("id")); p != nil && !a.canEditPlaylist(r, p) {
		writeErr(w, 403, "无权修改该歌单")
		return
	}
	added := 0
	ok := a.db.UpdatePlaylist(r.PathValue("id"), func(p *Playlist) bool {
		seen := map[string]bool{}
		for _, id := range p.TrackIDs {
			seen[id] = true
		}
		for _, id := range ids {
			if !seen[id] {
				p.TrackIDs = append(p.TrackIDs, id)
				seen[id] = true
				added++
			}
		}
		return true
	})
	if !ok {
		writeErr(w, 404, "歌单不存在")
		return
	}
	writeJSON(w, 200, map[string]any{"ok": true, "added": added})
}

func (a *API) handlePlaylistRemove(w http.ResponseWriter, r *http.Request) {
	tid := r.PathValue("trackId")
	if p, _ := a.db.Playlist(r.PathValue("id")); p != nil && !a.canEditPlaylist(r, p) {
		writeErr(w, 403, "无权修改该歌单")
		return
	}
	ok := a.db.UpdatePlaylist(r.PathValue("id"), func(p *Playlist) bool {
		out := p.TrackIDs[:0]
		for _, id := range p.TrackIDs {
			if id != tid {
				out = append(out, id)
			}
		}
		p.TrackIDs = out
		return true
	})
	if !ok {
		writeErr(w, 404, "歌单不存在")
		return
	}
	writeJSON(w, 200, map[string]any{"ok": true})
}

// ---------- 历史 ----------

func (a *API) handleHistory(w http.ResponseWriter, r *http.Request) {
	limit, _ := strconv.Atoi(r.URL.Query().Get("limit"))
	user, _ := r.Context().Value(userKey).(string)
	writeJSON(w, 200, map[string]any{"items": a.db.HistoryFor(user, limit)})
}

func (a *API) handleAddHistory(w http.ResponseWriter, r *http.Request) {
	var in struct {
		TrackID  string `json:"trackId"`
		Position int    `json:"position"`
		Source   string `json:"source"`
	}
	json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in)
	if a.db.Track(in.TrackID) == nil {
		writeErr(w, 404, "曲目不存在")
		return
	}
	user, _ := r.Context().Value(userKey).(string)
	a.db.AddHistory(HistoryEntry{TrackID: in.TrackID, At: time.Now().Unix(), Source: in.Source, Position: in.Position, User: user})
	writeJSON(w, 200, map[string]any{"ok": true})
}

// ---------- 扫描 ----------

func (a *API) handleScan(w http.ResponseWriter, r *http.Request) {
	// ?force=1 忽略「文件没变就跳过」：改了标签兜底规则之后，老记录只能靠强制重读刷新。
	force := r.URL.Query().Get("force") == "1"
	started := false
	if force {
		started = a.sc.StartForce()
	} else {
		started = a.sc.Start()
	}
	if started {
		// 扫描是异步的，刚 Start 时表里还是旧数据：延时 10 秒再补封面，
		// 并且等扫描真正结束（大库不止 10 秒）。后台跑，不阻塞这个请求。
		go a.afterScanCoverEnrich()
	}
	writeJSON(w, 200, map[string]any{"started": started, "force": force, "state": a.sc.State()})
}

// handleScanStop 手动停止正在跑的扫描（大库全量扫描要几分钟，此前只能干等）。
// 停止是「扫到哪算哪」：已入库的照样重建索引并落盘，但不做删除清理。
func (a *API) handleScanStop(w http.ResponseWriter, r *http.Request) {
	stopped := a.sc.Stop()
	writeJSON(w, 200, map[string]any{"stopping": stopped, "state": a.sc.State()})
}

func (a *API) handleScanState(w http.ResponseWriter, r *http.Request) {
	st := a.sc.State()
	// 进程刚起来还没扫过时，回放上次落盘的扫描结果，
	// 否则界面会显示「扫描：0 首」而曲库里明明有歌。
	if !st.Running && st.Total == 0 {
		if last := a.db.LastScan(); last.Total > 0 {
			st = last
		}
	}
	writeJSON(w, 200, st)
}

// ---------- 曲库目录 ----------

func (a *API) handleRoots(w http.ResponseWriter, r *http.Request) {
	tracks, _, _ := a.db.Snapshot()
	count := map[string]int{}
	for _, t := range tracks {
		if t.Hidden {
			continue // 重复副本不计入目录曲目数，避免和首页数字对不上
		}
		count[t.Root]++
	}
	items := make([]map[string]any, 0)
	for _, root := range a.db.Roots() {
		st, err := os.Stat(root)
		items = append(items, map[string]any{
			"path":       root,
			"trackCount": count[root],
			"available":  err == nil && st.IsDir(),
		})
	}
	writeJSON(w, 200, map[string]any{"items": items})
}

func (a *API) handleAddRoot(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Path string `json:"path"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	p := strings.TrimSpace(in.Path)
	if p == "" {
		writeErr(w, 400, "目录不能为空")
		return
	}
	if err := plausibleLibraryRoot(p); err != nil {
		writeErr(w, 400, err.Error())
		return
	}
	abs, err := filepath.Abs(p)
	if err != nil {
		writeErr(w, 400, "路径非法")
		return
	}
	st, err := os.Stat(abs)
	if err != nil || !st.IsDir() {
		writeErr(w, 400, "目录不存在或不可访问："+abs)
		return
	}
	added := a.db.AddRoot(abs)
	if added {
		a.sc.Start()
	}
	writeJSON(w, 200, map[string]any{"added": added, "path": abs, "scanning": added})
}

func (a *API) handleRemoveRoot(w http.ResponseWriter, r *http.Request) {
	p := r.URL.Query().Get("path")
	if p == "" {
		writeErr(w, 400, "缺少 path 参数")
		return
	}
	removed := a.db.RemoveRoot(p)
	writeJSON(w, 200, map[string]any{"removed": removed, "path": p})
}

// handleFolders 按目录浏览：返回当前层子目录（含曲目数）与本层曲目。
func (a *API) handleFolders(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	roots := a.db.Roots()
	root := strings.TrimSpace(q.Get("root"))
	if root == "" {
		if len(roots) > 0 {
			root = roots[0]
		}
	} else if !withinAnyRoot(root, roots) {
		// root 来自查询参数，以前完全不校验：传 ../../ 或别的盘符就能列任意目录
		writeErr(w, 403, "目录不在曲库范围内")
		return
	}
	subRaw := q.Get("path")
	sub, err := sanitizeSub(subRaw)
	if err != nil {
		writeErr(w, 400, "路径非法")
		return
	}
	tracks, _, _ := a.db.Snapshot()

	dirs := map[string]int{}
	own := make([]*Track, 0)
	for _, t := range tracks {
		if root != "" && t.Root != root {
			continue
		}
		rel := t.RelPath
		if sub != "" {
			if rel == sub {
				own = append(own, t)
				continue
			}
			if !strings.HasPrefix(rel, sub+"/") {
				continue
			}
			rel = strings.TrimPrefix(rel, sub+"/")
		}
		if i := strings.IndexByte(rel, '/'); i >= 0 {
			dirs[rel[:i]]++
		} else {
			own = append(own, t)
		}
	}
	// 目录浏览要"自动列出目录"：索引里没有的空目录/新目录也要出现，
	// 否则刚建的目录在网页上根本看不到。
	absDir, err := joinUnder(root, sub)
	if err != nil {
		writeErr(w, 403, "目录不在曲库范围内")
		return
	}
	if entries, err := os.ReadDir(absDir); err == nil {
		for _, e := range entries {
			if !e.IsDir() {
				continue
			}
			name := e.Name()
			if strings.HasPrefix(name, ".") || name == "@eaDir" || name == "#recycle" || name == "lost+found" {
				continue
			}
			if _, ok := dirs[name]; !ok {
				dirs[name] = 0
			}
		}
	}
	paths := make([]string, 0, len(dirs))
	for k := range dirs {
		paths = append(paths, k)
	}
	sort.Strings(paths)
	list := make([]map[string]any, 0, len(paths))
	for _, name := range paths {
		child := name
		if sub != "" {
			child = sub + "/" + name
		}
		list = append(list, map[string]any{"name": name, "path": child, "trackCount": dirs[name]})
	}
	sortTracks(own)
	writeJSON(w, 200, map[string]any{
		"root":   root,
		"path":   sub,
		"dirs":   list,
		"tracks": own,
		"total":  len(own) + len(list),
	})
}

// ---------- 工具 ----------

// fsAllowed 限定目录浏览范围（设置页「浏览」用）。
//
// 以前对任意 `X:\…` 直接 return true，等于把整台 Windows 的目录树开放给
// 任何能调 /api/fs/dirs 的账号。现在只放行三类：
//  1. 已配置曲库根之内；
//  2. 曲库根的祖先链（否则用户没法从根往上走一层再选别处）；
//  3. 常见媒体挂载点。
func (a *API) fsAllowed(abs string) bool {
	clean, err := canonPath(abs)
	if err != nil {
		return false
	}
	roots := a.db.Roots()
	if withinAnyRoot(clean, roots) {
		return true
	}
	// 祖先链：clean 是某个 root 的上级（逐级往上，直到盘符根）
	for _, r := range roots {
		if r == "" {
			continue
		}
		if pathWithin(clean, r) {
			return true
		}
	}
	candidates := append([]string{}, roots...)
	candidates = append(candidates, "/music", "/mnt", "/media", "/vol", "/data", "/home")
	for _, base := range candidates {
		if base == "" {
			continue
		}
		if pathWithin(base, clean) || pathWithin(clean, base) {
			return true
		}
	}
	// 兜底：只允许盘符/POSIX 根本身，用于从最顶层开始往下选
	if trimSep(clean) == trimSep(filepath.VolumeName(clean)+string(filepath.Separator)) {
		return true
	}
	return false
}

// handleFSDirs 列出服务器上的目录，供设置页"浏览"选目录。
func (a *API) handleFSDirs(w http.ResponseWriter, r *http.Request) {
	p := strings.TrimSpace(r.URL.Query().Get("path"))
	if p == "" {
		p = "/"
		if len(a.db.Roots()) > 0 {
			p = filepath.Dir(a.db.Roots()[0])
		}
	}
	abs, err := filepath.Abs(p)
	if err != nil {
		writeErr(w, 400, "路径非法")
		return
	}
	if !a.fsAllowed(abs) {
		writeErr(w, 403, "不在允许浏览的范围内")
		return
	}
	entries, err := os.ReadDir(abs)
	if err != nil {
		writeErr(w, 400, "目录不可读："+err.Error())
		return
	}
	dirs := make([]map[string]any, 0)
	for _, e := range entries {
		if !e.IsDir() {
			continue
		}
		name := e.Name()
		if strings.HasPrefix(name, ".") || name == "@eaDir" || name == "#recycle" || name == "lost+found" {
			continue
		}
		dirs = append(dirs, map[string]any{"name": name, "path": filepath.Join(abs, name)})
	}
	sort.Slice(dirs, func(i, j int) bool {
		return dirs[i]["name"].(string) < dirs[j]["name"].(string)
	})
	parent := filepath.Dir(abs)
	if parent == abs {
		parent = ""
	}
	writeJSON(w, 200, map[string]any{"path": abs, "parent": parent, "dirs": dirs})
}

// SetLogFile 把启动时打开的日志文件交给 API，供「设置 → 日志与诊断」查看尾部。
func (a *API) SetLogFile(lf *LogFile, path string) {
	a.logFile, a.logPath = lf, path
}

// handleLogs 返回服务端日志的尾部若干行。
// 为什么只给管理员：日志里有完整路径、在线源地址和错误细节，普通账号不该看。
func (a *API) handleLogs(w http.ResponseWriter, r *http.Request) {
	n := 200
	if v := strings.TrimSpace(r.URL.Query().Get("tail")); v != "" {
		if k, err := strconv.Atoi(v); err == nil && k > 0 {
			n = k
		}
	}
	if n > 2000 {
		n = 2000
	}
	out := map[string]any{"lines": []string{}, "enabled": a.logFile != nil, "path": a.logPath}
	if a.logFile == nil {
		// 只写 stderr 的构建（控制台模式启动失败等）：不是错误，只是没有文件可读。
		writeJSON(w, 200, out)
		return
	}
	lines, err := a.logFile.Tail(n)
	if err != nil {
		writeErr(w, 500, "读日志失败："+err.Error())
		return
	}
	if lines == nil {
		lines = []string{}
	}
	out["lines"] = lines
	writeJSON(w, 200, out)
}

func writeJSON(w http.ResponseWriter, status int, data any) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	json.NewEncoder(w).Encode(map[string]any{"code": 0, "message": "ok", "data": data})
}

func writeErr(w http.ResponseWriter, status int, msg string) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.WriteHeader(status)
	json.NewEncoder(w).Encode(map[string]any{"code": status, "message": msg})
}

func pageParams(r *http.Request, defLimit int) (limit, offset int) {
	q := r.URL.Query()
	limit = defLimit
	offset = 0
	if v, err := strconv.Atoi(q.Get("limit")); err == nil && v > 0 && v <= 5000 {
		limit = v
	}
	if v, err := strconv.Atoi(q.Get("offset")); err == nil && v >= 0 {
		offset = v
	}
	return
}
