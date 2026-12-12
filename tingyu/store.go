package main

import (
	"encoding/json"
	"fmt"
	"log"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"
)

// betterQuality 判断 a 是否比 b 更值得保留（码率高优先，其次文件更大）。
func betterQuality(a, b *Track) bool {
	if a.Bitrate != b.Bitrate {
		return a.Bitrate > b.Bitrate
	}
	if a.Format != b.Format {
		return a.Format == "flac" || a.Format == "wav"
	}
	return a.Size > b.Size
}

type persisted struct {
	Version   int              `json:"version"`
	Roots     []string         `json:"roots"`
	Tracks    []*Track         `json:"tracks"`
	Users     map[string]*User `json:"users"`
	Tokens    map[string]Token `json:"tokens"`
	Playlists []*Playlist      `json:"playlists"`
	Favorites map[string]int64 `json:"favorites"`
	// FavoritesByUser 是按用户隔离的收藏（外层 key 是用户名）。
	// Favorites 保留为「迁移前的公共收藏」，加载时整体归到第一个管理员名下，
	// 之后只读不写，避免老库数据丢失。
	FavoritesByUser map[string]map[string]int64 `json:"favoritesByUser,omitempty"`
	History         []HistoryEntry              `json:"history"`
	Downloads       []Download                  `json:"downloads"`
	Pending         []Pending                   `json:"pending"` // 在线收藏/歌单的"待下载并绑定"队列
	Settings        Settings                    `json:"settings"`
	Ignored         []string                    `json:"ignored"` // 用户手动移除过的 root\x00rel，重扫也不再收录
	LastScan        ScanState                   `json:"lastScan"`
	// OnlineRefs 记「在线曲目 → 本地文件」：key 是 source\x00id，value 是落盘路径。
	// 下载完成时写入，播放虚拟曲目时据此优先放本地文件（下载记录只留最近 200 条，
	// 不能当长期索引）。
	OnlineRefs map[string]string `json:"onlineRefs,omitempty"`
}

// DB 是全部状态的唯一持有者。读写都走锁，落盘用临时文件 + rename 原子替换，
// 避免扫描中途被杀导致库文件半截。
type DB struct {
	mu       sync.RWMutex
	path     string
	data     persisted
	albums   []*Album
	artists  []*Artist
	byID     map[string]*Track
	byAlbum  map[string][]*Track
	byArtist map[string][]*Track
	dirty    int
	// pendingSave / saveTimer 是「合并落盘」用：历史、下载记录这类高频低价值数据
	// 不立刻整库写盘，而是攒到一次。见 saveSoonLocked。
	pendingSave bool
	saveTimer   *time.Timer
	coverMu     sync.Mutex
}

func OpenDB(dir string) (*DB, error) {
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return nil, err
	}
	// 口令字段加解密与迁移都要用密钥，必须排在建库之前。
	loadSecretKey(dir)
	db := &DB{path: filepath.Join(dir, "library.json")}
	b, err := os.ReadFile(db.path)
	if err == nil && len(b) > 0 {
		if err := json.Unmarshal(b, &db.data); err != nil {
			// 解析失败不能直接按空库继续跑：只要有任何一次保存，这份「坏但可能
			// 还能手工修好」的文件就被覆盖没了。先把原文另存一份再启动空库。
			bak := db.path + ".broken-" + time.Now().Format("20060102-150405")
			if werr := os.WriteFile(bak, b, 0o600); werr != nil {
				log.Printf("[db] library.json 解析失败且另存失败（%v），按空库启动: %v", werr, err)
			} else {
				log.Printf("[db] library.json 解析失败，原文已另存为 %s，按空库启动: %v", bak, err)
			}
			db.data = persisted{}
			// 上一版快照能读就用它：比空库少丢一次全量索引（.bak 是上次成功写入前的完整库）。
			if rb, rerr := os.ReadFile(db.path + ".bak"); rerr == nil && len(rb) > 0 {
				var prev persisted
				if uerr2 := json.Unmarshal(rb, &prev); uerr2 == nil {
					db.data = prev
					log.Printf("[db] 已从 library.json.bak 恢复上一版（%d 首）", len(prev.Tracks))
				} else {
					log.Printf("[db] library.json.bak 也无法解析，按空库启动: %v", uerr2)
				}
			}
		}
	} else if err != nil && !os.IsNotExist(err) {
		return nil, err
	}
	// 老版本的库文件是 0644：同机其他账号能读，而里面存着可还原的口令。
	if err := os.Chmod(db.path, 0o600); err != nil && !os.IsNotExist(err) {
		log.Printf("[db] 收紧 %s 权限失败: %v", db.path, err)
	}
	if db.data.Users == nil {
		db.data.Users = map[string]*User{}
	}
	if db.data.Tokens == nil {
		db.data.Tokens = map[string]Token{}
	}
	if db.data.Favorites == nil {
		db.data.Favorites = map[string]int64{}
	}
	if db.data.FavoritesByUser == nil {
		db.data.FavoritesByUser = map[string]map[string]int64{}
	}
	if db.data.Settings.TranscodeBitrate == "" {
		// 只补 Dedupe：它的默认值是 true，但 bool 零值等于 false，没法用
		// 「空值」判断，只能靠「这是老库」这条线索还原默认。
		// 字符串类默认值统一由 applySettingsDefaults 在 Settings() 出口补，
		// 这里再写一遍只会和它漂移；更不能像旧版那样整体替换 Settings ——
		// 那会把用户已经调过的删除方式/回收站天数/跨源兜底一起抹回默认。
		db.data.Settings.Dedupe = true
	}
	// 老库升级：补 admin/createdAt，公共收藏/历史归到第一个管理员。见 migrateLocked。
	db.migrate()
	// 艺术家归一化放在索引之前：专辑/艺术家的 key 都按名字算，
	// 先收敛再建索引，历史脏数据重启一次就干净（改动的曲目顺手落盘）。
	if n := applyArtistRules(db.data.Tracks, filepath.Dir(db.path)); n > 0 {
		log.Printf("[artist] 归一化了 %d 处艺术家名", n)
		// 启动阶段没有并发，直接落盘：否则每次重启都要重算一遍，
		// 而且界面上看到的「艺术家数」与 library.json 里存的对不上。
		db.saveLocked()
	}
	db.reindexLocked()
	log.Printf("[db] 已载入 %d 首 / %d 张专辑 / %d 位艺术家", len(db.data.Tracks), len(db.albums), len(db.artists))
	return db, nil
}

// ---- 曲库根目录（支持多目录） ----

// DataDir 返回库文件所在目录（artist-alias.json 等规则文件放这里）。
func (db *DB) DataDir() string {
	return filepath.Dir(db.path)
}

func (db *DB) Roots() []string {
	db.mu.RLock()
	defer db.mu.RUnlock()
	return append([]string(nil), db.data.Roots...)
}

