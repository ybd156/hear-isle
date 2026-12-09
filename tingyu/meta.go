package main

import (
	"bytes"
	"encoding/binary"
	"os"
	"strconv"
	"strings"
	"unicode/utf16"
)

// Meta 是从音频文件里读出来的全部元数据（含内嵌封面与歌词）。
type Meta struct {
	Title         string
	Artist        string
	AlbumArtist   string
	Album         string
	Genre         string
	Year          int
	TrackNo       int
	DiscNo        int
	Duration      int
	Bitrate       int
	SampleRate    int
	Channels      int
	BitsPerSample int
	Cover         []byte
	Lyrics        string
	Format        string
}

var audioExts = map[string]string{
	".mp3": "mp3", ".flac": "flac", ".m4a": "m4a", ".mp4": "m4a", ".aac": "aac",
	".ogg": "ogg", ".opus": "opus", ".wav": "wav", ".wma": "wma", ".ape": "ape",
	".dsf": "dsf", ".dff": "dff", ".aiff": "aiff", ".aif": "aiff", ".mpc": "mpc",
}

func isAudioExt(name string) (string, bool) {
	i := strings.LastIndexByte(name, '.')
	if i < 0 {
		return "", false
	}
	f, ok := audioExts[strings.ToLower(name[i:])]
	return f, ok
}

// ParseAudio 按扩展名分派到对应解析器。任何解析器内部 panic 都会被兜住，
// 保证一个坏文件不会中断整次扫描。
func ParseAudio(path, format string, size int64) (m *Meta, err error) {
	m = &Meta{Format: format}
	defer func() {
		if r := recover(); r != nil {
			err = nil // 坏标签不致命：保留文件名兜底
		}
	}()
	f, e := os.Open(path)
	if e != nil {
		return m, e
	}
	defer f.Close()

	switch format {
	case "mp3":
		parseMP3(f, size, m)
	case "flac":
		parseFLAC(f, size, m)
	case "m4a", "aac":
		parseMP4(f, size, m)
	case "wav":
		parseWAV(f, size, m)
	case "ogg", "opus":
		parseOGG(f, size, m)
	default:
		m.Duration = uint16Duration(f, size)
	}
	return m, nil
}

func uint16Duration(f *os.File, size int64) int { return 0 }

// ---------- 通用小工具 ----------

func synchsafe(b []byte) int {
	if len(b) < 4 {
		return 0
	}
	return int(b[0]&0x7f)<<21 | int(b[1]&0x7f)<<14 | int(b[2]&0x7f)<<7 | int(b[3]&0x7f)
}

func be32(b []byte) int {
	if len(b) < 4 {
		return 0
	}
	return int(binary.BigEndian.Uint32(b))
}

func le32(b []byte) int {
	if len(b) < 4 {
		return 0
	}
	return int(binary.LittleEndian.Uint32(b))
}

func le64(b []byte) uint64 {
	if len(b) < 8 {
		return 0
	}
	return binary.LittleEndian.Uint64(b)
}

func be64(b []byte) uint64 {
	if len(b) < 8 {
		return 0
	}
	return binary.BigEndian.Uint64(b)
}

// decodeText 处理 ID3 的四种文本编码。
func decodeText(enc byte, b []byte) string {
	// UTF-16 的终结符是 0x0000（两个字节），必须按「码元」裁，不能按字节 TrimRight：
	// 标题末尾若是 ASCII 字符（"…(DJ版)" 的 ")"），它自身的第二个字节就是 0x00，
	// 按字节裁会把这个 0x00 一起吃掉，最后一个字符就变成半个码元被丢弃。
	// 实测症状：「万里长城永不倒 (DJ完整版)」入库成「万里长城永不倒 (DJ完整版」。
	if enc == 1 || enc == 2 {
		for len(b) >= 2 && b[len(b)-1] == 0 && b[len(b)-2] == 0 {
			b = b[:len(b)-2]
		}
		if len(b)%2 == 1 {
			b = b[:len(b)-1]
		}
	} else {
		b = bytes.TrimRight(b, "\x00")
	}
	switch enc {
	case 0:
		return strings.TrimSpace(string(b))
	case 3:
		return strings.TrimSpace(string(b))
	case 1:
		if len(b) < 2 {
			return ""
		}
		be := b[0] == 0xFE && b[1] == 0xFF
		var u []uint16
		for i := 2; i+1 < len(b); i += 2 {
			if be {
				u = append(u, binary.BigEndian.Uint16(b[i:i+2]))
			} else {
				u = append(u, binary.LittleEndian.Uint16(b[i:i+2]))
			}
		}
		return strings.TrimSpace(string(utf16.Decode(u)))
	case 2:
		var u []uint16
		for i := 0; i+1 < len(b); i += 2 {
			u = append(u, binary.BigEndian.Uint16(b[i:i+2]))
		}
		return strings.TrimSpace(string(utf16.Decode(u)))
	}
	return strings.TrimSpace(string(b))
}

