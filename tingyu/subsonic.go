package main

import (
	"crypto/md5"
	"encoding/hex"
	"encoding/json"
	"encoding/xml"
	"net/http"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
)

// 这一层是 Subsonic / OpenSubsonic 的最小可用子集：
// 音流、Symfonium、Amperfy、play:Sub、Feishin 这些客户端靠它就能完整播放。
// 默认返回 XML（规范要求），带 f=json 时返回 JSON。

type SubError struct {
	Code    int    `json:"code" xml:"code,attr"`
	Message string `json:"message" xml:"message,attr"`
}

type SubMusicFolders struct {
	MusicFolder []SubMusicFolder `json:"musicFolder" xml:"musicFolder"`
}

type SubMusicFolder struct {
	ID   int    `json:"id" xml:"id,attr"`
	Name string `json:"name" xml:"name,attr"`
}

type SubArtist struct {
	ID         string     `json:"id" xml:"id,attr"`
	Name       string     `json:"name" xml:"name,attr"`
	AlbumCount int        `json:"albumCount" xml:"albumCount,attr"`
	CoverArt   string     `json:"coverArt,omitempty" xml:"coverArt,attr,omitempty"`
	Album      []SubAlbum `json:"album,omitempty" xml:"album,omitempty"`
}

type SubArtists struct {
	IgnoredArticles string     `json:"ignoredArticles" xml:"ignoredArticles,attr"`
	Index           []SubIndex `json:"index" xml:"index"`
}

type SubIndex struct {
	Name   string      `json:"name" xml:"name,attr"`
	Artist []SubArtist `json:"artist" xml:"artist"`
}

type SubIndexes struct {
	Index []SubIndex `json:"index" xml:"index"`
}

type SubAlbum struct {
	ID        string    `json:"id" xml:"id,attr"`
	Name      string    `json:"name" xml:"name,attr"`
	Artist    string    `json:"artist,omitempty" xml:"artist,attr,omitempty"`
	ArtistID  string    `json:"artistId,omitempty" xml:"artistId,attr,omitempty"`
	CoverArt  string    `json:"coverArt,omitempty" xml:"coverArt,attr,omitempty"`
	SongCount int       `json:"songCount" xml:"songCount,attr"`
	Duration  int       `json:"duration" xml:"duration,attr"`
	Created   string    `json:"created" xml:"created,attr"`
	Year      int       `json:"year,omitempty" xml:"year,attr,omitempty"`
	Genre     string    `json:"genre,omitempty" xml:"genre,attr,omitempty"`
	Song      []SubSong `json:"song,omitempty" xml:"song,omitempty"`
}

type SubAlbumList struct {
	Album []SubAlbum `json:"album" xml:"album"`
}

type SubSong struct {
	ID          string `json:"id" xml:"id,attr"`
	Parent      string `json:"parent,omitempty" xml:"parent,attr,omitempty"`
	IsDir       bool   `json:"isDir" xml:"isDir,attr"`
	Title       string `json:"title" xml:"title,attr"`
	Album       string `json:"album,omitempty" xml:"album,attr,omitempty"`
	Artist      string `json:"artist,omitempty" xml:"artist,attr,omitempty"`
	Track       int    `json:"track,omitempty" xml:"track,attr,omitempty"`
	Year        int    `json:"year,omitempty" xml:"year,attr,omitempty"`
	Genre       string `json:"genre,omitempty" xml:"genre,attr,omitempty"`
	CoverArt    string `json:"coverArt,omitempty" xml:"coverArt,attr,omitempty"`
	Size        int64  `json:"size" xml:"size,attr"`
	ContentType string `json:"contentType" xml:"contentType,attr"`
	Suffix      string `json:"suffix" xml:"suffix,attr"`
	Duration    int    `json:"duration" xml:"duration,attr"`
	BitRate     int    `json:"bitRate" xml:"bitRate,attr"`
	Path        string `json:"path" xml:"path,attr"`
	AlbumID     string `json:"albumId,omitempty" xml:"albumId,attr,omitempty"`
	ArtistID    string `json:"artistId,omitempty" xml:"artistId,attr,omitempty"`
	Type        string `json:"type" xml:"type,attr"`
	Created     string `json:"created" xml:"created,attr"`
}

