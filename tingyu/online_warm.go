package main

import (
	"context"
	"io"
	"net/http"
	"net/url"
	"sync"
	"time"
)

// 在线曲目的首播延迟几乎全花在「解析直链」上：Go 源要搜一遍，sidecar 要问一遍，
// 自定义源脚本还要逐个探活。等用户在客户端按下播放才去解析，App 早就等不及了
// （实测 track/stream 首字节 14 秒，播放器转几圈就放弃）。
//
// 这里在客户端拉歌单曲目列表时就先把直链解好写进 directCache，
// 真正播放时 serveOnline 命中缓存直接开流。预热只在后台做，不影响列表返回。

const (
	warmConcurrency = 2                // 同时解几首：再多容易把源站打出限流
	warmBudget      = 20 * time.Second // 单首预热的最长等待
	warmMaxTracks   = 40               // 一次列表最多预热多少首
)

// warmOnlineURLs 后台预热虚拟曲目的直链，已经缓存过的跳过。
// 不再接收调用方的 Host：回环地址由 loopbackBase 从监听配置算出来（见 online_stream.go）。
func (a *API) warmOnlineURLs(tracks []*Track) {
	if !onlineGoEnabled() && a.lx == nil {
		return
	}
	sem := make(chan struct{}, warmConcurrency)
	var wg sync.WaitGroup
	n := 0
	for _, t := range tracks {
		if t == nil || t.OnlineSource == "" || t.OnlineID == "" {
			continue
		}
		if n >= warmMaxTracks {
			break
		}
		if _, ok := directCacheGet(directCacheKey(t.OnlineSource, t.OnlineID)); ok {
			continue
		}
		n++
		wg.Add(1)
		go func(t *Track) {
			defer wg.Done()
			sem <- struct{}{}
			defer func() { <-sem }()
			a.warmOnlineURL(t)
		}(t)
	}
	if n > 0 {
		logf("[warm] 后台预热 %d 首在线曲目的直链", n)
	}
}

// warmOnlineURL 借道自家的 /api/online/preview 走一遍完整解析链：
// 解析成功后 mk 会把直链写进 directCache，播放时直接命中。
// 只要一小段 Range 就够，不必真把音频拉下来。
func (a *API) warmOnlineURL(t *Track) {
	q := url.Values{}
	q.Set("source", t.OnlineSource)
	q.Set("id", t.OnlineID)
	q.Set("name", t.Title)
	q.Set("singer", t.Artist)
	q.Set("album", t.Album)
	tk := a.db.AnyToken()
	ctx, cancel := context.WithTimeout(context.Background(), warmBudget)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, "GET", a.loopbackBase()+"/api/online/preview?"+q.Encode(), nil)
	if err != nil {
		return
	}
	// 凭据走请求头，不进查询串（与 serveOnline 同一约定）。
	if tk != "" {
		req.Header.Set("X-Auth-Token", tk)
	}
	req.Header.Set("Range", "bytes=0-1023")
	resp, err := loopbackClient.Do(req)
	if err != nil {
		return
	}
	defer resp.Body.Close()
	io.Copy(io.Discard, io.LimitReader(resp.Body, 1<<16))
	if resp.StatusCode < 400 {
		logf("[warm] %s/%s 直链已就绪", t.OnlineSource, t.OnlineID)
	}
}
