//go:build windows

package main

import (
	"errors"
	"fmt"
	"syscall"
	"unsafe"
)

// 取磁盘余量只用 kernel32，不引入 golang.org/x/sys（go.mod 不能改）。
// NewLazyDLL 在首次 Call 时才 LoadLibrary，进程启动不额外付出代价；
// kernel32.dll 是 Windows 的 KnownDLL，不会有 DLL 劫持问题。
var (
	kernel32DLL            = syscall.NewLazyDLL("kernel32.dll")
	procGetDiskFreeSpaceEx = kernel32DLL.NewProc("GetDiskFreeSpaceExW")
)

// DiskFree 返回 path 所在卷的剩余字节。
//
// 走 GetDiskFreeSpaceExW（宽字符版）：支持中文路径、UNC 路径与盘符；
// 返回的 lpTotalNumberOfFreeBytes 是卷的总剩余空间。
func DiskFree(path string) (int64, error) {
	p, err := syscall.UTF16PtrFromString(path)
	if err != nil {
		return 0, fmt.Errorf("cachegc: DiskFree %q: %w", path, err)
	}
	var freeToCaller, total, totalFree uint64
	r1, _, callErr := procGetDiskFreeSpaceEx.Call(
		uintptr(unsafe.Pointer(p)),
		uintptr(unsafe.Pointer(&freeToCaller)),
		uintptr(unsafe.Pointer(&total)),
		uintptr(unsafe.Pointer(&totalFree)),
	)
	if r1 == 0 {
		if errno, ok := callErr.(syscall.Errno); ok && errno != 0 {
			return 0, fmt.Errorf("cachegc: DiskFree %q: %w", path, errno)
		}
		return 0, fmt.Errorf("cachegc: DiskFree %q: GetDiskFreeSpaceExW 调用失败", path)
	}
	return int64(totalFree), nil
}

// isLockedErr 判断删除失败是不是「文件正被占用」。
// 这类错误必须跳过而不是中止整轮 GC：正在试听的 .part、正在读的封面
// 都会让 DeleteFile 返回共享冲突。
//
// 注意：syscall 包没有导出 ERROR_SHARING_VIOLATION/ERROR_LOCK_VIOLATION
// （它们在 golang.org/x/sys/windows 里），go.mod 不能改，所以这里用数值常量。
const (
	errnoSharingViolation syscall.Errno = 32 // ERROR_SHARING_VIOLATION
	errnoLockViolation    syscall.Errno = 33 // ERROR_LOCK_VIOLATION
)

func isLockedErr(err error) bool {
	return errors.Is(err, errnoSharingViolation) ||
		errors.Is(err, errnoLockViolation) ||
		errors.Is(err, syscall.ERROR_ACCESS_DENIED)
}
