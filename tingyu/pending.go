package main

import (
	"errors"
	"strings"
	"time"
)

// Pending 状态取值。写入时留空等于 PendingStatusPending。
const (
	PendingStatusPending = "pending"
	PendingStatusRunning = "running"
	PendingStatusDone    = "done"
	PendingStatusFailed  = "failed"
)

// ErrPendingNotFound 表示按 id 找不到待绑定任务。
var ErrPendingNotFound = errors.New("待绑定任务不存在")

// Pending 是一条"在线曲目 → 本地曲目"的绑定任务。
//
// 场景：用户在网页上收藏了一首还没下载的歌，或把在线歌加进歌单。这时只有在线 id
// （Source + TrackID），本地 TrackID 要等下载完成、扫描入库之后才存在，所以先把
// 意图记进这张队列表，下载/入库完成后由后台流程调 MarkPendingDone 补上 LocalTrackID，
// HTTP 层再按 Target 把它绑进收藏或歌单。
//
// Target 只有两种形态："fav" 或 "playlist:<playlistId>"。
type Pending struct {
	ID           string `json:"id"`
	Source       string `json:"source"`                 // netease / kuwo / migu / qq
	TrackID      string `json:"trackId"`                // 在线曲目 id
	Token        string `json:"token,omitempty"`        // 下载用的在线凭证，可为空
	Name         string `json:"name"`                   // 曲名（给下载流程和界面看）
	Singer       string `json:"singer"`                 // 艺人
	Album        string `json:"album"`                  // 专辑
	Cover        string `json:"cover,omitempty"`        // 封面地址
	Target       string `json:"target"`                 // "fav" 或 "playlist:<playlistId>"
	Status       string `json:"status"`                 // pending / running / done / failed
	Error        string `json:"error,omitempty"`        // Status=failed 时的原因
	LocalTrackID string `json:"localTrackId,omitempty"` // 绑定成功的本地曲目 id
	CreatedAt    int64  `json:"createdAt"`
	UpdatedAt    int64  `json:"updatedAt"`
}

// IsFav 表示这条任务的目标是"收藏"。
func (p Pending) IsFav() bool { return p.Target == "fav" }

// PlaylistID 取出 playlist:<id> 里的歌单 id，不是歌单目标时返回空串。
func (p Pending) PlaylistID() string {
	const prefix = "playlist:"
	if strings.HasPrefix(p.Target, prefix) {
		return strings.TrimSpace(strings.TrimPrefix(p.Target, prefix))
	}
	return ""
}

// normalizePendingLocked 把可选字段补齐到合法状态（调用方必须已持写锁）。
func (db *DB) normalizePendingLocked(p *Pending) {
	p.Source = strings.TrimSpace(p.Source)
	p.TrackID = strings.TrimSpace(p.TrackID)
	p.Target = strings.TrimSpace(p.Target)
	if p.Status == "" {
		p.Status = PendingStatusPending
	}
}

// AddPending 入队一条待绑定任务。
//
// 幂等：同一首在线曲目（Source+TrackID）去同一个 Target，如果已经有一条
// pending/running 的任务，直接返回那一条，不重复入队（用户重复点收藏不会堆任务）。
// 已 done/failed 的历史记录不参与去重，重新收藏会新开一条。
func (db *DB) AddPending(p Pending) (Pending, error) {
	db.mu.Lock()
	defer db.mu.Unlock()

	db.normalizePendingLocked(&p)
	if p.Source == "" || p.TrackID == "" {
		return Pending{}, errors.New("source 与 trackId 不能为空")
	}
	if !p.IsFav() && p.PlaylistID() == "" {
		return Pending{}, errors.New(`target 只能是 "fav" 或 "playlist:<playlistId>"`)
	}

	for _, old := range db.data.Pending {
		if old.Source == p.Source && old.TrackID == p.TrackID && old.Target == p.Target &&
			(old.Status == PendingStatusPending || old.Status == PendingStatusRunning) {
			return old, nil
		}
	}

	now := time.Now().Unix()
	if p.ID == "" {
		p.ID = shortID("pending\x00" + p.Source + "\x00" + p.TrackID + "\x00" + p.Target + "\x00" + time.Now().String())
	}
	if p.CreatedAt == 0 {
		p.CreatedAt = now
	}
	p.UpdatedAt = now

	db.data.Pending = append(db.data.Pending, p)
	db.prunePendingLocked()
	db.saveLocked()
	return p, nil
}

