package main

// 回收站钩子的失败语义：只有「用户明确关掉回收站」才允许回落成直接删除。
// 其他任何失败（磁盘满、权限、跨卷移动失败）都必须把错误抛回去、文件原样留着，
// 否则一次误删就是不可恢复的永久删除。

import (
	"errors"
	"os"
	"path/filepath"
	"testing"
)

func TestRemoveOrTrashDoesNotFallBackToDelete(t *testing.T) {
	dir := t.TempDir()
	p := filepath.Join(dir, "a.mp3")
	if err := os.WriteFile(p, []byte("audio"), 0o644); err != nil {
		t.Fatal(err)
	}

	SetTrashHook(func(string) error { return errors.New("回收站写入失败: 磁盘已满") })
	t.Cleanup(func() { SetTrashHook(nil) })

	if err := removeOrTrash(p); err == nil {
		t.Fatal("回收站失败时必须返回错误，不能静默成功")
	}
	if _, err := os.Stat(p); err != nil {
		t.Fatalf("回收站失败时文件必须还在: %v", err)
	}

	// 用户明确关掉回收站：这一种情况才允许直接删除
	SetTrashHook(func(string) error { return errTrashSkipped })
	if err := removeOrTrash(p); err != nil {
		t.Fatalf("errTrashSkipped 应回落为直接删除: %v", err)
	}
	if _, err := os.Stat(p); !os.IsNotExist(err) {
		t.Fatalf("回落删除后文件应不存在: %v", err)
	}
}
