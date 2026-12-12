package main

// 分享链接：给单曲 / 专辑 / 歌单生成一个无需登录的只读链接。
// 令牌只存哈希前的随机串（16 字节 hex），落在 <data>/shares.json；
// 有效期默认 7 天，0 表示永久。分享页只暴露曲目元数据与音频流，不给文件路径。

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"net/http"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

// Share 是一条分享记录。
type Share struct {
	Token     string `json:"token"`
	Kind      string `json:"kind"` // track / album / playlist
	ID        string `json:"id"`
	Title     string `json:"title"`
	Subtitle  string `json:"subtitle"`
	CreatedAt int64  `json:"createdAt"`
	ExpiresAt int64  `json:"expiresAt"` // 0 = 永久
	Hits      int    `json:"hits"`
}

// 分享有效期策略：**默认就带有效期**。
// 以前前端一律传 ttlHours:0，等于每条分享都是永久链接——链接一旦被转发到群里、
// 被截图、被搜索引擎抓到，就永远能播（分享页免登录）。默认 7 天，最长 1 年，
// 真要永久必须显式 permanent:true（设置页的「永久」选项才会传）。
const (
	shareDefaultTTLHours = 168  // 7 天
	shareMaxTTLHours     = 8760 // 1 年
)

func (s *Share) expired(now time.Time) bool {
	return s.ExpiresAt > 0 && now.Unix() >= s.ExpiresAt
}

type shareStore struct {
	mu    sync.Mutex
	path  string
	Items []*Share `json:"items"`
}

func newShareStore(path string) *shareStore {
	st := &shareStore{path: path}
	st.load()
	return st
}

func (st *shareStore) load() {
	b, err := os.ReadFile(st.path)
	if err != nil {
		return
	}
	var raw struct {
		Items []*Share `json:"items"`
	}
	if err := json.Unmarshal(b, &raw); err != nil {
		logf("[share] 读取 %s 失败: %v", st.path, err)
		return
	}
	st.Items = raw.Items
}

func (st *shareStore) saveLocked() {
	raw := struct {
		Items []*Share `json:"items"`
	}{Items: st.Items}
	b, err := json.MarshalIndent(raw, "", "  ")
	if err != nil {
		logf("[share] 序列化失败: %v", err)
		return
	}
	tmp := st.path + ".tmp"
	if err := os.WriteFile(tmp, b, 0o644); err != nil {
		logf("[share] 写 %s 失败: %v", tmp, err)
		return
	}
	if err := os.Rename(tmp, st.path); err != nil {
		logf("[share] 落盘 %s 失败: %v", st.path, err)
	}
}

func newShareToken() string {
	b := make([]byte, 16)
	if _, err := rand.Read(b); err != nil {
		return strconv.FormatInt(time.Now().UnixNano(), 36)
	}
	return hex.EncodeToString(b)
}

// Add 新增一条分享，顺带清掉过期项与超量项（保留 300 条）。
func (st *shareStore) Add(s *Share) {
	st.mu.Lock()
	defer st.mu.Unlock()
	now := time.Now()
	kept := st.Items[:0]
	for _, it := range st.Items {
		if !it.expired(now) {
			kept = append(kept, it)
		}
	}
	st.Items = append(kept, s)
	sort.SliceStable(st.Items, func(i, j int) bool { return st.Items[i].CreatedAt > st.Items[j].CreatedAt })
	if len(st.Items) > 300 {
		st.Items = st.Items[:300]
	}
	st.saveLocked()
}

// Get 取一条有效分享并记一次命中。
func (st *shareStore) Get(token string) *Share {
	st.mu.Lock()
	defer st.mu.Unlock()
	now := time.Now()
	for _, it := range st.Items {
		if it.Token != token {
			continue
		}
		if it.expired(now) {
			return nil
		}
		out := *it
		it.Hits++
		st.saveLocked()
		return &out
	}
	return nil
}

// Peek 取一条有效分享，不计数。
func (st *shareStore) Peek(token string) *Share {
	st.mu.Lock()
	defer st.mu.Unlock()
	now := time.Now()
	for _, it := range st.Items {
		if it.Token == token && !it.expired(now) {
			out := *it
			return &out
		}
	}
	return nil
}

