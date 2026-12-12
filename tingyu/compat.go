package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/hex"
	"encoding/json"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

// ---- merged from compat.go ----

// 飞牛音乐「官方协议」兼容层。
//
// 背景：官方 Web/Android 客户端走的是 https://{host}/music/api/v1/*，契约见
// docs/fnmusic-official-api.md（源自 seasonyuu/FnMusic 的逆向调研）。第三方客户端
// 与官方 App 都允许填自定义地址，所以只要这套端点对得上，App 就能直连听屿。
//
// 设计取舍：
//   - 不校验 authx 签名（那是客户端自证"像官方客户端"，服务端可以宽松），只认
//     Cookie music-token / Authorization Bearer；
//   - 响应统一 {code,msg,data} 信封，HTTP 200 + code!=0 也算失败（客户端按 code 分支）；
//   - 参数名大小写按官方来：列表用 guid，歌词用 trackGUID，歌单写用 guid/trackGUIDs。

const (
	compatServerName = "听屿"
)

// 官方 App 用 /sys/config 的 serverVersion / mediasrvVersion 判「服务端应用版本过低」。
// 实测真机 1.1.19（2026-11-12 抓包）已被新版 App 判为过低，所以默认报一个足够新的版本；
// 需要跟客户端重新对齐时用 SY_COMPAT_VERSION / SY_COMPAT_MEDIA_VERSION 覆盖，不必重新编译。
// folderView 能力要求 >= 1.0.10，这里远高于它。
//
// 三个版本号的默认值收在 compatVersionDefault 一处：以前三个字面量各写一遍 "1.9.9"，
// 跟客户端对齐时改漏一个，就会出现「serverVersion 说 1.9.9、mediasrvVersion 还是旧值」
// 的半升级状态，App 于是时而能删时而报「版本过低」。
const compatVersionDefault = "1.9.9"

var (
	compatAPIVersion = envStr("SY_COMPAT_VERSION", compatVersionDefault)
	// 媒体服务版本必须是三段号。依据：第三方客户端 FnMusic 的
	// MusicServerCapabilities.kt 用 `^v?(\d+)\.(\d+)\.(\d+)(?:[-+].*)?$` 匹配
	// serverVersion，它的单测明确把 "1.0.11.1"（四段）列为 **false**——
	// 四段号在客户端解析不出来，直接落进「未知 = 过旧」分支，于是点删除就弹
	// 「音乐应用版本过低，请前往 NAS 升级应用」，而且一个请求都不发。
	compatMediaVersion = envStr("SY_COMPAT_MEDIA_VERSION", compatVersionDefault)
	// NAS 系统版本：客户端也可能拿它做过低判断，别用 0.9.x 这种偏小的值
	compatSystemVersion = envStr("SY_COMPAT_SYSTEM_VERSION", compatVersionDefault)
	// 整型版本码：客户端的版本比较可能落在 build code 这类整数上，
	// 取 0 就等于「过低」，所以给一个足够大的值。
	compatVersionCode = envInt("SY_COMPAT_VERSION_CODE", 999999999)
)

func (a *API) compatRoutes(mux *http.ServeMux) {
	// 系统 / 登录
	// check-update 是 App 判断「NAS 端版本」的接口，两个前缀都注册：
	// 它请求的是顶层 /api/v1/check-update（不带 /music），以前落到 SPA 返回 HTML。
	mux.HandleFunc("GET /api/v1/check-update", compatCheckUpdate)
	mux.HandleFunc("GET /music/api/v1/check-update", compatCheckUpdate)
	// 远程访问探测：同一批顶层接口，缺了会让 App 走兜底 HTML
	mux.HandleFunc("GET /api/v1/visit/info", compatVisitInfo)
	mux.HandleFunc("GET /api/v1/visit/domain", compatVisitInfo)
	mux.HandleFunc("GET /api/v1/fn/con", compatVisitInfo)
	// App 的 trim-network 层（UA: trim-network/0.1.x）会在登录前探这个路径判断
	// 这台 NAS 的「连接模式」。以前没人注册 → 404，日志里是唯一一条 404。
	mux.HandleFunc("GET /trimcon", a.compatTrimcon)
	mux.HandleFunc("POST /trimcon", a.compatTrimcon)
	mux.HandleFunc("GET /trimcon/", a.compatTrimcon)
	mux.HandleFunc("GET /music/api/v1/initialization/state", a.compatPublic(a.compatInitState))
	mux.HandleFunc("GET /music/api/v1/sys/config", a.compatPublic(a.compatSysConfig))
	// 关于页读服务版本走这里；之前 404，导致版本显示空、被判「版本过低」
	mux.HandleFunc("GET /music/api/v1/sys/info", a.compatPublic(a.compatSysInfo))
	// 静态资源清单：客户端启动必查，404 会让它以为服务端资源缺失
	mux.HandleFunc("GET /music/static/assets/config/assets-manifest.json", compatAssetsManifest)
	mux.HandleFunc("GET /music/static/config/assets-manifest.json", compatAssetsManifest)
	mux.HandleFunc("GET /music/api/v1/settings/server", a.compatAuth(a.compatSettingsServer))
	mux.HandleFunc("POST /music/api/v1/user/logout", a.compatPublic(a.compatLogout))
	// 与 /api/auth/login 同理：登录态建立接口要挡住跨站提交。
	mux.HandleFunc("POST /music/api/v1/user/password-login", a.originGuard(a.compatLogin))
	mux.HandleFunc("GET /music/api/v1/user/me", a.compatAuth(a.compatMe))
	mux.HandleFunc("GET /music/api/v1/shared-library/list", a.compatAuth(a.compatSharedLibrary))
	mux.HandleFunc("GET /music/api/v1/task/list", a.compatAuth(a.compatTaskList))

	// 曲库
	mux.HandleFunc("GET /music/api/v1/track/list", a.compatAuth(a.compatTrackList))
	mux.HandleFunc("GET /music/api/v1/track/roam-start", a.compatAuth(a.compatRoamStart))
	mux.HandleFunc("GET /music/api/v1/track/roam-next", a.compatRoamOne(1))
	mux.HandleFunc("GET /music/api/v1/track/roam-previous", a.compatRoamOne(-1))
	mux.HandleFunc("GET /music/api/v1/track/metadata", a.compatAuth(a.compatTrackMeta))
	mux.HandleFunc("GET /music/api/v1/track/audio-info", a.compatAuth(a.compatAudioInfo))
	mux.HandleFunc("POST /music/api/v1/track/delete", a.compatAdmin(a.compatTrackDelete))
	mux.HandleFunc("GET /music/api/v1/track/stream", a.compatAuth(a.compatStream))
	mux.HandleFunc("GET /music/api/v1/track/album-detail/list", a.compatAuth(a.compatAlbumTracks))
	mux.HandleFunc("GET /music/api/v1/track/artist-detail/list", a.compatAuth(a.compatArtistTracks))
	mux.HandleFunc("GET /music/api/v1/track/playlist-detail/list", a.compatAuth(a.compatPlaylistTracks))

	mux.HandleFunc("GET /music/api/v1/album/list", a.compatAuth(a.compatAlbumList))
	mux.HandleFunc("GET /music/api/v1/album/detail", a.compatAuth(a.compatAlbumDetail))
	mux.HandleFunc("GET /music/api/v1/artist/list", a.compatAuth(a.compatArtistList))
	mux.HandleFunc("GET /music/api/v1/artist/detail", a.compatAuth(a.compatArtistDetail))
	mux.HandleFunc("GET /music/api/v1/album/artist-detail/list", a.compatAuth(a.compatArtistAlbums))
	mux.HandleFunc("GET /music/api/v1/genre/list", a.compatAuth(a.compatGenreList))

	mux.HandleFunc("GET /music/api/v1/playlist/list", a.compatAuth(a.compatPlaylistList))
	mux.HandleFunc("GET /music/api/v1/playlist/detail", a.compatAuth(a.compatPlaylistDetail))
	mux.HandleFunc("GET /music/api/v1/playlist/batch-detail", a.compatAuth(a.compatPlaylistBatch))

	// 搜索
	mux.HandleFunc("GET /music/api/v1/search/track", a.compatAuth(a.compatSearchTrack))
	mux.HandleFunc("GET /music/api/v1/search/album", a.compatAuth(a.compatSearchAlbum))
	mux.HandleFunc("GET /music/api/v1/search/artist", a.compatAuth(a.compatSearchArtist))
	mux.HandleFunc("GET /music/api/v1/search/playlist", a.compatAuth(a.compatSearchPlaylist))
	mux.HandleFunc("GET /music/api/v1/search/suggest", a.compatAuth(a.compatSuggest))

	// 媒体
	mux.HandleFunc("GET /music/api/v1/lyric/list", a.compatAuth(a.compatLyric))
	mux.HandleFunc("GET /music/api/v1/static/cover", a.compatAuth(a.compatCover))

	// 收藏 / 历史 / 事件
	mux.HandleFunc("GET /music/api/v1/favorite-track/list", a.compatAuth(a.compatFavoriteList))
	mux.HandleFunc("POST /music/api/v1/favorite-track/create", a.compatAuth(a.compatFavoriteCreate))
	mux.HandleFunc("POST /music/api/v1/favorite-track/delete", a.compatAuth(a.compatFavoriteDelete))
	mux.HandleFunc("GET /music/api/v1/play-history/list", a.compatAuth(a.compatHistory))
	mux.HandleFunc("POST /music/api/v1/event/report", a.compatAuth(a.compatEventReport))

	// 写操作：歌单
	mux.HandleFunc("POST /music/api/v1/playlist/create", a.compatAuth(a.compatPlaylistCreate))
	mux.HandleFunc("POST /music/api/v1/playlist/edit", a.compatAuth(a.compatPlaylistEdit))
	mux.HandleFunc("POST /music/api/v1/playlist/add-track", a.compatAuth(a.compatPlaylistAdd))
	mux.HandleFunc("POST /music/api/v1/playlist/remove-track", a.compatAuth(a.compatPlaylistRemove))
	mux.HandleFunc("POST /music/api/v1/playlist/delete", a.compatAuth(a.compatPlaylistDelete))
	mux.HandleFunc("GET /music/api/v1/playlist/purge-track-count", a.compatAuth(a.compatPlaylistPurgeCount))
	mux.HandleFunc("POST /music/api/v1/playlist/purge-track", a.compatAuth(a.compatPlaylistPurge))

	// 写操作：音乐文件夹 / 任务 / 索引
	mux.HandleFunc("POST /music/api/v1/shared-library/create", a.compatAdmin(a.compatSharedLibraryCreate))
	mux.HandleFunc("POST /music/api/v1/shared-library/edit", a.compatAdmin(a.compatSharedLibraryEdit))
	mux.HandleFunc("POST /music/api/v1/shared-library/delete", a.compatAdmin(a.compatSharedLibraryDelete))
	mux.HandleFunc("GET /music/api/v1/shared-library/detail", a.compatAuth(a.compatSharedLibraryDetail))
	mux.HandleFunc("POST /music/api/v1/shared-library/scan", a.compatAdmin(a.compatScan))
	mux.HandleFunc("POST /music/api/v1/shared-library/scan-all", a.compatAdmin(a.compatScan))
	mux.HandleFunc("POST /music/api/v1/task/cancel", a.compatAuth(a.compatTaskAck))
	mux.HandleFunc("POST /music/api/v1/task/retry", a.compatAdmin(a.compatTaskRetry))
	mux.HandleFunc("POST /music/api/v1/search/index/rebuild", a.compatAdmin(a.compatRebuildIndex))
	mux.HandleFunc("GET /music/api/v1/app-center/authed-dir/list", a.compatAuth(a.compatAuthedDirs))
	mux.HandleFunc("GET /music/api/v1/app-center/authed-dir/sub/list", a.compatAuth(a.compatAuthedSubDirs))

	// 标准音质：转码 + HLS
	mux.HandleFunc("POST /music/api/v1/track/transcode", a.compatAuth(a.compatTranscode))
	mux.HandleFunc("POST /music/api/v1/track/transcode/heartbeat", a.compatAuth(a.compatTranscodeHeartbeat))
	mux.HandleFunc("POST /music/api/v1/track/transcode/quit", a.compatAuth(a.compatTranscodeQuit))
	mux.HandleFunc("GET /music/api/v1/track/hls/{guid}/{file...}", a.compatAuth(a.compatHLS))

	// 文件夹视图（capabilities.folderView=true 时客户端才显示；缺这些路由客户端会
	// 报「服务端应用版本过低」，删除/恢复文件走的就是这里）
	mux.HandleFunc("GET /music/api/v1/folder-view/list", a.compatAuth(a.compatFolderList))
	mux.HandleFunc("POST /music/api/v1/folder-view/playable-tracks", a.compatAuth(a.compatFolderPlayable))
	mux.HandleFunc("POST /music/api/v1/folder-view/add-to-playlist", a.compatAuth(a.compatFolderAddToPlaylist))
	mux.HandleFunc("POST /music/api/v1/folder-view/delete", a.compatAdmin(a.compatFolderDelete))
	mux.HandleFunc("POST /music/api/v1/folder-view/recover", a.compatAdmin(a.compatFolderRecover))
}

// ---------- 信封与鉴权 ----------

func compatOK(w http.ResponseWriter, data any) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	// 有些客户端会从响应头读版本；多给一份不花钱，能少一种「读不到就当过旧」的情况
	w.Header().Set("X-Server-Version", compatAPIVersion)
	w.Header().Set("X-Media-Server-Version", compatMediaVersion)
	_ = json.NewEncoder(w).Encode(map[string]any{"code": 0, "msg": "ok", "data": data})
}

func compatErr(w http.ResponseWriter, status, code int, msg string) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(map[string]any{"code": code, "msg": msg, "data": nil})
}

// compatPublic 不要求登录（官方：initialization/state 与 sys/config 在未登录时也可访问）。
func (a *API) compatPublic(fn http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		fn(w, r)
	}
}

func (a *API) compatAuth(fn http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		user, ok := a.compatTokenUser(r)
		if !ok {
			compatErr(w, http.StatusUnauthorized, 401, "未登录或登录已过期")
			return
		}
		// 把当前用户塞进 context：canEditPlaylist 等归属校验依赖 userKey，
		// 兼容层与 /api/* 共用同一套校验，避免两套语义漂移。
		fn(w, r.WithContext(context.WithValue(r.Context(), userKey, user)))
	}
}