// EnsureRoots 在配置为空时写入默认目录（首次启动或旧库升级）。
func (db *DB) EnsureRoots(defaults []string) {
	db.mu.Lock()
	defer db.mu.Unlock()
	if len(db.data.Roots) > 0 {
		return
	}
	for _, d := range defaults {
		if d != "" {
			db.data.Roots = append(db.data.Roots, d)
		}
	}
	db.saveLocked()
}

// CleanTitles 把历史脏曲名统一收拾一遍（「02 - 歌名」「歌手 - 歌名」这类旧文件名残留，
// 以及老版本入库时没解码的 `\u0026` 转义）。
// 扫描只在文件变化时重算标签，老库里的脏名字靠这里在启动时一次性修正。
func (db *DB) CleanTitles() int {
	db.mu.Lock()
	defer db.mu.Unlock()
	fixed := 0
	for _, t := range db.data.Tracks {
		changed := repairTrackText(t)
		before := t.Title
		cleanTitleArtist(t)
		if t.Title != before {
			changed = true
		}
		if changed {
			fixed++
			db.dirty++
		}
	}
	if fixed > 0 {
		// 专辑/歌手名也可能被清洗过，索引必须跟着重算，否则专辑页还是旧名字
		db.reindexLocked()
		db.saveLocked()
	}
	return fixed
}

func (db *DB) AddRoot(p string) bool {
	db.mu.Lock()
	defer db.mu.Unlock()
	for _, r := range db.data.Roots {
		if r == p {
			return false
		}
	}
	db.data.Roots = append(db.data.Roots, p)
	db.saveLocked()
	return true
}

// RemoveRoot 移除目录并连带清掉属于它的曲目。
func (db *DB) RemoveRoot(p string) int {
	db.mu.Lock()
	keep := db.data.Roots[:0]
	found := false
	for _, r := range db.data.Roots {
		if r == p {
			found = true
			continue
		}
		keep = append(keep, r)
	}
	db.data.Roots = keep
	removed := 0
	if found {
		out := db.data.Tracks[:0]
		for _, t := range db.data.Tracks {
			if t.Root == p {
				removed++
				continue
			}
			out = append(out, t)
		}
		db.data.Tracks = out
		db.reindexLocked()
	}
	db.saveLocked()
	db.mu.Unlock()
	return removed
}

func (db *DB) saveLocked() {
	b, err := json.Marshal(&db.data)
	if err != nil {
		log.Printf("[db] 序列化失败: %v", err)
		return
	}
	// 序列化成功就算这次改动已经落过盘，清掉合并标记（写盘失败下面会打日志）。
	db.pendingSave = false
	tmp := db.path + ".tmp"
	// 库里有可还原的口令，只能自己可读。
	if err := os.WriteFile(tmp, b, 0o600); err != nil {
		log.Printf("[db] 写临时文件失败: %v", err)
		return
	}
	// 换上去之前把上一版留成 .bak：Windows 上不能直接覆盖已存在的主文件，
	// 这个「先挪走再放新的」的顺序顺带就留了一份可回退的完整快照。
	bak := db.path + ".bak"
	if _, serr := os.Stat(db.path); serr == nil {
		if rerr := os.Rename(db.path, bak); rerr != nil {
			log.Printf("[db] 旧库另存 .bak 失败（继续替换）: %v", rerr)
		}
	}
	if err := os.Rename(tmp, db.path); err != nil {
		log.Printf("[db] 替换库文件失败: %v", err)
		// 主文件已经被挪走，不挪回来下次启动会当成「没有库」直接起空库
		if _, serr := os.Stat(db.path); os.IsNotExist(serr) {
			if rerr := os.Rename(bak, db.path); rerr != nil {
				log.Printf("[db] 回滚旧库失败，请手工把 %s 改回 %s: %v", bak, db.path, rerr)
			}
		}
	}
}

func (db *DB) Save() {
	db.mu.Lock()
	// 退出/重启/备份前必须把攒着的改动写出去，否则最后 300ms 的播放记录会丢。
	if db.saveTimer != nil {
		db.saveTimer.Stop()
		db.saveTimer = nil
	}
	db.saveLocked()
	db.mu.Unlock()
}

// dbFlushDelay 是合并落盘的窗口。
const dbFlushDelay = 300 * time.Millisecond

// saveSoonLocked 把这次改动挂到一次合并落盘上，而不是立刻整库写盘。
//
// 以前播一首歌就 Marshal 整个库再写盘（实测 ~300ms 全程持写锁），播放时其他请求全排在
// 后面；客户端连播时这就是「点一首歌，全站卡一下」的根源。历史与下载记录丢几百毫秒
// 无感，所以只有这两类走合并；设置、曲目、歌单这些仍然同步 saveLocked。
func (db *DB) saveSoonLocked() {
	db.pendingSave = true
	if db.saveTimer == nil {
		db.saveTimer = time.AfterFunc(dbFlushDelay, db.flushPending)
	}
}

func (db *DB) flushPending() {
	db.mu.Lock()
	db.saveTimer = nil
	if db.pendingSave {
		db.saveLocked()
	}
	db.mu.Unlock()
}

// UpsertTrack 只改曲目表与 byID 索引，不重建专辑/艺术家索引：扫描是批量写入，
// 每写一首就整体重建会退化成 O(n²)。
//
// 这里以前连 byID 都不维护、靠线性遍历 data.Tracks 找同 id 的那一首——全库两万首时
// 一次全量扫描就是两万 × 平均一万次比较（约 2×10⁸ 次），这才是「库越大扫得越久」的
// 真正来源，不是重建索引。现在用 byID 做 O(1) 定位。
//
// 命中已有条目时**就地覆盖同一个 *Track**（`*old = *t`）：byAlbum/byArtist 里存的就是
// 这个指针，字段跟着一起更新，不会出现「索引指向旧对象、曲目表是新对象」的双份数据。
// 专辑/艺术家统计与去重仍由扫描收尾的 Reindex 统一重算。
func (db *DB) UpsertTrack(t *Track) {
	if t == nil {
		return
	}
	db.mu.Lock()
	if old := db.byID[t.ID]; old != nil {
		*old = *t
	} else {
		db.data.Tracks = append(db.data.Tracks, t)
		db.byID[t.ID] = t
	}
	db.dirty++
	if db.dirty%200 == 0 {
		db.saveLocked()
	}
	db.mu.Unlock()
}

// AddOnlineTrack 登记一条「在线虚拟曲目」：没有本地文件，只有源站 source/id。
// 必须单独写一个方法，因为 UpsertTrack 只改 data.Tracks，不动 byID 索引；
// 而 UpdatePlaylist 收尾会拿 byID 过滤「曲目不存在的 id」——没进索引的歌
// 会被当成脏数据当场删掉，表现就是「收藏成功但歌单是空的」。
func (db *DB) AddOnlineTrack(t *Track) {
	db.AddOnlineTracks([]*Track{t})
}

