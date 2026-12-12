package main

import (
	"errors"
	"io/fs"
	"log"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

// Scanner 把磁盘上的音频文件同步进库。
// 硬要求两条：单飞（同时只跑一个，防两次扫描互相覆盖）、
// 增量（size/mtime 未变直接复用旧记录，10 万首重扫也是秒级）。
// 支持多根目录：每首歌的 ID 由 root + 相对路径共同决定，换根不换 ID 会串库。
type Scanner struct {
	db     *DB
	covers *CoverStore
	lyrics string

	// enrich 是「这批曲目刚入库」的回调：下载入库的曲目往往没有专辑/封面，
	// 由 API 注入（cover_enrich.go 的 enrichIngestedTracks）走一次 sidecar 补全。
	// 为空表示没接上，扫描照常完成，不阻塞也不报错。
	enrich func(ids []string)

	mu    sync.Mutex
	state ScanState
	force bool

	// stop 是「请停」标志：扫描在后台 goroutine 里逐文件推进，用原子读避免
	// 每遍历一个目录/文件都去抢 s.mu。Stop() 只置位，真正的收尾在 run() 里做。
	stop atomic.Bool
}

func NewScanner(db *DB, covers *CoverStore, lyricsDir string) *Scanner {
	return &Scanner{db: db, covers: covers, lyrics: lyricsDir}
}

// SetEnrichHook 注入「新入库曲目补元数据」的回调。必须在 Start 之前调用，
// 通常在 main 里 NewAPI 之后接上。
func (s *Scanner) SetEnrichHook(fn func(ids []string)) {
	s.mu.Lock()
	s.enrich = fn
	s.mu.Unlock()
}

// requestEnrich 把刚入库的曲目交给钩子（异步）。钩子内部自己限流/单飞，
// 这里只负责不阻塞扫描收尾。
func (s *Scanner) requestEnrich(ids []string) {
	if len(ids) == 0 {
		return
	}
	s.mu.Lock()
	fn := s.enrich
	s.mu.Unlock()
	if fn == nil {
		return
	}
	go func() {
		defer recoverG("enrich-dispatch")
		fn(ids)
	}()
}

func (s *Scanner) State() ScanState {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.state
}

func (s *Scanner) set(fn func(*ScanState)) {
	s.mu.Lock()
	fn(&s.state)
	s.mu.Unlock()
}

// forceOn 读 force 标志（scanOne 在后台 goroutine 里跑，必须走锁）。
func (s *Scanner) forceOn() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.force
}

func (s *Scanner) Start() bool {
	return s.start(false)
}

// StartForce 强制重读所有文件（忽略 size/mtime 未变化）：改了标签兜底或解析规则后，
// 只有这样才能把老记录刷新过来。
func (s *Scanner) StartForce() bool {
	return s.start(true)
}

// Stop 请求停止当前扫描。返回 false 表示当前没有扫描在跑（调用方不用提示）。
//
// 之所以需要它：一次全量扫描在两万首的库上要跑好几分钟，此前只能等它自己跑完
// ——用户误点、或改了目录结构想立刻重扫，都只能干等或者重启进程。
func (s *Scanner) Stop() bool {
	s.mu.Lock()
	if !s.state.Running {
		s.mu.Unlock()
		return false
	}
	s.state.Stopping = true
	s.mu.Unlock()
	s.stop.Store(true)
	return true
}

// stopped 供扫描热路径（逐目录/逐文件）查询停止标志。
func (s *Scanner) stopped() bool { return s.stop.Load() }

func (s *Scanner) start(force bool) bool {
	s.mu.Lock()
	if s.state.Running {
		s.mu.Unlock()
		return false
	}
	s.state = ScanState{Running: true, StartedAt: time.Now().Unix()}
	s.force = force
	s.stop.Store(false)
	s.mu.Unlock()
	go func() {
		defer func() {
			if r := recover(); r != nil {
				logPanic("scan-run", r)
				// 崩在扫描中途必须把状态复位，否则 UI 永远停在「扫描中」且再也点不动
				s.set(func(st *ScanState) {
					st.Running = false
					st.EndedAt = time.Now().Unix()
				})
				s.db.Reindex()
			}
		}()
		s.run()
	}()
	return true
}

