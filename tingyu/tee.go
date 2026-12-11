package main

// 边听边存（tee）：试听在线歌曲时把音频字节同时落盘，听完自动转正入库。
//
// 三条约束决定了这里的实现形状：
//  1. /preview 必须继续支持浏览器拖进度条 —— 客户端自己发 Range 时只做纯代理，
//     否则把某个区间追加进 .part 会让文件出现空洞，下次续传直接废掉。
//  2. 试听随时可能被切歌/断网打断 —— .part 留在 DATA_DIR/tee 里，下次同一首
//     从断点续传（向上游发 Range: bytes=N-），曲库目录里始终不出现半截文件。
//  3. 源站偶尔只给试听片段（Content-Length 是整首、实际只有 30 秒）——
//     转正要求「读完整」且「≥ 预期长度 90%」两个条件同时成立，
//     否则宁可留着 .part，也不把残缺文件塞进曲库。

import (
	"errors"
	"io"
	"mime"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	teeMaxConcurrent = 3              // 同时落盘上限，超出淘汰最旧的
	teePartTTL       = 24 * time.Hour // .part 过期时间
	teeSweepEvery    = time.Hour      // 清理扫描最小间隔
	teeChunkSize     = 64 << 10       // 转发/落盘分块
	teeNameMaxRunes  = 120            // 文件名长度上限（与 sidecar 一致）
)

var (
	errTeeClosed     = errors.New("tee: 已停止写入")
	errTeeClientGone = errors.New("tee: 客户端已断开")
	errTeeBusy       = errors.New("tee: 同一首歌正在落盘")
)

// teeEnabled 读 SY_TEE 开关：默认关闭，只有显式 1/true/on/yes 才开启。
// 早期默认开启（试听即边听边存整首），但试听只是「先听听」，
// 在在线列表点两下就在库里多出整首歌和一张专辑，这是副作用不是功能；
// 现在只有显式下载（/api/online/download）才落盘，需要边听边存的人设 SY_TEE=1。
// 关闭时 /preview 与以前完全一致：纯代理，一个字节都不落盘。
func teeEnabled() bool {
	switch strings.ToLower(strings.TrimSpace(os.Getenv("SY_TEE"))) {
	case "", "0", "false", "off", "no", "disable", "disabled":
		return false
	}
	return true
}

// ---- .part 写句柄 ----

// teeSession 是一个 .part 的独占写句柄。
// 并发淘汰会从别的 goroutine 关掉它，所以每次写之前都要确认还没被关。
type teeSession struct {
	key   string
	part  string
	mu    sync.Mutex
	f     *os.File
	wrote int64
	dead  bool
}

func (s *teeSession) write(p []byte) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.dead || s.f == nil {
		return errTeeClosed
	}
	n, err := s.f.Write(p)
	s.wrote += int64(n)
	return err
}

func (s *teeSession) size() int64 {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.wrote
}

// flush 关闭句柄但保留 .part（留给下次续传）。
func (s *teeSession) flush() {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.f != nil {
		s.f.Close()
		s.f = nil
	}
}

// discard 停写并删掉 .part（.part 已失效时用）。
func (s *teeSession) discard() {
	s.mu.Lock()
	if s.f != nil {
		s.f.Close()
		s.f = nil
	}
	s.dead = true
	s.mu.Unlock()
	os.Remove(s.part)
}

// ---- 并发上限与清理 ----

type teeManager struct {
	mu        sync.Mutex
	active    map[string]*teeSession
	order     []*teeSession // 启动顺序，队头最旧
	lastSweep time.Time
}

var teeMgr = &teeManager{active: map[string]*teeSession{}}

// acquire 取得某首歌的落盘句柄：同一首已经在写时返回 busy（这次走纯代理）；
// 并发已满时淘汰最旧的一个（删它的 .part 并停写）。
func (m *teeManager) acquire(key, part string, resume bool) (*teeSession, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if _, busy := m.active[key]; busy {
		return nil, errTeeBusy
	}
	for len(m.order) >= teeMaxConcurrent {
		old := m.order[0]
		m.order = m.order[1:]
		if cur, ok := m.active[old.key]; ok && cur == old {
			delete(m.active, old.key)
		}
		old.discard()
	}
	flags := os.O_CREATE | os.O_WRONLY | os.O_APPEND
	if !resume {
		flags = os.O_CREATE | os.O_WRONLY | os.O_TRUNC
	}
	f, err := os.OpenFile(part, flags, 0o644)
	if err != nil {
		return nil, err
	}
	s := &teeSession{key: key, part: part, f: f}
	if resume {
		if st, err := f.Stat(); err == nil {
			s.wrote = st.Size()
		}
	}
	m.active[key] = s
	m.order = append(m.order, s)
	return s, nil
}

