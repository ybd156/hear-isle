package main

// 从磁盘重读 library.json（恢复备份后调用），保持 DB 指针不变，
// 这样所有已持有 *DB 的组件（API / Scanner）不需要重新接线。

import (
	"encoding/json"
	"fmt"
	"log"
	"os"
)

func (db *DB) ReloadFromDisk() error {
	b, err := os.ReadFile(db.path)
	if err != nil {
		return fmt.Errorf("reload: %w", err)
	}
	var p persisted
	if len(b) > 0 {
		if err := json.Unmarshal(b, &p); err != nil {
			return fmt.Errorf("reload: library.json 解析失败: %w", err)
		}
	}
	if p.Users == nil {
		p.Users = map[string]*User{}
	}
	if p.Tokens == nil {
		p.Tokens = map[string]Token{}
	}
	if p.Favorites == nil {
		p.Favorites = map[string]int64{}
	}
	if p.Settings.TranscodeBitrate == "" {
		p.Settings = Settings{
			ScanInterval: "0", Dedupe: true, TranscodeBitrate: "192k", TranscodeFormat: "mp3",
			PreferSource: "netease", PreferFormat: "flac",
		}
	}

	db.mu.Lock()
	db.data = p
	db.reindexLocked()
	tracks, albums, artists := len(db.data.Tracks), len(db.albums), len(db.artists)
	db.mu.Unlock()

	log.Printf("[db] 已从备份重载 %d 首 / %d 张专辑 / %d 位艺术家", tracks, albums, artists)
	return nil
}
