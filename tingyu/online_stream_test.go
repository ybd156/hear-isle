package main

import (
	"strings"
	"testing"
	"time"
)

// 在线歌单「直接收藏」不该碰网络也不该落盘音频：只登记虚拟曲目 + 建歌单。
// 这里用 HTTP 层跑一遍，确认收藏成功后歌单里真的有歌（曾经踩过的坑是
// UpsertTrack 不更新 byID，UpdatePlaylist 收尾把 id 全过滤掉，歌单变空）。
func TestOnlineFavoriteCreatesPlayablePlaylist(t *testing.T) {
	env := newTestEnv(t)
	body := map[string]any{
		"name":   "在线收藏",
		"source": "kuwo",
		"tracks": []map[string]any{
			{"source": "kuwo", "id": "226555043", "name": "还在流浪", "singer": "周杰伦", "album": "最伟大的作品", "duration_s": 265},
			{"source": "kugou", "id": "abc123", "name": "晴天", "singer": "周杰伦", "album": "叶惠美", "duration_s": 269},
			{"source": "", "id": "", "name": "缺源的条目"},
		},
	}
	out := mustData(t, env, "POST", "/api/online/playlist/favorite", env.token, body, 200)
	if got := int(out["count"].(float64)); got != 2 {
		t.Fatalf("count = %d, want 2（缺 source/id 的条目应被跳过）", got)
	}
	plID, _ := out["playlistId"].(string)
	if plID == "" {
		t.Fatal("playlistId 为空")
	}

	pl := mustData(t, env, "GET", "/api/playlist/"+plID, env.token, nil, 200)
	playlist, _ := pl["playlist"].(map[string]any)
	ids, _ := playlist["trackIds"].([]any)
	if len(ids) != 2 {
		t.Fatalf("trackIds = %v, want 2 条", ids)
	}

	// 虚拟曲目要能被 db.Track 查到，且带 OnlineSource/OnlineID（播放分支靠它判路）
	for _, raw := range ids {
		id := raw.(string)
		if !strings.HasPrefix(id, "on") {
			t.Fatalf("虚拟曲目 id 应该以 on 开头，实际 %q", id)
		}
		tr := env.db.Track(id)
		if tr == nil {
			t.Fatalf("db.Track(%q) = nil", id)
		}
		if tr.OnlineSource == "" || tr.OnlineID == "" {
			t.Fatalf("虚拟曲目缺少在线标记：%+v", tr)
		}
		if tr.Path != "" {
			t.Fatalf("虚拟曲目不该有本地路径，实际 %q", tr.Path)
		}
	}

	// 同一首重复收藏不该产生第二条曲目
	again := mustData(t, env, "POST", "/api/online/playlist/favorite", env.token, map[string]any{
		"name":   "在线收藏 2",
		"tracks": []map[string]any{{"source": "kuwo", "id": "226555043", "name": "还在流浪", "singer": "周杰伦"}},
	}, 200)
	pl2 := mustData(t, env, "GET", "/api/playlist/"+again["playlistId"].(string), env.token, nil, 200)
	ids2 := pl2["playlist"].(map[string]any)["trackIds"].([]any)
	if len(ids2) != 1 || ids2[0].(string) != ids[0].(string) {
		t.Fatalf("同一首收藏两次应复用同一 id：got %v want %v", ids2, ids[0])
	}
}

// onlineTrackID 必须是稳定的：收藏顺序、请求重放都不该换 id，否则歌单会重复。
func TestOnlineTrackIDStable(t *testing.T) {
	a := onlineTrackID("kuwo", "226555043")
	b := onlineTrackID("KUWO", " 226555043 ")
	if a != b {
		t.Fatalf("同一首不同写法应得同一 id：%q vs %q", a, b)
	}
	if a == onlineTrackID("kugou", "226555043") {
		t.Fatal("不同源同 id 不能撞车")
	}
}

// 扫描 prune 不能把没有本地文件的虚拟曲目当成「文件被删」清掉。
func TestOnlineTracksSurviveScanPrune(t *testing.T) {
	env := newTestEnv(t)
	mustData(t, env, "POST", "/api/online/playlist/favorite", env.token, map[string]any{
		"name":   "在线收藏",
		"tracks": []map[string]any{{"source": "kuwo", "id": "777", "name": "虚拟歌", "singer": "某人", "duration_s": 200}},
	}, 200)
	var virtual string
	tracks, _, _ := env.db.Snapshot()
	for _, tr := range tracks {
		if tr.OnlineSource != "" {
			virtual = tr.ID
		}
	}
	if virtual == "" {
		t.Fatal("收藏后应有虚拟曲目")
	}
	env.sc.Start()
	deadline := time.Now().Add(20 * time.Second)
	for env.sc.State().Running && time.Now().Before(deadline) {
		time.Sleep(50 * time.Millisecond)
	}
	if env.db.Track(virtual) == nil {
		t.Fatal("扫描后虚拟曲目被 prune 删掉了")
	}
}