func (st *shareStore) Remove(token string) bool {
	st.mu.Lock()
	defer st.mu.Unlock()
	for i, it := range st.Items {
		if it.Token == token {
			st.Items = append(st.Items[:i], st.Items[i+1:]...)
			st.saveLocked()
			return true
		}
	}
	return false
}

func (st *shareStore) List() []*Share {
	st.mu.Lock()
	defer st.mu.Unlock()
	now := time.Now()
	out := make([]*Share, 0, len(st.Items))
	for _, it := range st.Items {
		if it.expired(now) {
			continue
		}
		cp := *it
		out = append(out, &cp)
	}
	sort.SliceStable(out, func(i, j int) bool { return out[i].CreatedAt > out[j].CreatedAt })
	return out
}

// ---- API ----

func (a *API) shares() *shareStore {
	a.shareOnce.Do(func() {
		a.shareMu.Lock()
		defer a.shareMu.Unlock()
		if a.shareStore == nil {
			a.shareStore = newShareStore(filepath.Join(a.dataDir(), "shares.json"))
		}
	})
	a.shareMu.Lock()
	defer a.shareMu.Unlock()
	return a.shareStore
}

// shareTracks 解析分享覆盖的曲目集合。
func (a *API) shareTracks(s *Share) []*Track {
	if s == nil {
		return nil
	}
	switch s.Kind {
	case "track":
		if t := a.db.Track(s.ID); t != nil {
			return []*Track{t}
		}
	case "album":
		if _, tracks := a.db.Album(s.ID); len(tracks) > 0 {
			return tracks
		}
	case "playlist":
		if _, tracks := a.db.Playlist(s.ID); len(tracks) > 0 {
			return tracks
		}
	}
	return nil
}

func (a *API) handleShareList(w http.ResponseWriter, r *http.Request) {
	items := a.shares().List()
	out := make([]map[string]any, 0, len(items))
	for _, it := range items {
		out = append(out, map[string]any{
			"token":     it.Token,
			"kind":      it.Kind,
			"id":        it.ID,
			"title":     it.Title,
			"subtitle":  it.Subtitle,
			"createdAt": time.Unix(it.CreatedAt, 0).Format(time.RFC3339),
			"expiresAt": expiryText(it.ExpiresAt),
			"hits":      it.Hits,
			"url":       "/s/" + it.Token,
		})
	}
	writeJSON(w, http.StatusOK, map[string]any{"items": out, "count": len(out)})
}

func expiryText(unix int64) string {
	if unix == 0 {
		return "永久"
	}
	return time.Unix(unix, 0).Format(time.RFC3339)
}

