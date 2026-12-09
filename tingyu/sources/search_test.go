package sources

import (
	"context"
	"errors"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

// fakeSource 是可编程测试源：搜索/解析的行为由用例临时注入。
// 注册名带 t- 前缀，和真实源分开，避免误命中。
type fakeSource struct {
	name    string
	search  func(ctx context.Context, kw string, limit int) ([]Song, error)
	resolve func(ctx context.Context, s Song) (string, error)
}

func (f fakeSource) Name() string { return f.name }

func (f fakeSource) Search(ctx context.Context, kw string, limit int) ([]Song, error) {
	if f.search == nil {
		return nil, nil
	}
	return f.search(ctx, kw, limit)
}

func (f fakeSource) Resolve(ctx context.Context, s Song) (string, error) {
	if f.resolve == nil {
		return "", ErrNoURL
	}
	return f.resolve(ctx, s)
}

func TestSearchAllMergesSourcesAndIsolatesFailures(t *testing.T) {
	Register(fakeSource{name: "t-ok1", search: func(context.Context, string, int) ([]Song, error) {
		return []Song{{ID: "1", Name: "稻香"}, {ID: "2", Name: "晴天"}}, nil
	}})
	Register(fakeSource{name: "t-ok2", search: func(context.Context, string, int) ([]Song, error) {
		return []Song{{ID: "9", Name: "稻香 (Live)"}}, nil
	}})
	Register(fakeSource{name: "t-bad", search: func(context.Context, string, int) ([]Song, error) {
		return nil, errors.New("源站 403")
	}})

	got := SearchAll(context.Background(), "稻香", 5, "t-ok1", "t-bad", "t-ok2")
	if len(got) != 3 {
		t.Fatalf("三个源应合并成 3 条，实际 %d: %+v", len(got), got)
	}
	// 单源挂掉不能带走整批结果，并且 Song.Source 要能补上，ResolveFirst 靠它找源
	for _, s := range got {
		if s.Source == "" {
			t.Fatalf("Song.Source 没补齐: %+v", s)
		}
	}
}

func TestSearchAllRespectsParentDeadline(t *testing.T) {
	// 用一个故意挂死的源验证：父 ctx 到点后必须立刻回来，不能干等 8s 单源超时。
	Register(fakeSource{name: "t-hang", search: func(ctx context.Context, _ string, _ int) ([]Song, error) {
		<-ctx.Done()
		return nil, ctx.Err()
	}})
	ctx, cancel := context.WithTimeout(context.Background(), 200*time.Millisecond)
	defer cancel()
	start := time.Now()
	got := SearchAll(ctx, "x", 5, "t-hang")
	if len(got) != 0 {
		t.Fatalf("挂死的源不该有结果: %+v", got)
	}
	if el := time.Since(start); el > 2*time.Second {
		t.Fatalf("父 ctx 超时后没有及时返回，耗时 %v", el)
	}
}

func TestSearchAllUnknownSourceIgnored(t *testing.T) {
	// 前端 localStorage 里可能留着早下线的源名，不能因此报错或阻塞
	if got := SearchAll(context.Background(), "x", 5, "t-not-exist"); got != nil {
		t.Fatalf("未知源应返回空: %+v", got)
	}
}

func TestResolveFirstFallsThroughToNextCandidate(t *testing.T) {
	Register(fakeSource{name: "t-r-fail", resolve: func(context.Context, Song) (string, error) {
		return "", ErrNoURL
	}})
	Register(fakeSource{name: "t-r-ok", resolve: func(context.Context, Song) (string, error) {
		return "  https://cdn.example/a.mp3 ", nil
	}})

	songs := []Song{{Source: "t-r-fail", ID: "1"}, {Source: "t-r-ok", ID: "2"}}
	picked, link, err := ResolveFirst(context.Background(), songs, 0) // 0 = 全部候选
	if err != nil {
		t.Fatalf("第二个候选应成功: %v", err)
	}
	if picked.ID != "2" || link != "https://cdn.example/a.mp3" {
		t.Fatalf("返回的候选/直链不对: %+v %q", picked, link)
	}

	// tries=1 只允许试第一个，必须失败且不越界
	if _, _, err := ResolveFirst(context.Background(), songs, 1); !errors.Is(err, ErrNoURL) {
		t.Fatalf("tries=1 时应返回 ErrNoURL，实际 %v", err)
	}
}

func TestResolveFirstAllFailKeepsReasons(t *testing.T) {
	var calls int32
	Register(fakeSource{name: "t-r-err", resolve: func(context.Context, Song) (string, error) {
		atomic.AddInt32(&calls, 1)
		return "", errors.New("直链为空\n第二行细节")
	}})

	_, _, err := ResolveFirst(context.Background(), []Song{{Source: "t-r-err", ID: "7"}}, 0)
	if !errors.Is(err, ErrNoURL) {
		t.Fatalf("全失败应能 errors.Is ErrNoURL，实际 %v", err)
	}
	if calls != 1 {
		t.Fatalf("每个候选只应解析一次，实际 %d", calls)
	}
	msg := err.Error()
	if !strings.Contains(msg, "t-r-err:7") {
		t.Fatalf("错误摘要应带候选标识: %q", msg)
	}
	// 多行报错压成一行，避免把整段栈写进接口响应
	if strings.Contains(msg, "第二行细节") {
		t.Fatalf("错误摘要应只留首行: %q", msg)
	}

	// 空列表也要是可判定的 ErrNoURL，而不是 panic
	if _, _, err := ResolveFirst(context.Background(), nil, 3); !errors.Is(err, ErrNoURL) {
		t.Fatalf("空候选应返回 ErrNoURL，实际 %v", err)
	}
}
