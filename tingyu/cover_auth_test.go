package main

// 封面接口的鉴权：key 是内容哈希，但「拿到一次就能反复从公网拉」仍然算泄漏，
// 而且会被图床/搜索引擎缓存。网页端 <img> 一直带 ?token=，所以收紧不影响页面。
// Subsonic 那条链路走自己的 u/t/s 认证并直接调 serveCoverKey，不受影响。

import "testing"

func TestCoverRequiresToken(t *testing.T) {
	env := newTestEnv(t)
	defer env.waitScan(t)

	tr := env.data(t, "GET", "/api/tracks?q=七里香", nil)
	items, _ := tr["items"].([]any)
	if len(items) == 0 {
		t.Fatal("测试素材里没有曲目")
	}
	first := items[0].(map[string]any)
	key, _ := first["coverKey"].(string)
	if key == "" {
		t.Fatal("测试素材没有内嵌封面，无法验证封面鉴权")
	}

	if code, _ := env.do(t, "GET", "/api/cover/"+key, "", nil); code != 401 {
		t.Fatalf("匿名取封面应 401，实际 %d", code)
	}
	code, body := env.do(t, "GET", "/api/cover/"+key+"?token="+env.token, "", nil)
	if code != 200 || len(body) < 100 {
		t.Fatalf("带 token 应取到封面，实际 %d len=%d", code, len(body))
	}
	// 查询式入口本身已挂 a.auth，这里再确认一次没被改坏
	if code, _ := env.do(t, "GET", "/api/cover/get?key="+key, env.token, nil); code != 200 {
		t.Fatalf("/api/cover/get 带 token 应 200，实际 %d", code)
	}
}