// AddOnlineTracks 批量登记在线虚拟曲目：整批只重建一次索引、只落盘一次。
// 收藏一个 1000 首的在线歌单如果逐首走 AddOnlineTrack，就是 1000 次
// 「O(n) 全表扫描 + reindexLocked 全量重建 + saveLocked 全库 marshal 写盘」，
// 全程还持着 db.mu 写锁——单个请求能把整站卡死，磁盘上堆 1000 份全库快照。
func (db *DB) AddOnlineTracks(ts []*Track) {
	if len(ts) == 0 {
		return
	}
	db.mu.Lock()
	defer db.mu.Unlock()
	for _, t := range ts {
		if t == nil {
			continue
		}
		if old := db.byID[t.ID]; old != nil {
			*old = *t
		} else {
			db.data.Tracks = append(db.data.Tracks, t)
			db.byID[t.ID] = t
		}
	}
	// 收藏的歌也要立刻进专辑/艺术家索引，否则「艺术家」页永远是旧数字
	// （byID 之外还有 byAlbum/byArtist，单写 byID 只会让歌单不空、首页不动）。
	db.reindexLocked()
	// 收藏歌单是低频人工操作，直接落盘，别等「攒够 200 条」。
	db.saveLocked()
}

// RenormalizeArtists 按当前规则（含用户编辑过的 artist-alias.json）把整库
// 曲目的艺术家名再过一遍，重建索引并落盘。返回被改动的处数。
// 供 POST /api/artists/renormalize 调用：改规则不必重启进程。
func (db *DB) RenormalizeArtists() int {
	db.mu.Lock()
	defer db.mu.Unlock()
	n := applyArtistRules(db.data.Tracks, filepath.Dir(db.path))
	db.reindexLocked()
	if n > 0 {
		db.saveLocked()
	}
	return n
}

// RemoveTrack 删一首并立刻落盘。以前只改内存，删除后要等到下一次
// 「凑够 200 条改动」或进程退出才写库——重启后删掉的歌会原样回来。
func (db *DB) RemoveTrack(id string) {
	db.mu.Lock()
	db.removeTrackLocked(id)
	db.saveLocked()
	db.mu.Unlock()
}

// RemoveTrackQuiet 只改内存，由调用方统一落盘。扫描收尾要删的可能成百上千首，
// 每首都整份写库会退化成 O(n²)（扫描结束后 Reindex/setLastScan 会写一次）。
func (db *DB) RemoveTrackQuiet(id string) {
	db.mu.Lock()
	db.removeTrackLocked(id)
	db.mu.Unlock()
}

func (db *DB) removeTrackLocked(id string) {
	for i, t := range db.data.Tracks {
		if t.ID == id {
			db.data.Tracks = append(db.data.Tracks[:i], db.data.Tracks[i+1:]...)
			break
		}
	}
	// byID 也要立刻摘掉：否则删完再 Track(id) 还能拿到那首已删的歌，
	// 歌单/收藏的清理判断也会跟着错。专辑/艺术家索引由后续 Reindex 重算。
	delete(db.byID, id)
	db.dirty++
}

// IgnoreTrack 把曲目加入"不再收录"名单：删了就不该下次扫描又冒出来。
func (db *DB) IgnoreTrack(t *Track) {
	if t == nil {
		return
	}
	key := trackKey(t.Root, t.RelPath)
	db.mu.Lock()
	for _, k := range db.data.Ignored {
		if k == key {
			db.mu.Unlock()
			return
		}
	}
	db.data.Ignored = append(db.data.Ignored, key)
	db.saveLocked()
	db.mu.Unlock()
}

func (db *DB) IsIgnored(key string) bool {
	db.mu.RLock()
	defer db.mu.RUnlock()
	for _, k := range db.data.Ignored {
		if k == key {
			return true
		}
	}
	return false
}

// UnignorePrefix 摘掉某个目录范围内的「不再收录」记录（folder-view/recover 用）。
// 客户端只给 guid，而曲目已从索引里删掉、guid 反查不回路径，所以按目录范围恢复：
// root 必填，sub 为空表示整个曲库，否则匹配该目录及其子目录。
func (db *DB) UnignorePrefix(root, sub string) int {
	if root == "" {
		return 0
	}
	prefix := trackKey(root, "")
	sub = strings.Trim(sub, "/")
	if sub != "" {
		prefix = trackKey(root, sub)
	}
	db.mu.Lock()
	keep := db.data.Ignored[:0]
	removed := 0
	for _, k := range db.data.Ignored {
		hit := k == prefix || strings.HasPrefix(k, prefix+"/")
		if sub == "" {
			hit = strings.HasPrefix(k, prefix)
		}
		if hit {
			removed++
			continue
		}
		keep = append(keep, k)
	}
	db.data.Ignored = keep
	if removed > 0 {
		db.saveLocked()
	}
	db.mu.Unlock()
	return removed
}

// Reindex 在批量写入结束后调用一次，重建专辑/艺术家/收藏索引并落盘。
func (db *DB) Reindex() {
	db.mu.Lock()
	db.reindexLocked()
	db.saveLocked()
	db.mu.Unlock()
}

// canonicalAlbumName 归一化专辑显示名：折叠空白差异，把「空 / 未知 / Unknown」
// 统一成「未知专辑」。
//
// 为什么必须统一：专辑是按「名字+艺人」算 ID 的，Album="" 与 Album="未知专辑"
// 会各算一个 ID，于是同一批歌在专辑页裂成两张同名的「未知专辑」卡片，
// 每张都只挂一半的曲目。
func canonicalAlbumName(album string) string {
	name := strings.Join(strings.Fields(album), " ")
	if albumUnknown(name) {
		return "未知专辑"
	}
	return name
}

// albumGroupID 是专辑的聚合键。除了 canonicalAlbumName 的归一，还要 trim 专辑艺人：
// 远端标签里 " 周杰伦" 和 "周杰伦" 是同一个人的两张专辑，聚合到一张才对。
func albumGroupID(albumArtist, album string) string {
	return shortID(normKey(strings.TrimSpace(albumArtist), canonicalAlbumName(album)))
}

// AlbumCoverKey 取某张专辑里已经存在的封面 key。
// 新入库的曲目靠它复用同专辑的封面，不必再走一次联网拉图。
func (db *DB) AlbumCoverKey(albumID string) string {
	if albumID == "" {
		return ""
	}
	db.mu.RLock()
	defer db.mu.RUnlock()
	for _, t := range db.byAlbum[albumID] {
		if t.CoverKey != "" {
			return t.CoverKey
		}
	}
	return ""
}

// AlbumOnlineCover 返回这张专辑里第一首「在线虚拟曲目」的源站封面地址。
// 虚拟曲目没有本地文件，AlbumCoverKey 永远是空，专辑页就只能画灰音符；
// 有源站封面时前端走 /api/proxy/image 中转，跟歌单封面是同一条路。
func (db *DB) AlbumOnlineCover(albumID string) string {
	if albumID == "" {
		return ""
	}
	db.mu.RLock()
	defer db.mu.RUnlock()
	for _, t := range db.byAlbum[albumID] {
		if t.OnlineCover != "" {
			return t.OnlineCover
		}
	}
	return ""
}

