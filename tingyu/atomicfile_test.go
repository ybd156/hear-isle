package main

// 封面缓存写入的并发安全：同一个 key 被并发请求时，之前用固定的
// "<目标>.tmp"，两个 goroutine 会写同一个临时文件，其中一个 rename 走之后
// 另一个还在写 → 落盘的是残缺图；后 rename 的一方还会直接失败丢 key。

import (
	"bytes"
	"os"
	"strings"
	"sync"
	"testing"
)

func TestCoverPutConcurrentSameKey(t *testing.T) {
	dir := t.TempDir()
	cs := OpenCovers(dir)

	// 造一段看起来像 JPEG 的内容（DetectContentType 只认前几个字节）
	data := bytes.Repeat([]byte{0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46}, 300)
	if len(data) < 128 {
		t.Fatal("测试数据太短")
	}

	const n = 16
	keys := make([]string, n)
	var wg sync.WaitGroup
	start := make(chan struct{})
	for i := 0; i < n; i++ {
		wg.Add(1)
		go func(i int) {
			defer wg.Done()
			<-start
			keys[i] = cs.Put(data)
		}(i)
	}
	close(start)
	wg.Wait()

	for i, k := range keys {
		if k == "" {
			t.Fatalf("第 %d 个并发 Put 返回空 key（tmp 被抢占后 rename 失败）", i)
		}
		if k != keys[0] {
			t.Fatalf("同样内容应得同一个 key：%q vs %q", k, keys[0])
		}
	}

	p, ok := cs.Path(keys[0])
	if !ok {
		t.Fatal("Put 之后 Path 查不到")
	}
	got, err := os.ReadFile(p)
	if err != nil {
		t.Fatalf("读回落盘文件失败：%v", err)
	}
	if !bytes.Equal(got, data) {
		t.Fatalf("落盘内容被并发写坏：%d 字节，期望 %d 字节", len(got), len(data))
	}

	entries, err := os.ReadDir(dir)
	if err != nil {
		t.Fatal(err)
	}
	for _, e := range entries {
		if strings.HasSuffix(e.Name(), ".tmp") {
			t.Fatalf("残留临时文件 %q", e.Name())
		}
	}
}

// writeFileAtomic 失败时不能留下半截目标文件。
func TestWriteFileAtomicReplacesWholeFile(t *testing.T) {
	dir := t.TempDir()
	if err := writeFileAtomic(dir, "a.bin", []byte("first"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := writeFileAtomic(dir, "a.bin", []byte("second-longer"), 0o644); err != nil {
		t.Fatal(err)
	}
	got, err := os.ReadFile(dir + string(os.PathSeparator) + "a.bin")
	if err != nil {
		t.Fatal(err)
	}
	if string(got) != "second-longer" {
		t.Fatalf("覆盖写结果不对：%q", got)
	}
}
