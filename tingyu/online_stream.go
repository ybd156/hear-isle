package main

import (
	"context"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

// 在线虚拟曲目：曲库里只有一条「记录」，音频本体在源站。
// 目的是让「在线歌单」能当场收进我的歌单、想听再取流，而不是整单先下载几百 MB。

// onlineTrackID 由 source+id 稳定派生：同一首重复收藏不会产生两条曲目。
func onlineTrackID(source, id string) string {
	return "on" + sha1hex(strings.ToLower(strings.TrimSpace(source)) + ":" + strings.TrimSpace(id))[:14]
}

// looksLikeAudioType 判断响应该不该当音频用。没有 Content-Type 的（部分 CDN
// 对 Range 请求什么都不给）保守放行，明确是 JSON/HTML/文本的一律判死。
func looksLikeAudioType(ct string) bool {
	ct = strings.ToLower(strings.TrimSpace(ct))
	if i := strings.IndexByte(ct, ';'); i > 0 {
		ct = strings.TrimSpace(ct[:i])
	}
	switch ct {
	case "", "application/octet-stream", "binary/octet-stream":
		return true
	}
	if strings.HasPrefix(ct, "audio/") || strings.HasPrefix(ct, "video/") {
		return true
	}
	return false
}

// serveOnline 把虚拟曲目的播放请求转给自家的 /api/online/preview：
// 解析直链、LX 脚本、cross 兜底、边听边存全都在那条路上，这里只做一次回环代理，
// 不重复实现一份取流逻辑。Range 原样透传，客户端拖动进度条才能用。
func (a *API) serveOnline(w http.ResponseWriter, r *http.Request, t *Track) {
	// 命中直链缓存就直接打源站：同一首歌的第二、第三个 Range 请求
	// （拖动进度条、缓冲重连）不该再走一遍「解析直链」的慢路。
	key := directCacheKey(t.OnlineSource, t.OnlineID)
	if e, ok := directCacheGet(key); ok {
		if host, err := onlineDirectAllowed(e.url); err == nil {
			if serveDirectStream(w, r, e.url, host) {
				return
			}
			directCacheDel(key)
		} else {
			directCacheDel(key)
		}
	}
	q := url.Values{}
	q.Set("source", t.OnlineSource)
	q.Set("id", t.OnlineID)
	q.Set("name", t.Title)
	q.Set("singer", t.Artist)
	q.Set("album", t.Album)
	// 官方 App 走 Cookie music-token、Subsonic 走 u/p/t/s，这两种凭据 tokenFrom 都取不到；
	// 回环请求不带凭据会被 /api/online/preview 的 a.auth 判 401，外层再翻成 502，
	// 表现就是「在线曲目在 App / Subsonic 里点了没声音」。回环是服务端自己请求自己，
	// 外层路由已经鉴权过，这里借一个库内 token 过闸即可。
	//
	// 凭据一律走请求头，不进查询串：查询串会落进访问日志与反代日志，token 不该在那里留痕。
	tk := tokenFrom(r)
	if tk == "" {
		tk = a.db.AnyToken()
	}
	target := a.loopbackBase() + "/api/online/preview?" + q.Encode()
	// 不跟着播放器的取消一起断：客户端拖动/重连时上一段流被掐掉会连累下一段。
	ctx, cancel := context.WithTimeout(context.WithoutCancel(r.Context()), 10*time.Minute)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, "GET", target, nil)
	if err != nil {
		http.Error(w, "在线播放失败", 502)
		return
	}
	if tk != "" {
		req.Header.Set("X-Auth-Token", tk)
	}
	if rg := r.Header.Get("Range"); rg != "" {
		req.Header.Set("Range", rg)
	}
	resp, err := loopbackClient.Do(req)
	if err != nil {
		http.Error(w, "在线播放失败："+err.Error(), 502)
		return
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 400 {
		b, _ := io.ReadAll(io.LimitReader(resp.Body, 2048))
		msg := strings.TrimSpace(string(b))
		var env struct {
			Message string `json:"message"`
		}
		if json.Unmarshal(b, &env) == nil && env.Message != "" {
			msg = env.Message
		}
		http.Error(w, "在线播放失败："+msg, http.StatusBadGateway)
		return
	}
	for _, k := range []string{"Content-Type", "Content-Length", "Content-Range", "Accept-Ranges"} {
		if v := resp.Header.Get(k); v != "" {
			w.Header().Set(k, v)
		}
	}
	if w.Header().Get("Content-Type") == "" {
		w.Header().Set("Content-Type", "audio/mpeg")
	}
	w.WriteHeader(resp.StatusCode)
	_, _ = io.Copy(w, resp.Body)
}

// loopbackClient 只用于「服务端请求自己」（虚拟曲目取流、在线直链预热）。
//
// 不用 http.DefaultClient：那个会读环境代理、会跟随重定向，等于给了回环请求一条
// 通往任意地址的路。回环接口从不重定向，遇到 3xx 一律当失败。
var loopbackClient = &http.Client{
	Transport: &http.Transport{
		Proxy:                 nil,
		DialContext:           (&net.Dialer{Timeout: 5 * time.Second}).DialContext,
		MaxIdleConns:          16,
		IdleConnTimeout:       60 * time.Second,
		ResponseHeaderTimeout: 30 * time.Second,
	},
	CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
}

// loopbackBase 拼「进程内自访问」的基地址：http://127.0.0.1:<实际监听端口><子路径>。
//
// 主机名必须写死为本机回环，**绝不能用请求里的 Host**：Host 是客户端完全可控的头，
// 用它拼 URL 等于让任何人把「带着有效 token 的自访问请求」指到自己的服务器上，
// 一次请求同时拿到 SSRF 与凭证外带（分享页的公开流式接口就能触发）。
//
// 端口取实际监听配置（-addr / runtime.json）：明文监听永远都在（main 起两个 server），
// 所以回环固定走明文，TLS 与反代都不影响这条路径；子路径前缀必须带上，否则挂在
// /tingyu 下时回环会 404，表现同样是「在线曲目点了没声音」。
func (a *API) loopbackBase() string {
	// 测试钩子：httptest 起的服务不在真实监听端口上，用例必须能把回环指过去。
	// 生产里这个字段永远为空，走下面的真实监听配置。
	if a.loopbackOverride != "" {
		return strings.TrimSuffix(a.loopbackOverride, "/") + a.basePath
	}
	return "http://127.0.0.1:" + portOf(a.httpAddr, "52100") + a.basePath
}

// serveDirectStream 把缓存里的直链按 Range 转发给客户端。
// 返回 false 表示这条直链已经失效（403/404/网络错误），调用方要清缓存并回退到解析流程。
func serveDirectStream(w http.ResponseWriter, r *http.Request, rawURL, host string) bool {
	ctx, cancel := context.WithTimeout(context.WithoutCancel(r.Context()), 10*time.Minute)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, "GET", rawURL, nil)
	if err != nil {
		return false
	}
	req.Header.Set("User-Agent", onlineGoUA)
	if ref := goPlayReferer(host); ref != "" {
		req.Header.Set("Referer", ref)
	}
	if rg := r.Header.Get("Range"); rg != "" {
		req.Header.Set("Range", rg)
	}
	resp, err := directClient.Do(req)
	if err != nil {
		return false
	}
	if resp.StatusCode >= 400 {
		resp.Body.Close()
		return false
	}
	// 源站/中转镜像有时拿「200 + JSON 错误体」冒充成功（网易云会回
	// {"code":"200000","info":"暂不提供试听地址"}）。这类响应被当直链缓存下来，
	// 播放器收到的就是一段 JSON，表现为「点了播放没声音 / 报格式错」。
	if !looksLikeAudioType(resp.Header.Get("Content-Type")) {
		resp.Body.Close()
		return false
	}
	defer resp.Body.Close()
	for _, k := range []string{"Content-Type", "Content-Length", "Content-Range", "Accept-Ranges"} {
		if v := resp.Header.Get(k); v != "" {
			w.Header().Set(k, v)
		}
	}
	if w.Header().Get("Content-Type") == "" {
		w.Header().Set("Content-Type", "audio/mpeg")
	}
	w.WriteHeader(resp.StatusCode)
	_, _ = io.Copy(w, resp.Body)
	return true
}

