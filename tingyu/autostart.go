package main

// 开机自启的 HTTP 接口层。平台相关实现见 autostart_windows.go / autostart_other.go。

import (
	"encoding/json"
	"net/http"
	"os"
	"strings"
)

var (
	autostartExe  string
	autostartArgs string
)

func init() {
	if p, err := os.Executable(); err == nil {
		autostartExe = p
	}
	if len(os.Args) > 1 {
		parts := make([]string, 0, len(os.Args)-1)
		for _, a := range os.Args[1:] {
			if strings.ContainsAny(a, " \t") {
				parts = append(parts, `"`+a+`"`)
				continue
			}
			parts = append(parts, a)
		}
		autostartArgs = strings.Join(parts, " ")
	}
}

func (a *API) handleAutostartGet(w http.ResponseWriter, r *http.Request) {
	enabled, cmd := autostartState()
	writeJSON(w, http.StatusOK, map[string]any{
		"supported": autostartSupported(),
		"enabled":   enabled,
		"command":   cmd,
		"want":      autostartCommandSafe(),
	})
}

func autostartCommandSafe() string {
	if autostartExe == "" {
		return ""
	}
	if autostartArgs == "" {
		return `"` + autostartExe + `"`
	}
	return `"` + autostartExe + `" ` + autostartArgs
}

func (a *API) handleAutostartSet(w http.ResponseWriter, r *http.Request) {
	if !autostartSupported() {
		writeErr(w, http.StatusBadRequest, "当前系统不支持在应用内设置开机自启")
		return
	}
	var body struct {
		Enabled bool `json:"enabled"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<14)).Decode(&body); err != nil {
		writeErr(w, http.StatusBadRequest, "请求体不是合法 JSON")
		return
	}
	var err error
	if body.Enabled {
		err = autostartEnable()
	} else {
		err = autostartDisable()
	}
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	enabled, cmd := autostartState()
	writeJSON(w, http.StatusOK, map[string]any{"supported": true, "enabled": enabled, "command": cmd})
}