// compatAdmin 在 compatAuth 之上再要求管理员。
//
// 兼容层里有一批**不可回滚**的服务端操作：删曲目（动磁盘文件）、删/改/移除音乐根、
// 触发扫描、重建索引、删文件夹、恢复文件。官方服务端只对管理员开放这些入口；
// 这里此前一律只过 compatAuth，等于任何能登录的账号都能删库。
// 注意错误信封要用 compatErr，客户端按 {code,msg,data} 解析。
func (a *API) compatAdmin(fn http.HandlerFunc) http.HandlerFunc {
	return a.compatAuth(func(w http.ResponseWriter, r *http.Request) {
		name, _ := r.Context().Value(userKey).(string)
		if !a.db.IsAdmin(name) {
			compatErr(w, http.StatusForbidden, 403, "需要管理员权限")
			return
		}
		fn(w, r)
	})
}

// compatTokenUser 认三种凭据：Cookie music-token、Authorization Bearer、?token=。
func (a *API) compatTokenUser(r *http.Request) (string, bool) {
	if c, err := r.Cookie("music-token"); err == nil && c.Value != "" {
		if u, ok := a.db.TokenUser(c.Value); ok {
			return u, true
		}
	}
	if h := r.Header.Get("Authorization"); strings.HasPrefix(h, "Bearer ") {
		if u, ok := a.db.TokenUser(strings.TrimSpace(strings.TrimPrefix(h, "Bearer "))); ok {
			return u, true
		}
	}
	if tok := r.URL.Query().Get("token"); tok != "" {
		if u, ok := a.db.TokenUser(tok); ok {
			return u, true
		}
	}
	return "", false
}

// ---------- 系统 / 登录 ----------

func (a *API) compatInitState(w http.ResponseWriter, r *http.Request) {
	// 官方服务端这里也带版本信息；客户端有些路径会先读它再决定功能是否可用，
	// 只回 initialized 会让它拿不到版本、按「未知 = 过旧」处理。
	out := map[string]any{
		"initialized":     true,
		"init":            true,
		"needInit":        false,
		"step":            "done",
		"state":           "ready",
		"status":          "ready",
		"progress":        100,
		"serverName":      compatServerName,
		"serverVersion":   compatAPIVersion,
		"mediasrvVersion": compatMediaVersion,
		"systemVersion":   compatSystemVersion,
		"version":         compatAPIVersion,
		"appVersion":      compatAPIVersion,
		"versions":        compatVersions(),
	}
	// 能力表：客户端点「文件夹」/「删除」前会先读这一条，取不到就按「过旧」处理。
	// 与 sys/config 同源，扁平 + 嵌套 + snake_case 三套都给。
	caps := compatCapabilitiesAny()
	out["capabilities"] = caps
	// 不再平铺 folderView/folder_view 布尔：客户端按对象/整型解析，类型不符会让整条 sys/config 解析失败
	inner := compatVersionBlock()
	inner["capabilities"] = caps
	out["server"] = inner
	out["config"] = inner
	// snake_case 镜像：App 判断「音乐应用版本」读的是这一套键名
	out["server_version"] = compatAPIVersion
	out["mediasrv_version"] = compatMediaVersion
	out["system_version"] = compatSystemVersion
	out["app_version"] = compatAPIVersion
	out["server_name"] = compatServerName
	compatOK(w, out)
}

// compatCapabilities 是所有「服务端能力」返回共用的那份表。
// 客户端各版本的键名不一致（folderView / trackDelete / deleteTrack …），
// 全部置 true，宁可多给也不少给。
func compatCapabilitiesObj() map[string]any {
	return map[string]any{
		"folderView":      true,
		"folderViewWrite": true,
		"trackDelete":     true,
		"trackRemove":     true,
		"deleteTrack":     true,
		"removeTrack":     true,
		"fileDelete":      true,
		"folderDelete":    true,
		"trackWrite":      true,
		"trackEdit":       true,
		"playlistWrite":   true,
		"favoriteWrite":   true,
		"hls":             true,
		"transcode":       true,
		"lyric":           true,
		"cover":           true,
		"search":          true,
		"download":        true,
		"sharedLibrary":   true,
		"manage":          true,
		"admin":           true,
		"multiUser":       false,
		"upload":          false,
		// 下面这些键名来自 App 二进制里真实出现的字符串（delete/restore/recover 等），
		// 官方能力表可能只有这几个短名。缺键 = null = 不支持，宁可多给。
		"delete":    true,
		"restore":   true,
		"recover":   true,
		"edit":      true,
		"rename":    true,
		"browse":    true,
		"folderAdd": true,

		// snake_case 镜像：App 的版本字段读的是 snake_case（server_version 已证），
		// 能力表很可能同源。点「删除」时它会重拉一次 sys/config 再本地判定，
		// 若读的是 folder_view 而只有 folderView，取到 null 就会被当成「不支持/过旧」。
		"folder_view":       true,
		"folder_view_write": true,
		"folder_delete":     true,
		"folder_recover":    true,
		"file_delete":       true,
		"track_delete":      true,
		"track_remove":      true,
		"track_write":       true,
		"track_edit":        true,
		"playlist_write":    true,
		"favorite_write":    true,
		"shared_library":    true,
		"multi_user":        false,
		"nas_admin":         true,
	}
}

// compatVersionBlock 版本字段的完整集合（各客户端读的名字不一样）。
//
// 关键：官方 App 的 Dart 快照里同时存在 `serverVersion`(camelCase) 与
// `server_version`(snake_case)、`mediasrvVersion` 与 `mediasrv_version` 两套字面量
// （偏移 364499 / 505571 / 641049 / 267253）。它绑定服务器、判断「音乐应用版本过低」
// 时读的是 **snake_case** 那一套，而在此之前我们只发了 camelCase —— 客户端取到 null，
// 未知即按过旧处理，于是点删除零请求直接弹 toast。两套都发，别赌它读哪套。
// compatNasOAuth 官方 nasOAuth 是**对象**不是布尔。
//
// 2026-12-06 实证：客户端解析 sys/config 打日志
//
//	`parse json error, type 'bool' is not a subtype of type 'Map<String, dynamic>?'`
//
// 整个 sys/config 解析失败 → 配置为 null → 点「文件夹」/「删除」直接弹
// 「音乐应用版本过低」。把 nasOAuth 从 false 改成对象让解析通过。
func compatNasOAuth() map[string]any {
	return map[string]any{
		"enabled":     false,
		"enable":      false,
		"clientId":    "",
		"redirectUri": "",
		"scope":       "",
	}
}

func compatVersionBlock() map[string]any {
	out := map[string]any{
		"serverGUID":      sha1hex("tingyu-server"),
		"serverName":      compatServerName,
		"serverVersion":   compatAPIVersion,
		"mediasrvVersion": compatMediaVersion,
		"systemVersion":   compatSystemVersion,
		"version":         compatAPIVersion,
		"appVersion":      compatAPIVersion,
		"nasOAuth":        compatNasOAuth(),
		"versions":        compatVersions(),

		// snake_case 镜像：App 判断版本用的是这一套键名
		"server_guid":      sha1hex("tingyu-server"),
		"server_name":      compatServerName,
		"server_version":   compatAPIVersion,
		"mediasrv_version": compatMediaVersion,
		"system_version":   compatSystemVersion,
		"app_version":      compatAPIVersion,
	}
	for k, v := range compatVersionAliases() {
		out[k] = v
	}
	// 整型版本码：官方 App 里两组键（camelCase / snake_case）都是字符串，
	// 但版本比较完全可能用整型 build code —— 我们一个都没发过，取到 0 就是「过低」。
	// 这也解释了为什么把字符串抬到 9.9.9 依然无效（它比的是另一个字段）。
	for _, k := range []string{
		"versionCode", "serverVersionCode", "mediasrvVersionCode",
		"appVersionCode", "buildCode", "buildNumber", "version_code",
		"server_version_code", "mediasrv_version_code", "app_version_code",
		"build", "systemBuild",
	} {
		out[k] = compatVersionCode
	}
	return out
}

// compatVersionAliases 把「音乐应用版本」可能用到的键名一次全给上。
//
// 背景：把版本抬到 9.9.9（任何数值比较都不可能判小）后 App 仍报「音乐应用版本过低」，
// 说明它读的键名不在我们已发的集合里，缺键即 null，null 就按「未知=过旧」。
// 与其逐个猜，不如一次铺满；多余键客户端会忽略。
func compatVersionAliases() map[string]any {
	v := compatMediaVersion
	aliases := map[string]any{
		"musicVersion": v, "music_version": v,
		"musicAppVersion": v, "music_app_version": v,
		"musicSrvVersion": v, "music_srv_version": v,
		"fnMusicVersion": v, "fn_music_version": v,
		"mediaVersion": v, "media_version": v,
		"serviceVersion": v, "service_version": v,
		"nasVersion": compatSystemVersion, "nas_version": compatSystemVersion,
		"nasAppVersion": v, "nas_app_version": v,
		"packageVersion": v, "package_version": v,
		"pkgVersion": v, "pkg_version": v,
		"appVer": compatAPIVersion, "serverVer": compatAPIVersion,
	}
	// 嵌套形态也铺一遍：有的模型是 app.version / music.version
	nested := map[string]any{
		"version": v, "serverVersion": v, "server_version": v, "name": compatServerName,
	}
	aliases["app"] = nested
	aliases["music"] = nested
	aliases["service"] = nested
	aliases["media"] = nested
	return aliases
}

// compatVersions 是「组件 → 版本」的映射。
//
// 依据：官方 App 的 Dart 快照里 `versions` 字面量与 `/api/v1/check-update`、
// `music_app_update_nas`（「音乐应用版本过低，请前往 NAS 升级应用」）落在同一段
// 对象池里，说明更新检查读的是这个映射，而不是扁平的 serverVersion。
// 缺这个键时客户端拿不到组件版本，只能按「未知 = 过旧」处理——这与日志里
// 「客户端不调 check-update、也弹版本过低」的现象吻合。
//
// 组件名官方怎么拼没有实证，因此把常见写法全给上（多给键不影响解析）。
func compatVersions() map[string]any {
	return map[string]any{
		"music":           compatMediaVersion,
		"musicApp":        compatMediaVersion,
		"musicServer":     compatMediaVersion,
		"mediasrv":        compatMediaVersion,
		"mediasrvVersion": compatMediaVersion,
		"server":          compatAPIVersion,
		"app":             compatAPIVersion,
		"nas":             compatSystemVersion,
		"system":          compatSystemVersion,
		"fnos":            compatSystemVersion,
		"trim":            compatAPIVersion,
		// snake_case 组件名（App 里 versions 与 snake 键并存）
		"music_app":  compatMediaVersion,
		"media_srv":  compatMediaVersion,
		"server_app": compatAPIVersion,
	}
}

// compatSysInfo 对应 GET /sys/info：App 的「设置 → 关于」读服务版本就是走这里。
// 之前没实现，客户端拿 404 → 关于页版本显示空 → 顺手把服务端判成「版本过低」。
func (a *API) compatSysInfo(w http.ResponseWriter, r *http.Request) {
	inner := compatVersionBlock()
	inner["capabilities"] = compatCapabilitiesAny()
	out := map[string]any{}
	for k, v := range inner {
		out[k] = v
	}
	// 不同导航层级的客户端读的嵌套不一样，把这些镜像全给上
	out["info"] = inner
	out["server"] = inner
	out["config"] = inner
	out["system"] = map[string]any{
		"name":    "fnOS",
		"version": compatSystemVersion,
		"build":   "20261206",
	}
	out["hardware"] = map[string]any{"platform": "x86_64"}
	compatOK(w, out)
}

// compatCapabilitiesAny 决定 capabilities 这个字段发成什么**容器类型**。
//
// 官方 App 的模型要么是对象（{folderView:true}），要么是字符串数组
// （["folderView", …]）。类型不匹配时解析会抛异常并被 catch 掉，表现就是
// 无论版本号改成什么都不认、点删除直接弹「版本过低」。
// 用 SY_CAPS_AS_LIST=1 切换成数组做对照实验，不需要改代码重编。
func compatCapabilitiesAny() any {
	if envStr("SY_CAPS_AS_LIST", "") == "1" {
		return []string{
			"folderView", "folder_view", "folderViewWrite", "folder_view_write",
			"folderDelete", "folder_delete", "folderRecover", "folder_recover",
			"fileDelete", "file_delete", "trackDelete", "track_delete",
			"removeTrack", "trackRemove", "track_remove", "trackWrite", "track_write",
			"trackEdit", "track_edit", "playlistWrite", "playlist_write",
			"favoriteWrite", "favorite_write", "sharedLibrary", "shared_library",
			"admin", "upload", "hls", "transcode", "cover", "lyric", "search",
			"download", "delete", "restore", "recover", "edit", "rename", "browse",
		}
	}
	return compatCapabilitiesObj()
}

// compatTrimcon 对应 GET/POST /trimcon。
//
// 来源：真机日志里唯一一条 404 —— `[other] GET /trimcon -> 404 ua="trim-network/0.1.8"`。
// trim-network 是 App 里独立的原生网络层，登录前先探这个路径判断这台 NAS 的
// 连接模式（直连 / 中继）。404 会让它判定「NAS 侧能力未知」，而未知在老客户端里
// 就是「过旧」——这与点删除时不做任何业务请求、直接弹「音乐应用版本过低」吻合。
// 返回一份合法的直连描述，字段全给上。
func (a *API) compatTrimcon(w http.ResponseWriter, r *http.Request) {
	compatOK(w, map[string]any{
		"mode":            "direct",
		"connectMode":     "direct",
		"relay":           false,
		"enabled":         true,
		"connected":       true,
		"nasOAuth":        compatNasOAuth(),
		"serverGUID":      sha1hex("tingyu-server"),
		"serverName":      compatServerName,
		"serverVersion":   compatAPIVersion,
		"mediasrvVersion": compatMediaVersion,
		"systemVersion":   compatSystemVersion,
		"version":         compatAPIVersion,
		"versions":        compatVersions(),
		"capabilities":    compatCapabilitiesAny(),
	})
}

// compatAssetsManifest 对应 GET /music/static/assets/config/assets-manifest.json。
// 这是客户端启动必查的静态资源清单：拿不到 404 时它可能认为服务端资源缺失，
// 顺手把功能判成「版本过低」。给一份合法（空清单）的 JSON 即可。
func compatAssetsManifest(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	_ = json.NewEncoder(w).Encode(map[string]any{
		"version": compatAPIVersion,
		"build":   "20261206",
		"assets":  []any{},
		"files":   map[string]any{},
	})
}