// handleOnlineFavorite 把在线歌单直接收进「我的歌单」：只登记虚拟曲目，不下载。
// 之后在曲库/歌单里点播放就走 serveOnline 实时取流；想留档再用下载功能。
func (a *API) handleOnlineFavorite(w http.ResponseWriter, r *http.Request) {
	var in struct {
		Name   string        `json:"name"`
		Cover  string        `json:"cover"`
		Source string        `json:"source"`
		Tracks []importTrack `json:"tracks"`
	}
	if err := json.NewDecoder(io.LimitReader(r.Body, 8<<20)).Decode(&in); err != nil {
		writeErr(w, 400, "参数错误")
		return
	}
	if len(in.Tracks) == 0 {
		writeErr(w, 400, "歌单是空的")
		return
	}
	if len(in.Tracks) > 1000 {
		in.Tracks = in.Tracks[:1000]
	}
	user, _ := r.Context().Value(userKey).(string)
	ids := make([]string, 0, len(in.Tracks))
	batch := make([]*Track, 0, len(in.Tracks))
	seen := make(map[string]bool, len(in.Tracks))
	for _, it := range in.Tracks {
		if strings.TrimSpace(it.Source) == "" || strings.TrimSpace(it.ID) == "" {
			continue
		}
		id := onlineTrackID(it.Source, it.ID)
		if seen[id] {
			// 源歌单里同一首出现两次时只登记一条，否则歌单里会出现重复行。
			continue
		}
		seen[id] = true
		t := &Track{
			ID:           id,
			Title:        it.Name,
			Artist:       NormalizeArtistField(a.db.DataDir(), it.Singer),
			Album:        it.Album,
			Duration:     int(it.DurationS),
			Format:       "mp3",
			Size:         int64(it.DurationS * 16000), // 只为列表显示，播放时以实际响应为准
			AddedAt:      nowUnix(),
			OnlineSource: it.Source,
			OnlineID:     it.ID,
			OnlineCover:  strings.TrimSpace(it.Cover),
		}
		batch = append(batch, t)
		ids = append(ids, id)
	}
	if len(ids) == 0 {
		writeErr(w, 400, "没有可收藏的曲目")
		return
	}
	// 整批只重建一次索引、只落盘一次（逐首 AddOnlineTrack 会把整站卡死）。
	a.db.AddOnlineTracks(batch)
	name := strings.TrimSpace(in.Name)
	if name == "" {
		name = "在线歌单"
	}
	pl := a.db.CreatePlaylist(name, user)
	// 收藏（不下载）也应该把源歌单封面记下来：不然歌单页只有一个灰方块，
	// 用户看到的就是「收藏完封面丢了」。
	plCover := strings.TrimSpace(in.Cover)
	a.db.UpdatePlaylist(pl.ID, func(p *Playlist) bool {
		p.TrackIDs = append(p.TrackIDs, ids...)
		if p.Cover == "" && plCover != "" {
			p.Cover = plCover
		}
		return true
	})
	writeJSON(w, 200, map[string]any{"playlistId": pl.ID, "count": len(ids), "name": pl.Name})
}

// parseDurationText 接受 "3:51" / "1:02:03" / "231" / "231.4" 这类时长文本，返回秒数。
// sidecar 的搜索条目给的是文本时长（秒数另放在 duration_s），不归一的话
// 前端 Number() 得 0：登记出来的虚拟曲目 Duration=0，音质估算与试听片段识别一起失效。
func parseDurationText(v string) float64 {
	v = strings.TrimSpace(v)
	if v == "" {
		return 0
	}
	if strings.Contains(v, ":") {
		var total float64
		for _, part := range strings.Split(v, ":") {
			f, err := strconv.ParseFloat(strings.TrimSpace(part), 64)
			if err != nil {
				return 0
			}
			total = total*60 + f
		}
		return total
	}
	f, err := strconv.ParseFloat(v, 64)
	if err != nil {
		return 0
	}
	return f
}
