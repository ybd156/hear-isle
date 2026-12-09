package main

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/url"
	"os"
	"strings"
	"time"
)

// 出站取内容的统一防线。
//
// 服务端会替用户去取「别人给的 URL」：封面图、在线直链、歌词源。
// 只校验一次 URL 不够，必须三道一起上：
//  1. 入口校验 scheme 与 host；
//  2. **连接期**按实际解析到的 IP 判定（在 DialContext 里做，解析与连接是同一次，
//     这样才挡得住 DNS rebinding：先解析到公网、连接时再解析到 127.0.0.1）；
//  3. 每一跳重定向都复检（CheckRedirect），302 到内网/元数据地址同样拦。

// allowLocalNets 只给本地测试用：httptest 起的服务在 127.0.0.1 上。
func allowLocalNets() bool {
	switch strings.ToLower(strings.TrimSpace(os.Getenv("SY_NET_ALLOW_LOCAL"))) {
	case "1", "true", "yes", "on":
		return true
	}
	return false
}

// reservedCIDRs 是 Go 的 IsPrivate 不覆盖、但同样不该被服务端去连的段。
var reservedCIDRs = []string{
	"0.0.0.0/8",      // 本网络
	"100.64.0.0/10",  // CGNAT
	"169.254.0.0/16", // 链路本地
	"192.0.0.0/24",   // IETF 协议分配
	"198.18.0.0/15",  // 基准测试
	"240.0.0.0/4",    // 保留（含 255.255.255.255）
	"fc00::/7",       // IPv6 唯一本地
	"fe80::/10",      // IPv6 链路本地
	"::1/128",        // IPv6 环回
	"ff00::/8",       // IPv6 组播
	"64:ff9b::/96",   // NAT64
	"2001:db8::/32",  // 文档段
}

// ipBlocked 判断这个地址是否禁止出站访问。
func ipBlocked(ip net.IP) bool {
	if ip == nil {
		return true
	}
	if ip4 := ip.To4(); ip4 != nil {
		ip = ip4
	}
	if ip.IsLoopback() || ip.IsPrivate() || ip.IsUnspecified() ||
		ip.IsLinkLocalUnicast() || ip.IsLinkLocalMulticast() ||
		ip.IsMulticast() || ip.IsInterfaceLocalMulticast() {
		return true
	}
	for _, c := range reservedCIDRs {
		if _, n, err := net.ParseCIDR(c); err == nil && n.Contains(ip) {
			return true
		}
	}
	return false
}

// checkPublicURL 校验入口 URL：只允许 http/https，且解析结果里不能有内网地址。
// 解析失败按拒绝处理（以前 fail-open，等于把「解析不了的域名」整类放过）。
func checkPublicURL(raw string) (*url.URL, error) {
	u, err := url.Parse(strings.TrimSpace(raw))
	if err != nil {
		return nil, errors.New("URL 解析失败")
	}
	if u.Scheme != "http" && u.Scheme != "https" {
		return nil, fmt.Errorf("不支持的协议 %s", u.Scheme)
	}
	host := u.Hostname()
	if host == "" {
		return nil, errors.New("缺少域名")
	}
	if allowLocalNets() {
		return u, nil
	}
	if strings.EqualFold(host, "localhost") || strings.HasSuffix(strings.ToLower(host), ".localhost") {
		return nil, errors.New("拒绝访问本机地址")
	}
	if ip := net.ParseIP(host); ip != nil {
		if ipBlocked(ip) {
			return nil, fmt.Errorf("拒绝访问内网地址 %s", ip)
		}
		return u, nil
	}
	ips, err := net.DefaultResolver.LookupIPAddr(context.Background(), host)
	if err != nil {
		return nil, fmt.Errorf("域名解析失败：%v", err)
	}
	if len(ips) == 0 {
		return nil, errors.New("域名无解析结果")
	}
	for _, a := range ips {
		if ipBlocked(a.IP) {
			return nil, fmt.Errorf("域名 %s 指向内网地址 %s", host, a.IP)
		}
	}
	return u, nil
}

// guardedDial 在建立连接的那一刻按真实解析结果判定，而不是用入口那次解析的结论。
func guardedDial(d *net.Dialer) func(ctx context.Context, network, addr string) (net.Conn, error) {
	return func(ctx context.Context, network, addr string) (net.Conn, error) {
		host, port, err := net.SplitHostPort(addr)
		if err != nil {
			return nil, err
		}
		if ip := net.ParseIP(host); ip != nil {
			if !allowLocalNets() && ipBlocked(ip) {
				return nil, fmt.Errorf("拒绝连接内网地址 %s", ip)
			}
			return d.DialContext(ctx, network, addr)
		}
		addrs, err := net.DefaultResolver.LookupIPAddr(ctx, host)
		if err != nil {
			return nil, err
		}
		if len(addrs) == 0 {
			return nil, fmt.Errorf("域名 %s 无解析结果", host)
		}
		var lastErr error
		for _, a := range addrs {
			if !allowLocalNets() && ipBlocked(a.IP) {
				lastErr = fmt.Errorf("拒绝连接内网地址 %s（%s）", a.IP, host)
				continue
			}
			conn, err := d.DialContext(ctx, network, net.JoinHostPort(a.IP.String(), port))
			if err == nil {
				return conn, nil
			}
			lastErr = err
		}
		if lastErr == nil {
			lastErr = fmt.Errorf("没有可用地址")
		}
		return nil, lastErr
	}
}

// newGuardedTransport 不读环境代理：代理本身也可能是内网地址，绕开这道防线。
func newGuardedTransport() *http.Transport {
	d := &net.Dialer{Timeout: 10 * time.Second, KeepAlive: 30 * time.Second}
	return &http.Transport{
		DialContext:           guardedDial(d),
		ResponseHeaderTimeout: 30 * time.Second,
		IdleConnTimeout:       90 * time.Second,
		TLSHandshakeTimeout:   10 * time.Second,
		MaxIdleConns:          32,
	}
}

// redirectGuard 供 CheckRedirect 使用：每一跳都当新请求重新校验。
func redirectGuard(req *http.Request, via []*http.Request) error {
	if len(via) >= 5 {
		return errors.New("重定向次数过多")
	}
	if _, err := checkPublicURL(req.URL.String()); err != nil {
		return fmt.Errorf("重定向目标被拒绝：%v", err)
	}
	return nil
}

// newGuardedClient 带总超时的出站 client（封面、短请求）。
func newGuardedClient(timeout time.Duration) *http.Client {
	return &http.Client{Transport: newGuardedTransport(), Timeout: timeout, CheckRedirect: redirectGuard}
}

// newGuardedStreamClient 用于可能持续几分钟的音频转发：不设总超时，
// 但保留连接期判定与逐跳复检。
func newGuardedStreamClient() *http.Client {
	return &http.Client{Transport: newGuardedTransport(), CheckRedirect: redirectGuard}
}

// newGuardedDownloadClient 给「把直链落盘」用：同样不设总超时（大文件会被截断），
// 但分阶段超时与 IP 复检都要在——直链可能是洛雪脚本返回的任意 URL。
func newGuardedDownloadClient() *http.Client {
	tr := newGuardedTransport()
	tr.ForceAttemptHTTP2 = true
	return &http.Client{Transport: tr, CheckRedirect: redirectGuard}
}