// compatSettingsServer 对应 GET /settings/server：服务器设置页要用。
func (a *API) compatSettingsServer(w http.ResponseWriter, r *http.Request) {
	out := compatVersionBlock()
	out["name"] = compatServerName
	out["lang"] = "zh-CN"
	out["language"] = "zh-CN"
	out["timezone"] = "Asia/Shanghai"
	out["capabilities"] = compatCapabilitiesAny()
	out["server"] = compatVersionBlock()
	compatOK(w, out)
}

// compatLogout 对应 POST /user/logout：只清凭据，不需要真的做什么。
func (a *API) compatLogout(w http.ResponseWriter, r *http.Request) {
	http.SetCookie(w, &http.Cookie{Name: "music-token", Value: "", Path: "/", MaxAge: -1})
	compatOK(w, map[string]any{"ok": true})
}

func (a *API) compatSysConfig(w http.ResponseWriter, r *http.Request) {
	// 实验通道（不重启也能改）：SY_CFG_RAW 指向的文件存在时原样回写该字节；
	// SY_CFG_OVERRIDE 指向的文件存在时，用它的 JSON 对象当作 data。
	// 目的：客户端点「删除」时只读这一条响应，用它做 A/B 判定。
	// 两个实验文件默认放在数据目录，避免依赖环境变量（重启后仍生效）：
	//   <data>/compat_cfg_raw.json      原样回写
	//   <data>/compat_cfg_override.json 当作 data
	dataDir := ""
	if a.db != nil {
		dataDir = a.db.Dir()
	}
	if p := envStr("SY_CFG_RAW", filepath.Join(dataDir, "compat_cfg_raw.json")); p != "" {
		if b, err := os.ReadFile(p); err == nil {
			w.Header().Set("Content-Type", "application/json; charset=utf-8")
			w.Header().Set("Cache-Control", "no-store")
			_, _ = w.Write(b)
			return
		}
	}
	if p := envStr("SY_CFG_OVERRIDE", filepath.Join(dataDir, "compat_cfg_override.json")); p != "" {
		if b, err := os.ReadFile(p); err == nil {
			// PowerShell 的 Set-Content -Encoding UTF8 会带 BOM，直接 Unmarshal 会失败
			b = bytes.TrimPrefix(b, []byte{0xEF, 0xBB, 0xBF})
			var v map[string]any
			if json.Unmarshal(b, &v) == nil {
				compatOK(w, v)
				return
			}
		}
	}
	inner := compatVersionBlock()
	inner["capabilities"] = compatCapabilitiesAny()
	out := map[string]any{}
	for k, v := range inner {
		out[k] = v
	}
	out["config"] = inner
	out["sysConfig"] = inner
	// 删除判定就在这条响应里做，能力标志也可能是平铺的，两套名字都给
	// 不再平铺 folderView/folder_view 布尔：客户端按对象/整型解析，类型不符会让整条 sys/config 解析失败
	out["capabilities"] = compatCapabilitiesAny()
	// App 的「设置/关于」读的是嵌套 server 对象（登录响应里就是这么给的），
	// 只给扁平字段时它取不到版本，于是把服务端判成「版本过低」。
	out["server"] = inner
	out["system"] = map[string]any{
		"name":    "fnOS",
		"version": compatSystemVersion,
		"build":   "20261206",
	}
	compatOK(w, out)
}

