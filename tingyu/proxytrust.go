package main

import (
	"context"
	"fmt"
	"net"
	"net/http"
	"strings"
)

// proxyTrustCtxKey 是写入请求 context 的键类型，避免和其他 context 键冲突。
type proxyTrustCtxKey string

// ctxKeyProto 保存 X-Forwarded-Proto 的值（仅在来源可信时采信）。
// 不写回 r.URL.Scheme / r.TLS，避免语义重复与误改。
const ctxKeyProto proxyTrustCtxKey = "tingyu.proto"

// defaultTrustedCIDRs 未显式配置时默认信任的本机/私有网段。
var defaultTrustedCIDRs = []string{
	"10.0.0.0/8",
	"172.16.0.0/12",
	"192.168.0.0/16",
	"127.0.0.1/32",
	"::1/128",
}

// ProxyTrust 描述反向代理信任策略。
// Enabled 为 false 时 Middleware 原样放行；TrustedCIDRs 是规范化后的 CIDR 列表。
type ProxyTrust struct {
	Enabled      bool
	TrustedCIDRs []string

	networks []*net.IPNet
}

// NewProxyTrust 解析逗号分隔的 CIDR 列表；单个 IP 自动按 /32 或 /128 处理。
// cidrs 为空时使用默认私有网段。
func NewProxyTrust(enabled bool, cidrs string) (*ProxyTrust, error) {
	p := &ProxyTrust{Enabled: enabled}
	raw := strings.TrimSpace(cidrs)
	var items []string
	if raw == "" {
		items = append(items, defaultTrustedCIDRs...)
	} else {
		for _, part := range strings.Split(raw, ",") {
			if s := strings.TrimSpace(part); s != "" {
				items = append(items, s)
			}
		}
	}
	for _, item := range items {
		n, err := parseTrustedCIDR(item)
		if err != nil {
			return nil, fmt.Errorf("proxytrust: 无效的信任网段 %q: %w", item, err)
		}
		p.networks = append(p.networks, n)
		p.TrustedCIDRs = append(p.TrustedCIDRs, n.String())
	}
	return p, nil
}

// parseTrustedCIDR 接受 CIDR（含 /）或单个 IP。
func parseTrustedCIDR(s string) (*net.IPNet, error) {
	s = strings.TrimSpace(s)
	if s == "" {
		return nil, fmt.Errorf("空字符串")
	}
	if strings.Contains(s, "/") {
		_, n, err := net.ParseCIDR(s)
		if err != nil {
			return nil, err
		}
		return n, nil
	}
	ip := net.ParseIP(strings.Trim(s, "[]"))
	if ip == nil {
		return nil, fmt.Errorf("既不是 CIDR 也不是 IP")
	}
	bits := 32
	if ip.To4() == nil {
		bits = 128
	}
	return &net.IPNet{IP: ip, Mask: net.CIDRMask(bits, bits)}, nil
}

// Middleware 仅在来源 IP 命中信任网段时采信 X-Forwarded-* 头。
func (p *ProxyTrust) Middleware(next http.Handler) http.Handler {
	if next == nil {
		next = http.NotFoundHandler()
	}
	if p == nil || !p.Enabled {
		return next
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		remote := parseAddrIP(r.RemoteAddr)
		if remote == nil || !p.trusted(remote) {
			// 非信任来源：所有转发头一律忽略，防伪造。
			next.ServeHTTP(w, r)
			return
		}

		if xff := strings.TrimSpace(r.Header.Get("X-Forwarded-For")); xff != "" {
			if client, ok := p.clientFromXFF(xff); ok {
				r.RemoteAddr = net.JoinHostPort(client, "0")
			}
		}

		ctx := r.Context()
		if proto := strings.TrimSpace(r.Header.Get("X-Forwarded-Proto")); proto != "" {
			ctx = context.WithValue(ctx, ctxKeyProto, proto)
		}

		if host := strings.TrimSpace(r.Header.Get("X-Forwarded-Host")); host != "" {
			r.Host = host
		}
		if ctx != r.Context() {
			r = r.WithContext(ctx)
		}
		next.ServeHTTP(w, r)
	})
}

// trusted 判断 IP 是否在信任网段内。
func (p *ProxyTrust) trusted(ip net.IP) bool {
	if p == nil || ip == nil {
		return false
	}
	for _, n := range p.networks {
		if n.Contains(ip) {
			return true
		}
	}
	return false
}

// clientFromXFF 从 X-Forwarded-For 链中取真实客户端：
// 从右往左跳过可信跳，遇到的第一个非信任地址即真实客户端（更左侧可能被伪造，忽略）。
func (p *ProxyTrust) clientFromXFF(xff string) (string, bool) {
	parts := strings.Split(xff, ",")
	for i := len(parts) - 1; i >= 0; i-- {
		s := strings.TrimSpace(parts[i])
		if s == "" {
			continue
		}
		ip := parseAddrIP(s)
		if ip == nil {
			continue
		}
		if p.trusted(ip) {
			continue
		}
		return ip.String(), true
	}
	return "", false
}

// parseAddrIP 解析 "ip"、"ip:port"、"[v6]:port"、"[v6]" 等形态。
func parseAddrIP(s string) net.IP {
	s = strings.TrimSpace(s)
	if s == "" {
		return nil
	}
	if ip := net.ParseIP(s); ip != nil {
		return ip
	}
	if host, _, err := net.SplitHostPort(s); err == nil {
		if ip := net.ParseIP(strings.Trim(host, "[]")); ip != nil {
			return ip
		}
	}
	if ip := net.ParseIP(strings.Trim(s, "[]")); ip != nil {
		return ip
	}
	return nil
}

// ClientIP 返回请求的客户端 IP（解析 RemoteAddr）；
// 解析失败时原样返回 RemoteAddr，便于排查异常形态。
func ClientIP(r *http.Request) string {
	if r == nil {
		return ""
	}
	addr := strings.TrimSpace(r.RemoteAddr)
	host, _, err := net.SplitHostPort(addr)
	if err != nil {
		return addr
	}
	return strings.Trim(host, "[]")
}