type fileRef struct{ root, path string }

type seenSet struct {
	mu sync.Mutex
	m  map[string]struct{}
}

func trackKey(root, rel string) string { return root + "\x00" + rel }

func (s *Scanner) run() {
	start := time.Now()
	roots := s.db.Roots()
	seen := &seenSet{m: map[string]struct{}{}}
	cancelled := false

	var files []fileRef
	for _, root := range roots {
		if s.stopped() {
			cancelled = true
			break
		}
		if st, err := os.Stat(root); err != nil || !st.IsDir() {
			log.Printf("[scan] 跳过不可用目录 %s", root)
			continue
		}
		err := filepath.WalkDir(root, func(path string, d fs.DirEntry, err error) error {
			// 遍历阶段就要能停：几万个文件的目录树单是走一遍也够久。
			if s.stopped() {
				return fs.SkipAll
			}
			if err != nil {
				return nil // 单个目录不可读不应终止整次扫描
			}
			if d.IsDir() {
				name := d.Name()
				if strings.HasPrefix(name, ".") || name == "@eaDir" || name == "#recycle" || name == "lost+found" {
					return filepath.SkipDir
				}
				return nil
			}
			if _, ok := isAudioExt(d.Name()); !ok {
				return nil
			}
			files = append(files, fileRef{root: root, path: path})
			return nil
		})
		if errors.Is(err, fs.SkipAll) {
			cancelled = true
			break
		}
		if err != nil {
			s.set(func(st *ScanState) { st.Error = err.Error() })
		}
	}
	sort.Slice(files, func(i, j int) bool { return files[i].path < files[j].path })

	if cancelled {
		// 文件清单还没走全，报「共 N 首」只会误导，直接收尾。
		s.finishCancelled(start, len(files), 0)
		return
	}

	s.set(func(st *ScanState) { st.Total = len(files) })
	log.Printf("[scan] %d 个目录、%d 个音频文件，开始同步", len(roots), len(files))

	// ingest 收集本次新入库（或标签有更新）且仍缺专辑/封面的曲目，
	// 扫描收尾后交给补元数据钩子——下载入库的歌不必等用户手动点「补全」。
	var ingest []string
	done := 0
	for _, f := range files {
		if s.stopped() {
			cancelled = true
			break
		}
		if id := s.scanOne(f.root, f.path, seen); id != "" {
			ingest = append(ingest, id)
		}
		done++
		s.set(func(st *ScanState) { st.Done++ })
	}

	if cancelled {
		// 关键：**不能** prune。seen 只装扫过的文件，此时清理会把「还没扫到」的
		// 曲目当成「文件已删除」全删掉——停一次扫描丢掉半个库。
		s.finishCancelled(start, len(files), done)
		if len(ingest) > 0 {
			s.requestEnrich(ingest)
		}
		return
	}

	removed := s.prune(seen)
	s.db.Reindex()
	s.set(func(st *ScanState) {
		st.Removed = removed
		st.Running = false
		st.Stopping = false
		st.EndedAt = time.Now().Unix()
	})

	st := s.State()
	s.db.setLastScan(st)
	log.Printf("[scan] 完成：共 %d，新增 %d，更新 %d，移除 %d，失败 %d，耗时 %s",
		st.Total, st.Added, st.Updated, st.Removed, st.Failed, time.Since(start).Round(time.Second))

	if len(ingest) > 0 {
		log.Printf("[scan] %d 首曲目缺专辑/封面，交给补全链路", len(ingest))
		s.requestEnrich(ingest)
	}
}

// finishCancelled 收尾一次被手动停止的扫描。
//
// 与正常收尾的区别：不 prune、不写 LastScan（半程的数字存进去会让界面
// 一直显示一个不完整的「上次扫描结果」）。已入库的曲目照样重建索引并落盘，
// 停之前扫到的东西不白扫。
func (s *Scanner) finishCancelled(start time.Time, total, done int) {
	s.db.Reindex()
	s.db.Save()
	s.set(func(st *ScanState) {
		st.Running = false
		st.Stopping = false
		st.Cancelled = true
		st.Total = total
		st.Done = done
		st.EndedAt = time.Now().Unix()
	})
	log.Printf("[scan] 已手动停止：扫到 %d/%d，耗时 %s（未做删除清理）",
		done, total, time.Since(start).Round(time.Second))
}