// compatLogin 对应官方 POST /user/password-login。
// 官方密码字段是 SHA-256(明文) 的十六进制；也兼容直接传明文（方便调试）。
func (a *API) compatLogin(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Username string `json:"username"`
		Password string `json:"password"`
		DeviceID string `json:"deviceId"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	name := strings.TrimSpace(in.Username)
	u := a.db.User(name)
	if u == nil || !compatCheckPassword(u, in.Password) {
		time.Sleep(300 * time.Millisecond)
		compatErr(w, http.StatusUnauthorized, 401, "用户名或密码错误")
		return
	}
	tok := sha1hex(u.Name + strconv.FormatInt(time.Now().UnixNano(), 10))
	exp := time.Now().Add(30 * 24 * time.Hour).Unix()
	a.db.PutToken(tok, Token{User: u.Name, ExpiresAt: exp})
	http.SetCookie(w, &http.Cookie{
		Name: "music-token", Value: tok, Path: "/", HttpOnly: true,
		SameSite: http.SameSiteStrictMode, MaxAge: 30 * 24 * 3600,
	})
	compatOK(w, map[string]any{
		"user":      a.compatUserObj(u),
		"userToken": tok,
		// 能力表在顶层也放一份：客户端可能读 data.capabilities 而不是 data.config.capabilities
		"capabilities": compatCapabilitiesAny(),
		"versions":     compatVersions(),
		// 登录响应里也要带服务端版本：App 的「关于」页显示的服务版本就是从登录时
		// 存下来的，只回 user+token 会让它一直显示空，进而把服务端判成「版本过低」。
		"serverGUID":      sha1hex("tingyu-server"),
		"serverName":      compatServerName,
		"serverVersion":   compatAPIVersion,
		"mediasrvVersion": compatMediaVersion,
		"version":         compatAPIVersion,
		// snake_case 镜像：App 绑定服务器时按这套键名读并写进本地记录
		"server_guid":      sha1hex("tingyu-server"),
		"server_name":      compatServerName,
		"server_version":   compatAPIVersion,
		"mediasrv_version": compatMediaVersion,
		"system_version":   compatSystemVersion,
		"app_version":      compatAPIVersion,
		"server": map[string]any{
			"guid": sha1hex("tingyu-server"), "name": compatServerName,
			"serverVersion": compatAPIVersion, "mediasrvVersion": compatMediaVersion,
			"version": compatAPIVersion, "nasOAuth": compatNasOAuth(),
			"capabilities": compatCapabilitiesAny(),
			"server_guid":  sha1hex("tingyu-server"), "server_name": compatServerName,
			"server_version": compatAPIVersion, "mediasrv_version": compatMediaVersion,
		},
		"config": map[string]any{
			"serverVersion": compatAPIVersion, "mediasrvVersion": compatMediaVersion,
			"version": compatAPIVersion, "serverName": compatServerName,
			"nasOAuth": compatNasOAuth(), "versions": compatVersions(),
			"capabilities": compatCapabilitiesAny(),
			"server_guid":  sha1hex("tingyu-server"), "server_name": compatServerName,
			"server_version": compatAPIVersion, "mediasrv_version": compatMediaVersion,
			"system_version": compatSystemVersion, "app_version": compatAPIVersion,
		},
	})
}

// compatCheckPassword 支持两种输入：64 位十六进制（官方 SHA-256）或明文。
func compatCheckPassword(u *User, given string) bool {
	given = strings.TrimSpace(given)
	if given == "" {
		return false
	}
	// 明文：走 verifyPassword（兼容旧 sha1 摘要与新的 PBKDF2）
	if verifyPassword(u, given) {
		return true
	}
	// SHA-256(明文)：库里 Enc 存着加密口令，还原后比摘要
	if u.Enc == "" {
		return false
	}
	raw, ok := openSecret(u.Enc)
	if !ok {
		return false
	}
	sum := sha256.Sum256([]byte(raw))
	want := hex.EncodeToString(sum[:])
	if len(given) != len(want) {
		return false
	}
	return subtle.ConstantTimeCompare([]byte(strings.ToLower(given)), []byte(want)) == 1
}

func (a *API) compatUserObj(u *User) map[string]any {
	now := time.Now().Unix()
	return map[string]any{
		"guid":           sha1hex("user:" + u.Name)[:32],
		"name":           u.Name,
		"role":           "admin",
		"admin":          true,
		"isAdmin":        true,
		"is_admin":       true,
		"permissions":    compatCapabilitiesAny(),
		"capabilities":   compatCapabilitiesAny(),
		"createdAt":      now,
		"updatedAt":      now,
		"lastAccessedAt": now,
	}
}

func (a *API) compatMe(w http.ResponseWriter, r *http.Request) {
	name, _ := a.compatTokenUser(r)
	u := a.db.User(name)
	if u == nil {
		compatErr(w, http.StatusUnauthorized, 401, "用户不存在")
		return
	}
	obj := a.compatUserObj(u)
	// 顺手把服务端版本塞进 user 对象：有些客户端在「关于」页读 data.user.serverVersion
	obj["serverVersion"] = compatAPIVersion
	obj["mediasrvVersion"] = compatMediaVersion
	obj["serverName"] = compatServerName
	// snake_case 镜像（App 判断版本读这一套）
	obj["server_version"] = compatAPIVersion
	obj["mediasrv_version"] = compatMediaVersion
	obj["server_name"] = compatServerName
	compatOK(w, obj)
}

func (a *API) compatSharedLibrary(w http.ResponseWriter, r *http.Request) {
	roots := a.db.Roots()
	list := make([]map[string]any, 0, len(roots))
	for i, p := range roots {
		list = append(list, map[string]any{
			"guid":                 sha1hex("lib:" + p)[:32],
			"name":                 filepath.Base(p),
			"path":                 p,
			"metadataPreference":   "local_only",
			"autoDownloadLyric":    false,
			"contentLastChangedAt": 0,
			"_index":               i,
		})
	}
	compatOK(w, map[string]any{"list": list})
}

func (a *API) compatTaskList(w http.ResponseWriter, r *http.Request) {
	st := a.db.LastScan()
	list := []map[string]any{}
	// 删除/恢复这类写操作也做成"已完成任务"，客户端会按 id 轮询它
	list = append(list, a.compatRecentTasks()...)
	if st.StartedAt > 0 {
		list = append(list, map[string]any{
			"id":   "scan-" + strconv.FormatInt(st.StartedAt, 10),
			"type": "fileScan", "name": "曲库扫描",
			"total": st.Total, "successCount": st.Done, "failCount": st.Failed,
			"done": !st.Running, "retryable": false, "canceled": false,
			"createdAt": st.StartedAt, "doneAt": st.EndedAt,
		})
	}
	compatOK(w, map[string]any{"list": list})
}

// compatAddTask 记一条已完成任务（内存里只留最近 20 条），返回任务 id。
func (a *API) compatAddTask(typ, name string, total, okCount, failCount int) string {
	now := time.Now().UnixMilli()
	id := typ + "-" + strconv.FormatInt(now, 10) + "-" + randomHex(3)
	task := map[string]any{
		"id": id, "type": typ, "name": name,
		"total": total, "successCount": okCount, "failCount": failCount,
		"done": true, "retryable": false, "canceled": false,
		"createdAt": now, "doneAt": now,
	}
	a.taskMu.Lock()
	a.recentTask = append(a.recentTask, task)
	if len(a.recentTask) > 20 {
		a.recentTask = a.recentTask[len(a.recentTask)-20:]
	}
	a.taskMu.Unlock()
	return id
}

func (a *API) compatRecentTasks() []map[string]any {
	a.taskMu.Lock()
	defer a.taskMu.Unlock()
	out := make([]map[string]any, len(a.recentTask))
	copy(out, a.recentTask)
	return out
}

// ---------- DTO ----------

func compatCoverID(coverKey string) string {
	if coverKey == "" {
		return ""
	}
	return "album_" + coverKey
}

// 在线收藏的虚拟曲目没有本地封面文件，但带着源站封面地址（OnlineCover）。
// 给客户端一个虚拟 coverId，compatCover 里再按它去源站取图（复用 imgcache 落盘），
// 否则官方 App 的「最近播放」「最近添加专辑」全是灰占位。
const (
	compatOnlineCoverPrefix      = "online_"
	compatOnlineAlbumCoverPrefix = "onlinealbum_"
)

func compatTrackCoverID(t *Track) string {
	if t.CoverKey != "" {
		return compatCoverID(t.CoverKey)
	}
	if strings.TrimSpace(t.OnlineCover) != "" {
		return compatOnlineCoverPrefix + t.ID
	}
	return ""
}

func compatAlbumCoverID(al *Album) string {
	if al.CoverKey != "" {
		return compatCoverID(al.CoverKey)
	}
	return compatOnlineAlbumCoverPrefix + al.ID
}

// compatAudioSpec 是官方 App 三处（track/list、track/metadata、track/audio-info）
// 共用的技术参数块。以前三处各写一份、bitrate 一边 bps 一边 kbps，
// 客户端「歌曲信息」页里码率/位深/大小就时有时无，这里统一成一个口径。
func compatAudioSpec(t *Track) map[string]any {
	lossless := isLosslessFormat(t.Format)
	// 有损格式的位深标签里通常不写（mp3 根本没有），但客户端信息页会留一格空白；
	// 解码深度按 16bit 展示与所有播放器一致，无损值缺失时不猜。
	depth := t.BitsPerSample
	if depth == 0 && !lossless {
		depth = 16
	}
	return map[string]any{
		"format":        t.Format,
		"suffix":        strings.TrimPrefix(strings.ToLower(t.Format), "."),
		"path":          t.RelPath,
		"size":          t.Size,
		"bitrate":       t.Bitrate * 1000, // bps：客户端会再除 1000 显示 kbps
		"bitrateKbps":   t.Bitrate,
		"sampleRate":    t.SampleRate,
		"channels":      t.Channels,
		"bitsPerSample": depth,
		"bitDepth":      depth,
		"duration":      int64(t.Duration) * 1000,
		"lossless":      lossless,
		"isLossless":    lossless,
		"filePath":      filepath.ToSlash(t.Path),
		"folderPath":    filepath.ToSlash(filepath.Dir(t.Path)),
	}
}

func compatTrackObj(t *Track, fav map[string]int64) map[string]any {
	_, isFav := fav[t.ID]
	spec := compatAudioSpec(t)
	albumID := t.AlbumID
	if albumID == "" {
		albumID = sha1hex("album:" + t.Album + "|" + t.Artist)[:16]
	}
	artistID := t.ArtistID
	if artistID == "" {
		artistID = sha1hex("artist:" + t.Artist)[:16]
	}
	coverID := compatTrackCoverID(t)
	// 专辑名与专辑对象保持同一套归一（空/纯标点 → 单曲），否则同一张专辑
	// 在曲目行和专辑页上会显示成两个名字。
	albumName := displayAlbumName(t.Album, t.Title)
	return map[string]any{
		"guid":    t.ID,
		"title":   t.Title,
		"artists": []map[string]any{{"guid": artistID, "name": t.Artist}},
		"album": map[string]any{
			"guid": albumID, "name": albumName, "coverId": coverID,
		},
		"coverId":     coverID,
		"duration":    int64(t.Duration) * 1000, // 官方用毫秒
		"trackNumber": t.TrackNo,
		"discNumber":  t.DiscNo,
		"year":        t.Year,
		"genre":       t.Genre,
		// 客户端「歌曲信息」页读的就是这些字段：缺一个就整行空着。
		"albumName":  albumName,
		"artistName": t.Artist,
		"albumGUID":  albumID,
		"artistGUID": artistID,
		"suffix":     strings.TrimPrefix(strings.ToLower(t.Format), "."),
		"format":     t.Format,
		"size":       t.Size,
		"sampleRate": t.SampleRate,
		"bitrate":    t.Bitrate * 1000,
		"bitDepth":   spec["bitDepth"],
		// 声道数：客户端「歌曲信息」页读的是**这个对象**的顶层 channels，
		// 只有 compatAudioSpec 里有是不够的（那样整行显示 "-"）。
		"channels":   t.Channels,
		"isLossless": isLosslessFormat(t.Format),
		// 客户端只有拿到 hasLyric=true 才会去请求 lyric/list；以前这里只看
		// 「磁盘上有没有 .lrc」，下载来的曲目几乎都没 .lrc，于是客户端整屏「没有歌词」。
		// 现在按「能刮到」算有：真去请求时 lyricForTrack 会现场抓一次并落盘，
		// 抓不到就返回空列表，客户端也只是显示没有歌词，不会报错。
		"hasLyric": strings.TrimSpace(t.LyricPath) != "" || strings.TrimSpace(t.Title) != "",
		"lyricId": func() string {
			if strings.TrimSpace(t.LyricPath) != "" || strings.TrimSpace(t.Title) != "" {
				return "local"
			}
			return ""
		}(),
		"playCount":      0,
		"isFavorite":     isFav,
		"accessStatus":   0,
		"isAdminDeleted": false,
		"isCue":          false,
		// 删除动作要靠曲目带上「它在服务器上的位置」才能拼出 folder-view/delete
		// 的 folderPaths。以前只给了 audioSpec.path（相对路径），绝对路径一个都没给，
		// 客户端拿不到就无法发起删除，只能回落到那句「音乐应用版本过低」。
		"path":          filepath.ToSlash(t.Path),
		"filePath":      filepath.ToSlash(t.Path),
		"folderPath":    filepath.ToSlash(filepath.Dir(t.Path)),
		"parentPath":    filepath.ToSlash(filepath.Dir(t.Path)),
		"relativePath":  t.RelPath,
		"relPath":       t.RelPath,
		"fileName":      filepath.Base(t.Path),
		"canDelete":     true,
		"canEdit":       true,
		"canPlay":       true,
		"deleteEnabled": true,
		// bitrate 用 bps（客户端按 bps 展示，除以 1000 得 kbps）。
		// 之前发 320(kbps)，客户端再除 1000 => 0.32 => 显示「0 kbps」，
		// 且它似乎「码率为 0 时整块技术参数不显示」，所以采样率/声道也跟着空。
		"audioSpec": spec,
		// 添加日期：DTO 里一直缺，客户端「添加日期」那一行就是空的
		// 时间戳一律给**秒**：客户端拿它当秒解释（自己 ×1000 变毫秒）。
		// 以前这里给毫秒，App 的「添加日期」就显示成 58917 年。
		"createdAt":       t.AddedAt,
		"addedAt":         t.AddedAt,
		"newTrackAddedAt": t.AddedAt,
		"updatedAt":       t.MTime,
		"created_at":      t.AddedAt,
		"added_at":        t.AddedAt,
	}
}

func compatAlbumObj(al *Album) map[string]any {
	return map[string]any{
		"guid":       al.ID,
		"name":       al.Name,
		"artists":    []map[string]any{{"guid": sha1hex("artist:" + al.Artist)[:16], "name": al.Artist}},
		"coverId":    compatAlbumCoverID(al),
		"trackCount": al.TrackCount,
		"releaseDate": func() string {
			if al.Year > 0 {
				return strconv.Itoa(al.Year)
			}
			return ""
		}(),
		"barcode":   "",
		"createdAt": al.AddedAt,
		"updatedAt": al.AddedAt,
	}
}

func compatArtistObj(ar *Artist) map[string]any {
	return map[string]any{
		"guid":       ar.ID,
		"name":       ar.Name,
		"coverId":    compatCoverID(ar.CoverKey),
		"albumCount": ar.AlbumCount,
		"trackCount": ar.TrackCount,
		"createdAt":  0,
		"updatedAt":  0,
	}
}

func (a *API) compatPlaylistObj(p *Playlist) map[string]any {
	// 歌单封面：Playlist.Cover 存的是源站 http(s) 地址（收藏/导入时带过来的），
	// 没有本地 key 可以拼 playlist_<key>——以前那个前缀判断永不成立，是死分支。
	// 一律退回第一首的封面（在线收藏的歌单全是虚拟曲目，走 online_<trackId>）。
	// 以前这里写死空串，客户端歌单页就是一片灰。
	coverID := ""
	if len(p.TrackIDs) > 0 {
		if t := a.db.Track(p.TrackIDs[0]); t != nil {
			coverID = compatTrackCoverID(t)
		}
	}
	return map[string]any{
		"guid":       p.ID,
		"name":       p.Name,
		"coverId":    coverID,
		"trackCount": len(p.TrackIDs),
		"createdAt":  p.CreatedAt,
		"updatedAt":  p.UpdatedAt,
	}
}

// ---------- 分页 / 排序 ----------

func compatPage(r *http.Request) (page, size int) {
	page, _ = strconv.Atoi(r.URL.Query().Get("page"))
	if page < 1 {
		page = 1
	}
	size, _ = strconv.Atoi(r.URL.Query().Get("size"))
	if size <= 0 {
		size = 50
	}
	if size > 500 {
		size = 500
	}
	return
}

func compatSlice[T any](items []T, page, size int) []T {
	start := (page - 1) * size
	if start >= len(items) {
		return []T{}
	}
	end := start + size
	if end > len(items) {
		end = len(items)
	}
	return items[start:end]
}

// compatSortTracks 支持 sort=字段,方向（官方：createdAt/desc、title/asc 等）。
func compatSortTracks(tracks []*Track, sortSpec string) string {
	field, dir := "addedAt", "desc"
	if sortSpec != "" {
		parts := strings.SplitN(sortSpec, ",", 2)
		field = strings.TrimSpace(parts[0])
		if len(parts) > 1 {
			dir = strings.ToLower(strings.TrimSpace(parts[1]))
		}
	}
	less := func(i, j int) bool { return tracks[i].AddedAt > tracks[j].AddedAt }
	switch strings.ToLower(field) {
	case "title":
		less = func(i, j int) bool { return tracks[i].Title < tracks[j].Title }
	case "duration":
		less = func(i, j int) bool { return tracks[i].Duration < tracks[j].Duration }
	case "createdat", "addedat":
		less = func(i, j int) bool { return tracks[i].AddedAt > tracks[j].AddedAt }
	}
	sort.SliceStable(tracks, less)
	if dir == "asc" && (strings.EqualFold(field, "addedAt") || strings.EqualFold(field, "createdAt")) {
		for i, j := 0, len(tracks)-1; i < j; i, j = i+1, j-1 {
			tracks[i], tracks[j] = tracks[j], tracks[i]
		}
	}
	return field + "," + dir
}

// ---------- 曲目 ----------

func (a *API) compatTrackList(w http.ResponseWriter, r *http.Request) {
	tracks, _, _ := a.db.Snapshot()
	fav := a.db.FavoriteIDs()
	vis := make([]*Track, 0, len(tracks))
	for _, t := range tracks {
		if t.Hidden {
			continue
		}
		vis = append(vis, t)
	}
	sortSpec := compatSortTracks(vis, r.URL.Query().Get("sort"))
	page, size := compatPage(r)
	pageItems := compatSlice(vis, page, size)
	list := make([]map[string]any, 0, len(pageItems))
	for _, t := range pageItems {
		list = append(list, compatTrackObj(t, fav))
	}
	compatOK(w, map[string]any{"list": list, "total": len(vis), "sort": sortSpec})
}

func (a *API) compatTrackMeta(w http.ResponseWriter, r *http.Request) {
	t := a.db.Track(r.URL.Query().Get("guid"))
	if t == nil {
		compatErr(w, 200, 404, "曲目不存在")
		return
	}
	fav := a.db.FavoriteIDs()
	compatOK(w, map[string]any{
		"track":     compatTrackObj(t, fav),
		"audioSpec": compatAudioSpec(t),
	})
}

// isLosslessFormat 判断容器是否无损（给客户端显示「无损」标记用）。
func isLosslessFormat(format string) bool {
	switch strings.ToLower(strings.TrimPrefix(strings.TrimSpace(format), ".")) {
	case "flac", "ape", "wav", "alac", "dsf", "dff", "aiff":
		return true
	}
	return false
}

// compatAudioInfo 对应官方 GET /track/audio-info?guid=。
// iOS App 播放前会先问这个接口；以前没实现，落到 SPA 兜底返回一整页 HTML，
// 客户端解析失败就当服务端不支持。
func (a *API) compatAudioInfo(w http.ResponseWriter, r *http.Request) {
	t := a.db.Track(r.URL.Query().Get("guid"))
	if t == nil {
		compatErr(w, 200, 404, "曲目不存在")
		return
	}
	fav := a.db.FavoriteIDs()
	compatOK(w, map[string]any{
		"guid":      t.ID,
		"track":     compatTrackObj(t, fav),
		"audioSpec": compatAudioSpec(t),
		"lossless":  isLosslessFormat(t.Format),
		"streamUrl": "/music/api/v1/track/stream?guid=" + t.ID,
	})
}

// compatCheckUpdate 对应 /api/v1/check-update：App 用它判断「NAS 端要不要更新」。
// 之前这条路径没注册，落到 SPA 兜底返回 200 + HTML，客户端解析失败就当
// 「NAS 版本过低」——这就是「服务端应用版本过低」的真正来源（APK 里
// music_app_update_nas 文案紧邻 /api/v1/check-update 字符串）。
func compatCheckUpdate(w http.ResponseWriter, r *http.Request) {
	compatOK(w, map[string]any{
		"hasUpdate":      false,
		"needUpdate":     false,
		"forceUpdate":    false,
		"latest":         compatMediaVersion,
		"latestVersion":  compatMediaVersion,
		"currentVersion": compatMediaVersion,
		"serverVersion":  compatAPIVersion,
		"version":        compatAPIVersion,
		"downloadUrl":    "",
		"releaseNotes":   "",
		"updateType":     0,
	})
}

// compatVisitInfo / compatVisitDomain：App 里还有一组「远程访问」接口，
// 缺了不影响局域网播放，但同样别让它落到 SPA 拿到 HTML。
func compatVisitInfo(w http.ResponseWriter, r *http.Request) {
	compatOK(w, map[string]any{"enabled": false, "domain": "", "status": 0})
}
func (a *API) compatTrackDelete(w http.ResponseWriter, r *http.Request) {
	var in struct {
		GUID        string   `json:"guid"`
		TrackGUIDs  []string `json:"trackGUIDs"`
		IsPermanent bool     `json:"isPermanent"`
		Files       bool     `json:"deleteFiles"`
	}
	_ = json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in)
	ids := in.TrackGUIDs
	if len(ids) == 0 && in.GUID != "" {
		ids = []string{in.GUID}
	}
	permanent := in.IsPermanent || in.Files
	deleted, files := 0, 0
	okIDs, failed := 0, 0
	for _, id := range ids {
		rm, fl, err := a.db.DeleteTrackGroupFiles(id, permanent)
		if err != nil {
			failed++
			continue
		}
		okIDs++
		deleted += rm
		files += fl
	}
	if deleted > 0 {
		a.db.Reindex()
	}
	// successCount 按选中条数算：deleted 含同内容副本，用 len(ids)-deleted 会算成负数。
	taskID := a.compatAddTask("deleteTrack", "删除曲目", len(ids), okIDs, failed)
	compatOK(w, map[string]any{
		"deleted": deleted, "files": files, "permanent": permanent, "taskId": taskID,
		"successCount": okIDs, "failCount": failed,
	})
}

// compatStream 对应官方 /track/stream?guid=，支持 Range（客户端 seek 依赖它）。
func (a *API) compatStream(w http.ResponseWriter, r *http.Request) {
	t := a.db.Track(r.URL.Query().Get("guid"))
	if t == nil {
		compatErr(w, 200, 404, "曲目不存在")
		return
	}
	// 在线虚拟曲目：App 里点播放同样要能出声音，走在线取流而不是本地文件。
	if t.OnlineSource != "" {
		a.serveOnline(w, r, t)
		return
	}
	f, err := os.Open(t.Path)
	if err != nil {
		compatErr(w, 200, 404, "文件不可读")
		return
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil {
		compatErr(w, 200, 500, "文件状态读取失败")
		return
	}
	w.Header().Set("Content-Type", audioMime(t.Format))
	w.Header().Set("Accept-Ranges", "bytes")
	http.ServeContent(w, r, filepath.Base(t.Path), st.ModTime(), f)
}

func audioMime(format string) string {
	switch strings.ToLower(strings.TrimPrefix(format, ".")) {
	case "flac":
		return "audio/flac"
	case "mp3":
		return "audio/mpeg"
	case "m4a", "aac":
		return "audio/mp4"
	case "wav":
		return "audio/wav"
	case "ogg":
		return "audio/ogg"
	default:
		return "application/octet-stream"
	}
}

// ---------- 专辑 / 歌手 ----------

func (a *API) compatAlbumList(w http.ResponseWriter, r *http.Request) {
	_, albums, _ := a.db.Snapshot()
	page, size := compatPage(r)
	items := compatSlice(albums, page, size)
	list := make([]map[string]any, 0, len(items))
	for _, al := range items {
		list = append(list, compatAlbumObj(al))
	}
	compatOK(w, map[string]any{"list": list, "total": len(albums), "sort": "newTrackAddedAt,desc"})
}

func (a *API) compatAlbumDetail(w http.ResponseWriter, r *http.Request) {
	al, _ := a.db.Album(r.URL.Query().Get("guid"))
	if al == nil {
		compatErr(w, 200, 404, "专辑不存在")
		return
	}
	compatOK(w, compatAlbumObj(al))
}

func (a *API) compatArtistList(w http.ResponseWriter, r *http.Request) {
	_, _, artists := a.db.Snapshot()
	page, size := compatPage(r)
	items := compatSlice(artists, page, size)
	list := make([]map[string]any, 0, len(items))
	for _, ar := range items {
		list = append(list, compatArtistObj(ar))
	}
	compatOK(w, map[string]any{"list": list, "total": len(artists), "sort": "title,asc"})
}

func (a *API) compatArtistDetail(w http.ResponseWriter, r *http.Request) {
	ar, _, _ := a.db.Artist(r.URL.Query().Get("guid"))
	if ar == nil {
		compatErr(w, 200, 404, "艺术家不存在")
		return
	}
	compatOK(w, compatArtistObj(ar))
}

func (a *API) compatAlbumTracks(w http.ResponseWriter, r *http.Request) {
	_, tracks := a.db.Album(r.URL.Query().Get("albumGUID"))
	a.compatTrackPage(w, r, tracks, "trackNumber,asc")
}

func (a *API) compatArtistTracks(w http.ResponseWriter, r *http.Request) {
	_, tracks, _ := a.db.Artist(r.URL.Query().Get("artistGUID"))
	a.compatTrackPage(w, r, tracks, "title,asc")
}

func (a *API) compatArtistAlbums(w http.ResponseWriter, r *http.Request) {
	_, _, albums := a.db.Artist(r.URL.Query().Get("artistGUID"))
	page, size := compatPage(r)
	items := compatSlice(albums, page, size)
	list := make([]map[string]any, 0, len(items))
	for _, al := range items {
		list = append(list, compatAlbumObj(al))
	}
	compatOK(w, map[string]any{"list": list, "total": len(albums), "sort": "releaseDate,desc"})
}

func (a *API) compatGenreList(w http.ResponseWriter, r *http.Request) {
	compatOK(w, map[string]any{"list": []any{}, "total": 0, "sort": "name,asc"})
}

func (a *API) compatTrackPage(w http.ResponseWriter, r *http.Request, tracks []*Track, sortSpec string) {
	fav := a.db.FavoriteIDs()
	vis := make([]*Track, 0, len(tracks))
	for _, t := range tracks {
		if t.Hidden {
			continue
		}
		vis = append(vis, t)
	}
	page, size := compatPage(r)
	items := compatSlice(vis, page, size)
	list := make([]map[string]any, 0, len(items))
	for _, t := range items {
		list = append(list, compatTrackObj(t, fav))
	}
	compatOK(w, map[string]any{"list": list, "total": len(vis), "sort": sortSpec})
}

// ---------- 歌单 ----------

func (a *API) compatPlaylistList(w http.ResponseWriter, r *http.Request) {
	pls := a.db.Playlists()
	list := make([]map[string]any, 0, len(pls))
	for _, p := range pls {
		if !a.canEditPlaylist(r, p) {
			continue // 别人的歌单连名字都不该出现
		}
		list = append(list, a.compatPlaylistObj(p))
	}
	compatOK(w, map[string]any{"list": list, "total": len(list)})
}

func (a *API) compatPlaylistDetail(w http.ResponseWriter, r *http.Request) {
	p, _ := a.db.Playlist(r.URL.Query().Get("guid"))
	if p == nil {
		compatErr(w, 200, 404, "歌单不存在")
		return
	}
	if !a.canEditPlaylist(r, p) {
		compatErr(w, 200, 403, "无权访问该歌单")
		return
	}
	compatOK(w, a.compatPlaylistObj(p))
}

func (a *API) compatPlaylistBatch(w http.ResponseWriter, r *http.Request) {
	guids := strings.Split(r.URL.Query().Get("guids"), ",")
	list := make([]map[string]any, 0, len(guids))
	for _, g := range guids {
		g = strings.TrimSpace(g)
		if g == "" {
			continue
		}
		if p, _ := a.db.Playlist(g); p != nil {
			if !a.canEditPlaylist(r, p) {
				continue
			}
			list = append(list, a.compatPlaylistObj(p))
		}
	}
	compatOK(w, map[string]any{"list": list})
}

func (a *API) compatPlaylistTracks(w http.ResponseWriter, r *http.Request) {
	p, tracks := a.db.Playlist(r.URL.Query().Get("playlistGUID"))
	if p == nil {
		compatErr(w, 200, 404, "歌单不存在")
		return
	}
	if !a.canEditPlaylist(r, p) {
		compatErr(w, 200, 403, "无权访问该歌单")
		return
	}
	// 客户端拉歌单曲目列表后，用户往往几秒内就会点播放。先用这段空档在后台把
	// 在线曲目的直链解好，按下播放时就能直接开流（否则首字节要等 5~14 秒）。
	a.warmOnlineURLs(tracks)
	a.compatTrackPage(w, r, tracks, "position,asc")
}

// ---------- 搜索 ----------

func (a *API) compatSearchTrack(w http.ResponseWriter, r *http.Request) {
	q := strings.ToLower(strings.TrimSpace(r.URL.Query().Get("q")))
	tracks, _, _ := a.db.Snapshot()
	fav := a.db.FavoriteIDs()
	hit := make([]*Track, 0, 32)
	for _, t := range tracks {
		if t.Hidden {
			continue
		}
		if q == "" || strings.Contains(strings.ToLower(t.Title), q) ||
			strings.Contains(strings.ToLower(t.Artist), q) ||
			strings.Contains(strings.ToLower(t.Album), q) {
			hit = append(hit, t)
		}
	}
	page, size := compatPage(r)
	items := compatSlice(hit, page, size)
	list := make([]map[string]any, 0, len(items))
	for _, t := range items {
		list = append(list, compatTrackObj(t, fav))
	}
	compatOK(w, map[string]any{"list": list, "total": len(hit)})
}

func (a *API) compatSearchAlbum(w http.ResponseWriter, r *http.Request) {
	q := strings.ToLower(strings.TrimSpace(r.URL.Query().Get("q")))
	_, albums, _ := a.db.Snapshot()
	hit := make([]*Album, 0, 16)
	for _, al := range albums {
		if q == "" || strings.Contains(strings.ToLower(al.Name), q) || strings.Contains(strings.ToLower(al.Artist), q) {
			hit = append(hit, al)
		}
	}
	page, size := compatPage(r)
	items := compatSlice(hit, page, size)
	list := make([]map[string]any, 0, len(items))
	for _, al := range items {
		list = append(list, compatAlbumObj(al))
	}
	compatOK(w, map[string]any{"list": list, "total": len(hit)})
}

func (a *API) compatSearchArtist(w http.ResponseWriter, r *http.Request) {
	q := strings.ToLower(strings.TrimSpace(r.URL.Query().Get("q")))
	_, _, artists := a.db.Snapshot()
	hit := make([]*Artist, 0, 16)
	for _, ar := range artists {
		if q == "" || strings.Contains(strings.ToLower(ar.Name), q) {
			hit = append(hit, ar)
		}
	}
	page, size := compatPage(r)
	items := compatSlice(hit, page, size)
	list := make([]map[string]any, 0, len(items))
	for _, ar := range items {
		list = append(list, compatArtistObj(ar))
	}
	compatOK(w, map[string]any{"list": list, "total": len(hit)})
}

func (a *API) compatSearchPlaylist(w http.ResponseWriter, r *http.Request) {
	q := strings.ToLower(strings.TrimSpace(r.URL.Query().Get("q")))
	pls := a.db.Playlists()
	hit := make([]*Playlist, 0, 8)
	for _, p := range pls {
		if q == "" || strings.Contains(strings.ToLower(p.Name), q) {
			hit = append(hit, p)
		}
	}
	page, size := compatPage(r)
	items := compatSlice(hit, page, size)
	list := make([]map[string]any, 0, len(items))
	for _, p := range items {
		list = append(list, a.compatPlaylistObj(p))
	}
	compatOK(w, map[string]any{"list": list, "total": len(hit)})
}

func (a *API) compatSuggest(w http.ResponseWriter, r *http.Request) {
	q := strings.ToLower(strings.TrimSpace(r.URL.Query().Get("q")))
	tracks, albums, artists := a.db.Snapshot()
	fav := a.db.FavoriteIDs()
	tl := []map[string]any{}
	al := []map[string]any{}
	ar := []map[string]any{}
	for _, t := range tracks {
		if t.Hidden || len(tl) >= 10 {
			continue
		}
		if q == "" || strings.Contains(strings.ToLower(t.Title), q) || strings.Contains(strings.ToLower(t.Artist), q) {
			tl = append(tl, compatTrackObj(t, fav))
		}
	}
	for _, x := range albums {
		if len(al) >= 10 {
			break
		}
		if q == "" || strings.Contains(strings.ToLower(x.Name), q) {
			al = append(al, compatAlbumObj(x))
		}
	}
	for _, x := range artists {
		if len(ar) >= 10 {
			break
		}
		if q == "" || strings.Contains(strings.ToLower(x.Name), q) {
			ar = append(ar, compatArtistObj(x))
		}
	}
	compatOK(w, map[string]any{"track": tl, "album": al, "artist": ar, "playlist": []any{}})
}

// ---------- 歌词 / 封面 ----------

func (a *API) compatLyric(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	gid := strings.TrimSpace(q.Get("trackGUID"))
	text := ""
	if t := a.db.Track(gid); t != nil {
		// 本地没有就去在线抓一次（结果会落盘到 <data>/lyrics/<id>.lrc 并回填 LyricPath），
		// 否则官方客户端对下载曲目永远显示「没有歌词」。
		// 官方客户端整页只等这一件事，给它比网页更长的预算：9 秒一到就回空列表，
		// 客户端只会显示「暂无歌词」，而词往往下一秒就落盘了。
		text = a.lyricForTrackBudget(t, 9*time.Second)
	}
	// 客户端也可能拿不到曲目行（远程/漫游曲目只带歌名与歌手），这时按
	// title+artist 兜一次，抓到的词按名字哈希落盘，下次同曲直接命中。
	if strings.TrimSpace(text) == "" {
		if strings.TrimSpace(q.Get("title")) != "" {
			text = a.lyricForName(q.Get("title"), q.Get("artist"))
		}
	}
	// 官方客户端的模型是 LyricDto{guid, content, isLRC, offset, source}
	// 与 LyricDataDto{list, preferred}，且 preferred 存的是**歌词条的 guid**，
	// 不是下标；source 是整数。以前我们发 id/lyric/source:"local"/preferred:0，
	// 客户端反序列化后拿不到 content，界面只能显示「暂无歌词」。
	// 这里按官方形状发，同时保留 id/lyric/language 三个旧键给自研 web 端。
	list := []any{}
	preferred := ""
	if strings.TrimSpace(text) != "" {
		if gid == "" {
			// 只有歌名/歌手时也要给一个稳定 guid，让 preferred 能对上条目。
			sum := sha256.Sum256([]byte(q.Get("title") + "\x00" + q.Get("artist")))
			gid = hex.EncodeToString(sum[:8])
		}
		list = append(list, map[string]any{
			"guid":     gid,
			"content":  text,
			"isLRC":    lyricIsLRC(text),
			"offset":   0,
			"source":   1,
			"id":       "local",
			"lyric":    text,
			"language": "zh",
		})
		preferred = gid
	}
	compatOK(w, map[string]any{"list": list, "preferred": preferred})
}

// lyricIsLRC 报告正文里是否带 LRC 时间轴（[mm:ss.xx]）。官方客户端据此决定
// 走「逐行同步」还是「整段文本」渲染，判定错了会退化成没有时间轴的纯文本。
func lyricIsLRC(s string) bool {
	for i := 0; i+3 < len(s); i++ {
		if s[i] != '[' || s[i+1] < '0' || s[i+1] > '9' {
			continue
		}
		j := i + 1
		for j < len(s) && s[j] >= '0' && s[j] <= '9' {
			j++
		}
		if j < len(s) && s[j] == ':' {
			return true
		}
	}
	return false
}

func (a *API) compatCover(w http.ResponseWriter, r *http.Request) {
	id := r.URL.Query().Get("coverId")
	// 虚拟封面：在线收藏的曲目/专辑没有本地文件，直接回源站图片（带落盘缓存）。
	if strings.HasPrefix(id, compatOnlineAlbumCoverPrefix) {
		_, tracks := a.db.Album(strings.TrimPrefix(id, compatOnlineAlbumCoverPrefix))
		for i := range tracks {
			if u := strings.TrimSpace(tracks[i].OnlineCover); u != "" {
				a.serveImageURL(w, r, u)
				return
			}
		}
		compatErr(w, 200, 404, "没有封面")
		return
	}
	if strings.HasPrefix(id, compatOnlineCoverPrefix) {
		if t := a.db.Track(strings.TrimPrefix(id, compatOnlineCoverPrefix)); t != nil {
			if u := strings.TrimSpace(t.OnlineCover); u != "" {
				a.serveImageURL(w, r, u)
				return
			}
		}
		compatErr(w, 200, 404, "没有封面")
		return
	}
	key := id
	for _, p := range []string{"track_", "album_", "artist_", "playlist_"} {
		key = strings.TrimPrefix(key, p)
	}
	if key == "" {
		compatErr(w, 200, 404, "没有封面")
		return
	}
	path, ok := a.covers.Path(key)
	if !ok {
		compatErr(w, 200, 404, "没有封面")
		return
	}
	f, err := os.Open(path)
	if err != nil {
		compatErr(w, 200, 404, "封面不可读")
		return
	}
	defer f.Close()
	st, _ := f.Stat()
	w.Header().Set("Cache-Control", "public, max-age=604800")
	if strings.HasSuffix(path, ".png") {
		w.Header().Set("Content-Type", "image/png")
	} else {
		w.Header().Set("Content-Type", "image/jpeg")
	}
	if st != nil {
		http.ServeContent(w, r, filepath.Base(path), st.ModTime(), f)
		return
	}
	_, _ = io.Copy(w, f)
}

// ---------- 收藏 / 历史 / 事件 ----------

func (a *API) compatFavoriteList(w http.ResponseWriter, r *http.Request) {
	fav := a.db.FavoriteIDs()
	tracks, _, _ := a.db.Snapshot()
	list := make([]map[string]any, 0, len(fav))
	for _, t := range tracks {
		if t.Hidden {
			continue
		}
		if _, ok := fav[t.ID]; ok {
			list = append(list, compatTrackObj(t, fav))
		}
	}
	compatOK(w, map[string]any{"list": list, "total": len(list)})
}

func (a *API) compatFavoriteCreate(w http.ResponseWriter, r *http.Request) {
	a.compatToggleFavorite(w, r, true)
}

func (a *API) compatFavoriteDelete(w http.ResponseWriter, r *http.Request) {
	a.compatToggleFavorite(w, r, false)
}

func (a *API) compatToggleFavorite(w http.ResponseWriter, r *http.Request, on bool) {
	var in struct {
		TrackGUID string `json:"trackGUID"`
		GUID      string `json:"guid"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	id := in.TrackGUID
	if id == "" {
		id = in.GUID
	}
	if a.db.Track(id) == nil {
		compatErr(w, 200, 404, "曲目不存在")
		return
	}
	a.db.SetFavorite(id, on)
	compatOK(w, map[string]any{"ok": true})
}

