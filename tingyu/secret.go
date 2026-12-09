package main

import (
	"crypto/aes"
	"crypto/cipher"
	"crypto/rand"
	"encoding/base64"
	"log"
	"os"
	"path/filepath"
	"strings"
	"sync"
)

// 口令字段 User.Enc 的存储格式演进：
//
//	老库：base64(明文)                      —— 拿到 library.json 就能直接读出密码
//	新库："v2:" + base64(nonce||AES-256-GCM) —— 需要同目录的 secret.key 才能还原
//
// Subsonic 的 t=md5(password+salt) 与兼容层的 SHA-256(明文) 校验都要求服务端能
// 还原明文，所以这里是「加密存储」而不是不可逆哈希。真正的保护来自两点：
// 库文件 0600、密钥单独成文件（0600）且不随 library.json 一起传播。
const secretPrefix = "v2:"

var (
	secretMu  sync.RWMutex
	secretKey []byte
)

// loadSecretKey 读取（必要时生成）data 目录下的 secret.key。
// 必须在读库之前调用：老库迁移与口令校验都依赖它。
func loadSecretKey(dir string) {
	p := filepath.Join(dir, "secret.key")
	b, err := os.ReadFile(p)
	if err != nil || len(b) != 32 {
		buf := make([]byte, 32)
		if _, err := rand.Read(buf); err != nil {
			log.Printf("[crypto] 生成 secret.key 失败，口令仍按 base64 存储: %v", err)
			return
		}
		if err := os.WriteFile(p, buf, 0o600); err != nil {
			log.Printf("[crypto] 写 secret.key 失败，口令仍按 base64 存储: %v", err)
			return
		}
		b = buf
		log.Printf("[crypto] 已生成 %s；备份 library.json 时必须一并备份它，否则口令无法还原", p)
	}
	secretMu.Lock()
	secretKey = b
	secretMu.Unlock()
}

// gcmOf 返回 AEAD；密钥不可用（生成失败 / 目录只读）时返回 false。
func gcmOf() (cipher.AEAD, bool) {
	secretMu.RLock()
	key := secretKey
	secretMu.RUnlock()
	if len(key) != 32 {
		return nil, false
	}
	block, err := aes.NewCipher(key)
	if err != nil {
		return nil, false
	}
	g, err := cipher.NewGCM(block)
	if err != nil {
		return nil, false
	}
	return g, true
}

// sealSecret 把明文口令加密成库文件里的 Enc 字段。
// 密钥不可用时退回 base64：宁可存储强度退回老样子，也不能让用户设不了密码。
func sealSecret(plain string) string {
	fallback := func() string { return base64.StdEncoding.EncodeToString([]byte(plain)) }
	g, ok := gcmOf()
	if !ok {
		return fallback()
	}
	nonce := make([]byte, g.NonceSize())
	if _, err := rand.Read(nonce); err != nil {
		return fallback()
	}
	return secretPrefix + base64.StdEncoding.EncodeToString(g.Seal(nonce, nonce, []byte(plain), nil))
}

// openSecret 还原 Enc。第二个返回值表示「确实拿到了明文」。
// 老库的 base64(明文) 也在这里被认出来，好让迁移和校验共用一条路径。
func openSecret(blob string) (string, bool) {
	if blob == "" {
		return "", false
	}
	if !strings.HasPrefix(blob, secretPrefix) {
		raw, err := base64.StdEncoding.DecodeString(blob)
		if err != nil || len(raw) == 0 {
			return "", false
		}
		return string(raw), true
	}
	g, ok := gcmOf()
	if !ok {
		return "", false
	}
	raw, err := base64.StdEncoding.DecodeString(strings.TrimPrefix(blob, secretPrefix))
	if err != nil || len(raw) < g.NonceSize() {
		return "", false
	}
	nonce, body := raw[:g.NonceSize()], raw[g.NonceSize():]
	plain, err := g.Open(nil, nonce, body, nil)
	if err != nil {
		return "", false
	}
	return string(plain), true
}

// needsSeal 判断 Enc 是否还是老格式（未加密），迁移时用。
func needsSeal(blob string) bool {
	return blob != "" && !strings.HasPrefix(blob, secretPrefix)
}
