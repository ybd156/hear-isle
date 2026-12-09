package main

import (
	"log"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync"
)

// CoverStore 把封面落成独立文件，库里只存 key。
// 好处：library.json 不会被几十 MB 的图片撑爆，浏览器也能长缓存。
type CoverStore struct {
	dir string
	mu  sync.RWMutex
	m   map[string]string // key -> 完整路径
}

func OpenCovers(dir string) *CoverStore {
	if err := os.MkdirAll(dir, 0o755); err != nil {
		log.Printf("[cover] 建目录失败: %v", err)
	}
	cs := &CoverStore{dir: dir, m: map[string]string{}}
	entries, _ := os.ReadDir(dir)
	for _, e := range entries {
		if e.IsDir() {
			continue
		}
		name := e.Name()
		ext := filepath.Ext(name)
		key := strings.TrimSuffix(name, ext)
		cs.m[key] = filepath.Join(dir, name)
	}
	log.Printf("[cover] 已载入 %d 张封面缓存", len(cs.m))
	return cs
}

func envExt(b []byte) string {
	ct := http.DetectContentType(b)
	switch {
	case strings.Contains(ct, "png"):
		return ".png"
	case strings.Contains(ct, "webp"):
		return ".webp"
	case strings.Contains(ct, "gif"):
		return ".gif"
	case strings.Contains(ct, "bmp"):
		return ".bmp"
	default:
		return ".jpg"
	}
}

// Put 保存封面并返回 key；内容为空则返回空 key。
func (cs *CoverStore) Put(data []byte) string {
	if len(data) < 128 {
		return ""
	}
	key := sha1hex(string(data))[:20]
	cs.mu.RLock()
	_, ok := cs.m[key]
	cs.mu.RUnlock()
	if ok {
		return key
	}
	path := filepath.Join(cs.dir, key+envExt(data))
	// 并发写同一个 key 必须各用各的临时文件，固定 ".tmp" 会互相踩。
	if err := writeFileAtomic(cs.dir, filepath.Base(path), data, 0o644); err != nil {
		log.Printf("[cover] 写入失败: %v", err)
		return ""
	}
	cs.mu.Lock()
	cs.m[key] = path
	cs.mu.Unlock()
	return key
}

func (cs *CoverStore) Path(key string) (string, bool) {
	cs.mu.RLock()
	defer cs.mu.RUnlock()
	p, ok := cs.m[key]
	return p, ok
}

func (cs *CoverStore) Count() int {
	cs.mu.RLock()
	defer cs.mu.RUnlock()
	return len(cs.m)
}