type SubSearch struct {
	Artist []SubArtist `json:"artist,omitempty" xml:"artist,omitempty"`
	Album  []SubAlbum  `json:"album,omitempty" xml:"album,omitempty"`
	Song   []SubSong   `json:"song,omitempty" xml:"song,omitempty"`
}

type SubPlaylists struct {
	Playlist []SubPlaylist `json:"playlist" xml:"playlist"`
}

type SubPlaylist struct {
	ID        string    `json:"id" xml:"id,attr"`
	Name      string    `json:"name" xml:"name,attr"`
	Comment   string    `json:"comment,omitempty" xml:"comment,attr,omitempty"`
	Owner     string    `json:"owner,omitempty" xml:"owner,attr,omitempty"`
	SongCount int       `json:"songCount" xml:"songCount,attr"`
	Duration  int       `json:"duration" xml:"duration,attr"`
	Entry     []SubSong `json:"entry,omitempty" xml:"entry,omitempty"`
}

type SubLyrics struct {
	Artist string `json:"artist,omitempty" xml:"artist,attr,omitempty"`
	Title  string `json:"title,omitempty" xml:"title,attr,omitempty"`
	Value  string `json:"value" xml:",chardata"`
}

type SubScanStatus struct {
	Scanning bool `json:"scanning" xml:"scanning,attr"`
	Count    int  `json:"count" xml:"count,attr"`
}

type SubLicense struct {
	Valid bool `json:"valid" xml:"valid,attr"`
}

type SubEnvelope struct {
	XMLName       xml.Name         `json:"-" xml:"subsonic-response"`
	Xmlns         string           `json:"-" xml:"xmlns,attr"`
	Status        string           `json:"status" xml:"status,attr"`
	Version       string           `json:"version" xml:"version,attr"`
	Type          string           `json:"type,omitempty" xml:"type,attr,omitempty"`
	ServerVersion string           `json:"serverVersion,omitempty" xml:"serverVersion,attr,omitempty"`
	Error         *SubError        `json:"error,omitempty" xml:"error,omitempty"`
	MusicFolders  *SubMusicFolders `json:"musicFolders,omitempty" xml:"musicFolders,omitempty"`
	Indexes       *SubIndexes      `json:"indexes,omitempty" xml:"indexes,omitempty"`
	Artists       *SubArtists      `json:"artists,omitempty" xml:"artists,omitempty"`
	Artist        *SubArtist       `json:"artist,omitempty" xml:"artist,omitempty"`
	AlbumList2    *SubAlbumList    `json:"albumList2,omitempty" xml:"albumList2,omitempty"`
	Starred2      *SubAlbumList    `json:"starred2,omitempty" xml:"starred2,omitempty"`
	Album         *SubAlbum        `json:"album,omitempty" xml:"album,omitempty"`
	Song          *SubSong         `json:"song,omitempty" xml:"song,omitempty"`
	SearchResult3 *SubSearch       `json:"searchResult3,omitempty" xml:"searchResult3,omitempty"`
	Playlists     *SubPlaylists    `json:"playlists,omitempty" xml:"playlists,omitempty"`
	Playlist      *SubPlaylist     `json:"playlist,omitempty" xml:"playlist,omitempty"`
	Lyrics        *SubLyrics       `json:"lyrics,omitempty" xml:"lyrics,omitempty"`
	ScanStatus    *SubScanStatus   `json:"scanStatus,omitempty" xml:"scanStatus,omitempty"`
	License       *SubLicense      `json:"license,omitempty" xml:"license,omitempty"`
}

const subVersion = "1.16.1"