// reindexLocked 从 tracks 重新推导专辑/艺术家索引。
// 每次增删改后都整体重建，代价 O(n)，换来索引永不与曲目漂移。
func (db *DB) reindexLocked() {
	db.byID = make(map[string]*Track, len(db.data.Tracks))
	db.byAlbum = map[string][]*Track{}
	db.byArtist = map[string][]*Track{}
	albums := map[string]*Album{}
	artists := map[string]*Artist{}

	// 去重：同一首歌（艺人+标题+时长误差 5 秒内）只保留质量最好的一份。
	// 重复来源很常见：同一首歌既在"下载目录"又在"在线"，或者重复下载了两次。
	best := map[string]*Track{}
	dedupe := db.data.Settings.Dedupe
	for _, t := range db.data.Tracks {
		t.Hidden = false
		if !dedupe {
			continue
		}
		k := dedupeKey(t)
		cur := best[k]
		if cur == nil || betterQuality(t, cur) {
			best[k] = t
		}
	}
	for _, t := range db.data.Tracks {
		if !dedupe {
			break
		}
		k := dedupeKey(t)
		if best[k] != nil && best[k].ID != t.ID {
			t.Hidden = true
		}
	}

	for _, t := range db.data.Tracks {
		db.byID[t.ID] = t
		if t.Hidden {
			continue // 重复副本不进专辑/艺术家统计，否则数量会虚高
		}
		aa := t.AlbumArtist
		if aa == "" {
			aa = t.Artist
		}
		// 专辑归属以源站/标签给的字段为准，不按歌名推断归并：源站说它是哪张专辑，
		// 专辑页上就是哪张（单曲的专辑名等于歌名时，就是一张一张的单曲专辑）。
		//
		// 注意这里只算「展示用的专辑名」，**不回写 t.Album**：早先直接
		// t.Album = displayAlbumName(...) 把展示名写进了库，一次并「单曲」就
		// 把十首曲目的源专辑名永久改成「单曲」，源数据被自己的展示逻辑污染。
		albumName := displayAlbumName(t.Album, t.Title)
		albumID := albumGroupID(aa, albumName)
		artistID := shortID(normKey(aa, ""))
		t.AlbumID = albumID
		t.ArtistID = artistID

		db.byAlbum[albumID] = append(db.byAlbum[albumID], t)
		db.byArtist[artistID] = append(db.byArtist[artistID], t)

		al := albums[albumID]
		if al == nil {
			owner := fallback(aa, "未知艺术家")
			al = &Album{ID: albumID, Name: albumName, Artist: owner, Year: t.Year, Genre: t.Genre, AddedAt: t.AddedAt}
			albums[albumID] = al
		}
		al.TrackCount++
		al.Duration += t.Duration
		if al.CoverKey == "" && t.CoverKey != "" {
			al.CoverKey = t.CoverKey
		}
		if al.Year == 0 {
			al.Year = t.Year
		}
		if al.Genre == "" {
			al.Genre = t.Genre
		}
		if t.AddedAt > al.AddedAt {
			al.AddedAt = t.AddedAt
		}

		ar := artists[artistID]
		if ar == nil {
			ar = &Artist{ID: artistID, Name: fallback(aa, "未知艺术家")}
			artists[artistID] = ar
		}
		ar.TrackCount++
		if ar.CoverKey == "" && t.CoverKey != "" {
			ar.CoverKey = t.CoverKey
		}
	}
	for id, ts := range db.byAlbum {
		sortTracks(ts)
		if al := albums[id]; al != nil && al.CoverKey == "" {
			for _, t := range ts {
				if t.CoverKey != "" {
					al.CoverKey = t.CoverKey
					break
				}
			}
		}
	}
	albumSet := map[string]map[string]bool{}
	for _, al := range albums {
		aid := shortID(normKey(al.Artist, ""))
		if albumSet[aid] == nil {
			albumSet[aid] = map[string]bool{}
		}
		albumSet[aid][al.ID] = true
	}
	for id, ar := range artists {
		ar.AlbumCount = len(albumSet[id])
	}

	db.albums = db.albums[:0]
	for _, al := range albums {
		db.albums = append(db.albums, al)
	}
	sort.Slice(db.albums, func(i, j int) bool {
		if db.albums[i].AddedAt != db.albums[j].AddedAt {
			return db.albums[i].AddedAt > db.albums[j].AddedAt
		}
		return db.albums[i].Name < db.albums[j].Name
	})

	db.artists = db.artists[:0]
	for _, ar := range artists {
		db.artists = append(db.artists, ar)
	}
	sort.Slice(db.artists, func(i, j int) bool { return db.artists[i].Name < db.artists[j].Name })

	// 清理指向已消失曲目的收藏/歌单条目
	for id := range db.data.Favorites {
		if db.byID[id] == nil {
			delete(db.data.Favorites, id)
		}
	}
	for user, favs := range db.data.FavoritesByUser {
		for id := range favs {
			if db.byID[id] == nil {
				delete(favs, id)
			}
		}
		if len(favs) == 0 {
			delete(db.data.FavoritesByUser, user)
		}
	}
	for _, p := range db.data.Playlists {
		keep := p.TrackIDs[:0]
		for _, id := range p.TrackIDs {
			if db.byID[id] != nil {
				keep = append(keep, id)
			}
		}
		p.TrackIDs = keep
	}
	if len(db.data.History) > 500 {
		db.data.History = db.data.History[len(db.data.History)-500:]
	}
}

// ---- 设置 ----

func (db *DB) Settings() Settings {
	db.mu.RLock()
	st := db.data.Settings
	db.mu.RUnlock()
	// 老库没有新字段时补默认值，让调用方永远拿到可用配置
	applySettingsDefaults(&st)
	return st
}

func (db *DB) Dir() string { return filepath.Dir(db.path) }

// TrackIDByPath 用落盘路径反查曲目 id（下载入库后建歌单用）。
func (db *DB) TrackIDByPath(path string) string {
	db.mu.RLock()
	defer db.mu.RUnlock()
	for _, t := range db.data.Tracks {
		if t.Path == path {
			return t.ID
		}
	}
	return ""
}

// onlineRefKey 是「在线曲目 → 本地文件」索引的 key：源名小写 + NUL + 在线 id。
// NUL 不会出现在任何一方的取值里，拼起来不会歧义。
func onlineRefKey(source, id string) string {
	return strings.ToLower(strings.TrimSpace(source)) + "\x00" + strings.TrimSpace(id)
}

// SetOnlineRef 记下「这条在线曲目已经下载到哪个文件」，供播放时本地优先。
// 下载记录只保留最近 200 条、会被裁掉，不能当长期索引，所以单独存这张表。
func (db *DB) SetOnlineRef(source, id, path string) {
	source, id, path = strings.TrimSpace(source), strings.TrimSpace(id), strings.TrimSpace(path)
	if source == "" || id == "" || path == "" {
		return
	}
	key := onlineRefKey(source, id)
	db.mu.Lock()
	defer db.mu.Unlock()
	if db.data.OnlineRefs == nil {
		db.data.OnlineRefs = map[string]string{}
	}
	if db.data.OnlineRefs[key] == path {
		return
	}
	db.data.OnlineRefs[key] = path
	db.saveSoonLocked()
}

