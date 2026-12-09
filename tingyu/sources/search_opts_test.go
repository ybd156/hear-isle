package sources

import (
	"context"
	"testing"
	"time"
)

// TestSearchAsyncOptsPassesLimitAndTimeout 验证设置页的两个值真的传到了源里：
// 单源条数 = opts.Limit，单源 ctx 截止时间来自 opts.Timeout（不是写死的 8s）。
func TestSearchAsyncOptsPassesLimitAndTimeout(t *testing.T) {
	var gotLimit int
	var gotWindow time.Duration
	Register(fakeSource{name: "t-opts", search: func(ctx context.Context, _ string, limit int) ([]Song, error) {
		gotLimit = limit
		if dl, ok := ctx.Deadline(); ok {
			gotWindow = time.Until(dl)
		}
		return []Song{{ID: "1", Name: "晴天"}}, nil
	}})

	got := SearchAllOpts(context.Background(), "晴天",
		SearchOpts{Limit: 37, Timeout: 5 * time.Second}, "t-opts")
	if len(got) != 1 {
		t.Fatalf("应拿到 1 条结果，实际 %d", len(got))
	}
	if gotLimit != 37 {
		t.Fatalf("传给源的 limit 应为设置值 37，实际 %d", gotLimit)
	}
	// 5s 预算，扣掉调度开销后应落在 (4s, 5s]
	if gotWindow <= 4*time.Second || gotWindow > 5*time.Second {
		t.Fatalf("单源超时应约 5s，实际 %v", gotWindow)
	}
}

// TestSearchAllOptsHonorsShortTimeout 验证单源超时确实生效：预算 200ms 就必须 200ms 左右放弃。
func TestSearchAllOptsHonorsShortTimeout(t *testing.T) {
	Register(fakeSource{name: "t-slow-opts", search: func(ctx context.Context, _ string, _ int) ([]Song, error) {
		<-ctx.Done()
		return nil, ctx.Err()
	}})

	start := time.Now()
	got := SearchAllOpts(context.Background(), "x",
		SearchOpts{Limit: 5, Timeout: 200 * time.Millisecond}, "t-slow-opts")
	el := time.Since(start)
	if len(got) != 0 {
		t.Fatalf("超时的源不该有结果: %+v", got)
	}
	if el > 2*time.Second {
		t.Fatalf("200ms 预算没有生效，耗时 %v", el)
	}
}

// TestSearchOptsTimeoutRules 覆盖按源收紧与整轮预算的换算规则。
func TestSearchOptsTimeoutRules(t *testing.T) {
	o := SearchOpts{Timeout: 6 * time.Second}
	if d := o.sourceTimeout("kuwo"); d != 6*time.Second {
		t.Fatalf("普通源应用统一预算 6s，实际 %v", d)
	}
	// gdstudio 常年不可达：即使用户把预算调到 30s，也只给它 3s
	if d := o.sourceTimeout("gdstudio"); d != slowSourceTimeout {
		t.Fatalf("gdstudio 应收紧到 %v，实际 %v", slowSourceTimeout, d)
	}
	// 用户把预算调得比 gdstudio 的判死时间还短时，以用户的为准
	short := SearchOpts{Timeout: time.Second}
	if d := short.sourceTimeout("gdstudio"); d != time.Second {
		t.Fatalf("用户预算更短时应以用户为准，实际 %v", d)
	}

	// 零值沿用历史默认：普通源 8s、网关源 3s
	zero := SearchOpts{}
	if d := zero.sourceTimeout("kuwo"); d != searchOneTimeout {
		t.Fatalf("默认单源超时应为 %v，实际 %v", searchOneTimeout, d)
	}
	if d := zero.sourceTimeout("gdstudio"); d != slowSourceTimeout {
		t.Fatalf("默认网关源超时应为 %v，实际 %v", slowSourceTimeout, d)
	}
	if d := zero.allTimeout(); d != searchAllTimeout {
		t.Fatalf("默认整轮预算应为 %v，实际 %v", searchAllTimeout, d)
	}

	// 单源预算 20s 时整轮不能还是 10s，否则设置被整轮预算吃掉
	big := SearchOpts{Timeout: 20 * time.Second}
	if d := big.allTimeout(); d != 22*time.Second {
		t.Fatalf("单源 20s 时整轮应为 22s，实际 %v", d)
	}
}

// TestLegacySearchAllStillUsesDefaults 老入口必须保持原行为（向后兼容）。
func TestLegacySearchAllStillUsesDefaults(t *testing.T) {
	var gotLimit int
	Register(fakeSource{name: "t-legacy", search: func(_ context.Context, _ string, limit int) ([]Song, error) {
		gotLimit = limit
		return []Song{{ID: "1", Name: "稻香"}}, nil
	}})
	if got := SearchAll(context.Background(), "稻香", 9, "t-legacy"); len(got) != 1 {
		t.Fatalf("老入口应正常返回，实际 %+v", got)
	}
	if gotLimit != 9 {
		t.Fatalf("老入口 limit 应原样透传，实际 %d", gotLimit)
	}
}