func atoiSafe(s string) int {
	s = strings.TrimSpace(strings.SplitN(s, "/", 2)[0])
	n, err := strconv.Atoi(s)
	if err != nil {
		return 0
	}
	return n
}

// ---------- MP3 ----------

var mp3BitrateV1L3 = []int{0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0}
var mp3BitrateV2L3 = []int{0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0}
var mp3Rates = map[int][]int{3: {44100, 48000, 32000}, 2: {22050, 24000, 16000}, 0: {11025, 12000, 8000}}

func parseMP3(f *os.File, size int64, m *Meta) {
	hdr := make([]byte, 10)
	m.Cover = nil
	audioStart := int64(0)
	if n, _ := f.ReadAt(hdr, 0); n >= 10 && string(hdr[:3]) == "ID3" {
		ver := int(hdr[3])
		flags := hdr[5]
		tagSize := synchsafe(hdr[6:10])
		read := tagSize
		if read > 16<<20 {
			read = 16 << 20
		}
		buf := make([]byte, read)
		n2, _ := f.ReadAt(buf, 10)
		buf = buf[:n2]
		if flags&0x80 != 0 { // unsynchronisation
			buf = deunsync(buf)
		}
		parseID3Frames(buf, ver, m)
		audioStart = int64(10 + tagSize)
		if flags&0x10 != 0 {
			audioStart += 10
		}
	} else if n >= 3 && string(hdr[:3]) == "ID3" {
		audioStart = 10
	}
	if audioStart >= size {
		return
	}
	// ID3v1 补位
	tail := make([]byte, 128)
	if n, _ := f.ReadAt(tail, size-128); n == 128 && string(tail[:3]) == "TAG" {
		if m.Title == "" {
			m.Title = decodeText(0, tail[3:33])
		}
		if m.Artist == "" {
			m.Artist = decodeText(0, tail[33:63])
		}
		if m.Album == "" {
			m.Album = decodeText(0, tail[63:93])
		}
		if m.Year == 0 {
			m.Year = atoiSafe(strings.TrimSpace(string(tail[93:97])))
		}
	}

	// 找第一个帧头，取码率/采样率，并读 Xing 头求时长
	probe := make([]byte, 64<<10)
	n, _ := f.ReadAt(probe, audioStart)
	probe = probe[:n]
	off := -1
	for i := 0; i+4 < len(probe); i++ {
		if probe[i] == 0xFF && probe[i+1]&0xE0 == 0xE0 {
			ver := int((probe[i+1] >> 3) & 0x03)
			layer := int((probe[i+1] >> 1) & 0x03)
			brIdx := int(probe[i+2] >> 4)
			srIdx := int((probe[i+2] >> 2) & 0x03)
			if ver != 1 && layer == 1 && brIdx != 0 && brIdx != 15 && srIdx != 3 {
				off = i
				break
			}
		}
	}
	if off < 0 {
		return
	}
	b1, b2, b3 := probe[off+1], probe[off+2], probe[off+3]
	ver := int((b1 >> 3) & 0x03) // 3=MPEG1 2=MPEG2 0=MPEG2.5
	brIdx := int(b2 >> 4)
	srIdx := int((b2 >> 2) & 0x03)
	pad := int((b2 >> 1) & 0x01)
	channelMode := int(b3 >> 6)
	m.SampleRate = mp3Rates[ver][srIdx]
	if ver == 3 {
		m.Bitrate = mp3BitrateV1L3[brIdx]
	} else {
		m.Bitrate = mp3BitrateV2L3[brIdx]
	}
	if channelMode == 3 {
		m.Channels = 1
	} else {
		m.Channels = 2
	}
	samplesPerFrame := 1152
	if ver != 3 {
		samplesPerFrame = 576
	}

	// Xing/Info 帧计数（位于 side info 之后）
	xingOff := off + 4 + 17
	if ver != 3 {
		xingOff = off + 4 + 9
	}
	if channelMode != 3 && ver != 3 {
		xingOff = off + 4 + 17
	}
	rest := probe[off:]
	if len(rest) > 64 {
		tag := string(rest[xingOff-min(xingOff, len(rest)-4) : min(xingOff+4, len(rest))])
		_ = tag
	}
	frames := 0
	if xingOff+12 <= len(probe[off:]) {
		seg := probe[off+xingOff:]
		if string(seg[:4]) == "Xing" || string(seg[:4]) == "Info" {
			flags := be32(seg[4:8])
			if flags&1 != 0 {
				frames = be32(seg[8:12])
			}
		}
	}
	if frames > 0 && m.SampleRate > 0 {
		m.Duration = frames * samplesPerFrame / m.SampleRate
	} else if m.Bitrate > 0 {
		m.Duration = int((size - audioStart) * 8 / int64(m.Bitrate) / 1000)
	}
	_ = pad
}

