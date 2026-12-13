package main

import (
	"crypto/sha1"
	"encoding/hex"
	"sort"
	"strings"
)

// Track 是一首歌的完整投影。ID 由相对路径稳定推导，
// 重扫/重启/搬家（相对路径不变）都不会变，客户端可缓存。
type Track struct {
	ID            string `json:"id"`
	Path          string `json:"path"`
	Root          string `json:"root"`
	RelPath       string `json:"relPath"`
	Title         string `json:"title"`
	Artist        string `json:"artist"`
	AlbumArtist   string `json:"albumArtist"`
	Album         string `json:"album"`
	Genre         string `json:"genre"`
	Year          int    `json:"year"`
	TrackNo       int    `json:"trackNo"`
	DiscNo        int    `json:"discNo"`
	Duration      int    `json:"duration"`
	Bitrate       int    `json:"bitrate"`
	SampleRate    int    `json:"sampleRate"`
	Channels      int    `json:"channels"`
	BitsPerSample int    `json:"bitsPerSample"`
	Format        string `json:"format"`
	Size          int64  `json:"size"`
	MTime         int64  `json:"mtime"`
	CoverKey      string `json:"coverKey"`
	HasCover      bool   `json:"hasCover"`
	LyricPath     string `json:"lyricPath"`
	AddedAt       int64  `json:"addedAt"`
	// Hidden 标记同一首歌的重复副本（同艺人+标题+近似时长），
	// 默认不展示，带 ?dup=1 时才返回，避免列表里一首歌出现好几次。
	Hidden bool `json:"hidden,omitempty"`
	// OnlineSource / OnlineID 标记「在线虚拟曲目」：它没有本地文件，
	// 只记住源站（kuwo/kugou/qq/…）和那首歌的 id，播放时实时取流。
	// 有了它，在线歌单才能「直接加入我的歌单」而不必先整单下载。
	OnlineSource string `json:"onlineSource,omitempty"`
	OnlineID     string `json:"onlineId,omitempty"`
	// OnlineCover 是虚拟曲目在源站的封面地址（收藏/导入时顺手记下来）。
	// 虚拟曲目没有本地文件当然也没有 CoverKey，不记这一条，歌单里的
	// 小封面永远是灰色占位符——用户以为「封面没同步」。
	OnlineCover string `json:"onlineCover,omitempty"`

	// 运行时字段，不落盘
	AlbumID  string `json:"albumId"`
	ArtistID string `json:"artistId"`
}

type Album struct {
	ID       string `json:"id"`
	Name     string `json:"name"`
	Artist   string `json:"artist"`
	Year     int    `json:"year"`
	Genre    string `json:"genre"`
	CoverKey string `json:"coverKey"`
	// Cover 是「拿不到本地封面时」的兜底地址：在线虚拟曲目没有本地文件，
	// 专辑封面只能回落到源站图（经 /api/proxy/image 中转）。
	// 每次 handleAlbums 现算，不落盘（reindex 时会清空）。
	Cover      string `json:"cover,omitempty"`
	TrackCount int    `json:"trackCount"`
	Duration   int    `json:"duration"`
	AddedAt    int64  `json:"addedAt"`
}

type Artist struct {
	ID         string `json:"id"`
	Name       string `json:"name"`
	AlbumCount int    `json:"albumCount"`
	TrackCount int    `json:"trackCount"`
	CoverKey   string `json:"coverKey"`
}

type Playlist struct {
	ID        string   `json:"id"`
	Name      string   `json:"name"`
	Comment   string   `json:"comment"`
	Owner     string   `json:"owner"`
	TrackIDs  []string `json:"trackIds"`
	CreatedAt int64    `json:"createdAt"`
	UpdatedAt int64    `json:"updatedAt"`
	// Cover 是在线歌单自带的封面地址（只对「从在线歌单导入」的歌单有值）。
	// 本地歌单没有它，封面从第一首曲目的 CoverKey 派生，见 playlistCoverURL。
	Cover string `json:"cover,omitempty"`
}

type HistoryEntry struct {
	TrackID  string `json:"trackId"`
	At       int64  `json:"at"`
	Source   string `json:"source"`
	Position int    `json:"position"`
	// User 是这条记录属于谁。老库里为空 = 迁移前的公共历史，
	// 加载时会归到第一个管理员名下（见 store.go migrateLocked）。
	User string `json:"user,omitempty"`
}

// Download 是在线下载的一条记录（成功或失败都记，方便回头找）。
type Download struct {
	// ID 是删除单条记录用的稳定标识；老数据没有这个字段，读到空串时按「不可单删」处理。
	ID     string `json:"id,omitempty"`
	Name   string `json:"name"`
	Singer string `json:"singer"`
	Album  string `json:"album"`
	Source string `json:"source"`
	Path   string `json:"path"`
	Bytes  int64  `json:"bytes"`
	At     int64  `json:"at"`
	OK     bool   `json:"ok"`
	Error  string `json:"error,omitempty"`
}