func (m *teeManager) release(s *teeSession) {
	if s == nil {
		return
	}
	m.mu.Lock()
	if cur, ok := m.active[s.key]; ok && cur == s {
		delete(m.active, s.key)
	}
	for i, x := range m.order {
		if x == s {
			m.order = append(m.order[:i], m.order[i+1:]...)
			break
		}
	}
	m.mu.Unlock()
}

func (m *teeManager) activeCount() int {
	m.mu.Lock()
	defer m.mu.Unlock()
	return len(m.active)
}

// sweepIfDue 限频清理：启动后第一次试听就会扫一次，之后每小时最多一次。
func (m *teeManager) sweepIfDue(dir string, ttl time.Duration) {
	m.mu.Lock()
	now := time.Now()
	if !m.lastSweep.IsZero() && now.Sub(m.lastSweep) < teeSweepEvery {
		m.mu.Unlock()
		return
	}
	m.lastSweep = now
	busy := make(map[string]bool, len(m.active))
	for _, s := range m.active {
		busy[s.part] = true
	}
	m.mu.Unlock()
	teeSweepStale(dir, ttl, busy)
}

// teeSweepStale 删掉超过 ttl 的 .part，正在写的跳过。返回删掉的个数。
func teeSweepStale(dir string, ttl time.Duration, busy map[string]bool) int {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return 0
	}
	now := time.Now()
	removed := 0
	for _, e := range entries {
		if e.IsDir() || !strings.HasSuffix(e.Name(), ".part") {
			continue
		}
		p := filepath.Join(dir, e.Name())
		if busy[p] {
			continue
		}
		fi, err := e.Info()
		if err != nil {
			continue
		}
		if now.Sub(fi.ModTime()) < ttl {
			continue
		}
		if os.Remove(p) == nil {
			removed++
		}
	}
	return removed
}

// ---- 一次试听的落盘计划 ----

type teePlan struct {
	Key      string
	Part     string
	PartSize int64 // 已有的 .part 大小，也是续传时向上游要的起点
	Meta     downloadMeta
	Ext      string
	Root     string // 转正目标：<第一个曲库根>/在线/
	sess     *teeSession
}

// abort 结束本次落盘并保留 .part（下次续传）。
func (p *teePlan) abort() {
	if p == nil || p.sess == nil {
		return
	}
	p.sess.flush()
	teeMgr.release(p.sess)
	p.sess = nil
}

// discard 结束本次落盘并删掉 .part（.part 已失效时用）。
func (p *teePlan) discard() {
	if p == nil || p.sess == nil {
		return
	}
	s := p.sess
	s.discard()
	teeMgr.release(s)
	p.sess = nil
}

// teePrepare 决定这次试听是否落盘；返回 nil 表示按纯代理处理。
// 只有带 source+id 的条目才有稳定标识（能算 key、能续传），只给 stoken 的不落盘。
func (a *API) teePrepare(meta downloadMeta) *teePlan {
	if !teeEnabled() {
		return nil
	}
	meta.Source = strings.TrimSpace(meta.Source)
	meta.ID = strings.TrimSpace(meta.ID)
	if meta.Source == "" || meta.ID == "" {
		return nil
	}
	roots := a.db.Roots()
	if len(roots) == 0 {
		return nil
	}
	dir := filepath.Join(a.db.Dir(), "tee")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return nil
	}
	teeMgr.sweepIfDue(dir, teePartTTL)
	key := sha1hex(meta.Source + ":" + meta.ID)
	part := filepath.Join(dir, key+".part")
	var size int64
	if st, err := os.Stat(part); err == nil && !st.IsDir() {
		size = st.Size()
	}
	sess, err := teeMgr.acquire(key, part, size > 0)
	if err != nil {
		return nil
	}
	return &teePlan{
		Key:      key,
		Part:     part,
		PartSize: sess.size(),
		Meta:     meta,
		Root:     roots[0],
		sess:     sess,
	}
}

// ---- 主流程：边转发边落盘 ----

type teeResult struct {
	Enabled  bool
	Wrote    int64
	Promoted bool
	Final    string
	Reason   string
}

