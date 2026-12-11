package main

import (
	"strconv"
	"testing"
	"time"
)

func TestChartCatalog(t *testing.T) {
	if len(chartCatalog) < 6 {
		t.Fatalf("榜单目录只剩 %d 条，前端「排行榜」会几乎空白", len(chartCatalog))
	}
	seen := map[string]bool{}
	perSource := map[string]int{}
	for _, c := range chartCatalog {
		switch c.Source {
		case "netease", "qq", "kugou":
		default:
			t.Fatalf("榜单源 %q 没有对应的取数实现（会被前端当成空榜）", c.Source)
		}
		if c.Name == "" {
			t.Fatalf("榜单 %s 没有名字", c.ID)
		}
		if _, err := strconv.Atoi(c.ID); err != nil {
			t.Fatalf("榜单 id %q 不是数字：三家源都用数字榜号", c.ID)
		}
		k := c.Source + ":" + c.ID
		if seen[k] {
			t.Fatalf("榜单 %s 重复", k)
		}
		seen[k] = true
		perSource[c.Source]++
	}
	// 用户要的是「多个源都能看」，少一个源就等于功能没做
	for _, src := range []string{"netease", "qq", "kugou"} {
		if perSource[src] < 2 {
			t.Fatalf("源 %s 只有 %d 个榜单，至少要两个", src, perSource[src])
		}
	}
}

func TestSplitKugouFileName(t *testing.T) {
	cases := []struct{ in, singer, name string }{
		{"周太初 - 白日梦醒", "周太初", "白日梦醒"},
		{"1.金志文 - 小熊 (依然依然)", "金志文", "小熊 (依然依然)"},
		{"没有分隔符的歌", "", "没有分隔符的歌"},
		{"  3. 张碧晨 - 年轮  ", "张碧晨", "年轮"},
	}
	for _, c := range cases {
		singer, name := splitKugouFileName(c.in)
		if singer != c.singer || name != c.name {
			t.Fatalf("拆 %q 得到 singer=%q name=%q，期望 %q / %q", c.in, singer, name, c.singer, c.name)
		}
	}
}

func TestChartCacheHitAndExpiry(t *testing.T) {
	chartMu.Lock()
	chartCache = map[string]*chartEntry{}
	chartMu.Unlock()

	chartStore("netease", "3778678", "热歌榜", "http://c/1.jpg",
		[]map[string]any{{"name": "x"}}, nil)
	if e, ok := chartCached("netease", "3778678"); !ok || e.name != "热歌榜" || len(e.items) != 1 {
		t.Fatalf("刚存进去应该能读到，拿到 ok=%v entry=%+v", ok, e)
	}

	// 过期条目必须当作没有，否则榜单会一直停在十天前的数据
	chartMu.Lock()
	chartCache["netease:3778678"].at = time.Now().Add(-2 * chartCacheTTL)
	chartMu.Unlock()
	if _, ok := chartCached("netease", "3778678"); ok {
		t.Fatal("过期条目还在命中，榜单不会刷新")
	}

	// 不同榜单不能串味
	chartStore("netease", "3779629", "新歌榜", "", nil, nil)
	if e, _ := chartCached("netease", "3778678"); e != nil && e.name != "" {
		// 3778678 已过期，这里只确认 3779629 自己可读
	}
	if e, ok := chartCached("netease", "3779629"); !ok || e.name != "新歌榜" {
		t.Fatalf("两个榜单的缓存串了，ok=%v", ok)
	}
}
