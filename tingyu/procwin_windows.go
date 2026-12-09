//go:build windows

package main

import (
	"log"
	"os/exec"
	"strconv"
	"sync"
	"sync/atomic"
	"syscall"
	"unsafe"
)

// 子进程统一形态：不弹控制台窗口 + 登记进同一个 Job 对象。
// 作业对象带 JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE：主进程一旦结束（正常退出、被
// taskkill /F、任务管理器结束），内核关闭作业句柄，作业内所有子进程自动被杀，
// 不会留下孤儿 Python / node / ffmpeg。

const (
	createNoWindowFlag = 0x08000000

	jobObjectExtendedLimitInformation = 9
	jobObjectLimitKillOnJobClose      = 0x00002000
	// 必须同时允许 breakaway：自重启拉新实例用 CREATE_BREAKAWAY_FROM_JOB，
	// 作业对象不开这个标志时 CreateProcess 会直接 ERROR_ACCESS_DENIED。
	jobObjectLimitBreakawayOK = 0x00000800

	processSetQuota    = 0x0100
	processTerminatePr = 0x0001
)

type jobBasicLimit struct {
	PerProcessUserTimeLimit int64
	PerJobUserTimeLimit     int64
	LimitFlags              uint32
	MinimumWorkingSetSize   uintptr
	MaximumWorkingSetSize   uintptr
	ActiveProcessLimit      uint32
	Affinity                uintptr
	PriorityClass           uint32
	SchedulingClass         uint32
}

type jobIOCounters struct {
	ReadOperationCount  uint64
	WriteOperationCount uint64
	OtherOperationCount uint64
	ReadTransferCount   uint64
	WriteTransferCount  uint64
	OtherTransferCount  uint64
}

type jobExtendedLimit struct {
	Basic                 jobBasicLimit
	IOInfo                jobIOCounters
	ProcessMemoryLimit    uintptr
	JobMemoryLimit        uintptr
	PeakProcessMemoryUsed uintptr
	PeakJobMemoryUsed     uintptr
}

var (
	jobKernel32 = syscall.NewLazyDLL("kernel32.dll")

	procCreateJobObjectW        = jobKernel32.NewProc("CreateJobObjectW")
	procSetInformationJobObject = jobKernel32.NewProc("SetInformationJobObject")
	procAssignProcessToJobObj   = jobKernel32.NewProc("AssignProcessToJobObject")
	procOpenProcess             = jobKernel32.NewProc("OpenProcess")

	jobOnce   sync.Once
	jobHandle syscall.Handle
)

// sharedJob 惰性建作业对象并打开「最后一个句柄关闭就杀光成员」的开关。
func sharedJob() syscall.Handle {
	jobOnce.Do(func() {
		h, _, callErr := procCreateJobObjectW.Call(0, 0)
		if h == 0 {
			log.Printf("[proc] 建作业对象失败，子进程靠 taskkill 兜底：%v", callErr)
			return
		}
		info := jobExtendedLimit{}
		info.Basic.LimitFlags = jobObjectLimitKillOnJobClose | jobObjectLimitBreakawayOK
		r, _, setErr := procSetInformationJobObject.Call(
			h,
			uintptr(jobObjectExtendedLimitInformation),
			uintptr(unsafe.Pointer(&info)),
			unsafe.Sizeof(info),
		)
		if r == 0 {
			log.Printf("[proc] 作业对象设置回收标志失败：%v", setErr)
			_ = syscall.CloseHandle(syscall.Handle(h))
			return
		}
		jobHandle = syscall.Handle(h)
	})
	return jobHandle
}

// applyWindowless 在 cmd.Start() 之前调用：子进程不分配控制台窗口。
// 保留调用方已设的 CreationFlags（例如 detachProcess 的分离标志）。
func applyWindowless(cmd *exec.Cmd) {
	if cmd == nil {
		return
	}
	if cmd.SysProcAttr == nil {
		cmd.SysProcAttr = &syscall.SysProcAttr{}
	}
	cmd.SysProcAttr.HideWindow = true
	cmd.SysProcAttr.CreationFlags |= createNoWindowFlag
}

// trackChild 在 cmd.Start() 之后调用：把子进程挂进作业。
func trackChild(cmd *exec.Cmd) {
	if cmd == nil || cmd.Process == nil {
		return
	}
	h := sharedJob()
	if h == 0 {
		return
	}
	ph, _, _ := procOpenProcess.Call(processSetQuota|processTerminatePr, 0, uintptr(cmd.Process.Pid))
	if ph == 0 {
		return
	}
	defer syscall.CloseHandle(syscall.Handle(ph))
	if r, _, callErr := procAssignProcessToJobObj.Call(uintptr(h), ph); r == 0 {
		log.Printf("[proc] 子进程挂入作业失败 pid=%d：%v", cmd.Process.Pid, callErr)
	}
}

// killTree 强杀整棵进程树：.venv\python.exe 自己还会拉孙进程，
// 只 Kill 父进程会留下仍在监听端口的孙子。
func killTree(cmd *exec.Cmd) {
	if cmd == nil || cmd.Process == nil {
		return
	}
	if err := exec.Command("taskkill", "/PID", strconv.Itoa(cmd.Process.Pid), "/T", "/F").Run(); err != nil {
		_ = cmd.Process.Kill()
	}
	_, _ = cmd.Process.Wait()
}

// consoleAttached 判断当前进程是否还挂着可用控制台：
// windowsgui 构建（-H=windowsgui）没有控制台，日志只能落文件。
var (
	consoleChecked atomic.Bool
	consoleOK      atomic.Bool
)

func consoleAttached() bool {
	if consoleChecked.Load() {
		return consoleOK.Load()
	}
	consoleChecked.Store(true)
	h, err := syscall.GetStdHandle(syscall.STD_ERROR_HANDLE)
	if err != nil || h == 0 || h == syscall.InvalidHandle {
		return false
	}
	var mode uint32
	if err := syscall.GetConsoleMode(h, &mode); err != nil {
		return false
	}
	consoleOK.Store(true)
	return true
}