// LocalTrackForOnline 返回同一首在线曲目已经入库的本地曲目；没有则 nil。
// 只在「确实是同一首」（同源同 id）时命中，不做标题/歌手猜测，避免放错歌。
func (db *DB) LocalTrackForOnline(source, id string) *Track {
	key := onlineRefKey(source, id)
	db.mu.RLock()
	defer db.mu.RUnlock()
	path := db.data.OnlineRefs[key]
	if path == "" {
		return nil
	}
	for _, t := range db.byID {
		if t.Path == path && t.OnlineSource == "" {
			return copyTrack(t)
		}
	}
	return nil
}

// BackfillOnlineRefs 给「在线曲目 → 已下载的本地文件」补建映射。
//
// 老版本的下载流程没把 source/id 记进 onlineRefs（下载记录里只有
// name/singer/path），于是库里有成对的「虚拟在线曲目 + 已落盘本地曲目」，
// 但播放时 LocalTrackForOnline 查不到，只能先去取链、卡两三秒才回落到本地。
// 这里按「标题 + 歌手」把这类成对关系补上；同一键命中多首本地文件就跳过
// （宁可慢一点，也不放错歌）。重复调用无副作用，返回新补的条数。
func (db *DB) BackfillOnlineRefs() int {
	db.mu.Lock()
	defer db.mu.Unlock()
	if db.data.OnlineRefs == nil {
		db.data.OnlineRefs = map[string]string{}
	}
	locals := make(map[string][]string, len(db.data.Tracks))
	for _, t := range db.data.Tracks {
		if t.Path == "" || t.OnlineSource != "" {
			continue
		}
		if k := refMatchKey(t.Title, t.Artist); k != "" {
			locals[k] = append(locals[k], t.Path)
		}
	}
	n := 0
	for _, t := range db.data.Tracks {
		if t.OnlineSource == "" || t.OnlineID == "" {
			continue
		}
		key := onlineRefKey(t.OnlineSource, t.OnlineID)
		if db.data.OnlineRefs[key] != "" {
			continue
		}
		paths := locals[refMatchKey(t.Title, t.Artist)]
		if len(paths) != 1 {
			continue
		}
		db.data.OnlineRefs[key] = paths[0]
		n++
	}
	if n > 0 {
		db.saveSoonLocked()
	}
	return n
}

// refMatchKey 把「标题 + 歌手」归一成比对键：大小写、空白与常见括号标点
// 不参与比较，避免「弱水三千 (0.8xDJ版)」和全角括号版本对不上。
func refMatchKey(title, artist string) string {
	f := func(s string) string {
		return strings.Map(func(r rune) rune {
			switch r {
			case ' ', '\t', '\u3000', '-', '_', '.', '·', '（', '）', '(', ')', '[', ']', '【', '】':
				return -1
			}
			return r
		}, strings.ToLower(strings.TrimSpace(s)))
	}
	t := f(title)
	if t == "" {
		return ""
	}
	return t + "|" + f(artist)
}

func (db *DB) SetSettings(s Settings) {
	db.mu.Lock()
	db.data.Settings = s
	// 索引依赖设置（比如是否按文件夹聚合），所以要先重建再落盘。
	// 以前是「落盘 → 重建 → 再落盘」：一次勾选写两遍全库，还都是持锁全量 Marshal。
	db.reindexLocked()
	db.saveLocked()
	db.mu.Unlock()
}

func (db *DB) ClearTokens() {
	db.mu.Lock()
	db.data.Tokens = map[string]Token{}
	db.saveLocked()
	db.mu.Unlock()
}

// ClearTokensFor 只清掉某个用户的登录态（多用户下「退出所有设备」不能踢别人）。
func (db *DB) ClearTokensFor(name string) {
	db.mu.Lock()
	defer db.mu.Unlock()
	changed := false
	for tok, t := range db.data.Tokens {
		if t.User == name {
			delete(db.data.Tokens, tok)
			changed = true
		}
	}
	if changed {
		db.saveLocked()
	}
}

func (db *DB) RenameUser(oldName, newName string) bool {
	db.mu.Lock()
	defer db.mu.Unlock()
	u := db.data.Users[oldName]
	if u == nil || oldName == newName {
		return false
	}
	if _, exists := db.data.Users[newName]; exists {
		return false
	}
	delete(db.data.Users, oldName)
	u.Name = newName
	db.data.Users[newName] = u
	for tok, t := range db.data.Tokens {
		if t.User == oldName {
			t.User = newName
			db.data.Tokens[tok] = t
		}
	}
	// 收藏与历史都以用户名为归属，改名必须一起迁，否则等于丢数据。
	if favs, ok := db.data.FavoritesByUser[oldName]; ok {
		db.data.FavoritesByUser[newName] = favs
		delete(db.data.FavoritesByUser, oldName)
	}
	for i := range db.data.History {
		if db.data.History[i].User == oldName {
			db.data.History[i].User = newName
		}
	}
	db.saveLocked()
	return true
}

// ---- 用户角色与老库迁移 ----

// migrateLocked 老库向后兼容（调用方持写锁；返回是否有改动）：
//  1. 没有任何管理员时，把最早创建的用户提升为管理员——历史版本只有
//     `admin` 一个账号，role 字段不存在，这里补上语义；
//  2. 补齐 createdAt；
//  3. 旧的公共收藏 Favorites 整体归到默认用户名下，公开历史补 User 字段。
func (db *DB) migrateLocked() bool {
	if db.data.FavoritesByUser == nil {
		db.data.FavoritesByUser = map[string]map[string]int64{}
	}
	changed := false
	// 口令字段迁移：老库存的是 base64(明文)，这里就地加密，并顺手算出弱口令标记。
	for _, u := range db.data.Users {
		if u == nil {
			continue
		}
		if needsSeal(u.Enc) {
			if plain, ok := openSecret(u.Enc); ok {
				u.Enc = sealSecret(plain)
			} else {
				// 解不出来（手工改坏 / 外部导入）：清掉，不让它继续以明文形态存在。
				u.Enc = ""
			}
			changed = true
		}
		if plain, ok := openSecret(u.Enc); ok {
			if weak := isWeakPassword(plain); u.WeakPassword != weak {
				u.WeakPassword = weak
				changed = true
			}
		}
	}
	now := time.Now().Unix()
	admins := 0
	for _, u := range db.data.Users {
		if u != nil && u.Admin {
			admins++
		}
	}
	if admins == 0 {
		if oldest := db.oldestUserLocked(); oldest != nil {
			oldest.Admin = true
			changed = true
		}
	}
	for _, u := range db.data.Users {
		if u != nil && u.CreatedAt == 0 {
			u.CreatedAt = now
			changed = true
		}
	}
	owner := db.defaultOwnerLocked()
	if owner != "" {
		if len(db.data.Favorites) > 0 {
			dst := db.data.FavoritesByUser[owner]
			if dst == nil {
				dst = map[string]int64{}
			}
			for id, at := range db.data.Favorites {
				if _, ok := dst[id]; !ok {
					dst[id] = at
				}
			}
			db.data.FavoritesByUser[owner] = dst
			db.data.Favorites = map[string]int64{}
			changed = true
		}
		for i := range db.data.History {
			if db.data.History[i].User == "" {
				db.data.History[i].User = owner
				changed = true
			}
		}
	}
	return changed
}

