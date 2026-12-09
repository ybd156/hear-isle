package main

// P1-25：查询接口不能把库里的活对象交出去。
// 以前 Snapshot 只复制外层切片、元素仍是同一批 *Track，HTTP 序列化读到的是
// 扫描/入库正在改的字段（半更新值），并发下也是 data race。这里逐条钉住
// 「改返回值不影响库」。

import (
	"path/filepath"
	"testing"
)

func TestSnapshotReturnsDetachedCopies(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	db.UpsertTrack(&Track{ID: "t1", Path: filepath.Join(dir, "a.flac"), Root: dir, RelPath: "a.flac", Title: "原标题", Artist: "原艺人"})
	db.Reindex()

	tracks, albums, artists := db.Snapshot()
	if len(tracks) == 0 {
		t.Fatal("快照是空的")
	}
	tracks[0].Title = "被调用方改掉"
	tracks[0].Artist = "被调用方改掉"
	if len(albums) > 0 {
		albums[0].Name = "被调用方改掉"
	}
	if len(artists) > 0 {
		artists[0].Name = "被调用方改掉"
	}

	again, alb2, art2 := db.Snapshot()
	if got := again[0].Title; got != "原标题" {
		t.Fatalf("改快照不该影响库：Title=%q", got)
	}
	if len(alb2) > 0 && alb2[0].Name == "被调用方改掉" {
		t.Fatal("改快照里的专辑影响了库")
	}
	if len(art2) > 0 && art2[0].Name == "被调用方改掉" {
		t.Fatal("改快照里的艺术家影响了库")
	}
}

func TestTrackLookupReturnsDetachedCopy(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	db.UpsertTrack(&Track{ID: "t1", Path: filepath.Join(dir, "a.mp3"), Root: dir, RelPath: "a.mp3", Title: "原标题", Bitrate: 320})
	db.Reindex()

	t1 := db.Track("t1")
	if t1 == nil {
		t.Fatal("查不到刚写入的曲目")
	}
	t1.Title = "改掉"
	t1.Bitrate = 1
	t1.Hidden = true

	t2 := db.Track("t1")
	if t2.Title != "原标题" || t2.Bitrate != 320 || t2.Hidden {
		t.Fatalf("Track() 交出去的是活指针：%+v", t2)
	}
}

func TestPlaylistAccessorsReturnDetachedCopies(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	db.UpsertTrack(&Track{ID: "t1", Path: filepath.Join(dir, "a.mp3"), Root: dir, RelPath: "a.mp3", Title: "歌"})
	db.Reindex()
	p := db.CreatePlaylist("我的歌单", "admin")
	if p == nil || p.ID == "" {
		t.Fatal("建歌单失败")
	}
	db.UpdatePlaylist(p.ID, func(pl *Playlist) bool {
		pl.TrackIDs = append(pl.TrackIDs, "t1")
		return true
	})

	got, ts := db.Playlist(p.ID)
	if got == nil || len(ts) != 1 {
		t.Fatalf("歌单内容不对：%+v len(ts)=%d", got, len(ts))
	}
	got.Name = "改掉"
	got.TrackIDs[0] = "篡改"
	ts[0].Title = "改掉"

	again, ts2 := db.Playlist(p.ID)
	if again.Name != "我的歌单" {
		t.Fatalf("改副本影响了库里的歌单名：%q", again.Name)
	}
	if len(again.TrackIDs) != 1 || again.TrackIDs[0] != "t1" {
		t.Fatalf("TrackIDs 仍是共享切片：%v", again.TrackIDs)
	}
	if ts2[0].Title != "歌" {
		t.Fatalf("歌单里的曲目是活指针：%q", ts2[0].Title)
	}

	for _, pl := range db.Playlists() {
		pl.Name = "改掉"
	}
	for _, pl := range db.Playlists() {
		if pl.Name == "改掉" {
			t.Fatal("Playlists() 交出去的是活指针")
		}
	}
}

// User() 同理：口令字段也在里面，交出去活指针等于允许调用方顺手改掉摘要。
func TestUserLookupReturnsDetachedCopy(t *testing.T) {
	dir := t.TempDir()
	db, err := OpenDB(dir)
	if err != nil {
		t.Fatal(err)
	}
	u := &User{Name: "bob", Admin: true}
	u.setPassword("pw-123456")
	db.PutUser(u)

	got := db.User("bob")
	if got == nil {
		t.Fatal("查不到用户")
	}
	got.Admin = false
	got.Hash = "篡改"

	again := db.User("bob")
	if !again.Admin || again.Hash == "篡改" {
		t.Fatalf("User() 交出去的是活指针：%+v", again)
	}
}