// scanOne 同步一个文件。返回非空 id 表示这条曲目「需要补专辑/封面」
// （新入库或标签更新后仍然缺），由 run 汇总后交给补全钩子。
func (s *Scanner) scanOne(root, path string, seen *seenSet) string {
	rel, err := filepath.Rel(root, path)
	if err != nil {
		rel = path
	}
	rel = filepath.ToSlash(rel)
	seen.mu.Lock()
	seen.m[trackKey(root, rel)] = struct{}{}
	seen.mu.Unlock()

	if s.db.IsIgnored(trackKey(root, rel)) {
		return "" // 用户手动移除过的曲目，重扫不再收录
	}

	fi, err := os.Stat(path)
	if err != nil {
		s.set(func(st *ScanState) { st.Failed++ })
		return ""
	}
	id := shortID(trackKey(root, rel))
	prev := s.db.Track(id)
	if !s.forceOn() && prev != nil && prev.Size == fi.Size() && prev.MTime == fi.ModTime().Unix() {
		return "" // 未变化
	}

	format, _ := isAudioExt(path)
	m, _ := ParseAudio(path, format, fi.Size())
	if m == nil {
		m = &Meta{Format: format}
	}

	t := &Track{
		ID:            id,
		Path:          path,
		Root:          root,
		RelPath:       rel,
		Format:        format,
		Size:          fi.Size(),
		MTime:         fi.ModTime().Unix(),
		Duration:      m.Duration,
		Bitrate:       m.Bitrate,
		SampleRate:    m.SampleRate,
		Channels:      m.Channels,
		BitsPerSample: m.BitsPerSample,
		Genre:         m.Genre,
		Year:          m.Year,
		TrackNo:       m.TrackNo,
		DiscNo:        m.DiscNo,
		Album:         m.Album,
		Artist:        m.Artist,
		AlbumArtist:   m.AlbumArtist,
		Title:         m.Title,
	}
	// 远端下载来的标签里常常带着没解码的 JSON 转义（`\u0026`），
	// 写库之前先还原，界面上就不会出现 `D小学生\u0026...` 这种字符串。
	cleanTrackTextFields(t)
	if prev != nil {
		t.AddedAt = prev.AddedAt
	} else {
		t.AddedAt = time.Now().Unix()
	}
	fillFromFilename(t, path, s.db.Settings().FilenameRule)
	cleanTrackTextFields(t) // 文件名兜底出来的文本同样可能带转义

	// 艺术家归一化：第三方标签常把整条署名塞进 singer（「A/B/C/D/E」），
	// 不收敛的话艺术家页会被「一首歌一个条目」冲垮。见 artistnorm.go。
	t.Artist = NormalizeArtistField(s.db.DataDir(), t.Artist)
	if strings.TrimSpace(t.AlbumArtist) != "" {
		t.AlbumArtist = NormalizeArtistField(s.db.DataDir(), t.AlbumArtist)
	}

	if key := s.covers.Put(m.Cover); key != "" {
		t.CoverKey = key
	} else if key := s.dirCover(filepath.Dir(path)); key != "" {
		t.CoverKey = key
	} else if key := s.albumCover(t); key != "" {
		// 同一张专辑之前已经补到过封面：新入库的曲目直接复用，不必再联网拉一次
		t.CoverKey = key
	}
	if t.CoverKey == "" && prev != nil && prev.CoverKey != "" {
		// 强制重扫时别把已经补好的封面弄丢
		t.CoverKey = prev.CoverKey
	}
	if t.CoverKey != "" {
		t.HasCover = true
	}

	if lyr := strings.TrimSpace(m.Lyrics); lyr != "" {
		t.LyricPath = s.saveLyrics(id, lyr)
	} else if p := s.findLRC(path); p != "" {
		if b, err := os.ReadFile(p); err == nil {
			t.LyricPath = s.saveLyrics(id, string(b))
		}
	}

	if prev != nil {
		s.set(func(st *ScanState) { st.Updated++ })
	} else {
		s.set(func(st *ScanState) { st.Added++ })
	}
	s.db.UpsertTrack(t)

	if albumUnknown(t.Album) || t.CoverKey == "" {
		return t.ID
	}
	return ""
}

