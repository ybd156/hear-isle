package main

import (
	"bytes"
	"net/http"
	"strconv"
	"strings"
)

// 反代子路径支持：有些用户会把听屿挂在 https://nas.example.com/tingyu/ 这种路径下。
// 前端资源与接口都用绝对路径（/api/…、/style.css），所以只把请求前缀剥掉不够，
// 出站 HTML/JS/CSS 里的绝对路径也要补上同样前缀，否则浏览器会去根路径拿资源。
//
// 约束：默认（prefix 为空）时本文件完全不参与，行为与以前一致。
type basePathHandler struct {
	prefix string // 形如 "/tingyu"，无尾斜杠
	next   http.Handler
}

// NewBasePathHandler 归一 prefix（以 / 开头、无尾斜杠）后包装 next。
func NewBasePathHandler(prefix string, next http.Handler) http.Handler {
	p := strings.Trim(strings.TrimSpace(prefix), "/")
	if p == "" {
		return next
	}
	return &basePathHandler{prefix: "/" + p, next: next}
}

// NormalizeBasePath 给 main 打印日志用。
func NormalizeBasePath(prefix string) string {
	p := strings.Trim(strings.TrimSpace(prefix), "/")
	if p == "" {
		return ""
	}
	return "/" + p
}

func (h *basePathHandler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	path := r.URL.Path
	if path == h.prefix {
		target := h.prefix + "/"
		if r.URL.RawQuery != "" {
			target += "?" + r.URL.RawQuery
		}
		http.Redirect(w, r, target, http.StatusTemporaryRedirect)
		return
	}
	if strings.HasPrefix(path, h.prefix+"/") {
		r2 := r.Clone(r.Context())
		r2.URL.Path = strings.TrimPrefix(path, h.prefix)
		if r2.URL.RawPath != "" {
			r2.URL.RawPath = strings.TrimPrefix(r2.URL.RawPath, h.prefix)
		}
		pw := &prefixWriter{ResponseWriter: w, prefix: h.prefix}
		h.next.ServeHTTP(pw, r2)
		pw.FlushBuffered()
		return
	}
	// 没带前缀也放行：同一进程同时被反代与内网直连时都能用。
	h.next.ServeHTTP(w, r)
}

// prefixWriter 只缓冲文本资源（HTML/JS/CSS）以便改路径，二进制原样透传。
type prefixWriter struct {
	http.ResponseWriter
	prefix   string
	buf      bytes.Buffer
	buffered bool
	status   int
	skip     bool // 已压缩或未知类型，彻底不碰
}

func (w *prefixWriter) WriteHeader(code int) {
	if w.status == 0 {
		w.status = code
	}
	if w.decide() {
		return // 缓冲模式下由 FlushBuffered 统一写头
	}
	w.ResponseWriter.WriteHeader(code)
}

func (w *prefixWriter) Write(p []byte) (int, error) {
	if w.decide() {
		return w.buf.Write(p)
	}
	return w.ResponseWriter.Write(p)
}

// decide 判断是否进入缓冲模式，一旦决定就不再回头。
func (w *prefixWriter) decide() bool {
	if w.buffered {
		return true
	}
	if w.skip {
		return false
	}
	if enc := w.Header().Get("Content-Encoding"); enc != "" && !strings.EqualFold(enc, "identity") {
		w.skip = true
		return false
	}
	ct := strings.ToLower(w.Header().Get("Content-Type"))
	switch {
	case strings.HasPrefix(ct, "text/html"),
		strings.HasPrefix(ct, "text/css"),
		strings.HasPrefix(ct, "application/javascript"),
		strings.HasPrefix(ct, "text/javascript"),
		strings.HasPrefix(ct, "application/json"):
		w.buffered = true
		return true
	}
	w.skip = true
	return false
}

// FlushBuffered 把改写后的正文写出去。
func (w *prefixWriter) FlushBuffered() {
	if !w.buffered {
		return
	}
	out := addBasePath(w.buf.Bytes(), w.prefix)
	w.Header().Set("Content-Length", strconv.Itoa(len(out)))
	if w.status != 0 {
		w.ResponseWriter.WriteHeader(w.status)
	}
	w.ResponseWriter.Write(out)
}

// basePathMarkers 是要补前缀的绝对路径开头（带引号，避免误伤注释与普通文本）。
var basePathMarkers = []string{
	`"/api/`, `'/api/`,
	`"/s/`, `'/s/`,
	`"/style.css`, `'/style.css`,
	`"/app.js`, `'/app.js`,
	`"/assets/`, `'/assets/`,
	`"/favicon`, `'/favicon`,
	`"/music/`, `'/music/`,
	`"/trimcon`, `'/trimcon`,
	"`/api/", "`/s/",
}

// addBasePath 给文本资源里的绝对路径加前缀。已经带前缀的不重复加。
func addBasePath(body []byte, prefix string) []byte {
	if len(body) == 0 || prefix == "" {
		return body
	}
	out := body
	for _, m := range basePathMarkers {
		q := m[:1] // 引号或反引号
		rest := m[1:]
		from := []byte(m)
		to := []byte(q + prefix + rest)
		if bytes.Contains(out, to) {
			// 已经改过的内容（例如浏览器重复请求同一资源）跳过，避免双重前缀。
			continue
		}
		out = bytes.ReplaceAll(out, from, to)
	}
	return out
}