func (a *API) mountSubsonic(mux *http.ServeMux) {
	mux.HandleFunc("/rest/", a.handleSubsonic)
}

// subAuth 同时接受三种认证：
// 1) p=<明文>
// 2) p=enc:<hex>
// 3) t=md5(明文+salt) & s=<salt>（Subsonic 标准 token 认证）
// 为了支持第 3 种，用户表里额外保存了 base64 编码的密码种子（见 README 的安全说明）。
func (a *API) subAuth(r *http.Request) (string, bool) {
	q := r.URL.Query()
	user := firstNonEmpty(q.Get("u"), q.Get("username"))
	if user == "" {
		if tok := q.Get("t"); tok != "" {
			return a.db.TokenUser(tok)
		}
		return "", false
	}
	u := a.db.User(user)
	if u == nil {
		return "", false
	}
	pw := q.Get("p")
	if strings.HasPrefix(pw, "enc:") {
		if b, err := hex.DecodeString(strings.TrimPrefix(pw, "enc:")); err == nil {
			pw = string(b)
		}
	}
	if pw != "" && verifyPassword(u, pw) {
		return user, true
	}
	if tok := q.Get("t"); tok != "" && u.Enc != "" {
		if seed, ok := openSecret(u.Enc); ok {
			sum := md5.Sum([]byte(seed + q.Get("s")))
			if hex.EncodeToString(sum[:]) == tok {
				return user, true
			}
		}
	}
	return "", false
}

func (a *API) writeSub(w http.ResponseWriter, r *http.Request, env *SubEnvelope) {
	env.Status = "ok"
	env.Version = subVersion
	env.Type = "tingyu"
	env.ServerVersion = appVersion
	env.Xmlns = "http://subsonic.org/restapi"
	if r.URL.Query().Get("f") == "json" {
		w.Header().Set("Content-Type", "application/json; charset=utf-8")
		// Subsonic 的 JSON 规范要求顶层带 "subsonic-response" 包一层
		json.NewEncoder(w).Encode(map[string]any{"subsonic-response": env})
		return
	}
	w.Header().Set("Content-Type", "text/xml; charset=utf-8")
	w.Write([]byte(xml.Header))
	xml.NewEncoder(w).Encode(env)
}

func (a *API) subFail(w http.ResponseWriter, r *http.Request, code int, msg string) {
	env := &SubEnvelope{Status: "failed", Error: &SubError{Code: code, Message: msg}, Version: subVersion, Xmlns: "http://subsonic.org/restapi"}
	if r.URL.Query().Get("f") == "json" {
		w.Header().Set("Content-Type", "application/json; charset=utf-8")
		json.NewEncoder(w).Encode(map[string]any{"subsonic-response": env})
		return
	}
	w.Header().Set("Content-Type", "text/xml; charset=utf-8")
	w.Write([]byte(xml.Header))
	xml.NewEncoder(w).Encode(env)
}