func (a *API) handleShareCreate(w http.ResponseWriter, r *http.Request) {
	var body struct {
		Kind      string `json:"kind"`
		ID        string `json:"id"`
		TTLHours  int    `json:"ttlHours"`
		Permanent bool   `json:"permanent"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<16)).Decode(&body); err != nil {
		writeErr(w, http.StatusBadRequest, "请求体不是合法 JSON")
		return
	}
	kind := strings.ToLower(strings.TrimSpace(body.Kind))
	if kind == "" {
		kind = "track"
	}
	if kind != "track" && kind != "album" && kind != "playlist" {
		writeErr(w, http.StatusBadRequest, "kind 只能是 track / album / playlist")
		return
	}
	id := strings.TrimSpace(body.ID)
	if id == "" {
		writeErr(w, http.StatusBadRequest, "缺少 id")
		return
	}
	s := &Share{Token: newShareToken(), Kind: kind, ID: id, CreatedAt: time.Now().Unix()}
	switch kind {
	case "track":
		t := a.db.Track(id)
		if t == nil {
			writeErr(w, http.StatusNotFound, "曲目不存在")
			return
		}
		s.Title = t.Title
		s.Subtitle = strings.TrimSpace(t.Artist)
	case "album":
		al, tracks := a.db.Album(id)
		if al == nil || len(tracks) == 0 {
			writeErr(w, http.StatusNotFound, "专辑不存在或没有曲目")
			return
		}
		s.Title = al.Name
		s.Subtitle = al.Artist
	case "playlist":
		pl, tracks := a.db.Playlist(id)
		if pl == nil || len(tracks) == 0 {
			writeErr(w, http.StatusNotFound, "歌单不存在或为空")
			return
		}
		s.Title = pl.Name
		s.Subtitle = strconv.Itoa(len(tracks)) + " 首"
	}
	// 有效期：显式 permanent 才给永久；其余一律带期限，缺省 7 天、上限 1 年。
	// 不信任前端传来的任意数字——负数/超大值都按边界处理，避免「填个大数」变相永久。
	if !body.Permanent {
		ttl := body.TTLHours
		if ttl <= 0 {
			ttl = shareDefaultTTLHours
		}
		if ttl > shareMaxTTLHours {
			ttl = shareMaxTTLHours
		}
		s.ExpiresAt = time.Now().Add(time.Duration(ttl) * time.Hour).Unix()
	}
	a.shares().Add(s)
	writeJSON(w, http.StatusOK, map[string]any{
		"token":     s.Token,
		"url":       "/s/" + s.Token,
		"kind":      s.Kind,
		"title":     s.Title,
		"expiresAt": expiryText(s.ExpiresAt),
	})
}

func (a *API) handleShareDelete(w http.ResponseWriter, r *http.Request) {
	token := r.PathValue("token")
	if !a.shares().Remove(token) {
		writeErr(w, http.StatusNotFound, "分享不存在")
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"removed": token})
}

// handleShareMeta 是公开接口：返回分享的曲目元数据（不含本地路径）。
func (a *API) handleShareMeta(w http.ResponseWriter, r *http.Request) {
	s := a.shares().Get(r.PathValue("token"))
	if s == nil {
		writeErr(w, http.StatusNotFound, "分享链接不存在或已过期")
		return
	}
	tracks := a.shareTracks(s)
	if len(tracks) == 0 {
		writeErr(w, http.StatusNotFound, "分享的内容已从曲库移除")
		return
	}
	items := make([]map[string]any, 0, len(tracks))
	for _, t := range tracks {
		items = append(items, map[string]any{
			"id":       t.ID,
			"title":    t.Title,
			"artist":   t.Artist,
			"album":    t.Album,
			"duration": t.Duration,
			"coverKey": t.CoverKey,
			"format":   t.Format,
		})
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"kind":      s.Kind,
		"title":     s.Title,
		"subtitle":  s.Subtitle,
		"createdAt": time.Unix(s.CreatedAt, 0).Format(time.RFC3339),
		"expiresAt": expiryText(s.ExpiresAt),
		"tracks":    items,
		"canPlay":   true,
	})
}

// handleShareStream 公开流式播放：只允许播放该分享覆盖到的曲目。
func (a *API) handleShareStream(w http.ResponseWriter, r *http.Request) {
	s := a.shares().Get(r.PathValue("token"))
	if s == nil {
		writeErr(w, http.StatusNotFound, "分享链接不存在或已过期")
		return
	}
	id := r.PathValue("trackId")
	for _, t := range a.shareTracks(s) {
		if t.ID == id {
			a.serveFile(w, r, t)
			return
		}
	}
	writeErr(w, http.StatusForbidden, "该曲目不在分享范围内")
}

// handleSharePage 公开分享页：纯静态 HTML + 内联脚本，直接吃上面的两个公开接口。
func (a *API) handleSharePage(w http.ResponseWriter, r *http.Request) {
	s := a.shares().Peek(r.PathValue("token"))
	if s == nil {
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		// 失效页也别让中间层缓存：链接过期后被缓存住，用户看到的还是「能播」的旧页面。
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(http.StatusNotFound)
		w.Write([]byte(sharePageHTML("分享不存在", "链接已过期或已被删除。", "")))
		return
	}
	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	w.Write([]byte(sharePageHTML(s.Title, s.Subtitle, s.Token)))
}

func sharePageHTML(title, sub, token string) string {
	const esc = `const esc=s=>String(s==null?'':s).replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));`
	body := `
<header class="hd">
  <div class="brand">听屿 · 分享</div>
  <h1>` + htmlEscape(title) + `</h1>
  <p class="sub">` + htmlEscape(sub) + `</p>
</header>
<main>
  <div id="list" class="list"><p class="empty">加载中…</p></div>
  <div class="player" id="player" hidden>
    <div class="now" id="now">未播放</div>
    <audio id="au" controls preload="none"></audio>
  </div>
