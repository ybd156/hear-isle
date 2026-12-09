package main

import (
	"os"
	"path/filepath"
	"time"
)

// writeFileAtomic 在同目录建一个唯一临时文件，写完再 rename 到目标名。
//
// 之前封面缓存用固定的 "<目标>.tmp"：两个并发请求写同一个 key 时会共用同一个
// 临时文件——其中一方 rename 走之后，另一方还在往里写，读到的就是残缺图片，
// 而且后 rename 的那一方已经找不到 tmp（rename 失败）直接丢掉 key。
// CreateTemp 给每次写入一个独立名字，rename 才是「整份替换」的原子效果。
func writeFileAtomic(dir, name string, data []byte, perm os.FileMode) error {
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	f, err := os.CreateTemp(dir, name+".*.tmp")
	if err != nil {
		return err
	}
	tmp := f.Name()
	drop := func() {
		f.Close()
		os.Remove(tmp)
	}
	if _, err := f.Write(data); err != nil {
		drop()
		return err
	}
	if err := f.Sync(); err != nil {
		drop()
		return err
	}
	if err := f.Close(); err != nil {
		os.Remove(tmp)
		return err
	}
	if err := os.Chmod(tmp, perm); err != nil {
		os.Remove(tmp)
		return err
	}
	dst := filepath.Join(dir, name)
	// Windows 上两个 goroutine 同时 rename 到同一个目标时，MoveFileEx
	// 会返回 ERROR_ACCESS_DENIED（目标正被另一方替换）——这不是真失败。
	// 先重试几次，仍失败则看目标是否已经是一份同样大小的完整文件：
	// 是就认「别人写赢了」，否则才算错。
	var err2 error
	for i := 0; i < 3; i++ {
		if err2 = os.Rename(tmp, dst); err2 == nil {
			return nil
		}
		time.Sleep(time.Duration(5*(i+1)) * time.Millisecond)
	}
	if st, serr := os.Stat(dst); serr == nil && st.Size() == int64(len(data)) {
		os.Remove(tmp)
		return nil
	}
	os.Remove(tmp)
	return err2
}