// prunePendingLocked 只保留最近 500 条已完成（done/failed）的历史，防止队列文件无限膨胀。
// pending/running 永不裁剪。调用方必须已持写锁。
func (db *DB) prunePendingLocked() {
	const maxFinished = 500
	finished := 0
	for _, p := range db.data.Pending {
		if p.Status == PendingStatusDone || p.Status == PendingStatusFailed {
			finished++
		}
	}
	if finished <= maxFinished {
		return
	}
	drop := finished - maxFinished
	keep := db.data.Pending[:0]
	for _, p := range db.data.Pending {
		if drop > 0 && (p.Status == PendingStatusDone || p.Status == PendingStatusFailed) {
			drop--
			continue
		}
		keep = append(keep, p)
	}
	db.data.Pending = keep
}

// ListPending 按入队顺序（旧 → 新）返回任务副本；status 为空表示全部。
// 返回的切片永远非 nil，直接塞进 JSON 是 []。
func (db *DB) ListPending(status string) []Pending {
	db.mu.RLock()
	defer db.mu.RUnlock()
	status = strings.ToLower(strings.TrimSpace(status))
	out := make([]Pending, 0, len(db.data.Pending))
	for _, p := range db.data.Pending {
		if status != "" && p.Status != status {
			continue
		}
		out = append(out, p)
	}
	return out
}

func (db *DB) GetPending(id string) (Pending, bool) {
	db.mu.RLock()
	defer db.mu.RUnlock()
	for _, p := range db.data.Pending {
		if p.ID == id {
			return p, true
		}
	}
	return Pending{}, false
}

// PendingByOnlineID 按在线 id 找任务，返回最近更新的一条（同曲目可能被收藏、
// 又加进不同歌单，会有多条记录）。
func (db *DB) PendingByOnlineID(source, trackID string) (Pending, bool) {
	source = strings.TrimSpace(source)
	trackID = strings.TrimSpace(trackID)
	db.mu.RLock()
	defer db.mu.RUnlock()
	var found Pending
	ok := false
	for _, p := range db.data.Pending {
		if p.Source == source && p.TrackID == trackID {
			if !ok || p.UpdatedAt >= found.UpdatedAt {
				found = p
				ok = true
			}
		}
	}
	return found, ok
}

// mutatePendingLocked 按 id 改一条任务并落盘；找不到返回 ErrPendingNotFound。
func (db *DB) mutatePendingLocked(id string, fn func(*Pending)) error {
	id = strings.TrimSpace(id)
	for i := range db.data.Pending {
		if db.data.Pending[i].ID == id {
			fn(&db.data.Pending[i])
			db.data.Pending[i].UpdatedAt = time.Now().Unix()
			db.saveLocked()
			return nil
		}
	}
	return ErrPendingNotFound
}

// MarkPendingRunning 标记任务开始执行（下载中）。
func (db *DB) MarkPendingRunning(id string) error {
	db.mu.Lock()
	defer db.mu.Unlock()
	return db.mutatePendingLocked(id, func(p *Pending) {
		p.Status = PendingStatusRunning
		p.Error = ""
	})
}

// MarkPendingDone 标记任务完成，并记下扫描入库后拿到的本地曲目 id。
// 绑定收藏/歌单由 HTTP 层按 Target 做，存储层只负责记账。
func (db *DB) MarkPendingDone(id, localTrackID string) error {
	db.mu.Lock()
	defer db.mu.Unlock()
	return db.mutatePendingLocked(id, func(p *Pending) {
		p.Status = PendingStatusDone
		p.LocalTrackID = strings.TrimSpace(localTrackID)
		p.Error = ""
	})
}

// MarkPendingFailed 标记任务失败并记录原因（下载失败、找不到音源等）。
func (db *DB) MarkPendingFailed(id, reason string) error {
	db.mu.Lock()
	defer db.mu.Unlock()
	return db.mutatePendingLocked(id, func(p *Pending) {
		p.Status = PendingStatusFailed
		p.Error = reason
	})
}

// DeletePending 移除一条任务（用户取消收藏/取消下载）。返回是否删到了东西。
func (db *DB) DeletePending(id string) bool {
	db.mu.Lock()
	defer db.mu.Unlock()
	id = strings.TrimSpace(id)
	for i := range db.data.Pending {
		if db.data.Pending[i].ID == id {
			db.data.Pending = append(db.data.Pending[:i], db.data.Pending[i+1:]...)
			db.saveLocked()
			return true
		}
	}
	return false
}