func deunsync(b []byte) []byte {
	out := make([]byte, 0, len(b))
	for i := 0; i < len(b); i++ {
		out = append(out, b[i])
		if b[i] == 0xFF && i+1 < len(b) && b[i+1] == 0x00 {
			i++
		}
	}
	return out
}

func parseID3Frames(buf []byte, ver int, m *Meta) {
	pos := 0
	for pos+(map[bool]int{true: 10, false: 6}[ver >= 3]) <= len(buf) {
		var id string
		var sz int
		var hdr int
		if ver >= 3 {
			if pos+10 > len(buf) {
				return
			}
			id = string(buf[pos : pos+4])
			if ver == 4 {
				sz = synchsafe(buf[pos+4 : pos+8])
			} else {
				sz = be32(buf[pos+4 : pos+8])
			}
			hdr = 10
		} else {
			if pos+6 > len(buf) {
				return
			}
			id = string(buf[pos : pos+3])
			sz = int(buf[pos+3])<<16 | int(buf[pos+4])<<8 | int(buf[pos+5])
			hdr = 6
		}
		if id == "" || id[0] == 0 || sz <= 0 {
			return
		}
		if pos+hdr+sz > len(buf) {
			return
		}
		body := buf[pos+hdr : pos+hdr+sz]
		pos += hdr + sz
		if len(body) < 2 {
			continue
		}
		enc := body[0]
		switch id {
		case "TIT2", "TT2":
			m.Title = decodeText(enc, body[1:])
		case "TPE1", "TP1":
			m.Artist = decodeText(enc, body[1:])
		case "TPE2", "TP2":
			m.AlbumArtist = decodeText(enc, body[1:])
		case "TALB", "TAL":
			m.Album = decodeText(enc, body[1:])
		case "TCON", "TCO":
			m.Genre = cleanGenre(decodeText(enc, body[1:]))
		case "TRCK", "TRK":
			m.TrackNo = atoiSafe(decodeText(enc, body[1:]))
		case "TPOS", "TPA":
			m.DiscNo = atoiSafe(decodeText(enc, body[1:]))
		case "TYER", "TDRC", "TYE":
			m.Year = atoiSafe(decodeText(enc, body[1:]))
		case "USLT", "ULT":
			// enc + lang(3) + desc(0) + text
			i := 1 + 3
			if i >= len(body) {
				break
			}
			// 跳过描述
			sep := 1
			if enc == 1 || enc == 2 {
				sep = 2
			}
			j := i
			for j+sep <= len(body) {
				if sep == 2 {
					if body[j] == 0 && body[j+1] == 0 {
						j += 2
						break
					}
				} else if body[j] == 0 {
					j++
					break
				}
				j++
			}
			if j < len(body) {
				m.Lyrics = decodeText(enc, body[j:])
			}
		case "APIC":
			if len(body) < 4 {
				break
			}
			i := 1
			// mime 以 0 结尾
			for i < len(body) && body[i] != 0 {
				i++
			}
			i++ // 跳过 0
			if i >= len(body) {
				break
			}
			picType := body[i]
			i++
			sep := 1
			if enc == 1 || enc == 2 {
				sep = 2
			}
			for i+sep <= len(body) {
				if sep == 2 {
					if body[i] == 0 && body[i+1] == 0 {
						i += 2
						break
					}
				} else if body[i] == 0 {
					i++
					break
				}
				i++
			}
			if i < len(body) && (picType == 3 || picType == 0 || m.Cover == nil) {
				if picType == 3 || m.Cover == nil {
					m.Cover = append([]byte(nil), body[i:]...)
				}
			}
		case "PIC": // ID3v2.2
			if len(body) < 5 {
				break
			}
			i := 4 // enc + 3 字节格式
			for i < len(body) && body[i] != 0 {
				i++
			}
			i++
			if i < len(body) {
				m.Cover = append([]byte(nil), body[i:]...)
			}
		}
	}
}

