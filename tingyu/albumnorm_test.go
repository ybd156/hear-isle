package main

import (
	"strings"
	"testing"
)

// 专辑名只做无损规整：源站给什么就是什么，绝不按歌名推断「这是单曲」再归并。
func TestDisplayAlbumName(t *testing.T) {
	cases := []struct{ album, title, want string }{
		// 源站把单曲的专辑名写成歌名：原样保留，不合并
		{"游京", "游京", "游京"},
		{"燕无歇", "燕无歇", "燕无歇"},
		{"弱水三千（DJ苏熠鸣版）", "弱水三千 (DJ苏熠鸣版)", "弱水三千（DJ苏熠鸣版）"},
		// 专辑名与歌名只差版本括注：也原样保留
		{"半壶纱（DJ版）", "半壶纱", "半壶纱（DJ版）"},
		{"鸳鸯戏DJ", "鸳鸯戏", "鸳鸯戏DJ"},
		// 真专辑保持原样
		{"叶惠美", "晴天", "叶惠美"},
		// 空/垃圾 -> 未知专辑（唯一兜底）
		{"", "某首歌", "未知专辑"},
		{"Unknown", "某首歌", "未知专辑"},
	}
	for _, c := range cases {
		if got := displayAlbumName(c.album, c.title); got != c.want {
			t.Errorf("displayAlbumName(%q,%q)=%q want %q", c.album, c.title, got, c.want)
		}
	}
}

func TestAlbumCompareKey(t *testing.T) {
	if albumCompareKey("弱水三千（DJ苏熠鸣版）") != albumCompareKey("弱水三千 (dj苏熠鸣版)") {
		t.Fatal("全半角括号/大小写应当视为同一个比较键")
	}
	if albumCompareKey("叶惠美") == albumCompareKey("晴天") {
		t.Fatal("不同专辑不应得到同一个键")
	}
}

// 专辑页必须按源站给的专辑字段分组：同名专辑（不分艺人）合成一张，
// 专辑名不同的曲目各自成张，不做任何「单曲」归并。
func TestReindexKeepsSourceAlbums(t *testing.T) {
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	add := func(id, artist, album, title string) {
		db.UpsertTrack(&Track{
			ID: id, Path: "/tmp/" + id + ".flac", Artist: artist, Album: album,
			Title: title, Duration: 100, AddedAt: 100,
		})
	}
	add("s1", "蒋雪儿", "燕无歇", "燕无歇")
	add("s2", "蒋雪儿", "半壶纱（DJ版）", "半沙")
	add("s3", "蒋雪儿", "林深见鹿", "林深见鹿")
	add("s4", "刘珂矣", "壁上观", "壁上观")
	add("a1", "周杰伦", "叶惠美", "晴天")
	// 同一张专辑两首歌：必须并成一张，而不是一人一张
	add("a2", "周杰伦", "叶惠美", "以父之名")
	db.mu.Lock()
	db.reindexLocked()
	db.mu.Unlock()

	_, albums, _ := db.Snapshot()
	byName := map[string]*Album{}
	for _, al := range albums {
		byName[al.Name] = al
	}
	// 5 个不同专辑名 -> 5 张专辑；不做「单曲」合集
	if len(byName) != 5 {
		t.Fatalf("期望 5 张源专辑，实际 %d：%+v", len(byName), byName)
	}
	if _, ok := byName[SingleAlbumName]; ok {
		t.Fatalf("不应凭空出现「%s」合集：%+v", SingleAlbumName, byName)
	}
	if al := byName["叶惠美"]; al == nil || al.TrackCount != 2 {
		t.Fatalf("同专辑的两首应合成一张：%+v", byName["叶惠美"])
	}
	// 专辑名等于歌名的曲目原样成张
	for _, name := range []string{"燕无歇", "林深见鹿", "壁上观", "半壶纱（DJ版）"} {
		if byName[name] == nil || byName[name].TrackCount != 1 {
			t.Fatalf("源专辑 %q 应保留且只有 1 首：%+v", name, byName)
		}
	}
}

// 歌单封面：在线导入的歌单用源封面（走图片代理），本地歌单用第一首曲目的封面。
func TestPlaylistCoverURL(t *testing.T) {
	db, err := OpenDB(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	a := &API{db: db}
	db.UpsertTrack(&Track{ID: "t1", Path: "/tmp/t1.flac", Artist: "A", Album: "B", Title: "T", CoverKey: "abc123"})
	db.mu.Lock()
	db.reindexLocked()
	db.mu.Unlock()
	pl := db.CreatePlaylist("本地", "u1")
	db.UpdatePlaylist(pl.ID, func(p *Playlist) bool {
		p.TrackIDs = []string{"t1"}
		return true
	})
	db.mu.Lock()
	db.reindexLocked()
	db.mu.Unlock()
	// 空歌单没有封面
	empty := db.CreatePlaylist("空", "u1")
	if got := a.playlistCoverURL(empty); got != "" {
		t.Fatalf("空歌单不该有封面，得到 %q", got)
	}
	// 本地歌单：取第一首曲目的 coverKey
	local, _ := db.Playlist(pl.ID)
	if got := a.playlistCoverURL(local); got != "/api/cover/abc123" {
		t.Fatalf("本地歌单封面 = %q", got)
	}
	// 在线导入：源封面走代理（防盗链）
	db.UpdatePlaylist(pl.ID, func(p *Playlist) bool {
		p.Cover = "https://img.example.com/a.jpg"
		return true
	})
	fresh, _ := db.Playlist(pl.ID)
	got := a.playlistCoverURL(fresh)
	if !strings.HasPrefix(got, "/api/proxy/image?url=") || !strings.Contains(got, "img.example.com") {
		t.Fatalf("在线歌单封面应走图片代理，得到 %q", got)
	}
}