// teePreview 把 src（上游响应体）边写给 dst（浏览器）边追加进 .part。
// expected 是整首的预期字节数，0 表示未知（上游没给长度）。
// 客户端断开就停：.part 留在磁盘上等下次续传，绝不把半截文件转正。
func (a *API) teePreview(dst io.Writer, src io.Reader, plan *teePlan, expected int64) teeResult {
	if plan == nil || plan.sess == nil {
		return teeResult{}
	}
	res := teeResult{Enabled: true}
	flusher, _ := dst.(http.Flusher)
	buf := make([]byte, teeChunkSize)
	sess := plan.sess
	var rerr error
	for {
		n, err := src.Read(buf)
		if n > 0 {
			if _, werr := dst.Write(buf[:n]); werr != nil {
				rerr = errTeeClientGone
				break
			}
			if flusher != nil {
				flusher.Flush()
			}
			if sess != nil {
				if werr := sess.write(buf[:n]); werr != nil {
					sess = nil // 被并发淘汰或写盘失败：继续转发，但不再落盘
				}
			}
		}
		if err != nil {
			rerr = err
			break
		}
	}

	ps := plan.sess
	ps.flush()
	res.Wrote = ps.size()
	complete := rerr == nil || errors.Is(rerr, io.EOF)
	if expected > 0 && res.Wrote >= expected {
		complete = true // 上游没给 EOF，但长度已经够了
	}
	switch {
	case !complete:
		res.Reason = "未读完，保留 .part 续传"
	case res.Wrote <= 0:
		res.Reason = "没有收到音频数据"
	case expected > 0 && res.Wrote*10 < expected*9:
		res.Reason = "不足预期长度的 90%，疑似试听片段，保留 .part"
	default:
		final, err := a.teePromote(plan, res.Wrote)
		if err != nil {
			res.Reason = "转正失败：" + err.Error()
		} else {
			res.Promoted = true
			res.Final = final
		}
	}
	teeMgr.release(ps)
	plan.sess = nil
	return res
}

// teePromote 把 .part 移到 <根>/在线/ 并补歌词/封面、触发扫描。
// 文件重名加 (n)，绝不覆盖已有曲目。
func (a *API) teePromote(plan *teePlan, size int64) (string, error) {
	if plan == nil || plan.Part == "" {
		return "", errors.New("没有 .part")
	}
	dir := filepath.Join(plan.Root, "在线")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return "", err
	}
	// 只在曲库根目录内写文件
	if !a.underLibrary(dir) {
		return "", errors.New("目标目录不在曲库内")
	}
	ext := plan.Ext
	if ext == "" {
		ext = ".mp3"
	}
	final := teeUniquePath(dir, teeFileStem(plan.Meta), ext)
	if !a.underLibrary(final) {
		return "", errors.New("目标路径越界")
	}
	if err := teeMoveFile(plan.Part, final); err != nil {
		return "", err
	}
	meta := plan.Meta
	// 补歌词/内嵌封面再触发扫描（顺序不能反：扫描要读到补好的文件）。
	// 放后台跑：客户端此刻已经收完音频，没必要让它等 ffmpeg。
	go func() {
		defer recoverG("tee-promote")
		a.enrichDownloaded(final, meta)
		if a.sc != nil {
			a.sc.Start()
		}
	}()
	a.db.AddDownload(Download{
		Name: meta.Name, Singer: meta.Singer, Album: meta.Album, Source: meta.Source,
		Path: final, Bytes: size, At: nowUnix(), OK: true,
	})
	return final, nil
}

// ---- 辅助 ----

// isZeroRange 判断客户端发的是不是「从头开始」的 Range（等价于没发）。
func isZeroRange(h string) bool {
	return strings.ToLower(strings.TrimSpace(h)) == "bytes=0-"
}

// parseRangeStart 取 "bytes=12345-" 里的起始偏移；解析不出来返回 -1。
func parseRangeStart(h string) int64 {
	h = strings.TrimSpace(h)
	if !strings.HasPrefix(strings.ToLower(h), "bytes=") {
		return -1
	}
	spec := strings.TrimSpace(h[len("bytes="):])
	if i := strings.Index(spec, ","); i >= 0 {
		spec = spec[:i] // 多段 Range 只认第一段
	}
	if i := strings.Index(spec, "-"); i >= 0 {
		spec = spec[:i]
	}
	n, err := strconv.ParseInt(strings.TrimSpace(spec), 10, 64)
	if err != nil || n < 0 {
		return -1
	}
	return n
}

// parseContentRangeTotal 从 Content-Range 里取整首长度：bytes 100-199/1234。
// parseContentRangeStart 从 Content-Range 里取本次响应实际从哪个字节开始。
func parseContentRangeStart(h string) int64 {
	h = strings.TrimSpace(h)
	i := strings.Index(h, " ")
	if i < 0 {
		return -1
	}
	spec := strings.TrimSpace(h[i+1:])
	if j := strings.Index(spec, "-"); j >= 0 {
		spec = spec[:j]
	}
	n, err := strconv.ParseInt(strings.TrimSpace(spec), 10, 64)
	if err != nil || n < 0 {
		return -1
	}
	return n
}