func cleanGenre(s string) string {
	// "(17)Rock" 这类写法
	if strings.HasPrefix(s, "(") {
		if i := strings.IndexByte(s, ')'); i > 0 {
			s = s[i+1:]
		}
	}
	return strings.TrimSpace(s)
}

// ---------- FLAC ----------

func parseFLAC(f *os.File, size int64, m *Meta) {
	head := make([]byte, 4)
	if n, _ := f.ReadAt(head, 0); n < 4 || string(head) != "fLaC" {
		return
	}
	m.Channels = 2
	pos := int64(4)
	for i := 0; i < 128; i++ {
		bh := make([]byte, 4)
		if n, _ := f.ReadAt(bh, pos); n < 4 {
			return
		}
		last := bh[0]&0x80 != 0
		typ := bh[0] & 0x7f
		ln := int(bh[1])<<16 | int(bh[2])<<8 | int(bh[3])
		pos += 4
		if ln > 32<<20 {
			return
		}
		buf := make([]byte, ln)
		if n, _ := f.ReadAt(buf, pos); n < ln {
			return
		}
		pos += int64(ln)
		switch typ {
		case 0: // STREAMINFO
			if len(buf) >= 34 {
				sr := int(buf[10])<<12 | int(buf[11])<<4 | int(buf[12])>>4
				ch := int(buf[12]>>1) & 0x07
				bps := int(buf[12]&0x01)<<4 | int(buf[13])>>4
				total := int64(buf[13]&0x0f)<<32 | int64(be32(buf[14:18]))
				m.SampleRate = sr
				m.Channels = ch + 1 // STREAMINFO 里存的是 channels-1
				m.BitsPerSample = bps + 1
				if sr > 0 && total > 0 {
					m.Duration = int(total / int64(sr))
					if m.Duration > 0 {
						m.Bitrate = int(size * 8 / int64(m.Duration) / 1000)
					}
				}
			}
		case 4: // VORBIS_COMMENT
			if len(buf) < 8 {
				break
			}
			p := 0
			vl := le32(buf[p:])
			p += 4 + vl
			if p+4 > len(buf) {
				break
			}
			cnt := le32(buf[p:])
			p += 4
			for k := 0; k < cnt && p+4 <= len(buf); k++ {
				l := le32(buf[p:])
				p += 4
				if l < 0 || p+l > len(buf) {
					break
				}
				line := string(buf[p : p+l])
				p += l
				eq := strings.IndexByte(line, '=')
				if eq <= 0 {
					continue
				}
				key := strings.ToUpper(line[:eq])
				val := line[eq+1:]
				switch key {
				case "TITLE":
					m.Title = val
				case "ARTIST":
					m.Artist = val
				case "ALBUMARTIST", "ALBUM ARTIST":
					m.AlbumArtist = val
				case "ALBUM":
					m.Album = val
				case "GENRE":
					m.Genre = val
				case "DATE", "YEAR":
					m.Year = atoiSafe(val)
				case "TRACKNUMBER":
					m.TrackNo = atoiSafe(val)
				case "DISCNUMBER":
					m.DiscNo = atoiSafe(val)
				case "LYRICS", "UNSYNCEDLYRICS":
					m.Lyrics = val
				}
			}
		case 6: // PICTURE
			if len(buf) < 8 {
				break
			}
			p := 0
			picType := be32(buf[p:])
			p += 4
			ml := be32(buf[p:])
			p += 4 + ml
			if p+4 > len(buf) {
				break
			}
			dl := be32(buf[p:])
			p += 4 + dl
			if p+16 > len(buf) {
				break
			}
			p += 16 // w h depth colors
			dataLen := be32(buf[p:])
			p += 4
			if p+dataLen <= len(buf) && (picType == 3 || m.Cover == nil) {
				m.Cover = append([]byte(nil), buf[p:p+dataLen]...)
			}
		}
		if last {
			break
		}
	}
}

