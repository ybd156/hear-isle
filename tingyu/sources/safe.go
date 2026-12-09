package sources

import (
	"log"
	"runtime/debug"
)

// recoverG 供 defer 调用：后台 goroutine 里任何 panic 只记日志，不带走整个进程。
// 音源全是第三方返回体，畸形 JSON/缺字段最容易在解析处炸，一处炸掉整个听屿不值得。
func recoverG(where string) {
	if r := recover(); r != nil {
		log.Printf("[panic] %s: %v\n%s", where, r, debug.Stack())
	}
}
