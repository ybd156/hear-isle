package main

import (
	"context"
	"encoding/json"
	"io"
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
	// 回环请求不带 token 会被 /api/online/preview 的 a.auth 判 401，外层再翻成 502，
	// 表现就是「在线曲目在 App / Subsonic 里点了没声音」。回环是服务端自己请求自己，
	// 外层路由已经鉴权过，这里借一个库内 token 过闸即可（online_warm.go 早就这么做）。
	tk := tokenFrom(r)
	if tk == "" {
		tk = a.db.AnyToken()
	}
	if tk != "" {
		q.Set("token", tk)
	}
	host := r.Host
	if host == "" {
		http.Error(w, "在线播放失败：没有 Host", 502)
		return
	}
	target := a.loopbackBase(r) + "/api/online/preview?" + q.Encode()
	// 不跟着播放器的取消一起断：客户端拖动/重连时上一段流被掐掉会连累下一段。
	ctx, cancel := context.WithTimeout(context.WithoutCancel(r.Context()), 10*time.Minute)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, "GET", target, nil)
	if err != nil {
		http.Error(w, "在线播放失败", 502)
		return
	}
	if rg := r.Header.Get("Range"); rg != "" {
		req.Header.Set("Range", rg)
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil && strings.HasPrefix(target, "https://") {
		// 反代只听明文时 https 回环会连不上：退一次 http 再试，别让整首歌直接哑掉。
		if req2, err2 := http.NewRequestWithContext(ctx, "GET", "http://"+strings.TrimPrefix(target, "https://"), nil); err2 == nil {
			if rg := r.Header.Get("Range"); rg != "" {
				req2.Header.Set("Range", rg)
			}
			resp, err = http.DefaultClient.Do(req2)
		}
	}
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

// loopbackBase 拼回环请求的 scheme://host + 子路径前缀。
// 客户端可能是 https 直连、也可能是反代终止 TLS 后转 http，还可能挂在 /tingyu 这类
// 子路径下——三种情况拼错任何一种，虚拟曲目都会「点了没声音」。
func (a *API) loopbackBase(r *http.Request) string {
	scheme := "http"
	if r != nil {
		if r.TLS != nil {
			scheme = "https"
		} else if strings.EqualFold(strings.TrimSpace(r.Header.Get("X-Forwarded-Proto")), "https") {
			scheme = "https"
		}
	}
	host := ""
	if r != nil {
		host = r.Host
	}
	return scheme + "://" + host + a.basePath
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
