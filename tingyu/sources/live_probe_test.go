package sources

import (
	"context"
	"os"
	"testing"
	"time"
)

// TestLiveSources 是「真打网络」的探针，默认跳过：CI/离线环境不应依赖第三方站点。
// 用法：$env:LIVE_SOURCES='1'; go test ./sources -run TestLiveSources -v
// 关键词可用 LIVE_KEYWORD 覆盖。
func TestLiveSources(t *testing.T) {
	if os.Getenv("LIVE_SOURCES") == "" {
		t.Skip("设置 LIVE_SOURCES=1 才跑真实网络探针")
	}
	kw := os.Getenv("LIVE_KEYWORD")
	if kw == "" {
		kw = "弱水三千"
	}
	names := Names() // 全量跑一遍，任何一个源坏掉都能立刻看见
	if v := os.Getenv("LIVE_NAMES"); v != "" {
		names = []string{}
		for _, n := range splitComma(v) {
			names = append(names, n)
		}
	}
	for _, name := range names {
		s, ok := Get(name)
		if !ok {
			continue
		}
		t.Run(name, func(t *testing.T) {
			ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
			defer cancel()
			start := time.Now()
			songs, err := s.Search(ctx, kw, 3)
			cost := time.Since(start)
			if err != nil {
				t.Fatalf("%s 搜索失败（%s）：%v", name, cost.Round(time.Millisecond), err)
			}
			t.Logf("%s 搜索 %d 条，耗时 %s", name, len(songs), cost.Round(time.Millisecond))
			for i, sg := range songs {
				if i >= 3 {
					break
				}
				t.Logf("  #%d %s / %s / %s / %ds / extra=%v", i, sg.Name, sg.Singer, sg.Album, sg.Duration, sg.Extra)
			}
			if len(songs) == 0 {
				t.Fatalf("%s 返回 0 条（接口可能已改）", name)
			}
			rctx, rcancel := context.WithTimeout(context.Background(), 15*time.Second)
			defer rcancel()
			link, err := s.Resolve(rctx, songs[0])
			if err != nil {
				t.Fatalf("%s 取链失败：%v", name, err)
			}
			if len(link) > 110 {
				link = link[:110] + "…"
			}
			t.Logf("  link: %s", link)
		})
	}
}

func splitComma(s string) []string {
	var out []string
	cur := ""
	for _, r := range s {
		if r == ',' {
			if cur != "" {
				out = append(out, cur)
				cur = ""
			}
			continue
		}
		cur += string(r)
	}
	if cur != "" {
		out = append(out, cur)
	}
	return out
}