func (a *API) compatHistory(w http.ResponseWriter, r *http.Request) {
	limit, _ := strconv.Atoi(r.URL.Query().Get("size"))
	if limit <= 0 {
		limit = 50
	}
	hist := a.db.History(limit)
	fav := a.db.FavoriteIDs()
	list := make([]map[string]any, 0, len(hist))
	for _, h := range hist {
		t, _ := h["track"].(*Track)
		if t == nil {
			continue
		}
		// 客户端契约是 PageDto<TrackDto>：list 里每一项就是一门曲目（不是
		// {track:{…}} 的包装）。以前发包装对象，它读 list[i].title 全是 null，
		// 首页「最近播放」就整排显示成「未知」。
		obj := compatTrackObj(t, fav)
		if at, ok := h["at"].(int64); ok {
			obj["playedAt"] = at
			obj["occurredAt"] = at
		}
		list = append(list, obj)
	}
	compatOK(w, map[string]any{"list": list, "total": len(list)})
}

// compatRoamItem 组一个漫游项。
//
// roamId 直接用车目 guid：客户端会把拿到的 roamId 当 relativeRoamId 回传，
// 只有能反查的 id 才算得出「下一首 / 上一首」。之前用 sha1 前缀，回传后查不到。
func (a *API) compatRoamItem(t *Track, fav map[string]int64) map[string]any {
	return map[string]any{"roamId": t.ID, "track": compatTrackObj(t, fav)}
}

