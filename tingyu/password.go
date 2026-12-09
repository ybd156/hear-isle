package main

// 口令摘要：PBKDF2-HMAC-SHA256。
//
// 旧实现是单轮 sha1(salt+":"+pw)，GPU 上每秒几十亿次，库里 0600 也挡不住离线爆破
// （用户一旦拿到 library.json 就等于拿到口令明文）。
// 这里用标准库实现 PBKDF2，不给项目引入任何依赖；旧格式仍然能登录，
// 成功登录时透明升级成新格式，不需要用户改密。
//
// 存储格式：pbkdf2$<迭代次数>$<salt-hex>$<derived-key-hex>

import (
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/hex"
	"fmt"
	"strconv"
	"strings"
)

const (
	// OWASP 口令存储建议里 PBKDF2-HMAC-SHA256 的下限是 600000；
	// 这里取 210000 是在树莓派级 NAS（本机实测 ~90ms/次）和抗爆破之间折中，
	// 迭代次数写在存储串里，以后调高不影响旧口令校验。
	pbkdf2Iterations = 210000
	pbkdf2KeyLen     = 32
	pbkdf2Prefix     = "pbkdf2$"
)

// pbkdf2SHA256 是 RFC 8018 §5.2 的实现（stdlib 里没有，x/crypto 又不想引）。
func pbkdf2SHA256(pw, salt []byte, iter, keyLen int) []byte {
	prf := hmac.New(sha256.New, pw)
	hLen := prf.Size()
	blocks := (keyLen + hLen - 1) / hLen
	out := make([]byte, 0, blocks*hLen)
	var idx [4]byte
	for block := 1; block <= blocks; block++ {
		prf.Reset()
		prf.Write(salt)
		idx[0] = byte(block >> 24)
		idx[1] = byte(block >> 16)
		idx[2] = byte(block >> 8)
		idx[3] = byte(block)
		prf.Write(idx[:])
		u := prf.Sum(nil)
		t := make([]byte, len(u))
		copy(t, u)
		for i := 1; i < iter; i++ {
			prf.Reset()
			prf.Write(u)
			u = prf.Sum(u[:0])
			for j := range t {
				t[j] ^= u[j]
			}
		}
		out = append(out, t...)
	}
	return out[:keyLen]
}

// newPasswordHash 生成新格式摘要（自带随机 salt）。
func newPasswordHash(pw string) string {
	salt := make([]byte, 16)
	if _, err := rand.Read(salt); err != nil {
		// crypto/rand 失败在 Go 里是致命环境问题；退回时间无关的固定 salt 只会更糟，
		// 所以直接 panic，让调用方（启动/建号）立刻失败而不是悄悄存弱哈希。
		panic("crypto/rand 不可用: " + err.Error())
	}
	sum := pbkdf2SHA256([]byte(pw), salt, pbkdf2Iterations, pbkdf2KeyLen)
	return fmt.Sprintf("%s%d$%s$%s", pbkdf2Prefix, pbkdf2Iterations,
		hex.EncodeToString(salt), hex.EncodeToString(sum))
}

// setPassword 一次性写好口令相关的三个字段：
// Hash（新格式摘要）、Salt（清空，只服务旧格式）、Enc（Subsonic token 认证需要的可逆副本）。
func (u *User) setPassword(pw string) {
	if u == nil {
		return
	}
	u.Hash = newPasswordHash(pw)
	u.Salt = ""
	u.Enc = sealSecret(pw)
	u.WeakPassword = isWeakPassword(pw)
}

// verifyPassword 校验口令，兼容旧库里的单轮 sha1 格式。
func verifyPassword(u *User, pw string) bool {
	if u == nil {
		return false
	}
	if strings.HasPrefix(u.Hash, pbkdf2Prefix) {
		parts := strings.Split(strings.TrimPrefix(u.Hash, pbkdf2Prefix), "$")
		if len(parts) != 3 {
			return false
		}
		iter, err := strconv.Atoi(parts[0])
		if err != nil || iter < 1 || iter > 5000000 {
			return false
		}
		salt, err := hex.DecodeString(parts[1])
		if err != nil {
			return false
		}
		want, err := hex.DecodeString(parts[2])
		if err != nil || len(want) == 0 {
			return false
		}
		got := pbkdf2SHA256([]byte(pw), salt, iter, len(want))
		return subtle.ConstantTimeCompare(got, want) == 1
	}
	// 旧格式：单轮 sha1(salt+":"+pw)
	return subtle.ConstantTimeCompare([]byte(u.Hash), []byte(hashPassword(u.Salt, pw))) == 1
}

// passwordNeedsUpgrade 判断这条口令摘要是不是旧格式（登录成功后据此透明升级）。
func passwordNeedsUpgrade(u *User) bool {
	return u != nil && u.Hash != "" && !strings.HasPrefix(u.Hash, pbkdf2Prefix)
}