// albumCover 找同一张专辑里已经有的封面。专辑名未知时不做跨曲目复用——
// 那会把不相干的歌凑成一张「未知专辑」共用同一张图。
func (s *Scanner) albumCover(t *Track) string {
	if t == nil || albumUnknown(t.Album) {
		return ""
	}
	// 聚合键必须和 reindexLocked 里算的一模一样（专辑艺人空则退到歌手、
	// 专辑名过 displayAlbumName），否则这里查不到同专辑已有的封面，
	// 每首歌都白跑一次联网拉图。
	aa := t.AlbumArtist
	if aa == "" {
		aa = t.Artist
	}
	return s.db.AlbumCoverKey(albumGroupID(aa, displayAlbumName(t.Album, t.Title)))
}

func (s *Scanner) saveLyrics(id, body string) string {
	if s.lyrics == "" {
		return ""
	}
	_ = os.MkdirAll(s.lyrics, 0o755)
	p := filepath.Join(s.lyrics, id+".lrc")
	if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
		return ""
	}
	return p
}

func (s *Scanner) findLRC(audioPath string) string {
	base := strings.TrimSuffix(audioPath, filepath.Ext(audioPath))
	for _, ext := range []string{".lrc", ".LRC", ".txt"} {
		if st, err := os.Stat(base + ext); err == nil && !st.IsDir() {
			return base + ext
		}
	}
	return ""
}

var coverNames = []string{"cover.jpg", "cover.jpeg", "cover.png", "folder.jpg", "folder.png", "album.jpg", "albumart.jpg", "front.jpg", "Cover.jpg", "Folder.jpg"}

func (s *Scanner) dirCover(dir string) string {
	for _, n := range coverNames {
		p := filepath.Join(dir, n)
		if st, err := os.Stat(p); err == nil && !st.IsDir() && st.Size() > 256 {
			if b, err := os.ReadFile(p); err == nil {
				return s.covers.Put(b)
			}
		}
	}
	return ""
}

func (s *Scanner) prune(seen *seenSet) int {
	tracks, _, _ := s.db.Snapshot()
	removed := 0
	for _, t := range tracks {
		// 在线虚拟曲目没有本地文件，不在 seen 里属于正常现象，不能当「文件被删」清掉。
		if t.OnlineSource != "" {
			continue
		}
		seen.mu.Lock()
		_, ok := seen.m[trackKey(t.Root, t.RelPath)]
		seen.mu.Unlock()
		if !ok {
			s.db.RemoveTrackQuiet(t.ID)
			removed++
		}
	}
	return removed
}

// albumFromDir 在标签没有专辑时用目录名兜底。下载目录/曲库根这类「容器目录」
// 不是专辑名，不能拿来当专辑——否则一整批歌的专辑都会叫「在线」。
func albumFromDir(dir string) string {
	// 目录名也可能来自远端（下载时用专辑名建目录），先反转义再判断
	name := cleanRemoteText(filepath.Base(dir))
	switch strings.ToLower(name) {
	case "", ".", "/", "\\", "在线", "下载", "download", "downloads", "music", "songs",
		"单曲", "未分类", "other", "其他", "未知", "unknown":
		return ""
	}
	return name
}

