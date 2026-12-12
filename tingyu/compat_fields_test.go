package main

import (
	"testing"
)

// 官方 App 的「歌曲信息」页：时间戳按秒解释（自己 ×1000），声道读顶层 channels。
// 以前给的是毫秒 + 缺顶层 channels，于是「添加日期」显示 58917 年、声道显示 "-"。
func TestCompatTrackObjTimeInSecondsAndChannels(t *testing.T) {
	tr := &Track{
		ID: "a35131e3856ecd69", Title: "游京 (奋斗进行曲)", Artist: "DJ筱轩",
		Channels: 2, SampleRate: 44100, Bitrate: 980, Format: "flac",
		AddedAt: 1797093098, Duration: 231,
	}
	obj := compatTrackObj(tr, nil)

	if got, want := obj["addedAt"], int64(1797093098); got != want {
		t.Fatalf("addedAt 必须是秒：%v，期望 %v", got, want)
	}
	for _, k := range []string{"createdAt", "newTrackAddedAt", "created_at", "added_at"} {
		if got, want := obj[k], int64(1797093098); got != want {
			t.Fatalf("%s 必须是秒：%v，期望 %v", k, got, want)
		}
	}
	if got := obj["channels"]; got != 2 {
		t.Fatalf("顶层 channels 必须给客户端：%v", got)
	}
	// duration 仍是毫秒（客户端按毫秒显示时长），别顺手改坏。
	if got, want := obj["duration"], int64(231000); got != want {
		t.Fatalf("duration 应为毫秒：%v，期望 %v", got, want)
	}
}

// 老数据里「下载过但没记 source/id」：按标题+歌手补建 在线→本地 映射。
func TestBackfillOnlineRefs(t *testing.T) {
	db := newTestDB(t)
	// 本地文件（没有 onlineSource/onlineId）
	db.UpsertTrack(&Track{ID: "local1", Path: "/music/a.flac", Title: "弱水三千 (0.8xDJ版)", Artist: "苏熠鸣"})
	// 同名的虚拟在线曲目
	db.UpsertTrack(&Track{ID: "on1", Title: "弱水三千 (0.8xDJ版)", Artist: "苏熠鸣", OnlineSource: "netease", OnlineID: "2614435703"})
	// 歧义样本：两首本地文件同名同歌手 → 不该猜
	db.UpsertTrack(&Track{ID: "local2", Path: "/music/b.flac", Title: "同名", Artist: "某人"})
	db.UpsertTrack(&Track{ID: "local3", Path: "/music/c.flac", Title: "同名", Artist: "某人"})
	db.UpsertTrack(&Track{ID: "on2", Title: "同名", Artist: "某人", OnlineSource: "netease", OnlineID: "999"})

	if n := db.BackfillOnlineRefs(); n != 1 {
		t.Fatalf("应补 1 条映射，实际 %d", n)
	}
	got := db.LocalTrackForOnline("netease", "2614435703")
	if got == nil || got.ID != "local1" {
		t.Fatalf("映射应指向 local1，实际 %+v", got)
	}
	if got := db.LocalTrackForOnline("netease", "999"); got != nil {
		t.Fatalf("同名多首时不该猜，实际 %+v", got)
	}
	// 重复跑不再新增
	if n := db.BackfillOnlineRefs(); n != 0 {
		t.Fatalf("重复调用应无新增，实际 %d", n)
	}
}
