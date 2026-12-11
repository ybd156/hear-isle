package main

import "testing"

// 在线收藏的虚拟曲目只有源站封面地址（OnlineCover）、没有本地封面文件。
// 以前 compat 的 coverId 只认 CoverKey，于是官方 App 的「最近播放」「最近添加专辑」
// 全是灰占位；这里守住「虚拟 coverId 一定发得出来」这条契约。
func TestCompatCoverIDForVirtualTracks(t *testing.T) {

	local := &Track{ID: "aaaa1111", Title: "晴天", Artist: "周杰伦", Album: "叶惠美", CoverKey: "c1"}
	if got, want := compatTrackCoverID(local), "album_c1"; got != want {
		t.Fatalf("本地曲目 coverId = %q，期望 %q", got, want)
	}

	virtual := &Track{
		ID: "on63687192abcf49", Title: "游京 (奋斗进行曲)", Artist: "DJ筱轩",
		Album: "游京", OnlineSource: "netease", OnlineID: "2662577418",
		OnlineCover: "https://p1.music.126.net/x.jpg",
	}
	if got, want := compatTrackCoverID(virtual), "online_on63687192abcf49"; got != want {
		t.Fatalf("虚拟曲目 coverId = %q，期望 %q", got, want)
	}
	// 只有 source 没有封面地址时不能凭空造 id，否则客户端会一直请求 404。
	bare := &Track{ID: "ondeadbeef", OnlineSource: "kuwo", OnlineID: "1"}
	if got := compatTrackCoverID(bare); got != "" {
		t.Fatalf("无封面虚拟曲目 coverId = %q，期望空", got)
	}

	// 专辑：本地有 CoverKey 用文件，否则用虚拟专辑 id（compatCover 会去第一首曲目上找图）。
	if got, want := compatAlbumCoverID(&Album{ID: "alb1", CoverKey: "k9"}), "album_k9"; got != want {
		t.Fatalf("本地专辑 coverId = %q，期望 %q", got, want)
	}
	if got, want := compatAlbumCoverID(&Album{ID: "alb2"}), "onlinealbum_alb2"; got != want {
		t.Fatalf("虚拟专辑 coverId = %q，期望 %q", got, want)
	}
}

// 曲目对象里的 album.coverId 与顶层 coverId 必须是同一个值（客户端两处都会读）。
func TestCompatTrackObjUsesOnlineCover(t *testing.T) {
	tr := &Track{
		ID: "on63687192abcf49", Title: "游京 (奋斗进行曲)", Artist: "DJ筱轩", Album: "游京",
		Duration: 231, Format: "mp3", OnlineSource: "netease", OnlineID: "2662577418",
		OnlineCover: "https://p1.music.126.net/x.jpg",
	}
	obj := compatTrackObj(tr, nil)
	if got, _ := obj["coverId"].(string); got != "online_on63687192abcf49" {
		t.Fatalf("顶层 coverId = %q", got)
	}
	album, _ := obj["album"].(map[string]any)
	if got, _ := album["coverId"].(string); got != "online_on63687192abcf49" {
		t.Fatalf("album.coverId = %q", got)
	}
}
