package main

import (
	"context"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

// 下载落盘后的"补全"：同名 .lrc + 内嵌封面。
// 参考 fnmusic-ext 的经验：飞牛/多数播放器只认音频内嵌封面，外置 cover.jpg 不显示；
// 歌词同理，放在同目录的同名 .lrc 最省事（Subsonic 与本地播放器都认）。
// 两步都是可选增强，任何一步失败都只影响这一步，不影响下载本身。

type downloadMeta struct {
	Source string
	ID     string
	Token  string
	Name   string
	Singer string
	Album  string
	Cover  string
	// Duration 是搜索结果里标注的整首时长（秒）。下载完用它判断
	// 「拿到的是整首还是源站只给了几十秒的试听片段」，0 表示未知。
	Duration int
}

type enrichResult struct {
	Lyric bool   `json:"lyric"`
	Cover bool   `json:"cover"`
	Tags  bool   `json:"tags"`
	Note  string `json:"note,omitempty"`
}

func (a *API) enrichDownloaded(path string, meta downloadMeta) enrichResult {
	res := enrichResult{}
	path = strings.TrimSpace(path)
	if path == "" {
		return res
	}
	st, err := os.Stat(path)
	if err != nil || st.IsDir() || st.Size() == 0 {
		return res
	}
	if !a.underLibrary(path) {
		res.Note = "路径不在曲库内，跳过补全"
		return res
	}
	// 先写标签：在线源下回来的文件常常只有文件名，专辑/歌手全靠目录名猜，
	// 不写进 tag 的话扫描出来整批歌的专辑都是下载目录名（「在线」）。
	if a.writeTags(path, meta) {
		res.Tags = true
	}
	stg := a.db.Settings()
	if !stg.LyricEnrichOff && a.writeLyricFile(path, meta) {
		res.Lyric = true
	}
	if !stg.CoverEnrichOff && a.embedCover(path, meta) {
		res.Cover = true
	}
	return res
}

// writeTags 用 ffmpeg 流复制写入 title/artist/album/album_artist，不动音频数据。
// 容器不支持（ape/wma/dsf 等）时直接跳过，避免把文件搞坏。
func (a *API) writeTags(path string, meta downloadMeta) bool {
	if a.ffmpeg == "" {
		return false
	}
	ext := strings.ToLower(filepath.Ext(path))
	switch ext {
	case ".mp3", ".m4a", ".mp4", ".aac", ".flac", ".ogg", ".opus":
	default:
		return false
	}
	title := strings.TrimSpace(meta.Name)
	artist := strings.TrimSpace(meta.Singer)
	album := strings.TrimSpace(meta.Album)
	if title == "" && artist == "" && album == "" {
		return false
	}
	tmp := path + ".ty-tag" + ext
	defer os.Remove(tmp)
	args := []string{"-hide_banner", "-loglevel", "error", "-y", "-i", path,
		"-map", "0", "-c", "copy"}
	if title != "" {
		args = append(args, "-metadata", "title="+title)
	}
	if artist != "" {
		args = append(args, "-metadata", "artist="+artist, "-metadata", "album_artist="+artist)
	}
	if album != "" {
		args = append(args, "-metadata", "album="+album)
	}
	if ext == ".mp3" {
		args = append(args, "-id3v2_version", "3")
	}
	args = append(args, tmp)

	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	ffCmd := exec.CommandContext(ctx, a.ffmpeg, args...)
	applyWindowless(ffCmd)
	if out, err := ffCmd.CombinedOutput(); err != nil {
		_ = out
		return false
	}
	st, err := os.Stat(tmp)
	if err != nil || st.Size() == 0 {
		return false
	}
	return os.Rename(tmp, path) == nil
}

// underLibrary 只允许在配置的曲库根目录内写文件，避免误改系统目录。
func (a *API) underLibrary(path string) bool {
	abs, err := filepath.Abs(path)
	if err != nil {
		return false
	}
	for _, root := range a.db.Roots() {
		r, err := filepath.Abs(root)
		if err != nil {
			continue
		}
		rel, err := filepath.Rel(r, abs)
		if err != nil {
			continue
		}
		if rel == "." || (!strings.HasPrefix(rel, ".."+string(filepath.Separator)) && rel != "..") {
			return true
		}
	}
	return false
}

// writeLyricFile 拉歌词并写成同名 .lrc；已有非空 .lrc 时不覆盖。
func (a *API) writeLyricFile(path string, meta downloadMeta) bool {
	if a.online == nil {
		return false
	}
	lrcPath := strings.TrimSuffix(path, filepath.Ext(path)) + ".lrc"
	if st, err := os.Stat(lrcPath); err == nil && st.Size() > 0 {
		return false
	}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	q := url.Values{}
	q.Set("source", meta.Source)
	q.Set("id", meta.ID)
	q.Set("token", meta.Token)
	q.Set("name", meta.Name)
	q.Set("singer", meta.Singer)
	var out struct {
		Lyric    string `json:"lyric"`
		HasLyric bool   `json:"has_lyric"`
	}
	if err := a.online.do(ctx, "GET", "/lyric", q, nil, &out); err != nil {
		return false
	}
	text := strings.TrimSpace(out.Lyric)
	if text == "" {
		return false
	}
	if !strings.HasSuffix(text, "\n") {
		text += "\n"
	}
	if err := os.WriteFile(lrcPath, []byte(text), 0o644); err != nil {
		return false
	}
	return true
}

// embedCover 把封面写进音频文件（attached_pic），失败就保持原文件不动。
func (a *API) embedCover(path string, meta downloadMeta) bool {
	if a.ffmpeg == "" || strings.TrimSpace(meta.Cover) == "" {
		return false
	}
	ext := strings.ToLower(filepath.Ext(path))
	switch ext {
	case ".mp3", ".flac", ".m4a", ".mp4", ".aac":
	default:
		// ape/wma/dsf/wav 容器塞封面容易把文件搞坏，直接跳过
		return false
	}
	data, err := fetchRemoteImage(context.Background(), meta.Cover)
	if err != nil || len(data) < 1024 {
		return false
	}
	dir := filepath.Dir(path)
	imgPath := filepath.Join(dir, ".ty-cover-"+sha1hex(meta.Cover)[:10])
	if err := os.WriteFile(imgPath, data, 0o600); err != nil {
		return false
	}
	defer os.Remove(imgPath)

	tmp := path + ".ty-tmp" + ext
	defer os.Remove(tmp)
	args := []string{"-hide_banner", "-loglevel", "error", "-y", "-i", path, "-i", imgPath,
		"-map", "0:a", "-map", "1:v"}
	switch ext {
	case ".m4a", ".mp4", ".aac":
		args = append(args, "-c:a", "copy", "-c:v", "mjpeg", "-disposition:v", "attached_pic")
	default:
		args = append(args, "-c", "copy", "-disposition:v", "attached_pic")
	}
	args = append(args, "-metadata:s:v", "title=Album cover", tmp)

	ctx, cancel := context.WithTimeout(context.Background(), 90*time.Second)
	defer cancel()
	ffCmd := exec.CommandContext(ctx, a.ffmpeg, args...)
	applyWindowless(ffCmd)
	if out, err := ffCmd.CombinedOutput(); err != nil {
		_ = out
		return false
	}
	st, err := os.Stat(tmp)
	if err != nil || st.Size() == 0 {
		return false
	}
	if err := os.Rename(tmp, path); err != nil {
		return false
	}
	return true
}

// fetchRemoteImage 取封面字节。图床普遍校验 Referer，这里按域名补上。
func fetchRemoteImage(ctx context.Context, raw string) ([]byte, error) {
	u, err := url.Parse(strings.TrimSpace(raw))
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") {
		return nil, fmt.Errorf("bad cover url")
	}
	if _, err := checkPublicURL(u.String()); err != nil {
		return nil, fmt.Errorf("forbidden host: %w", err)
	}
	req, err := http.NewRequestWithContext(ctx, "GET", u.String(), nil)
	if err != nil {
		return nil, err
	}
	req.Header.Set("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36")
	req.Header.Set("Accept", "image/avif,image/webp,image/png,image/jpeg,*/*")
	host := strings.ToLower(u.Hostname())
	switch {
	case strings.Contains(host, "126.net"), strings.Contains(host, "127.net"):
		req.Header.Set("Referer", "https://music.163.com/")
	case strings.Contains(host, "kuwo.cn"):
		req.Header.Set("Referer", "http://www.kuwo.cn/")
	case strings.Contains(host, "qq.com"):
		req.Header.Set("Referer", "https://y.qq.com/")
	}
	resp, err := imageClient.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 400 {
		return nil, fmt.Errorf("cover http %d", resp.StatusCode)
	}
	return io.ReadAll(io.LimitReader(resp.Body, 8<<20))
}