// compatRoamWindow 按 relativeRoamId 与方向算漫游窗口。
// dir: 0 = start（随机起点），+1 = next，-1 = previous。
func (a *API) compatRoamWindow(dir int, relative string) (map[string]any, bool) {
	tracks, _, _ := a.db.Snapshot()
	if len(tracks) == 0 {
		return nil, false
	}
	fav := a.db.FavoriteIDs()
	idx := -1
	if relative != "" {
		for i, t := range tracks {
			if t.ID == relative {
				idx = i
				break
			}
		}
	}
	if idx < 0 {
		idx = int(time.Now().UnixNano() % int64(len(tracks)))
	} else {
		idx += dir
	}
	n := len(tracks)
	at := func(i int) map[string]any {
		i = (i%n + n) % n
		return a.compatRoamItem(tracks[i], fav)
	}
	cur := at(idx)
	return map[string]any{
		"previous": at(idx - 1),
		"current":  cur,
		"next":     at(idx + 1),
		// 扁平镜像：有的调用只读单个 item
		"roamId": cur["roamId"],
		"track":  cur["track"],
	}, true
}

func (a *API) compatRoamOne(dir int) http.HandlerFunc {
	return a.compatAuth(func(w http.ResponseWriter, r *http.Request) {
		out, ok := a.compatRoamWindow(dir, strings.TrimSpace(r.URL.Query().Get("relativeRoamId")))
		if !ok {
			compatOK(w, map[string]any{})
			return
		}
		compatOK(w, out)
	})
}

// compatRoamStart 对应 GET /track/roam-start?deviceId=…：返回漫游窗口
//
// 契约（客户端 DTO）：{previous:{roamId,track}, current:{…}, next:{…}}。
// 这条路由以前根本不存在 → 404，首页「漫游」一点就失败。
func (a *API) compatRoamStart(w http.ResponseWriter, r *http.Request) {
	out, ok := a.compatRoamWindow(0, strings.TrimSpace(r.URL.Query().Get("relativeRoamId")))
	if !ok {
		compatOK(w, map[string]any{})
		return
	}
	compatOK(w, out)
}

func (a *API) compatEventReport(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Events []struct {
			EventType  string `json:"eventType"`
			OccurredAt int64  `json:"occurredAt"`
			Payload    struct {
				TrackGUID string `json:"trackGUID"`
			} `json:"payload"`
		} `json:"events"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	for _, e := range in.Events {
		if e.EventType != "track_play" {
			continue
		}
		if a.db.Track(e.Payload.TrackGUID) == nil {
			continue
		}
		a.db.AddHistory(HistoryEntry{TrackID: e.Payload.TrackGUID, At: time.Now().Unix(), Source: "app"})
	}
	compatOK(w, map[string]any{"ok": true})
}

// ---- merged from compat_folder.go ----

// ---------- folder-view ----------
//
// 官方 App 在 sys/config 的 capabilities.folderView=true 时才会开放「文件夹」页
// 与删除/恢复文件的入口。这几条路由缺失时客户端拿到 404，会把它显示成
// 「服务端应用版本过低」——手机上删文件时弹的那句就是这个，不是真的版本问题。
//
// 契约（api.md §文件夹视图）：
//   GET  /api/v1/folder-view/list?parentPath=&sort=
//   POST /api/v1/folder-view/playable-tracks  {folderPaths, trackGUIDs}
//   POST /api/v1/folder-view/add-to-playlist  {folderPaths, trackGUIDs, playlistGUID}
//   POST /api/v1/folder-view/delete           {folderPaths, trackGUIDs, isPermanent}
//   POST /api/v1/folder-view/recover          {folderPaths, trackGUIDs}

type folderSelection struct {
	FolderPaths  []string `json:"folderPaths"`
	TrackGUIDs   []string `json:"trackGUIDs"`
	PlaylistGUID string   `json:"playlistGUID"`
	IsPermanent  bool     `json:"isPermanent"`
}

// compatNormPath 把路径归一成「正斜杠 + 盘符大写 + 无尾斜杠」，专供跨平台比较。
//
// 必须归一：compatFolderList 吐给客户端的 path 是正斜杠形式
// （D:/Documents/…/media-test/在线），客户端会把它原样回传；而 roots 在 Windows 上
// 是反斜杠（D:\Documents\…\）。不归一时前缀比较永远不命中，parentPath 会被当成
// 相对子路径拼到 root 后面，于是 folder-view/* 全部返回空列表 —— 手机端表现为
// 「文件夹页空白 / 点删除没反应」，客户端再把它报成「服务端应用版本过低」。
func compatNormPath(p string) string {
	p = filepath.ToSlash(strings.TrimSpace(p))
	p = strings.TrimRight(p, "/")
	if len(p) >= 2 && p[1] == ':' {
		p = strings.ToUpper(p[:1]) + p[1:]
	}
	return p
}

// compatFolderResolve 把客户端给的 parentPath 解析成 (曲库根, 相对子路径, 是否合法)。
// 官方给的是服务端绝对路径（正/反斜杠都见过）；也接受相对 root 的写法。
// 根外绝对路径与含 .. 的相对路径一律判不合法：以前静默改指 roots[0]，
// 会把别的目录列出来，客户端据此删除就会删错东西。
func (a *API) compatFolderResolve(parent string) (root, sub string, ok bool) {
	roots := a.db.Roots()
	if len(roots) == 0 {
		return "", "", false
	}
	parent = strings.TrimSpace(parent)
	if parent == "" {
		return roots[0], "", true
	}
	np := compatNormPath(parent)
	for _, r := range roots {
		nr := compatNormPath(r)
		if np == nr {
			return r, "", true
		}
		if strings.HasPrefix(np, nr+"/") {
			s, err := sanitizeSub(np[len(nr)+1:])
			if err != nil {
				return "", "", false
			}
			return r, s, true
		}
	}
	absLike := filepath.VolumeName(parent) != "" ||
		strings.HasPrefix(parent, "/") ||
		(len(parent) >= 2 && parent[1] == ':')
	if absLike {
		return "", "", false
	}
	s, err := sanitizeSub(parent)
	if err != nil {
		return "", "", false
	}
	return roots[0], s, true
}

// compatFolderAbs 拼出磁盘绝对路径（用于 ReadDir 补空目录）；越界返回 error。
func compatFolderAbs(root, sub string) (string, error) {
	return joinUnder(root, sub)
}

func (a *API) compatFolderList(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	root, sub, ok := a.compatFolderResolve(q.Get("parentPath"))
	if !ok {
		compatErr(w, 200, 403, "目录不在授权范围内")
		return
	}
	if root == "" {
		compatErr(w, 200, 404, "没有配置曲库目录")
		return
	}
	tracks, _, _ := a.db.Snapshot()
	fav := a.db.FavoriteIDs()

	dirCount := map[string]int{}
	own := make([]*Track, 0, 32)
	for _, t := range tracks {
		if t.Root != root {
			continue
		}
		rel := t.RelPath
		if sub != "" {
			if !strings.HasPrefix(rel, sub+"/") {
				continue
			}
			rel = strings.TrimPrefix(rel, sub+"/")
		}
		if i := strings.IndexByte(rel, '/'); i >= 0 {
			dirCount[rel[:i]]++
			continue
		}
		own = append(own, t)
	}

	// 索引里没有的目录（刚建的、空目录）也要能看见，和网页端 /api/folders 行为一致。
	abs, absErr := compatFolderAbs(root, sub)
	if absErr != nil {
		compatErr(w, 200, 403, "目录不在授权范围内")
		return
	}
	{
		if entries, err := os.ReadDir(abs); err == nil {
			for _, e := range entries {
				if !e.IsDir() {
					continue
				}
				name := e.Name()
				if strings.HasPrefix(name, ".") || name == "@eaDir" || name == "#recycle" || name == "lost+found" {
					continue
				}
				if _, ok := dirCount[name]; !ok {
					dirCount[name] = 0
				}
			}
		}
	}

	names := make([]string, 0, len(dirCount))
	for n := range dirCount {
		names = append(names, n)
	}
	sort.Strings(names)
	folders := make([]map[string]any, 0, len(names))
	for _, n := range names {
		p := n
		if sub != "" {
			p = sub + "/" + n
		}
		childAbs, cerr := compatFolderAbs(root, p)
		if cerr != nil {
			continue // 越界子目录不给客户端，避免它拿这个 path 回删别处
		}
		folders = append(folders, map[string]any{
			"name":           n,
			"path":           filepath.ToSlash(childAbs),
			"itemCount":      dirCount[n],
			"isAdminDeleted": false,
		})
	}

	sortSpec := q.Get("sort")
	if strings.TrimSpace(sortSpec) == "" {
		sortSpec = "title,asc"
	}
	sortSpec = compatSortTracks(own, sortSpec)
	dtos := make([]map[string]any, 0, len(own))
	for _, t := range own {
		dtos = append(dtos, compatTrackObj(t, fav))
	}
	compatOK(w, map[string]any{
		"folder": map[string]any{
			"name":      filepath.Base(abs),
			"path":      filepath.ToSlash(abs),
			"itemCount": len(own),
			"folders":   folders,
			"tracks":    dtos,
		},
		"sort": sortSpec,
	})
}

// compatFolderCollectIDs 把「目录选择 + 曲目选择」摊平成曲目 guid 列表。
func (a *API) compatFolderCollectIDs(in folderSelection) []string {
	seen := make(map[string]bool, len(in.TrackGUIDs)+8)
	out := make([]string, 0, len(in.TrackGUIDs)+8)
	add := func(id string) {
		id = strings.TrimSpace(id)
		if id == "" || seen[id] {
			return
		}
		seen[id] = true
		out = append(out, id)
	}
	for _, id := range in.TrackGUIDs {
		add(id)
	}
	if len(in.FolderPaths) == 0 {
		return out
	}
	tracks, _, _ := a.db.Snapshot()
	for _, fp := range in.FolderPaths {
		root, sub, ok := a.compatFolderResolve(fp)
		if !ok || root == "" {
			continue
		}
		for _, t := range tracks {
			if t.Root != root {
				continue
			}
			if sub == "" || t.RelPath == sub || strings.HasPrefix(t.RelPath, sub+"/") {
				add(t.ID)
			}
		}
	}
	return out
}

func (a *API) compatFolderPlayable(w http.ResponseWriter, r *http.Request) {
	var in folderSelection
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	fav := a.db.FavoriteIDs()
	list := make([]map[string]any, 0, len(in.TrackGUIDs)+8)
	for _, id := range a.compatFolderCollectIDs(in) {
		t := a.db.Track(id)
		if t == nil {
			continue
		}
		// 官方这里只要求 guid/title/artists/coverId；多给字段不影响客户端。
		obj := compatTrackObj(t, fav)
		list = append(list, obj)
		if len(list) >= 1000 { // 与官方一致的 1000 首上限
			break
		}
	}
	compatOK(w, map[string]any{"tracks": list, "total": len(list)})
}

func (a *API) compatFolderDelete(w http.ResponseWriter, r *http.Request) {
	var in folderSelection
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	ids := a.compatFolderCollectIDs(in)
	if len(ids) == 0 {
		compatOK(w, map[string]any{"deleted": 0, "files": 0, "permanent": in.IsPermanent})
		return
	}
	deleted, files := 0, 0
	okIDs, failed := 0, 0
	for _, id := range ids {
		rm, fl, err := a.db.DeleteTrackGroupFiles(id, in.IsPermanent)
		if err != nil {
			failed++
			continue
		}
		okIDs++
		deleted += rm
		files += fl
	}
	// 删完刷一次聚合，客户端随后拉 album/artist 列表才对得上。
	if deleted > 0 {
		a.db.Reindex()
	}
	// total/successCount 按「客户端选中的条数」算：deleted 是连带去重副本的条数，
	// 直接拿它减会算出负的 failCount（实测 isPermanent 删一组 2 条时报 -1）。
	taskID := a.compatAddTask("deleteTrack", "删除曲目", len(ids), okIDs, failed)
	compatOK(w, map[string]any{
		"deleted": deleted, "files": files, "permanent": in.IsPermanent,
		"taskId": taskID, "total": len(ids), "successCount": okIDs,
		"failCount": failed,
	})
}

func (a *API) compatFolderRecover(w http.ResponseWriter, r *http.Request) {
	var in folderSelection
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	roots := a.db.Roots()
	if len(roots) == 0 {
		compatOK(w, map[string]any{"restored": 0})
		return
	}
	restored := 0
	if len(in.FolderPaths) == 0 {
		// 没给目录：把整库的「不再收录」记录清掉，下次扫描自然全部回来。
		for _, root := range roots {
			restored += a.db.UnignorePrefix(root, "")
		}
	} else {
		for _, fp := range in.FolderPaths {
			root, sub, ok := a.compatFolderResolve(fp)
			if !ok || root == "" {
				continue
			}
			restored += a.db.UnignorePrefix(root, sub)
		}
	}
	// 恢复只代表「已提交」：真正的回来要靠重扫，异步起一次即可。
	if restored > 0 {
		a.sc.Start()
	}
	compatOK(w, map[string]any{"restored": restored, "scanning": restored > 0})
}

func (a *API) compatFolderAddToPlaylist(w http.ResponseWriter, r *http.Request) {
	var in folderSelection
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	if strings.TrimSpace(in.PlaylistGUID) == "" {
		compatErr(w, 200, 400, "playlistGUID 不能为空")
		return
	}
	if p, _ := a.db.Playlist(in.PlaylistGUID); p == nil {
		compatErr(w, 200, 404, "歌单不存在")
		return
	} else if !a.canEditPlaylist(r, p) {
		compatErr(w, 200, 403, "无权修改该歌单")
		return
	}
	ids := a.compatFolderCollectIDs(in)
	valid := make([]string, 0, len(ids))
	for _, id := range ids {
		// 注意：Track 要读锁，不能放进 UpdatePlaylist 的回调里（RWMutex 不可重入会死锁）。
		if a.db.Track(id) != nil {
			valid = append(valid, id)
		}
	}
	added := 0
	ok := a.db.UpdatePlaylist(in.PlaylistGUID, func(p *Playlist) bool {
		have := make(map[string]bool, len(p.TrackIDs))
		for _, id := range p.TrackIDs {
			have[id] = true
		}
		for _, id := range valid {
			if have[id] {
				continue
			}
			p.TrackIDs = append(p.TrackIDs, id)
			have[id] = true
			added++
		}
		return true
	})
	if !ok {
		compatErr(w, 200, 404, "歌单不存在")
		return
	}
	compatOK(w, map[string]any{"added": added, "total": len(valid)})
}

// ---- merged from compat_hls.go ----

// 官方协议兼容层：标准音质（转码 + HLS）。
// 官方 App 选「标准」时会 POST track/transcode，拿到 ready 后加载
// /track/hls/{guid}/preset.m3u8，播放期间每 10 秒发一次 heartbeat，
// 切歌或退出时发 quit。这里用 ffmpeg 现场切 fMP4 分片实现。

const (
	hlsIdleTTL     = 90 * time.Second // 官方：停止心跳 90 秒后回收
	hlsReadyWait   = 8 * time.Second  // 等第一个分片出现的时间
	hlsSweepPeriod = 30 * time.Second
)

type hlsSession struct {
	key      string
	dir      string
	cmd      *exec.Cmd
	lastBeat time.Time
	started  time.Time
	playlist string
}

var (
	hlsMu       sync.Mutex
	hlsSessions = map[string]*hlsSession{}
	hlsLastSwep time.Time
)

func (a *API) hlsDir(key string) string {
	return filepath.Join(a.db.Dir(), "hls", sha1hex(key)[:24])
}

// sweepHLS 回收长时间没有心跳的会话（惰性触发，不需要后台协程）。
func (a *API) sweepHLS(force bool) {
	hlsMu.Lock()
	defer hlsMu.Unlock()
	now := time.Now()
	if !force && now.Sub(hlsLastSwep) < hlsSweepPeriod {
		return
	}
	hlsLastSwep = now
	for k, s := range hlsSessions {
		if now.Sub(s.lastBeat) <= hlsIdleTTL {
			continue
		}
		if s.cmd != nil && s.cmd.Process != nil {
			_ = s.cmd.Process.Kill()
			_, _ = s.cmd.Process.Wait()
		}
		_ = os.RemoveAll(s.dir)
		delete(hlsSessions, k)
	}
}

// compatTranscode 对应 POST /track/transcode。
// 返回 {"status":"ready"} 时客户端立刻去拉 preset.m3u8；"processing" 表示还在准备。
func (a *API) compatTranscode(w http.ResponseWriter, r *http.Request) {
	var in struct {
		GUID   string `json:"guid"`
		Output struct {
			Codec   string `json:"codec"`
			Bitrate int    `json:"bitrate"`
			Channel int    `json:"channel"`
		} `json:"output"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	t := a.db.Track(in.GUID)
	if t == nil {
		compatErr(w, 200, 404, "曲目不存在")
		return
	}
	if a.ffmpeg == "" {
		compatErr(w, 200, 500, "服务端未安装 ffmpeg，无法转码")
		return
	}
	// 编码器：只有明确要 opus 才用 opus，其余（aac/mp3/flac/空/未知）统一 aac。
	// 之前固定 libopus + 128k，客户端要 320k 也只会拿到 128k opus——码率当然对不上。
	codec := strings.ToLower(strings.TrimSpace(in.Output.Codec))
	if codec != "opus" {
		codec = "aac"
	}
	bitrate := in.Output.Bitrate
	if bitrate <= 0 {
		bitrate = parseKbps(a.db.Settings().TranscodeBitrate)
	}
	if bitrate < 64 {
		bitrate = 64
	}
	if bitrate > 320 {
		bitrate = 320
	}
	// 有损源不要转出比源更高的码率：128k 源转成 320k 只是虚标，客户端读到的码率对不上实际
	if t.Bitrate > 0 && isLossyFormat(t.Format) && bitrate > t.Bitrate {
		bitrate = t.Bitrate
	}
	channel := in.Output.Channel
	if channel != 1 && channel != 2 {
		channel = 2
	}
	encoder, rate := "aac", "44100"
	if codec == "opus" {
		encoder, rate = "libopus", "48000"
	}

	key := in.GUID + "|" + codec + "|" + strconv.Itoa(bitrate) + "|" + strconv.Itoa(channel)
	a.sweepHLS(false)

	hlsMu.Lock()
	s := hlsSessions[key]
	if s != nil {
		s.lastBeat = time.Now()
		ready := fileExists(s.playlist)
		dir := s.dir
		hlsMu.Unlock()
		if ready {
			compatOK(w, map[string]any{"status": "ready", "guid": in.GUID, "playlist": "preset.m3u8", "codec": codec, "bitrate": bitrate, "_dir": dir})
			return
		}
		compatOK(w, map[string]any{"status": "processing", "guid": in.GUID, "playlist": "preset.m3u8", "codec": codec, "bitrate": bitrate})
		return
	}

	dir := a.hlsDir(key)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		hlsMu.Unlock()
		compatErr(w, 200, 500, "创建转码目录失败")
		return
	}
	playlist := filepath.Join(dir, "preset.m3u8")
	args := []string{
		"-hide_banner", "-loglevel", "error", "-y",
		"-i", t.Path,
		"-map", "0:a:0",
		"-c:a", encoder, "-b:a", strconv.Itoa(bitrate) + "k",
		"-ac", strconv.Itoa(channel), "-ar", rate,
		"-f", "hls", "-hls_time", "10", "-hls_playlist_type", "event",
		"-hls_segment_type", "fmp4",
		"-hls_fmp4_init_filename", "init.mp4",
		"-hls_segment_filename", filepath.Join(dir, "seg%05d.m4s"),
		playlist,
	}
	ctx, cancel := context.WithCancel(context.Background())
	cmd := exec.CommandContext(ctx, a.ffmpeg, args...)
	applyWindowless(cmd)
	cmd.Stdout = io.Discard
	cmd.Stderr = io.Discard
	if err := cmd.Start(); err != nil {
		cancel()
		hlsMu.Unlock()
		compatErr(w, 200, 500, "启动转码失败："+err.Error())
		return
	}
	sess := &hlsSession{key: key, dir: dir, cmd: cmd, lastBeat: time.Now(), started: time.Now(), playlist: playlist}
	hlsSessions[key] = sess
	hlsMu.Unlock()
	go func() { _ = cmd.Wait(); cancel() }()

	// 等第一个分片落地（最多 hlsReadyWait）
	deadline := time.Now().Add(hlsReadyWait)
	for time.Now().Before(deadline) {
		if fileExists(playlist) && hasSegment(dir) {
			compatOK(w, map[string]any{"status": "ready", "guid": in.GUID, "playlist": "preset.m3u8", "codec": codec, "bitrate": bitrate})
			return
		}
		time.Sleep(150 * time.Millisecond)
	}
	compatOK(w, map[string]any{"status": "processing", "guid": in.GUID, "playlist": "preset.m3u8", "codec": codec, "bitrate": bitrate})
}