// migrate 在载入后跑一次迁移并落盘。
func (db *DB) migrate() {
	db.mu.Lock()
	defer db.mu.Unlock()
	if db.migrateLocked() {
		db.saveLocked()
	}
}

// ensureAdminsLocked 兜底：从备份重载（ReloadFromDisk）不走 OpenDB，
// 读用户/鉴权前再跑一次，保证任何路径下都至少有一个管理员。
func (db *DB) ensureAdminsLocked() {
	if db.migrateLocked() {
		db.saveLocked()
	}
}

// oldestUserLocked 找出创建时间最早的用户（时间相同按名字，保证确定性）。
func (db *DB) oldestUserLocked() *User {
	var best *User
	for _, u := range db.data.Users {
		if u == nil {
			continue
		}
		if best == nil || u.CreatedAt < best.CreatedAt ||
			(u.CreatedAt == best.CreatedAt && u.Name < best.Name) {
			best = u
		}
	}
	return best
}

// defaultOwnerLocked 是「没有登录用户上下文」时的归属（compat/subsonic 等旧调用点）：
// 优先取创建最早的管理员，其次取最早的用户。
func (db *DB) defaultOwnerLocked() string {
	var best *User
	for _, u := range db.data.Users {
		if u == nil || !u.Admin {
			continue
		}
		if best == nil || u.CreatedAt < best.CreatedAt ||
			(u.CreatedAt == best.CreatedAt && u.Name < best.Name) {
			best = u
		}
	}
	if best == nil {
		best = db.oldestUserLocked()
	}
	if best == nil {
		return ""
	}
	return best.Name
}

func fallback(s, def string) string {
	if s == "" {
		return def
	}
	return s
}

// ---- 查询 ----

// 以下三个 copyX 是「查询出口一律给副本」的基础。Track/Album/Artist 全是标量
// 字段，值拷贝就是深拷贝；Playlist 额外带一个 TrackIDs 切片，要单独复制。
// 以前 Snapshot 只复制了外层切片、元素仍指向活对象：调用方（HTTP 序列化、
// 前端聚合）一边读、扫描/入库一边改，既会读到半更新的字段，也是 data race。
func copyTrack(t *Track) *Track {
	if t == nil {
		return nil
	}
	c := *t
	return &c
}

func copyAlbum(a *Album) *Album {
	if a == nil {
		return nil
	}
	c := *a
	return &c
}

func copyArtist(a *Artist) *Artist {
	if a == nil {
		return nil
	}
	c := *a
	return &c
}

func copyPlaylist(p *Playlist) *Playlist {
	if p == nil {
		return nil
	}
	c := *p
	if p.TrackIDs != nil {
		c.TrackIDs = append([]string(nil), p.TrackIDs...)
	}
	return &c
}

func copyTracks(in []*Track) []*Track {
	if len(in) == 0 {
		return nil
	}
	out := make([]*Track, len(in))
	for i, t := range in {
		out[i] = copyTrack(t)
	}
	return out
}

func (db *DB) Snapshot() (tracks []*Track, albums []*Album, artists []*Artist) {
	db.mu.RLock()
	defer db.mu.RUnlock()
	tracks = copyTracks(db.data.Tracks)
	albums = make([]*Album, len(db.albums))
	for i, a := range db.albums {
		albums[i] = copyAlbum(a)
	}
	artists = make([]*Artist, len(db.artists))
	for i, a := range db.artists {
		artists[i] = copyArtist(a)
	}
	return tracks, albums, artists
}

// Track 返回曲目副本：调用方可以在返回值上随便改，库里的对象不受影响。
// 需要落盘改动时仍然走 UpsertTrack（它按 ID 覆盖），不要指望改指针就生效。
func (db *DB) Track(id string) *Track {
	db.mu.RLock()
	defer db.mu.RUnlock()
	return copyTrack(db.byID[id])
}

func (db *DB) Album(id string) (*Album, []*Track) {
	db.mu.RLock()
	defer db.mu.RUnlock()
	for _, a := range db.albums {
		if a.ID == id {
			return copyAlbum(a), copyTracks(db.byAlbum[id])
		}
	}
	return nil, nil
}

func (db *DB) Artist(id string) (*Artist, []*Track, []*Album) {
	db.mu.RLock()
	defer db.mu.RUnlock()
	var ar *Artist
	for _, a := range db.artists {
		if a.ID == id {
			ar = a
			break
		}
	}
	if ar == nil {
		return nil, nil, nil
	}
	var albums []*Album
	for _, al := range db.albums {
		if shortID(normKey(al.Artist, "")) == id {
			albums = append(albums, copyAlbum(al))
		}
	}
	return copyArtist(ar), copyTracks(db.byArtist[id]), albums
}

func (db *DB) Stats() map[string]any {
	db.mu.RLock()
	defer db.mu.RUnlock()
	var dur int
	formats := map[string]int{}
	visible := 0
	for _, t := range db.data.Tracks {
		if t.Hidden {
			continue
		}
		visible++
		dur += t.Duration
		formats[t.Format]++
	}
	return map[string]any{
		"tracks":   visible,
		"hidden":   len(db.data.Tracks) - visible,
		"albums":   len(db.albums),
		"artists":  len(db.artists),
		"duration": dur,
		"formats":  formats,
		"scan":     db.data.LastScan,
	}
}

// ---- 收藏 / 歌单 / 历史 / 用户 ----

// favoriteIDsLocked 复制某个用户的收藏（调用方持锁）。
func (db *DB) favoriteIDsLocked(user string) map[string]int64 {
	src := db.data.FavoritesByUser[user]
	out := make(map[string]int64, len(src))
	for k, v := range src {
		out[k] = v
	}
	return out
}

// FavoriteIDsFor 返回指定用户的收藏（trackId → 收藏时间）。
func (db *DB) FavoriteIDsFor(user string) map[string]int64 {
	db.mu.RLock()
	defer db.mu.RUnlock()
	return db.favoriteIDsLocked(user)
}

// FavoriteIDs 兼容旧调用点（compat.go / subsonic.go）：没有登录用户上下文时，
// 读默认用户（第一个管理员）的收藏，保持升级前的行为。
func (db *DB) FavoriteIDs() map[string]int64 {
	db.mu.RLock()
	defer db.mu.RUnlock()
	return db.favoriteIDsLocked(db.defaultOwnerLocked())
}