</main>`
	script := `
const TK=` + jsonString(token) + `;
` + esc + `
fetch('/api/share/'+encodeURIComponent(TK)).then(r=>r.json()).then(res=>{
  if(!res||res.code!==0){document.getElementById('list').innerHTML='<p class="empty">'+esc((res&&res.message)||'读取失败')+'</p>';return;}
  const d=res.data||{}, rows=(d.tracks||[]).map((t,i)=>'<button class="row" data-id="'+esc(t.id)+'" data-name="'+esc(t.title)+'"><span class="idx">'+(i+1)+'</span><span class="meta"><b>'+esc(t.title)+'</b><small>'+esc(t.artist||'未知歌手')+(t.album?' · '+esc(t.album):'')+'</small></span><span class="du">'+fmt(t.duration)+'</span></button>').join('');
  document.getElementById('list').innerHTML=rows||'<p class="empty">这份分享里没有曲目。</p>';
  const au=document.getElementById('au');
  document.querySelectorAll('.row').forEach(b=>b.addEventListener('click',()=>{
    document.querySelectorAll('.row.on').forEach(x=>x.classList.remove('on'));
    b.classList.add('on');
    document.getElementById('now').textContent=b.dataset.name;
    document.getElementById('player').hidden=false;
    au.src='/api/share/'+encodeURIComponent(TK)+'/stream/'+encodeURIComponent(b.dataset.id);
    au.play().catch(()=>{});
  }));
}).catch(()=>{document.getElementById('list').innerHTML='<p class="empty">网络异常，稍后再试。</p>';});
function fmt(n){n=Math.max(0,Math.round(n||0));const m=Math.floor(n/60),s=n%60;return m+':'+String(s).padStart(2,'0');}
`
	return `<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="theme-color" content="#0D1416">
<title>` + htmlEscape(title) + ` · 听屿</title>
<style>
:root{--bg:#0D1416;--surface:#172023;--content:#E9F1EE;--dim:#93A5A0;--accent:#4FD2BE;--line:#263134}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--content);font:16px/1.5 -apple-system,BlinkMacSystemFont,"PingFang SC","Microsoft YaHei",sans-serif}
main{max-width:720px;margin:0 auto;padding:0 20px 140px}
.hd{padding:40px 20px 20px;max-width:720px;margin:0 auto}
.brand{font-size:12px;letter-spacing:.14em;text-transform:uppercase;color:var(--dim)}
h1{font-size:26px;line-height:1.25;margin:10px 0 4px;font-weight:650}
.sub{margin:0;color:var(--dim);font-size:14px}
.list{display:flex;flex-direction:column;gap:2px;margin-top:8px}
.row{display:flex;align-items:center;gap:12px;width:100%;padding:12px 14px;background:transparent;border:0;border-radius:12px;color:inherit;text-align:left;cursor:pointer;font:inherit}
.row:hover{background:var(--surface)}
.row.on{background:var(--surface);box-shadow:inset 3px 0 0 var(--accent)}
.idx{width:22px;color:var(--dim);font-variant-numeric:tabular-nums;font-size:13px}
.meta{flex:1;min-width:0;display:flex;flex-direction:column}
.meta b{font-weight:550;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.meta small{color:var(--dim);font-size:13px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.du{color:var(--dim);font-size:13px;font-variant-numeric:tabular-nums}
.empty{color:var(--dim);padding:24px 4px}
.player{position:fixed;left:0;right:0;bottom:0;background:rgba(13,20,22,.92);border-top:1px solid var(--line);backdrop-filter:blur(18px);padding:12px 20px 16px}
.now{font-size:13px;color:var(--dim);margin-bottom:8px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
audio{width:100%;max-width:720px;display:block;margin:0 auto}
</style></head><body>` + body + `<script>` + script + `</script></body></html>`
}

func htmlEscape(s string) string {
	rep := strings.NewReplacer("&", "&amp;", "<", "&lt;", ">", "&gt;", `"`, "&quot;", "'", "&#39;")
	return rep.Replace(s)
}

func jsonString(s string) string {
	b, err := json.Marshal(s)
	if err != nil {
		return `""`
	}
	return string(b)
}