// compatHLS 提供 /track/hls/{guid}/{file...}：清单与分片。
func (a *API) compatHLS(w http.ResponseWriter, r *http.Request) {
	guid := r.PathValue("guid")
	file := r.PathValue("file")
	if file == "" || strings.Contains(file, "..") || strings.ContainsAny(file, `/\`) {
		compatErr(w, 200, 400, "文件名非法")
		return
	}
	a.sweepHLS(false)

	// 找到该 guid 的任意会话（客户端不会把码率带回来）
	var dir string
	var sess *hlsSession
	hlsMu.Lock()
	for _, s := range hlsSessions {
		if strings.HasPrefix(s.key, guid+"|") {
			s.lastBeat = time.Now()
			dir, sess = s.dir, s
			break
		}
	}
	hlsMu.Unlock()
	if sess == nil {
		// 客户端可能在 transcode 之后重启过服务：按默认参数找一次（与 compatTranscode 的默认一致）
		dir = a.hlsDir(guid + "|aac|" + strconv.Itoa(parseKbps(a.db.Settings().TranscodeBitrate)) + "|2")
		if !fileExists(filepath.Join(dir, "preset.m3u8")) {
			compatErr(w, 200, 404, "转码会话不存在，请重新请求 transcode")
			return
		}
	}
	path := filepath.Join(dir, file)
	if st, err := os.Stat(path); err != nil || st.IsDir() {
		compatErr(w, 200, 404, "分片不存在")
		return
	}
	switch {
	case strings.HasSuffix(file, ".m3u8"):
		w.Header().Set("Content-Type", "application/vnd.apple.mpegurl")
		w.Header().Set("Cache-Control", "no-store")
	case strings.HasSuffix(file, ".m4s"):
		w.Header().Set("Content-Type", "video/iso.segment")
		w.Header().Set("Cache-Control", "public, max-age=3600")
	case strings.HasSuffix(file, ".mp4"):
		w.Header().Set("Content-Type", "video/mp4")
		w.Header().Set("Cache-Control", "public, max-age=3600")
	}
	f, err := os.Open(path)
	if err != nil {
		compatErr(w, 200, 500, "读取失败")
		return
	}
	defer f.Close()
	st, _ := f.Stat()
	http.ServeContent(w, r, file, st.ModTime(), f)
}

// compatTranscodeHeartbeat 对应 POST /track/transcode/heartbeat：续期会话。
func (a *API) compatTranscodeHeartbeat(w http.ResponseWriter, r *http.Request) {
	var in struct {
		GUID      string `json:"guid"`
		Timestamp int64  `json:"timestamp"`
	}
	_ = json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in)
	hlsMu.Lock()
	for _, s := range hlsSessions {
		if strings.HasPrefix(s.key, in.GUID+"|") {
			s.lastBeat = time.Now()
		}
	}
	hlsMu.Unlock()
	compatOK(w, map[string]any{"ok": true})
}

// compatTranscodeQuit 对应 POST /track/transcode/quit：结束会话并清盘。
func (a *API) compatTranscodeQuit(w http.ResponseWriter, r *http.Request) {
	var in struct {
		GUID string `json:"guid"`
	}
	_ = json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in)
	hlsMu.Lock()
	for k, s := range hlsSessions {
		if !strings.HasPrefix(s.key, in.GUID+"|") {
			continue
		}
		if s.cmd != nil && s.cmd.Process != nil {
			_ = s.cmd.Process.Kill()
		}
		_ = os.RemoveAll(s.dir)
		delete(hlsSessions, k)
	}
	hlsMu.Unlock()
	compatOK(w, map[string]any{"ok": true})
}

func fileExists(p string) bool {
	st, err := os.Stat(p)
	return err == nil && !st.IsDir() && st.Size() > 0
}

func hasSegment(dir string) bool {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return false
	}
	for _, e := range entries {
		if strings.HasSuffix(e.Name(), ".m4s") {
			if info, err := e.Info(); err == nil && info.Size() > 0 {
				return true
			}
		}
	}
	return false
}

// parseKbps 把设置里的 "192k" 解析成 192；解析不出来时给 192（与默认设置一致）。
func parseKbps(s string) int {
	s = strings.ToLower(strings.TrimSpace(s))
	s = strings.TrimSuffix(s, "k")
	n, err := strconv.Atoi(s)
	if err != nil || n <= 0 {
		return 192
	}
	return n
}

// isLossyFormat 判断是不是有损容器：有损源转码时不该把码率往上抬（虚标）。
func isLossyFormat(format string) bool {
	switch strings.ToLower(strings.TrimPrefix(strings.TrimSpace(format), ".")) {
	case "mp3", "aac", "m4a", "ogg", "opus", "wma":
		return true
	}
	return false
}

// ---- merged from compat_write.go ----

// 官方协议兼容层：写操作（歌单 / 音乐文件夹 / 任务 / 索引重建）。
// 对应 docs/fnmusic-official-api.md §9 与 §13 的写接口部分。

const (
	compatCodeNameTaken = 160001 // 官方：名称已存在
	compatCodeTooMany   = 160002 // 官方：达到数量上限
)

func libGUID(path string) string { return sha1hex("lib:" + path)[:32] }

func (a *API) compatLibByGUID(guid string) (string, bool) {
	for _, p := range a.db.Roots() {
		if libGUID(p) == guid {
			return p, true
		}
	}
	return "", false
}

func (a *API) compatLibObj(path string) map[string]any {
	info := map[string]any{
		"guid":                 libGUID(path),
		"name":                 filepath.Base(path),
		"path":                 path,
		"metadataPreference":   "local_only",
		"autoDownloadLyric":    false,
		"contentLastChangedAt": 0,
		"accessStatus":         0,
	}
	if st, err := os.Stat(path); err != nil || !st.IsDir() {
		info["accessStatus"] = 1 // 目录丢失
	}
	return info
}

// ---------- 歌单写 ----------

func (a *API) compatPlaylistCreate(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Name    string `json:"name"`
		CoverID string `json:"coverId"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	name := strings.TrimSpace(in.Name)
	if name == "" || len([]rune(name)) > 32 {
		compatErr(w, 200, 400, "歌单名需为 1~32 个字符")
		return
	}
	if len(a.db.Playlists()) >= 200 {
		compatErr(w, 200, compatCodeTooMany, "歌单数量已达上限")
		return
	}
	for _, p := range a.db.Playlists() {
		if strings.EqualFold(strings.TrimSpace(p.Name), name) {
			compatErr(w, 200, compatCodeNameTaken, "歌单名称已存在")
			return
		}
	}
	owner, _ := a.compatTokenUser(r)
	p := a.db.CreatePlaylist(name, owner)
	compatOK(w, a.compatPlaylistObj(p))
}

func (a *API) compatPlaylistEdit(w http.ResponseWriter, r *http.Request) {
	var in struct {
		GUID    string `json:"guid"`
		Name    string `json:"name"`
		CoverID string `json:"coverId"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	name := strings.TrimSpace(in.Name)
	if name != "" {
		if len([]rune(name)) > 32 {
			compatErr(w, 200, 400, "歌单名需为 1~32 个字符")
			return
		}
		for _, p := range a.db.Playlists() {
			if p.ID != in.GUID && strings.EqualFold(strings.TrimSpace(p.Name), name) {
				compatErr(w, 200, compatCodeNameTaken, "歌单名称已存在")
				return
			}
		}
	}
	if p, _ := a.db.Playlist(in.GUID); p == nil {
		compatErr(w, 200, 404, "歌单不存在")
		return
	} else if !a.canEditPlaylist(r, p) {
		compatErr(w, 200, 403, "无权修改该歌单")
		return
	}
	ok := a.db.UpdatePlaylist(in.GUID, func(p *Playlist) bool {
		if name != "" {
			p.Name = name
		}
		return true
	})
	if !ok {
		compatErr(w, 200, 404, "歌单不存在")
		return
	}
	p, _ := a.db.Playlist(in.GUID)
	compatOK(w, a.compatPlaylistObj(p))
}

func (a *API) compatPlaylistAdd(w http.ResponseWriter, r *http.Request) {
	a.compatPlaylistMutateTracks(w, r, true)
}

func (a *API) compatPlaylistRemove(w http.ResponseWriter, r *http.Request) {
	a.compatPlaylistMutateTracks(w, r, false)
}

func (a *API) compatPlaylistMutateTracks(w http.ResponseWriter, r *http.Request, add bool) {
	var in struct {
		GUID      string   `json:"guid"`
		TrackGUID []string `json:"trackGUIDs"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	if len(in.TrackGUID) == 0 {
		compatErr(w, 200, 400, "trackGUIDs 不能为空")
		return
	}
	if p, _ := a.db.Playlist(in.GUID); p == nil {
		compatErr(w, 200, 404, "歌单不存在")
		return
	} else if !a.canEditPlaylist(r, p) {
		compatErr(w, 200, 403, "无权修改该歌单")
		return
	}
	drop := map[string]bool{}
	valid := map[string]bool{}
	for _, id := range in.TrackGUID {
		// 注意：不能把 a.db.Track 放进 UpdatePlaylist 的回调里——UpdatePlaylist 持写锁，
		// Track 要读锁，Go 的 RWMutex 不可重入，会直接死锁。
		valid[id] = a.db.Track(id) != nil
		if add && !valid[id] {
			continue // 加歌时跳过不存在的 id
		}
		drop[id] = true
	}
	ok := a.db.UpdatePlaylist(in.GUID, func(p *Playlist) bool {
		if add {
			have := map[string]bool{}
			for _, id := range p.TrackIDs {
				have[id] = true
			}
			for _, id := range in.TrackGUID {
				if !valid[id] || have[id] {
					continue
				}
				p.TrackIDs = append(p.TrackIDs, id)
				have[id] = true
			}
			return true
		}
		keep := p.TrackIDs[:0]
		for _, id := range p.TrackIDs {
			if !drop[id] {
				keep = append(keep, id)
			}
		}
		p.TrackIDs = keep
		return true
	})
	if !ok {
		compatErr(w, 200, 404, "歌单不存在")
		return
	}
	p, _ := a.db.Playlist(in.GUID)
	compatOK(w, a.compatPlaylistObj(p))
}

func (a *API) compatPlaylistDelete(w http.ResponseWriter, r *http.Request) {
	var in struct {
		GUID string `json:"guid"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	if p, _ := a.db.Playlist(in.GUID); p == nil {
		compatErr(w, 200, 404, "歌单不存在")
		return
	} else if !a.canEditPlaylist(r, p) {
		compatErr(w, 200, 403, "无权删除该歌单")
		return
	}
	if !a.db.DeletePlaylist(in.GUID) {
		compatErr(w, 200, 404, "歌单不存在")
		return
	}
	compatOK(w, map[string]any{"ok": true})
}

// compatPlaylistPurgeCount 统计歌单里已失效（曲目不存在）的条数。
func (a *API) compatPlaylistPurgeCount(w http.ResponseWriter, r *http.Request) {
	p, _ := a.db.Playlist(r.URL.Query().Get("guid"))
	if p == nil {
		compatErr(w, 200, 404, "歌单不存在")
		return
	}
	if !a.canEditPlaylist(r, p) {
		compatErr(w, 200, 403, "无权访问该歌单")
		return
	}
	missing := 0
	for _, id := range p.TrackIDs {
		if a.db.Track(id) == nil {
			missing++
		}
	}
	compatOK(w, map[string]any{"total": missing})
}

func (a *API) compatPlaylistPurge(w http.ResponseWriter, r *http.Request) {
	var in struct {
		GUID string `json:"guid"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	if p, _ := a.db.Playlist(in.GUID); p == nil {
		compatErr(w, 200, 404, "歌单不存在")
		return
	} else if !a.canEditPlaylist(r, p) {
		compatErr(w, 200, 403, "无权修改该歌单")
		return
	}
	removed := 0
	// 先算出哪些 id 已失效（读锁在写锁之外），回调里只做过滤。
	missing := map[string]bool{}
	if p, _ := a.db.Playlist(in.GUID); p != nil {
		for _, id := range p.TrackIDs {
			if a.db.Track(id) == nil {
				missing[id] = true
			}
		}
	}
	ok := a.db.UpdatePlaylist(in.GUID, func(p *Playlist) bool {
		keep := p.TrackIDs[:0]
		for _, id := range p.TrackIDs {
			if missing[id] {
				removed++
				continue
			}
			keep = append(keep, id)
		}
		p.TrackIDs = keep
		return true
	})
	if !ok {
		compatErr(w, 200, 404, "歌单不存在")
		return
	}
	compatOK(w, map[string]any{"ok": true, "removed": removed})
}

// ---------- 音乐文件夹（库）写 ----------

func (a *API) compatSharedLibraryCreate(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Path               string `json:"path"`
		MetadataPreference string `json:"metadataPreference"`
		AutoDownloadLyric  bool   `json:"autoDownloadLyric"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	path := strings.TrimSpace(in.Path)
	if path == "" {
		compatErr(w, 200, 400, "缺少目录路径")
		return
	}
	if err := plausibleLibraryRoot(path); err != nil {
		compatErr(w, 200, 400, err.Error())
		return
	}
	if abs, err := canonPath(path); err == nil {
		path = abs
	}
	if len(a.db.Roots()) >= 200 {
		compatErr(w, 200, compatCodeTooMany, "音乐文件夹已达上限")
		return
	}
	for _, p := range a.db.Roots() {
		if filepath.Clean(p) == filepath.Clean(path) {
			compatErr(w, 200, compatCodeNameTaken, "该目录已添加")
			return
		}
	}
	a.db.AddRoot(path)
	a.sc.Start()
	compatOK(w, a.compatLibObj(path))
}

func (a *API) compatSharedLibraryEdit(w http.ResponseWriter, r *http.Request) {
	var in struct {
		GUID string `json:"guid"`
		Path string `json:"path"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	old, ok := a.compatLibByGUID(in.GUID)
	if !ok {
		compatErr(w, 200, 404, "音乐文件夹不存在")
		return
	}
	newPath := strings.TrimSpace(in.Path)
	if newPath == "" || filepath.Clean(newPath) == filepath.Clean(old) {
		compatOK(w, a.compatLibObj(old))
		return
	}
	// 改路径和新建一样要过统一校验：以前这里只 os.Stat，等于给了一个
	// 「先 RemoveRoot 再 AddRoot(C:\Windows)」的入口，而且校验失败时旧根已经被摘掉。
	if err := plausibleLibraryRoot(newPath); err != nil {
		compatErr(w, 200, 400, err.Error())
		return
	}
	if abs, err := canonPath(newPath); err == nil {
		newPath = abs
	}
	for _, p := range a.db.Roots() {
		if pathEqual(p, old) {
			continue
		}
		if pathEqual(p, newPath) {
			compatErr(w, 200, compatCodeNameTaken, "该目录已添加")
			return
		}
	}
	a.db.RemoveRoot(old)
	a.db.AddRoot(newPath)
	a.sc.Start()
	compatOK(w, a.compatLibObj(newPath))
}

func (a *API) compatSharedLibraryDelete(w http.ResponseWriter, r *http.Request) {
	var in struct {
		GUID string `json:"guid"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in); err != nil {
		compatErr(w, 200, 400, "请求体不是合法 JSON")
		return
	}
	path, ok := a.compatLibByGUID(in.GUID)
	if !ok {
		compatErr(w, 200, 404, "音乐文件夹不存在")
		return
	}
	a.db.RemoveRoot(path)
	compatOK(w, map[string]any{"ok": true})
}

func (a *API) compatSharedLibraryDetail(w http.ResponseWriter, r *http.Request) {
	path, ok := a.compatLibByGUID(r.URL.Query().Get("guid"))
	if !ok {
		compatErr(w, 200, 404, "音乐文件夹不存在")
		return
	}
	compatOK(w, a.compatLibObj(path))
}

func (a *API) compatScan(w http.ResponseWriter, r *http.Request) {
	a.sc.Start()
	compatOK(w, map[string]any{"ok": true})
}

func (a *API) compatTaskAck(w http.ResponseWriter, r *http.Request) {
	var in struct {
		TaskID string `json:"taskId"`
	}
	_ = json.NewDecoder(io.LimitReader(r.Body, 1<<20)).Decode(&in)
	compatOK(w, map[string]any{"ok": true})
}

func (a *API) compatTaskRetry(w http.ResponseWriter, r *http.Request) {
	a.sc.Start()
	compatOK(w, map[string]any{"ok": true})
}

func (a *API) compatRebuildIndex(w http.ResponseWriter, r *http.Request) {
	a.db.Reindex()
	tracks, albums, artists := a.db.Snapshot()
	compatOK(w, map[string]any{
		"trackCount":  len(tracks),
		"albumCount":  len(albums),
		"artistCount": len(artists),
	})
}

// compatAuthedDirs 对应 /app-center/authed-dir/list：返回当前授权的音乐目录。
//
// 调试钩子：若数据目录下存在 compat_authed_dirs.json，就原样返回它的内容。
// 客户端对这个响应做严格类型解析（字段类型不符会整条解析失败），
// 有了文件钩子就能不重编二进制、快速二分出客户端到底要哪些字段。
func (a *API) compatAuthedDirs(w http.ResponseWriter, r *http.Request) {
	if a.db != nil {
		p := filepath.Join(a.db.Dir(), "compat_authed_dirs.json")
		if b, err := os.ReadFile(p); err == nil {
			b = bytes.TrimPrefix(b, []byte{0xEF, 0xBB, 0xBF})
			var v any
			if json.Unmarshal(b, &v) == nil {
				compatOK(w, v)
				return
			}
		}
	}
	roots := a.db.Roots()
	list := make([]map[string]any, 0, len(roots))
	for _, p := range roots {
		// 字段类型是客户端模型的硬约束（2026-12-06 用 logcat 的
		// `parse json error, type ...` 二分出来的结论）：
		//   storageType -> int（0=本地存储；给字符串会整条解析失败）
		//   permission  -> String（给数字会整条解析失败）
		list = append(list, map[string]any{
			"path":        p,
			"storageType": 0,
			"permission":  "1",
			"uname":       filepath.Base(p),
			"comment":     "",
		})
	}
	compatOK(w, map[string]any{"list": list})
}

// compatAuthedSubDirs 对应 /app-center/authed-dir/sub/list?parent=：
// 只允许浏览曲库根目录之内的子目录。
func (a *API) compatAuthedSubDirs(w http.ResponseWriter, r *http.Request) {
	parent := strings.TrimSpace(r.URL.Query().Get("parent"))
	roots := a.db.Roots()
	if len(roots) == 0 {
		compatErr(w, 200, 404, "没有配置曲库目录")
		return
	}
	if parent == "" {
		parent = roots[0]
	}
	abs, err := canonPath(parent)
	if err != nil {
		compatErr(w, 200, 400, "路径非法")
		return
	}
	if !withinAnyRoot(abs, roots) {
		compatErr(w, 200, 403, "目录不在授权范围内")
		return
	}
	entries, err := os.ReadDir(abs)
	if err != nil {
		compatErr(w, 200, 400, "目录不可读")
		return
	}
	list := make([]map[string]any, 0, len(entries))
	for _, e := range entries {
		if !e.IsDir() || strings.HasPrefix(e.Name(), ".") {
			continue
		}
		list = append(list, map[string]any{
			"path": filepath.Join(abs, e.Name()),
			"name": e.Name(),
		})
	}
	sort.Slice(list, func(i, j int) bool { return list[i]["name"].(string) < list[j]["name"].(string) })
	compatOK(w, map[string]any{"list": list})
}