func (a *API) handleSubsonic(w http.ResponseWriter, r *http.Request) {
	method := strings.TrimSuffix(strings.TrimPrefix(r.URL.Path, "/rest/"), ".view")
	if method == "" {
		a.subFail(w, r, 0, "缺少方法名")
		return
	}
	if method != "ping" {
		if _, ok := a.subAuth(r); !ok {
			if _, ok2 := a.db.TokenUser(tokenFrom(r)); !ok2 {
				a.subFail(w, r, 40, "Wrong username or credential")
				return
			}
		}
	}

	switch method {
	case "ping":
		a.writeSub(w, r, &SubEnvelope{})
	case "getLicense":
		a.writeSub(w, r, &SubEnvelope{License: &SubLicense{Valid: true}})
	case "getMusicFolders":
		a.writeSub(w, r, &SubEnvelope{MusicFolders: &SubMusicFolders{MusicFolder: []SubMusicFolder{{ID: 1, Name: "音乐库"}}}})
	case "getIndexes", "getArtists":
		_, _, artists := a.db.Snapshot()
		index := buildIndex(artists)
		a.writeSub(w, r, &SubEnvelope{Artists: &SubArtists{IgnoredArticles: "The El La Los Las Le Les", Index: index}, Indexes: &SubIndexes{Index: index}})
	case "getArtist":
		ar, _, albums := a.db.Artist(r.URL.Query().Get("id"))
		if ar == nil {
			a.subFail(w, r, 70, "Artist not found")
			return
		}
		sa := SubArtist{ID: ar.ID, Name: ar.Name, AlbumCount: ar.AlbumCount, CoverArt: ar.CoverKey}
		for _, al := range albums {
			sa.Album = append(sa.Album, toSubAlbum(al, nil))
		}
		a.writeSub(w, r, &SubEnvelope{Artist: &sa})
	case "getAlbumList2", "getAlbumList":
		_, albums, _ := a.db.Snapshot()
		size := atoiDefault(r.URL.Query().Get("size"), 50)
		offset := atoiDefault(r.URL.Query().Get("offset"), 0)
		if offset < len(albums) {
			end := offset + size
			if end > len(albums) {
				end = len(albums)
			}
			albums = albums[offset:end]
		} else {
			albums = nil
		}
		list := SubAlbumList{}
		for _, al := range albums {
			list.Album = append(list.Album, toSubAlbum(al, nil))
		}
		a.writeSub(w, r, &SubEnvelope{AlbumList2: &list})
	case "getAlbum":
		al, tracks := a.db.Album(r.URL.Query().Get("id"))
		if al == nil {
			a.subFail(w, r, 70, "Album not found")
			return
		}
		sa := toSubAlbum(al, tracks)
		a.writeSub(w, r, &SubEnvelope{Album: &sa})
	case "getSong":
		t := a.db.Track(r.URL.Query().Get("id"))
		if t == nil {
			a.subFail(w, r, 70, "Song not found")
			return
		}
		s := toSubSong(t)
		a.writeSub(w, r, &SubEnvelope{Song: &s})
	case "search3", "search2":
		keyword := strings.ToLower(strings.TrimSpace(firstNonEmpty(r.URL.Query().Get("query"), r.URL.Query().Get("any"))))
		tracks, albums, artists := a.db.Snapshot()
		res := SubSearch{}
		if keyword != "" {
			for _, t := range tracks {
				if matchTrack(t, keyword) && len(res.Song) < 50 {
					res.Song = append(res.Song, toSubSong(t))
				}
			}
			for _, al := range albums {
				if (strings.Contains(strings.ToLower(al.Name), keyword) || strings.Contains(strings.ToLower(al.Artist), keyword)) && len(res.Album) < 20 {
					res.Album = append(res.Album, toSubAlbum(al, nil))
				}
			}
			for _, ar := range artists {
				if strings.Contains(strings.ToLower(ar.Name), keyword) && len(res.Artist) < 20 {
					res.Artist = append(res.Artist, SubArtist{ID: ar.ID, Name: ar.Name, AlbumCount: ar.AlbumCount, CoverArt: ar.CoverKey})
				}
			}
		}
		a.writeSub(w, r, &SubEnvelope{SearchResult3: &res})
	case "getStarred2", "getStarred":
		favs := a.db.FavoriteIDs()
		list := SubAlbumList{}
		seen := map[string]bool{}
		for id := range favs {
			if t := a.db.Track(id); t != nil && !seen[t.AlbumID] {
				seen[t.AlbumID] = true
				if al, _ := a.db.Album(t.AlbumID); al != nil {
					list.Album = append(list.Album, toSubAlbum(al, nil))
				}
			}
		}
		a.writeSub(w, r, &SubEnvelope{Starred2: &list})
	case "star", "unstar":
		on := method == "star"
		id := firstNonEmpty(r.URL.Query().Get("id"), r.URL.Query().Get("albumId"))
		if id == "" {
			a.subFail(w, r, 10, "缺少 id")
			return
		}
		if t := a.db.Track(id); t != nil {
			a.db.SetFavorite(t.ID, on)
		}
		a.writeSub(w, r, &SubEnvelope{})
	case "scrobble":
		if t := a.db.Track(r.URL.Query().Get("id")); t != nil {
			a.db.AddHistory(HistoryEntry{TrackID: t.ID, At: nowUnix(), Source: "subsonic"})
		}
		a.writeSub(w, r, &SubEnvelope{})
	case "stream", "download":
		t := a.db.Track(r.URL.Query().Get("id"))
		if t == nil {
			http.NotFound(w, r)
			return
		}
		a.serveFile(w, r, t)
	case "getCoverArt":
		key := r.URL.Query().Get("id")
		key = strings.TrimPrefix(strings.TrimPrefix(key, "al-"), "tr-")
		if t := a.db.Track(key); t != nil {
			key = t.CoverKey
		} else if al, _ := a.db.Album(key); al != nil {
			key = al.CoverKey
		}
		a.serveCoverKey(w, r, key)
	case "getLyrics":
		title := r.URL.Query().Get("title")
		artist := r.URL.Query().Get("artist")
		// 先按 id 精确找（客户端播放时手上就有 id），再按歌名+歌手找。
		// 命中曲目后走 lyricForTrack：本地 .lrc → 同目录同名 .lrc → 在线刮一次。
		t := a.db.Track(r.URL.Query().Get("id"))
		if t == nil && title != "" {
			tracks, _, _ := a.db.Snapshot()
			for _, x := range tracks {
				if strings.EqualFold(x.Title, title) && (artist == "" || strings.EqualFold(x.Artist, artist)) {
					t = x
					break
				}
			}
		}
		if t != nil {
			if b := a.lyricForTrack(t); strings.TrimSpace(b) != "" {
				a.writeSub(w, r, &SubEnvelope{Lyrics: &SubLyrics{Artist: t.Artist, Title: t.Title, Value: b}})
				return
			}
		}
		// 曲库里没有这首（远程曲目/漫游），直接按歌名+歌手刮一次。
		if b := a.lyricForName(title, artist); strings.TrimSpace(b) != "" {
			a.writeSub(w, r, &SubEnvelope{Lyrics: &SubLyrics{Artist: artist, Title: title, Value: b}})
			return
		}
		a.writeSub(w, r, &SubEnvelope{Lyrics: &SubLyrics{}})
	case "getPlaylists":
		ps := a.db.Playlists()
		out := SubPlaylists{}
		for _, p := range ps {
			_, tracks := a.db.Playlist(p.ID)
			dur := 0
			for _, t := range tracks {
				dur += t.Duration
			}
			out.Playlist = append(out.Playlist, SubPlaylist{ID: p.ID, Name: p.Name, Owner: p.Owner, SongCount: len(tracks), Duration: dur})
		}
		a.writeSub(w, r, &SubEnvelope{Playlists: &out})
	case "getPlaylist":
		p, tracks := a.db.Playlist(r.URL.Query().Get("id"))
		if p == nil {
			a.subFail(w, r, 70, "Playlist not found")
			return
		}
		sp := SubPlaylist{ID: p.ID, Name: p.Name, Owner: p.Owner, Comment: p.Comment, SongCount: len(tracks)}
		for _, t := range tracks {
			sp.Entry = append(sp.Entry, toSubSong(t))
			sp.Duration += t.Duration
		}
		a.writeSub(w, r, &SubEnvelope{Playlist: &sp})
	case "createPlaylist":
		name := r.URL.Query().Get("name")
		if name == "" {
			name = "新歌单"
		}
		p := a.db.CreatePlaylist(name, "subsonic")
		for _, id := range r.URL.Query()["songId"] {
			a.db.UpdatePlaylist(p.ID, func(pl *Playlist) bool { pl.TrackIDs = append(pl.TrackIDs, id); return true })
		}
		a.writeSub(w, r, &SubEnvelope{})
	case "updatePlaylist", "deletePlaylist":
		id := r.URL.Query().Get("playlistId")
		if method == "deletePlaylist" {
			a.db.DeletePlaylist(id)
			a.writeSub(w, r, &SubEnvelope{})
			return
		}
		a.db.UpdatePlaylist(id, func(p *Playlist) bool {
			if n := r.URL.Query().Get("name"); n != "" {
				p.Name = n
			}
			p.Comment = r.URL.Query().Get("comment")
			for _, sid := range r.URL.Query()["songIdToAdd"] {
				p.TrackIDs = append(p.TrackIDs, sid)
			}
			for _, idx := range r.URL.Query()["songIndexToRemove"] {
				i, err := strconv.Atoi(idx)
				if err == nil && i >= 0 && i < len(p.TrackIDs) {
					p.TrackIDs = append(p.TrackIDs[:i], p.TrackIDs[i+1:]...)
				}
			}
			return true
		})
		a.writeSub(w, r, &SubEnvelope{})
	case "getScanStatus", "startScan":
		st := a.sc.State()
		if method == "startScan" {
			a.sc.Start()
		}
		a.writeSub(w, r, &SubEnvelope{ScanStatus: &SubScanStatus{Scanning: st.Running, Count: st.Total}})
	default:
		a.subFail(w, r, 0, "方法未实现: "+method)
	}
}