// ---------- MP4 / M4A ----------

func parseMP4(f *os.File, size int64, m *Meta) {
	head := make([]byte, 16)
	if n, _ := f.ReadAt(head, 0); n < 8 {
		return
	}
	walkMP4(f, 0, size, m, 0)
}

func walkMP4(f *os.File, start, end int64, m *Meta, depth int) {
	if depth > 8 {
		return
	}
	pos := start
	for pos+8 <= end {
		h := make([]byte, 16)
		n, _ := f.ReadAt(h, pos)
		if n < 8 {
			return
		}
		sz := int64(be32(h[0:4]))
		name := string(h[4:8])
		hdr := int64(8)
		if sz == 1 {
			if n < 16 {
				return
			}
			sz = int64(be64(h[8:16]))
			hdr = 16
		} else if sz == 0 {
			sz = end - pos
		}
		if sz < hdr || pos+sz > end {
			return
		}
		switch name {
		case "moov", "udta", "trak", "mdia", "minf", "stbl":
			walkMP4(f, pos+hdr, pos+sz, m, depth+1)
		case "meta":
			walkMP4(f, pos+hdr+4, pos+sz, m, depth+1)
		case "ilst":
			walkMP4(f, pos+hdr, pos+sz, m, depth+1)
		case "mvhd":
			buf := make([]byte, min64(sz-hdr, 120))
			f.ReadAt(buf, pos+hdr)
			if len(buf) > 20 {
				if buf[0] == 1 {
					ts := be32(buf[20:24])
					dur := be64(buf[24:32])
					if ts > 0 {
						m.Duration = int(dur / uint64(ts))
					}
				} else {
					ts := be32(buf[12:16])
					dur := be32(buf[16:20])
					if ts > 0 {
						m.Duration = dur / ts
					}
				}
			}
		case "\xa9nam", "\xa9ART", "\xa9alb", "\xa9gen", "\xa9day", "aART", "trkn", "disk", "covr", "\xa9lyr":
			parseIlstItem(f, pos+hdr, pos+sz, name, m)
		}
		pos += sz
	}
}

func parseIlstItem(f *os.File, start, end int64, name string, m *Meta) {
	buf := make([]byte, min64(end-start, 8<<20))
	n, _ := f.ReadAt(buf, start)
	buf = buf[:n]
	// 子 atom "data": size(4) "data"(4) type(4) locale(4) payload
	pos := 0
	for pos+16 <= len(buf) {
		sz := be32(buf[pos:])
		typ := string(buf[pos+4 : pos+8])
		if typ != "data" || sz < 16 || pos+sz > len(buf) {
			break
		}
		dtype := be32(buf[pos+8:])
		payload := buf[pos+16 : pos+sz]
		pos += sz
		switch name {
		case "\xa9nam":
			m.Title = strings.TrimSpace(string(payload))
		case "\xa9ART":
			m.Artist = strings.TrimSpace(string(payload))
		case "aART":
			m.AlbumArtist = strings.TrimSpace(string(payload))
		case "\xa9alb":
			m.Album = strings.TrimSpace(string(payload))
		case "\xa9gen":
			m.Genre = strings.TrimSpace(string(payload))
		case "\xa9day":
			m.Year = atoiSafe(string(payload))
		case "\xa9lyr":
			m.Lyrics = strings.TrimSpace(string(payload))
		case "trkn":
			if len(payload) >= 4 {
				m.TrackNo = int(binary.BigEndian.Uint16(payload[2:4]))
			}
		case "disk":
			if len(payload) >= 4 {
				m.DiscNo = int(binary.BigEndian.Uint16(payload[2:4]))
			}
		case "covr":
			if len(payload) > 4 {
				_ = dtype
				m.Cover = append([]byte(nil), payload...)
			}
		}
	}
}

