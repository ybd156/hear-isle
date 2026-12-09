package main

import (
	"log"
	"runtime/debug"
)

// 后台 goroutine 的 panic 没有任何隔离：Go 运行时对非 main goroutine 的未捕获
// panic 直接终止整个进程。也就是说一次封面抓取里的空指针、一次歌词解析的越界，
// 就足以让整个音乐服务连同正在播的歌一起消失，日志里只剩一行 goroutine stack。
//
// 所以凡是「用户请求之外自己跑」的循环、定时任务、并发子任务，第一行都 defer 一次
// recoverG，至少把堆栈落到日志里、让主进程活着。
func recoverG(where string) {
	if r := recover(); r != nil {
		logPanic(where, r)
	}
}

// logPanic 只记日志不吞不抛，给需要「先给调用方一个回值、再记日志」的场景用
// （典型是往 channel 里送结果的后台任务：不送值会让等待方一直阻塞）。
func logPanic(where string, r any) {
	log.Printf("[panic] %s: %v\n%s", where, r, debug.Stack())
}