func toSubSong(t *Track) SubSong {
	return SubSong{
		ID: t.ID, IsDir: false, Title: t.Title, Album: t.Album, Artist: t.Artist,
		Track: t.TrackNo, Year: t.Year, Genre: t.Genre, CoverArt: t.CoverKey,
		Size: t.Size, ContentType: mimeForExt(filepath.Ext(t.Path)), Suffix: strings.TrimPrefix(filepath.Ext(t.Path), "."),
		Duration: t.Duration, BitRate: t.Bitrate, Path: t.RelPath, AlbumID: t.AlbumID, ArtistID: t.ArtistID,
		Type: "music", Created: formatISO(t.AddedAt), Parent: t.AlbumID,
	}
}

func toSubAlbum(al *Album, tracks []*Track) SubAlbum {
	sa := SubAlbum{ID: al.ID, Name: al.Name, Artist: al.Artist, CoverArt: al.CoverKey, SongCount: al.TrackCount, Duration: al.Duration, Year: al.Year, Genre: al.Genre, Created: formatISO(al.AddedAt)}
	if al.Artist != "" {
		sa.ArtistID = shortID(normKey(al.Artist, ""))
	}
	for _, t := range tracks {
		sa.Song = append(sa.Song, toSubSong(t))
	}
	return sa
}

func buildIndex(artists []*Artist) []SubIndex {
	buckets := map[string][]SubArtist{}
	var keys []string
	for _, ar := range artists {
		letter := "#"
		if n := strings.TrimSpace(ar.Name); n != "" {
			r := []rune(strings.ToUpper(n))[0]
			if (r >= 'A' && r <= 'Z') || r > 127 {
				letter = string(r)
			}
		}
		if _, ok := buckets[letter]; !ok {
			keys = append(keys, letter)
		}
		buckets[letter] = append(buckets[letter], SubArtist{ID: ar.ID, Name: ar.Name, AlbumCount: ar.AlbumCount, CoverArt: ar.CoverKey})
	}
	sort.Strings(keys)
	out := make([]SubIndex, 0, len(keys))
	for _, k := range keys {
		out = append(out, SubIndex{Name: k, Artist: buckets[k]})
	}
	return out
}

func atoiDefault(s string, def int) int {
	if v, err := strconv.Atoi(s); err == nil {
		return v
	}
	return def
}

func firstNonEmpty(vals ...string) string {
	for _, v := range vals {
		if v != "" {
			return v
		}
	}
	return ""
}