func min64(a, b int64) int64 {
	if a < b {
		return a
	}
	return b
}

func min(a, b int) int {
	if a < b {
		return a
	}
	return b
}

// ---------- WAV ----------

func parseWAV(f *os.File, size int64, m *Meta) {
	head := make([]byte, 12)
	if n, _ := f.ReadAt(head, 0); n < 12 || string(head[0:4]) != "RIFF" || string(head[8:12]) != "WAVE" {
		return
	}
	pos := int64(12)
	byteRate := 0
	for pos+8 <= size {
		h := make([]byte, 8)
		if n, _ := f.ReadAt(h, pos); n < 8 {
			return
		}
		id := string(h[0:4])
		ln := int64(le32(h[4:8]))
		pos += 8
		switch id {
		case "fmt ":
			buf := make([]byte, min64(ln, 64))
			f.ReadAt(buf, pos)
			if len(buf) >= 16 {
				m.Channels = int(binary.LittleEndian.Uint16(buf[2:4]))
				m.SampleRate = le32(buf[4:8])
				byteRate = le32(buf[8:12])
				m.BitsPerSample = int(binary.LittleEndian.Uint16(buf[14:16]))
			}
		case "LIST":
			buf := make([]byte, min64(ln, 1<<20))
			f.ReadAt(buf, pos)
			parseRIFFInfo(buf, m)
		case "data":
			if byteRate > 0 {
				m.Duration = int(ln / int64(byteRate))
				if m.Duration > 0 {
					m.Bitrate = int(size * 8 / int64(m.Duration) / 1000)
				}
			}
			return
		}
		if ln%2 == 1 {
			ln++
		}
		pos += ln
	}
}

func parseRIFFInfo(buf []byte, m *Meta) {
	p := 0
	if len(buf) >= 4 && string(buf[0:4]) == "INFO" {
		p = 4
	}
	for p+8 <= len(buf) {
		id := string(buf[p : p+4])
		ln := int(le32(buf[p+4 : p+8]))
		p += 8
		if ln < 0 || p+ln > len(buf) {
			return
		}
		val := strings.TrimSpace(strings.TrimRight(string(buf[p:p+ln]), "\x00"))
		switch id {
		case "INAM":
			m.Title = val
		case "IART":
			m.Artist = val
		case "IPRD":
			m.Album = val
		case "IGNR":
			m.Genre = val
		case "ICRD":
			m.Year = atoiSafe(val)
		}
		p += ln
		if ln%2 == 1 && p < len(buf) {
			p++
		}
	}
}

// ---------- OGG / OPUS ----------

func parseOGG(f *os.File, size int64, m *Meta) {
	head := make([]byte, 4096)
	n, _ := f.ReadAt(head, 0)
	head = head[:n]
	if len(head) < 4 || string(head[0:4]) != "OggS" {
		return
	}
	rate := 0
	// 第一页 payload：\x01vorbis ver(4) ch(1) rate(4) | OpusHead ver(1) ch(1) preskip(2) inrate(4)
	if p := bytes.Index(head, []byte("\x01vorbis")); p >= 0 && p+16 <= len(head) {
		m.Channels = int(head[p+11])
		rate = le32(head[p+12 : p+16])
		m.SampleRate = rate
	} else if p := bytes.Index(head, []byte("OpusHead")); p >= 0 && p+16 <= len(head) {
		m.Channels = int(head[p+9])
		rate = 48000
		m.SampleRate = 48000
	}
	// 末页 granule position → 时长
	tail := make([]byte, 64<<10)
	off := size - int64(len(tail))
	if off < 0 {
		off = 0
	}
	tn, _ := f.ReadAt(tail, off)
	tail = tail[:tn]
	idx := bytes.LastIndex(tail, []byte("OggS"))
	if idx >= 0 && idx+14 <= len(tail) && rate > 0 {
		gp := le64(tail[idx+6 : idx+14])
		if gp > 0 {
			m.Duration = int(gp / uint64(rate))
			if m.Duration > 0 {
				m.Bitrate = int(size * 8 / int64(m.Duration) / 1000)
			}
		}
	}
}
