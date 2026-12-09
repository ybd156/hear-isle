// sourcesmoke 是本项目验证「源到底能不能用」的唯一工具：一个源一行结论，
// 失败的源打印原始错误串，崩掉的源打印 panic 而不是把整个进程带走。
//
// 设计取向：输出要能直接粘进聊天当证据，所以每个源跑完立刻打印（长超时的源不会
// 卡住后面源的结果），最后再给一张汇总表用于对比。
package main

import (
	"context"
	"flag"
	"fmt"
	"os"
	"strings"
	"text/tabwriter"
	"time"
	"unicode/utf8"

	"tingyu/sources"
)

type outcome struct {
	name        string
	searchErr   error
	searchTook  time.Duration
	songs       []sources.Song
	resolveErr  error
	resolveTook time.Duration
	link        string
	panicked    bool
}

func main() {
	kw := flag.String("kw", "弱水三千", "搜索关键词")
	limit := flag.Int("limit", 5, "每个源返回条数上限")
	srcFlag := flag.String("sources", "", "逗号分隔的源名，缺省为已注册的全部源")
	timeout := flag.Duration("timeout", 15*time.Second, "单源单次调用（搜索/解析）超时")
	flag.Parse()

	var names []string
	if strings.TrimSpace(*srcFlag) == "" {
		names = sources.Names()
	} else {
		for _, s := range strings.Split(*srcFlag, ",") {
			if s = strings.TrimSpace(s); s != "" {
				names = append(names, s)
			}
		}
	}
	if len(names) == 0 {
		fmt.Fprintln(os.Stderr, "没有可测的源")
		os.Exit(2)
	}

	fmt.Printf("== sourcesmoke  关键词=%q  limit=%d  timeout=%s  源数=%d ==\n\n",
		*kw, *limit, timeout.String(), len(names))

	results := make([]*outcome, 0, len(names))
	for i, name := range names {
		r := runOne(name, *kw, *limit, *timeout)
		results = append(results, r)
		printOne(i+1, len(names), r)
	}

	printSummary(results)
}

// runOne 保护性地跑一个源：panic 收敛成一行错误（站点的 HTML 千奇百怪，
// 正则切出来的越界切片随时可能 panic，不能让它终止整轮验证）。
func runOne(name, kw string, limit int, timeout time.Duration) (out *outcome) {
	out = &outcome{name: name}
	defer func() {
		if p := recover(); p != nil {
			out.panicked = true
			if out.searchErr == nil {
				out.searchErr = fmt.Errorf("panic: %v", p)
			} else {
				out.resolveErr = fmt.Errorf("panic: %v", p)
			}
		}
	}()

	src, ok := sources.Get(name)
	if !ok {
		out.searchErr = fmt.Errorf("未注册的源（已注册：%s）", strings.Join(sources.Names(), ","))
		return out
	}

	{
		ctx, cancel := context.WithTimeout(context.Background(), timeout)
		start := time.Now()
		out.songs, out.searchErr = src.Search(ctx, kw, limit)
		out.searchTook = time.Since(start)
		cancel()
	}
	if out.searchErr != nil || len(out.songs) == 0 {
		return out
	}

	{
		ctx, cancel := context.WithTimeout(context.Background(), timeout)
		start := time.Now()
		link, err := src.Resolve(ctx, out.songs[0])
		out.resolveTook = time.Since(start)
		cancel()
		if err == nil && link == "" {
			err = fmt.Errorf("解析返回空链接")
		}
		out.link, out.resolveErr = link, err
	}
	return out
}

func printOne(idx, total int, r *outcome) {
	fmt.Printf("[%d/%d] %-9s 搜索 %6s  ", idx, total, r.name, fmtDur(r.searchTook))
	if r.searchErr != nil {
		fmt.Printf("失败: %v\n", r.searchErr)
		return
	}
	fmt.Printf("命中 %d 条\n", len(r.songs))
	// 只列前 3 条：再多也看不出差别，验证只要「字段有没有对上」。
	for i, s := range r.songs {
		if i >= 3 {
			break
		}
		album := s.Album
		if album == "" {
			album = "-"
		}
		fmt.Printf("        %d) %s | %s | %s | %ds\n", i+1, s.Name, orDash(s.Singer), album, s.Duration)
	}

	fmt.Printf("      解析 %6s  ", fmtDur(r.resolveTook))
	if r.resolveErr != nil {
		fmt.Printf("失败: %v\n", r.resolveErr)
	} else {
		fmt.Printf("OK  %s  (http=%v, 总长 %d)\n", truncate(r.link, 100),
			strings.HasPrefix(r.link, "http"), len(r.link))
	}
}

func printSummary(results []*outcome) {
	fmt.Println()
	tw := tabwriter.NewWriter(os.Stdout, 0, 0, 2, ' ', 0)
	fmt.Fprintln(tw, "来源\t搜索\t解析\t耗时")
	for _, r := range results {
		search := "ok"
		if r.searchErr != nil {
			search = "err"
		} else {
			search = fmt.Sprintf("ok(%d)", len(r.songs))
		}
		resolve := "ok"
		switch {
		case r.searchErr != nil:
			resolve = "-"
		case r.resolveErr != nil:
			resolve = "err"
		}
		fmt.Fprintf(tw, "%s\t%s\t%s\t%s\n", r.name, search, resolve,
			fmtDur(r.searchTook+r.resolveTook))
	}
	tw.Flush()

	okN := 0
	for _, r := range results {
		if r.searchErr == nil && r.resolveErr == nil {
			okN++
		}
	}
	fmt.Printf("\n全通 %d/%d\n", okN, len(results))
}

func orDash(s string) string {
	if strings.TrimSpace(s) == "" {
		return "-"
	}
	return s
}

// fmtDur 把耗时压成 3 位有效数字，避免汇总表里出现 1.234567s 这种噪声。
func fmtDur(d time.Duration) string {
	switch {
	case d <= 0:
		return "-"
	case d < time.Millisecond:
		return fmt.Sprintf("%dµs", d.Microseconds())
	case d < time.Second:
		return fmt.Sprintf("%dms", d.Milliseconds())
	default:
		return fmt.Sprintf("%.2fs", d.Seconds())
	}
}

// truncate 按字符（不是字节）截断，中文直链前缀里含 query 不会切出半个 UTF-8。
func truncate(s string, n int) string {
	if n <= 0 || len(s) <= n {
		return s
	}
	// 先按字节粗截，再逐字节回退到合法 UTF-8 边界，避免切出半个汉字。
	cut := s[:n]
	for len(cut) > 0 && !utf8.ValidString(cut) {
		cut = cut[:len(cut)-1]
	}
	return cut + "…"
}