// Settings 是可在网页里改的服务端设置（落盘，重启不丢）。
type Settings struct {
	ScanInterval     string `json:"scanInterval"`     // "30m" / "0" 关闭
	Dedupe           bool   `json:"dedupe"`           // 是否隐藏重复曲目
	TranscodeBitrate string `json:"transcodeBitrate"` // "192k"
	TranscodeFormat  string `json:"transcodeFormat"`  // mp3 / aac
	PreferSource     string `json:"preferSource"`     // 下载/试听优先源：netease/kuwo/migu/qq
	PreferFormat     string `json:"preferFormat"`     // 音质偏好：flac / mp3-320 / mp3-128 / any
	// 边听边存：试听解析出直链后，后台自动把这首下载入库（默认关）。
	AutoSavePreview bool `json:"autosave_preview"`

	// ---- 在线源与跨源兜底 ----
	CrossOff       bool     `json:"crossOff"`       // 关闭跨源兜底（默认开：本源没直链就去别的源找同名可播版本）
	CrossOrder     []string `json:"crossOrder"`     // 兜底尝试顺序，空=内置顺序
	SourceTimeout  int      `json:"sourceTimeout"`  // 单源超时（秒），0=默认 8
	SourceLimit    int      `json:"sourceLimit"`    // 单源返回条数上限，0=默认 50
	PreviewQuality string   `json:"previewQuality"` // 试听音质上限：auto / 320k / 128k
	LyricPrefer    string   `json:"lyricPrefer"`    // 歌词源优先：auto / netease / qq / kugou / kuwo / migu
	// LXOnly 取链只用洛雪自定义源：开了以后该源不再回落 Go 原生源、跨源兜底和 sidecar，
	// 脚本全挂就直接报错。只想用自己挑的脚本、不接受别的源串味时打开。
	LXOnly bool `json:"lxOnly"`

	// ---- 删除与回收站 ----
	DeleteMode string `json:"deleteMode"` // 删除文件时的默认选择：ask / lib / file
	TrashOff   bool   `json:"trashOff"`   // 关闭回收站（默认进回收站，30 天后清理）
	TrashDays  int    `json:"trashDays"`  // 回收站保留天数，0=默认 30

	// ---- 入库与刮削 ----
	FilenameRule   string `json:"filenameRule"`   // 文件名兜底规则：auto / split / title
	CoverEnrichOff bool   `json:"coverEnrichOff"` // 关闭入库后自动补封面（默认关=开着）
	LyricEnrichOff bool   `json:"lyricEnrichOff"` // 关闭入库后自动补歌词（默认关=开着）
	// ScrapeFields 记住上一次在刮削页勾选的字段，下次进页面沿用（空=用默认的封面+专辑）。
	// 存在服务端而不是 localStorage：同一个人换设备/换浏览器不必重勾。
	ScrapeFields []string `json:"scrapeFields"`
}

type User struct {
	Name string `json:"name"`
	Salt string `json:"salt"`
	Hash string `json:"hash"` // sha1(salt+":"+pw)
	Enc  string `json:"enc"`  // 加密后的口令（AES-GCM，见 secret.go），仅供 Subsonic / 兼容层校验
	// WeakPassword 标记「当前口令是弱口令」。口令可还原时由 Enc 算出并落盘，
	// 这样设置页的弱口令横幅不再需要每次都解一遍口令。
	WeakPassword bool `json:"weakPw,omitempty"`
	// Admin 标记管理员。老库没有该字段，加载时按「只有一个用户」
	// 或「没有任何管理员」把他提升管理员，保证向后兼容。
	Admin     bool  `json:"admin,omitempty"`
	CreatedAt int64 `json:"createdAt,omitempty"`
}

type Token struct {
	User      string `json:"user"`
	ExpiresAt int64  `json:"expiresAt"`
}

type ScanState struct {
	Running bool `json:"running"`
	// Stopping 表示「已请求停止、正在收尾」：界面据此把按钮切成「停止中…」，
	// 避免用户连点。Cancelled 是收尾后的最终结果。
	Stopping  bool   `json:"stopping,omitempty"`
	Cancelled bool   `json:"cancelled,omitempty"`
	StartedAt int64  `json:"startedAt"`
	EndedAt   int64  `json:"endedAt"`
	Total     int    `json:"total"`
	Done      int    `json:"done"`
	Added     int    `json:"added"`
	Updated   int    `json:"updated"`
	Removed   int    `json:"removed"`
	Failed    int    `json:"failed"`
	Error     string `json:"error"`
}

func sha1hex(s string) string {
	h := sha1.Sum([]byte(s))
	return hex.EncodeToString(h[:])
}

func shortID(s string) string { return sha1hex(s)[:16] }

func normKey(artist, album string) string {
	a := strings.ToLower(strings.TrimSpace(artist))
	b := strings.ToLower(strings.TrimSpace(album))
	if a == "" {
		a = "unknown artist"
	}
	if b == "" {
		b = "unknown album"
	}
	return a + "\x00" + b
}

// sortTracks 按 碟号→轨号→标题 排序，专辑内顺序即展示顺序。
func sortTracks(ts []*Track) {
	sort.SliceStable(ts, func(i, j int) bool {
		a, b := ts[i], ts[j]
		if a.DiscNo != b.DiscNo {
			return a.DiscNo < b.DiscNo
		}
		if a.TrackNo != b.TrackNo {
			return a.TrackNo < b.TrackNo
		}
		return strings.ToLower(a.Title) < strings.ToLower(b.Title)
	})
}