// fillFromFilename 在标签缺失时用文件名兜底，避免界面上一片「未知歌曲」。
// rule 来自设置（auto / split / title），并且一律先剥掉「01 - 」「[02] 」这类序号前缀，
// 否则序号会被当成艺术家（历史 bug：`02 - 起风了.flac` 变成 artist=02）。
func fillFromFilename(t *Track, path, rule string) {
	// 文件名可能直接来自远端（下载时的「歌手 - 歌名」），先把转义还原
	cleanTrackTextFields(t)
	base := stripTrackPrefix(cleanRemoteText(strings.TrimSuffix(filepath.Base(path), filepath.Ext(path))))
	switch strings.ToLower(strings.TrimSpace(rule)) {
	case "title":
		if t.Title == "" {
			t.Title = strings.TrimSpace(base)
		}
	case "split":
		if t.Title == "" {
			if i := strings.Index(base, " - "); i > 0 && i+3 < len(base) {
				if t.Artist == "" {
					t.Artist = strings.TrimSpace(base[:i])
				}
				t.Title = strings.TrimSpace(base[i+3:])
			} else {
				t.Title = strings.TrimSpace(base)
			}
		}
	default: // auto
		if t.Title == "" {
			if i := strings.Index(base, " - "); i > 0 && i+3 < len(base) {
				artist := strings.TrimSpace(base[:i])
				if looksLikeArtist(artist) {
					if t.Artist == "" {
						t.Artist = artist
					}
					t.Title = strings.TrimSpace(base[i+3:])
				} else {
					t.Title = strings.TrimSpace(base)
				}
			} else {
				t.Title = strings.TrimSpace(base)
			}
		}
	}
	cleanTitleArtist(t)
	if t.Album == "" {
		if name := albumFromDir(filepath.Dir(path)); name != "" {
			t.Album = name
		}
	}
	if t.AlbumArtist == "" {
		if t.Artist != "" {
			t.AlbumArtist = t.Artist
		} else {
			t.AlbumArtist = "未知艺术家"
		}
	}
	if t.Artist == "" {
		t.Artist = t.AlbumArtist
	}
	if t.Title == "" {
		t.Title = "未知歌曲"
	}
	if t.Album == "" {
		t.Album = "未知专辑"
	}
}

// titleTrackNoRe 匹配文件名开头的音轨号：「01 - 」「02.」「3_」这类前缀不是歌名的一部分。
var titleTrackNoRe = regexp.MustCompile(`^\s*\d{1,3}\s*[-._、)]\s*`)

// cleanTitleArtist 收拾标签没写干净的曲名：
//  1. 去掉「01 - 」这种音轨号前缀（只对纯数字号，文件名开头是 2024 这种年份不动）；
//  2. 标题里带着自己的歌手名（「小高同志 - 游京」而 Artist 就是小高同志）时，把歌手名剥掉，
//     否则界面上会出现「小高同志 - 游京」这种重复一截的怪名字；
//  3. 剥完为空就保留原值，宁可难看也不能把歌名弄没。
func cleanTitleArtist(t *Track) {
	if t == nil {
		return
	}
	title := strings.TrimSpace(t.Title)
	if title == "" {
		return
	}
	if m := titleTrackNoRe.FindString(title); m != "" && m != title {
		title = strings.TrimSpace(title[len(m):])
	}
	if i := strings.Index(title, " - "); i > 0 {
		head := strings.TrimSpace(title[:i])
		tail := strings.TrimSpace(title[i+3:])
		if tail != "" && sameArtistName(head, t.Artist) {
			title = tail
		}
	}
	if title != "" {
		t.Title = title
	}
}

// sameArtistName 判断曲名里的前缀是不是「这位歌手」的名字。
// 标签里常出现「小高同志」与「小高同志呀」这种差一两个字的写法，全等比较会漏掉，
// 所以按去符号后的小写做前缀互含判断，且要求至少 2 个字，避免「A - 歌名」被误剥。
func sameArtistName(head, artist string) bool {
	a := normArtistText(head)
	b := normArtistText(artist)
	if a == "" || b == "" {
		return false
	}
	if a == b {
		return true
	}
	if len([]rune(a)) < 2 || len([]rune(b)) < 2 {
		return false
	}
	return strings.HasPrefix(b, a) || strings.HasPrefix(a, b)
}

// normArtistText 去掉空白与常见标点后小写，只留下可用于比较的字符。
func normArtistText(s string) string {
	var b strings.Builder
	for _, r := range strings.ToLower(strings.TrimSpace(s)) {
		switch r {
		case ' ', '\t', '\n', '-', '_', '·', '.', ',', '&', '/', '(', ')', '（', '）', '、':
			continue
		}
		b.WriteRune(r)
	}
	return b.String()
}
