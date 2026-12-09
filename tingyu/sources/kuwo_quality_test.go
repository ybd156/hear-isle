package sources

import (
	"math"
	"testing"
)

func TestKuwoQualityFromMinfo(t *testing.T) {
	m := map[string]any{
		"MINFO": "level:h,bitrate:100,format:ogg,size:607.5Kb;level:s,bitrate:48,format:aac,size:334.81Kb;level:h,bitrate:128,format:mp3,size:885.08Kb",
	}
	q, size, ext := kuwoQuality(m)
	// kuwoQuality 只回档位，容器格式单独放在 ext（列表里「音质」「格式」是两列）。
	if q != "128k" {
		t.Fatalf("应挑最高码率的 128k 档位，实际 %q", q)
	}
	if ext != "mp3" {
		t.Fatalf("后缀应为 mp3，实际 %q", ext)
	}
	if size != int64(math.Round(885.08*1024)) {
		t.Fatalf("体积应解析成 885.08KB，实际 %d", size)
	}
}

func TestKuwoQualityIgnoresJunkLevels(t *testing.T) {
	m := map[string]any{
		"N_MINFO": "level:bcms,bitrate:22000,format:mgg,size:3.32Mb;level:zp,bitrate:20000,format:zp,size:zpMb;level:h,bitrate:320,format:flac,size:28.5Mb",
	}
	q, size, ext := kuwoQuality(m)
	if q != "320k" || ext != "flac" {
		t.Fatalf("应跳过 bcms/zp 垃圾档，实际 %q/%q", q, ext)
	}
	if size != int64(math.Round(28.5*1024*1024)) {
		t.Fatalf("Mb 应换算成字节，实际 %d", size)
	}
}

func TestKuwoQualityEmpty(t *testing.T) {
	if q, size, ext := kuwoQuality(map[string]any{}); q != "" || size != 0 || ext != "" {
		t.Fatalf("没有 MINFO 时应返回空，实际 %q/%d/%q", q, size, ext)
	}
}