func parseContentRangeTotal(h string) int64 {
	h = strings.TrimSpace(h)
	i := strings.LastIndex(h, "/")
	if i < 0 {
		return 0
	}
	t := strings.TrimSpace(h[i+1:])
	if t == "" || t == "*" {
		return 0
	}
	n, err := strconv.ParseInt(t, 10, 64)
	if err != nil || n <= 0 {
		return 0
	}
	return n
}

// teeExtFor 按 Content-Type 猜扩展名（sidecar 不透出源文件路径，只能这样定）。
func teeExtFor(ct string) string {
	mt, _, err := mime.ParseMediaType(strings.TrimSpace(ct))
	if err != nil || mt == "" {
		mt = strings.ToLower(strings.TrimSpace(strings.SplitN(ct, ";", 2)[0]))
	}
	switch mt {
	case "audio/mpeg", "audio/mp3", "audio/mpeg3", "audio/x-mpeg-3":
		return ".mp3"
	case "audio/flac", "audio/x-flac":
		return ".flac"
	case "audio/mp4", "audio/m4a", "audio/x-m4a":
		return ".m4a"
	case "audio/aac", "audio/x-aac":
		return ".aac"
	case "audio/ogg", "audio/opus":
		return ".ogg"
	case "audio/wav", "audio/x-wav", "audio/wave":
		return ".wav"
	}
	return ".mp3"
}

// teeFileStem 复刻 sidecar 的命名习惯：<歌名> - <歌手> [<专辑>]
func teeFileStem(meta downloadMeta) string {
	base := strings.TrimSpace(strings.TrimSpace(meta.Name) + " - " + strings.TrimSpace(meta.Singer))
	base = strings.Trim(base, " -")
	if base == "" {
		base = strings.TrimSpace(meta.ID)
	}
	if album := strings.TrimSpace(meta.Album); album != "" {
		base = base + " [" + album + "]"
	}
	return sanitizeTeeName(base)
}

var teeIllegalName = regexp.MustCompile(`[\\/:*?"<>|\x00-\x1f\x7f]`)

var teeReservedNames = func() map[string]bool {
	m := map[string]bool{"CON": true, "PRN": true, "AUX": true, "NUL": true}
	for i := 1; i <= 9; i++ {
		m["COM"+strconv.Itoa(i)] = true
		m["LPT"+strconv.Itoa(i)] = true
	}
	return m
}()

// sanitizeTeeName 清洗文件名：非法字符、控制字符、前后空白点、Windows 保留名、超长。
func sanitizeTeeName(raw string) string {
	text := strings.NewReplacer("\r", " ", "\n", " ", "\t", " ").Replace(raw)
	text = teeIllegalName.ReplaceAllString(text, "_")
	text = strings.Join(strings.Fields(text), " ")
	text = strings.Trim(text, ". ")
	if text == "" {
		text = "track"
	}
	if teeReservedNames[strings.ToUpper(strings.SplitN(text, ".", 2)[0])] {
		text = "_" + text
	}
	if r := []rune(text); len(r) > teeNameMaxRunes {
		text = strings.Trim(string(r[:teeNameMaxRunes]), ". ")
	}
	if text == "" {
		text = "track"
	}
	return text
}

// teeUniquePath 取一个不冲突的落点：重名加 (n)，绝不覆盖。
func teeUniquePath(dir, stem, ext string) string {
	candidate := filepath.Join(dir, stem+ext)
	for i := 1; i <= 1000; i++ {
		if _, err := os.Stat(candidate); os.IsNotExist(err) {
			return candidate
		}
		candidate = filepath.Join(dir, stem+" ("+strconv.Itoa(i)+")"+ext)
	}
	return candidate
}

// teeMoveFile 把 .part 搬到曲库。DATA_DIR 与曲库可能不在同一挂载点，
// 跨卷 rename 会失败，退回「复制到临时文件再改名」，保证不留半截文件。
func teeMoveFile(src, dst string) error {
	if err := os.Rename(src, dst); err == nil {
		return nil
	}
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer in.Close()
	tmp := dst + ".ty-tmp"
	out, err := os.OpenFile(tmp, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o644)
	if err != nil {
		return err
	}
	if _, err := io.Copy(out, in); err != nil {
		out.Close()
		os.Remove(tmp)
		return err
	}
	if err := out.Close(); err != nil {
		os.Remove(tmp)
		return err
	}
	if err := os.Rename(tmp, dst); err != nil {
		os.Remove(tmp)
		return err
	}
	return os.Remove(src)
}

// replayPart 把 .part 里已有的前缀回放给客户端：
// 续传时客户端拿到的仍是从头开始的完整流（Content-Length 是整首长度）。
func replayPart(w io.Writer, path string, size int64) int64 {
	f, err := os.Open(path)
	if err != nil {
		return 0
	}
	defer f.Close()
	n, _ := io.Copy(w, io.LimitReader(f, size))
	return n
}
