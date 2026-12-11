package main

import (
	"io"
	"log"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"
)

// 封面/图片代理：网易云、酷我的图床对 Referer 敏感，直连经常 403；
// 走服务端代取并落盘缓存，页面就不用再关心防盗链和跨域。
func (a *API) handleImageProxy(w http.ResponseWriter, r *http.Request) {
	raw := strings.TrimSpace(r.URL.Query().Get("url"))
	if raw == "" {
		http.Error(w, "missing url", 400)
		return
	}
	// 入口校验：只放行 http/https，且解析结果不能落到内网。
	// 连接期还有一层 IP 复检与逐跳重定向复检（见 netguard.go）。
	if _, err := checkPublicURL(raw); err != nil {
		http.Error(w, "forbidden url", 403)
		return
	}
	a.serveImageURL(w, r, raw)
}

// serveImageURL 取远端图片并落盘缓存后回给客户端。
// compat 层（官方 App 的封面接口）也复用它：在线收藏的虚拟曲目只有源站图片地址，
// 没有本地封面文件，App 那边就是靠这个接口把封面取走的。
func (a *API) serveImageURL(w http.ResponseWriter, r *http.Request, raw string) {
	dir := filepath.Join(a.db.Dir(), "imgcache")
	key := sha1hex(raw)
	for _, ext := range []string{".jpg", ".png", ".webp", ".gif"} {
		p := filepath.Join(dir, key+ext)
		if st, err := os.Stat(p); err == nil && st.Size() > 0 {
			w.Header().Set("Cache-Control", "public, max-age=604800, immutable")
			http.ServeFile(w, r, p)
			return
		}
	}

	req, err := http.NewRequestWithContext(r.Context(), "GET", raw, nil)
	if err != nil {
		http.Error(w, "bad request", 400)
		return
	}
	req.Header.Set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/124.0 Safari/537.36")
	req.Header.Set("Referer", "https://music.163.com/")
	resp, err := imageClient.Do(req)
	if err != nil {
		http.Error(w, "fetch failed", 502)
		return
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 400 {
		http.Error(w, "upstream "+resp.Status, 502)
		return
	}
	data, err := io.ReadAll(io.LimitReader(resp.Body, 12<<20))
	if err != nil || len(data) < 64 {
		http.Error(w, "empty image", 502)
		return
	}
	ext := envExt(data)
	if err := writeFileAtomic(dir, key+ext, data, 0o644); err != nil {
		log.Printf("[imgcache] 写入失败: %v", err)
	}
	w.Header().Set("Content-Type", http.DetectContentType(data))
	w.Header().Set("Cache-Control", "public, max-age=604800, immutable")
	w.Write(data)
}

// imageClient 复用连接池，并走 netguard 的连接期 IP 判定 + 逐跳重定向复检。
var imageClient = newGuardedClient(20 * time.Second)
