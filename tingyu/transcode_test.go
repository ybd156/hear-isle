package main

import "testing"

// 转码并发上限的解析：非法值（0/负数/非数字）必须回落缺省，不能把并发压成 0
// ——那会让所有转码请求都 503。
func TestTranscodeMaxParsesEnv(t *testing.T) {
	cases := []struct {
		env  string
		want int
	}{
		{"", 3},
		{"1", 1},
		{"5", 5},
		{"0", 3},
		{"-2", 3},
		{"abc", 3},
	}
	for _, c := range cases {
		t.Setenv("SY_TRANSCODE_MAX", c.env)
		if got := transcodeMax(); got != c.want {
			t.Fatalf("SY_TRANSCODE_MAX=%q 时 transcodeMax() = %d，期望 %d", c.env, got, c.want)
		}
	}
}
