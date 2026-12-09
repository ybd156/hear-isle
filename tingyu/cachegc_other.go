//go:build !windows

package main

import "errors"

// DiskFree 非 Windows 平台没有 GetDiskFreeSpaceExW（NAS/Docker 要 statfs）。
// 按接口约定返回 unsupported，调用方自行降级为「不按磁盘余量做决策」。
func DiskFree(path string) (int64, error) {
	return 0, errors.New("unsupported")
}

// isLockedErr 非 Windows 平台没有共享冲突这种失败模式。
func isLockedErr(err error) bool { return false }