// SetOnlineCover 补一条「在线虚拟曲目」的源站封面地址。
// 早期收藏/导入没有记这个字段，库里那些曲目在歌单里都是灰占位；
// 只往空值里写，已经有了就不覆盖。
func (db *DB) SetOnlineCover(id, cover string) bool {
	cover = strings.TrimSpace(cover)
	if id == "" || cover == "" {
		return false
	}
	db.mu.Lock()
	defer db.mu.Unlock()
	t := db.byID[id]
	if t == nil || t.OnlineSource == "" || strings.TrimSpace(t.OnlineCover) != "" {
		return false
	}
	t.OnlineCover = cover
	db.saveLocked()
	return true
}

// SetOnlineMeta 用源站回填虚拟曲目的专辑名与歌手，并立刻重算专辑/艺人索引。
// 只动这两个字段，不碰文件名与在线 id。
func (db *DB) SetOnlineMeta(id, album, singer string) bool {
	album = strings.TrimSpace(album)
	singer = strings.TrimSpace(singer)
	if id == "" || (album == "" && singer == "") {
		return false
	}
	db.mu.Lock()
	defer db.mu.Unlock()
	t := db.byID[id]
	if t == nil || strings.TrimSpace(t.OnlineSource) == "" {
		return false
	}
	changed := false
	if album != "" && album != t.Album {
		t.Album = album
		changed = true
	}
	if singer != "" && singer != t.Artist {
		t.Artist = singer
		changed = true
	}
	if !changed {
		return false
	}
	db.reindexLocked()
	db.saveLocked()
	return true
}

// SetFavoriteFor 设置某个用户的收藏。
func (db *DB) SetFavoriteFor(user, trackID string, on bool) bool {
	db.mu.Lock()
	defer db.mu.Unlock()
	if db.byID[trackID] == nil {
		return false
	}
	if db.data.FavoritesByUser == nil {
		db.data.FavoritesByUser = map[string]map[string]int64{}
	}
	favs := db.data.FavoritesByUser[user]
	if favs == nil {
		favs = map[string]int64{}
		db.data.FavoritesByUser[user] = favs
	}
	if on {
		favs[trackID] = time.Now().Unix()
	} else {
		delete(favs, trackID)
		if len(favs) == 0 {
			delete(db.data.FavoritesByUser, user)
		}
	}
	db.saveLocked()
	return true
}

// SetFavorite 兼容旧调用点：写到默认用户名下。
func (db *DB) SetFavorite(trackID string, on bool) bool {
	db.mu.RLock()
	owner := db.defaultOwnerLocked()
	db.mu.RUnlock()
	return db.SetFavoriteFor(owner, trackID, on)
}

func (db *DB) Playlists() []*Playlist {
	db.mu.RLock()
	defer db.mu.RUnlock()
	out := make([]*Playlist, len(db.data.Playlists))
	for i, p := range db.data.Playlists {
		out[i] = copyPlaylist(p)
	}
	return out
}

func (db *DB) Playlist(id string) (*Playlist, []*Track) {
	db.mu.RLock()
	defer db.mu.RUnlock()
	for _, p := range db.data.Playlists {
		if p.ID == id {
			var ts []*Track
			for _, tid := range p.TrackIDs {
				if t := db.byID[tid]; t != nil {
					ts = append(ts, copyTrack(t))
				}
			}
			return copyPlaylist(p), ts
		}
	}
	return nil, nil
}

func (db *DB) CreatePlaylist(name, owner string) *Playlist {
	db.mu.Lock()
	defer db.mu.Unlock()
	now := time.Now().Unix()
	p := &Playlist{ID: shortID(name + time.Now().String()), Name: name, Owner: owner, CreatedAt: now, UpdatedAt: now}
	db.data.Playlists = append(db.data.Playlists, p)
	db.saveLocked()
	return copyPlaylist(p)
}

// UpdatePlaylist 在写锁内改歌单。mutate 必须是纯内存操作：
// 回调里调 db 的任何方法（如 db.Track）会二次加锁——RWMutex 不可重入，直接死锁。
// 需要查曲目就先在外面查好，把结果闭包进去（见 compat.go 的 valid/missing 写法）。
func (db *DB) UpdatePlaylist(id string, mutate func(*Playlist) bool) bool {
	db.mu.Lock()
	defer db.mu.Unlock()
	for _, p := range db.data.Playlists {
		if p.ID == id {
			if !mutate(p) {
				return false
			}
			p.UpdatedAt = time.Now().Unix()
			keep := p.TrackIDs[:0]
			for _, tid := range p.TrackIDs {
				if db.byID[tid] != nil {
					keep = append(keep, tid)
				}
			}
			p.TrackIDs = keep
			db.saveLocked()
			return true
		}
	}
	return false
}

func (db *DB) DeletePlaylist(id string) bool {
	db.mu.Lock()
	defer db.mu.Unlock()
	for i, p := range db.data.Playlists {
		if p.ID == id {
			db.data.Playlists = append(db.data.Playlists[:i], db.data.Playlists[i+1:]...)
			db.saveLocked()
			return true
		}
	}
	return false
}

func (db *DB) AddHistory(e HistoryEntry) {
	db.mu.Lock()
	defer db.mu.Unlock()
	// 同一首歌连续播放（30 分钟内）只更新最后一条，避免"最近播放"里
	// 反复出现同一首；间隔久了再听才算新的一条记录。多用户下只和自己的
	// 最后一条比，否则 A 听过的歌会把 B 的记录冲掉。
	if n := len(db.data.History); n > 0 {
		last := db.data.History[n-1]
		if last.User == e.User && last.TrackID == e.TrackID && e.At-last.At < 1800 {
			db.data.History[n-1] = e
			db.saveSoonLocked()
			return
		}
	}
	db.data.History = append(db.data.History, e)
	if len(db.data.History) > 500 {
		db.data.History = db.data.History[len(db.data.History)-500:]
	}
	db.saveSoonLocked()
}

// ---- 在线下载记录 ----

func (db *DB) AddDownload(d Download) {
	db.mu.Lock()
	defer db.mu.Unlock()
	if strings.TrimSpace(d.ID) == "" {
		d.ID = newDownloadID()
	}
	db.data.Downloads = append(db.data.Downloads, d)
	if len(db.data.Downloads) > 200 {
		db.data.Downloads = db.data.Downloads[len(db.data.Downloads)-200:]
	}
	db.saveSoonLocked()
}

func (db *DB) Downloads(limit int) []map[string]any {
	db.mu.RLock()
	defer db.mu.RUnlock()
	if limit <= 0 || limit > 200 {
		limit = 50
	}
	out := make([]map[string]any, 0, limit)
	for i := len(db.data.Downloads) - 1; i >= 0 && len(out) < limit; i-- {
		d := db.data.Downloads[i]
		item := map[string]any{
			"id": d.ID, "name": d.Name, "singer": d.Singer, "album": d.Album, "source": d.Source,
			"path": d.Path, "bytes": d.Bytes, "at": d.At, "ok": d.OK, "error": d.Error,
		}
		// 下载完成后扫描入库，按路径回查曲目 id，前端可以直接播
		if d.Path != "" {
			for _, t := range db.data.Tracks {
				if t.Path == d.Path {
					item["trackId"] = t.ID
					item["coverKey"] = t.CoverKey
					break
				}
			}
		}
		out = append(out, item)
	}
	return out
}

