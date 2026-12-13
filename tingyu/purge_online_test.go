package main

import (
	"encoding/json"
	"net/http"
	"testing"
)

// 删歌单必须顺手收回「只属于它」的在线虚拟曲目。
//
// 现场（2026-12-12）：用户把在线歌单删了，曲库仍留 22 条 on* 虚拟曲目——
// 它们 path 为空、点播放报「源站没给音频」、单删又找不到入口，只能手工清库。
// 判据要收紧：别的歌单还在用、或用户收藏过的，一首都不能碰。
func TestDeletePlaylistPurgesOrphanOnlineTrack(t *testing.T) {
	env := newOnlineEnv(t, stubSidecar(t).URL)
	api := env.api

	mk := func(id, title string) *Track {
		return &Track{
			ID: id, Title: title, Artist: "某歌手", Album: "某专辑",
			OnlineSource: "netease", OnlineID: "2662577418",
		}
	}
	api.db.AddOnlineTrack(mk("onaaaa1111", "共享曲"))
	api.db.AddOnlineTrack(mk("onbbbb2222", "独占曲"))
	api.db.AddOnlineTrack(mk("oncccc3333", "收藏曲"))
	api.db.AddOnlineTrack(mk("ondddd4444", "本地曲占位"))
	// 伪装成「本地文件曲目」的 on 前缀条目：真删歌单时它绝不能被当成虚拟曲目清掉
	if tr := api.db.Track("ondddd4444"); tr != nil {
		tr.Path = env.lib + "/a/x.mp3"
		// 必须走 AddOnlineTracks 重放一次：UpsertTrack 只改 data.Tracks，不动 byID
		// 索引，写进去的 Path 在 a.db.Track(id) 里根本看不到。
		api.db.AddOnlineTracks([]*Track{tr})
	}
	api.db.SetFavorite("oncccc3333", true)

	p1 := api.db.CreatePlaylist("共享歌单", "admin")
	p2 := api.db.CreatePlaylist("独占歌单", "admin")
	p3 := api.db.CreatePlaylist("收藏歌单", "admin")
	p4 := api.db.CreatePlaylist("本地歌单", "admin")
	add := func(pid string, ids ...string) {
		if !api.db.UpdatePlaylist(pid, func(p *Playlist) bool {
			p.TrackIDs = append(p.TrackIDs, ids...)
			return true
		}) {
			t.Fatalf("append tracks to %s failed", pid)
		}
	}
	add(p1.ID, "onaaaa1111")
	add(p2.ID, "onbbbb2222")
	add(p3.ID, "oncccc3333")
	add(p4.ID, "ondddd4444")
	add(p1.ID, "onbbbb2222") // 共享曲同时挂在 p1 上

	del := func(pid string) (purged int) {
		code, raw := env.do(t, http.MethodDelete, "/api/playlist/"+pid, env.token, nil)
		if code != 200 {
			t.Fatalf("delete playlist %s: status=%d body=%s", pid, code, raw)
		}
		var body struct {
			Data struct {
				Purged int `json:"purged"`
			} `json:"data"`
		}
		if err := json.Unmarshal(raw, &body); err != nil {
			t.Fatalf("bad json %s: %v", raw, err)
		}
		return body.Data.Purged
	}

	// p2 独占 onbbbb2222 —— 但同一首还在 p1，不能清
	if n := del(p2.ID); n != 0 {
		t.Fatalf("被别的歌单引用的曲目不该被清，purged=%d", n)
	}
	if api.db.Track("onbbbb2222") == nil {
		t.Fatal("共享的在线曲目被误删")
	}
	// p3 里的曲目被收藏 —— 不能清
	if n := del(p3.ID); n != 0 {
		t.Fatalf("收藏中的曲目不该被清，purged=%d", n)
	}
	if api.db.Track("oncccc3333") == nil {
		t.Fatal("收藏中的在线曲目被误删")
	}
	// p4 里挂的是真本地文件（即使 id 以 on 开头）—— 不能清
	if n := del(p4.ID); n != 0 {
		t.Fatalf("本地文件曲目不该被当成虚拟曲目清掉，purged=%d", n)
	}
	// p1 删掉后 onaaaa1111 与 onbbbb2222 都无人引用 —— 两首都清
	if pl, ts := api.db.Playlist(p1.ID); pl == nil || len(ts) != 2 {
		t.Fatalf("precondition: playlist=%v tracks=%d", pl != nil, len(ts))
	}
	if n := del(p1.ID); n != 2 {
		t.Fatalf("孤儿的在线曲目应被清 2 首，实际 purged=%d", n)
	}
	if tr := api.db.Track("onaaaa1111"); tr != nil {
		t.Fatalf("孤儿曲目仍在库里：%+v", tr)
	}
	if api.db.Track("onbbbb2222") != nil {
		t.Fatal("孤儿共享曲目仍在库里")
	}
	// 本地/收藏的还在
	if api.db.Track("ondddd4444") == nil || api.db.Track("oncccc3333") == nil {
		t.Fatal("不该删的条目被删了")
	}
}