func (db *DB) ClearDownloads() {
	db.mu.Lock()
	defer db.mu.Unlock()
	db.data.Downloads = nil
	db.saveLocked()
}

// downloadSeq 只增不减，配合纳秒时间戳保证记录 id 唯一。
// 只在 AddDownload 里（已持 db.mu）自增，不需要额外加锁。
var downloadSeq int64

// newDownloadID 给下载记录生成一个短标识（时间戳 + 序号）。
// 不用曲目 id：同一首歌可以下很多次，每次都是一条独立记录。
func newDownloadID() string {
	downloadSeq++
	return fmt.Sprintf("dl%d-%d", time.Now().UnixNano(), downloadSeq)
}

// DeleteDownload 按 id 删一条记录，返回被删的那条（用于「连文件一起删」）。
// 老记录没有 id 时按 name+at+path 兜底匹配，避免界面上一堆删不掉的僵尸行。
func (db *DB) DeleteDownload(id string) (Download, bool) {
	db.mu.Lock()
	defer db.mu.Unlock()
	id = strings.TrimSpace(id)
	if id == "" {
		return Download{}, false
	}
	for i, d := range db.data.Downloads {
		if d.ID != id {
			continue
		}
		db.data.Downloads = append(db.data.Downloads[:i], db.data.Downloads[i+1:]...)
		db.saveLocked()
		return d, true
	}
	return Download{}, false
}

// DownloadsRaw 返回记录的副本（含 path），给「清空并删文件」用。
func (db *DB) DownloadsRaw() []Download {
	db.mu.RLock()
	defer db.mu.RUnlock()
	out := make([]Download, len(db.data.Downloads))
	copy(out, db.data.Downloads)
	return out
}

// DownloadStats 统计记录条数：total 全部、ok 成功、failed 失败。
func (db *DB) DownloadStats() (total, ok, failed int) {
	db.mu.RLock()
	defer db.mu.RUnlock()
	for _, d := range db.data.Downloads {
		total++
		if d.OK {
			ok++
		} else {
			failed++
		}
	}
	return total, ok, failed
}

// History 返回全部用户的历史（兼容旧调用点）。
func (db *DB) History(limit int) []map[string]any {
	return db.HistoryFor("", limit)
}

// HistoryFor 返回某个用户的历史；user 为空表示不过滤。
func (db *DB) HistoryFor(user string, limit int) []map[string]any {
	db.mu.RLock()
	defer db.mu.RUnlock()
	if limit <= 0 || limit > 200 {
		limit = 50
	}
	out := make([]map[string]any, 0, limit)
	seen := map[string]bool{}
	for i := len(db.data.History) - 1; i >= 0 && len(out) < limit; i-- {
		h := db.data.History[i]
		if user != "" && h.User != user {
			continue
		}
		if seen[h.TrackID] {
			continue // 同一首只保留最近一次
		}
		t := db.byID[h.TrackID]
		if t == nil {
			continue
		}
		seen[h.TrackID] = true
		out = append(out, map[string]any{"track": t, "at": h.At, "source": h.Source, "position": h.Position})
	}
	return out
}

func (db *DB) User(name string) *User {
	db.mu.RLock()
	defer db.mu.RUnlock()
	u := db.data.Users[name]
	if u == nil {
		return nil
	}
	cp := *u
	return &cp
}

// Users 返回全部用户的副本（按名字排序）。调用方拿到的是快照，
// 改它不会影响库里的对象。
func (db *DB) Users() []*User {
	db.mu.RLock()
	defer db.mu.RUnlock()
	out := make([]*User, 0, len(db.data.Users))
	for _, u := range db.data.Users {
		if u == nil {
			continue
		}
		cp := *u
		out = append(out, &cp)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Name < out[j].Name })
	return out
}

func (db *DB) PutUser(u *User) {
	db.mu.Lock()
	defer db.mu.Unlock()
	if old := db.data.Users[u.Name]; old != nil {
		// 更新场景（改密码）：角色与创建时间不能被零值覆盖
		if u.CreatedAt == 0 {
			u.CreatedAt = old.CreatedAt
		}
		if old.Admin && !u.Admin && db.adminCountLocked() <= 1 {
			u.Admin = true // 唯一管理员不能通过这种写法把自己降级
		}
	}
	if u.CreatedAt == 0 {
		u.CreatedAt = time.Now().Unix()
	}
	// 第一个用户必须是管理员（首次启动、测试建库都走这里）
	if db.adminCountLocked() == 0 {
		u.Admin = true
	}
	db.data.Users[u.Name] = u
	db.saveLocked()
}

// adminCountLocked 数管理员个数（调用方持锁）。
func (db *DB) adminCountLocked() int {
	n := 0
	for _, u := range db.data.Users {
		if u != nil && u.Admin {
			n++
		}
	}
	return n
}

func (db *DB) PutToken(tok string, t Token) {
	db.mu.Lock()
	defer db.mu.Unlock()
	db.data.Tokens[tok] = t
	db.saveLocked()
}

// DeleteToken 立即作废单个 token（登出用）。
func (db *DB) DeleteToken(tok string) {
	db.mu.Lock()
	defer db.mu.Unlock()
	if _, ok := db.data.Tokens[tok]; !ok {
		return
	}
	delete(db.data.Tokens, tok)
	db.saveLocked()
}

func (db *DB) TokenUser(tok string) (string, bool) {
	db.mu.RLock()
	defer db.mu.RUnlock()
	t, ok := db.data.Tokens[tok]
	if !ok || t.ExpiresAt < time.Now().Unix() {
		return "", false
	}
	return t.User, true
}

// AnyToken 随便挑一个还在有效期的会话 token：进程内部自访问（预热在线直链）
// 拼不出带着 Authorization 的请求，只能借客户端存在库里的 token 过鉴权。
func (db *DB) AnyToken() string {
	db.mu.RLock()
	defer db.mu.RUnlock()
	now := time.Now().Unix()
	for tok, t := range db.data.Tokens {
		if t.ExpiresAt >= now {
			return tok
		}
	}
	return ""
}

// DeleteTokensOf 吊销某个用户的全部 token，keep 指定的那个不动（改密时保留当前会话）。
// 返回实际删掉的条数，方便调用方打日志。
func (db *DB) DeleteTokensOf(user, keep string) int {
	db.mu.Lock()
	defer db.mu.Unlock()
	n := 0
	for tok, t := range db.data.Tokens {
		if tok == keep || t.User != user {
			continue
		}
		delete(db.data.Tokens, tok)
		n++
	}
	if n > 0 {
		db.saveLocked()
	}
	return n
}

func (db *DB) LastScan() ScanState {
	db.mu.RLock()
	defer db.mu.RUnlock()
	return db.data.LastScan
}

func (db *DB) setLastScan(s ScanState) {
	db.mu.Lock()
	db.data.LastScan = s
	db.saveLocked()
	db.mu.Unlock()
}
