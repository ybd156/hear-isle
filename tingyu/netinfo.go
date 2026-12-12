package main

import (
	"net"
	"net/http"
	"strings"
)

// ---------- 局域网接入信息 ----------
//
// 设置页要回答两个问题：这台机器在局域网里叫什么地址、手机该填哪个 URL。
// 程序只提供明文 HTTP，TLS 由外部反向代理终结（证书与端口都在反代那侧），
// 所以这里不再有自签证书、SAN 检查和 HTTPS 端口。

// 虚拟网卡/隧道不参与「局域网地址」展示：VMware、Hyper-V、Docker、VPN 的网段
// 手机根本连不到，混进来只会让人填错地址。
var virtualIfaceKeys = []string{
	"vmware", "virtualbox", "vbox", "hyper-v", "vethernet", "docker", "br-",
	"tap", "tun", "utun", "zerotier", "tailscale", "wireguard", "npcap", "wsl",
	"bluetooth", "loopback", "pseudo",
}

// 真实物理网卡优先：命中这些关键字的接口排前面。
var primaryIfaceKeys = []string{
	"wi-fi", "wifi", "wlan", "以太网", "ethernet", "本地连接", "en0", "eth",
}

func isVirtualIface(name string) bool {
	n := strings.ToLower(name)
	for _, k := range virtualIfaceKeys {
		if strings.Contains(n, k) {
			return true
		}
	}
	return false
}

func isPrimaryIface(name string) bool {
	n := strings.ToLower(name)
	for _, k := range primaryIfaceKeys {
		if strings.Contains(n, k) {
			return true
		}
	}
	return false
}

// lanIPv4s 列出本机所有可用的局域网 IPv4（跳过回环、链路本地、虚拟网卡）。
func lanIPv4s() []string {
	ifaces, err := net.Interfaces()
	if err != nil {
		return nil
	}
	primary := make([]string, 0, 2)
	other := make([]string, 0, 2)
	seen := map[string]bool{}
	add := func(dst *[]string, s string) {
		if seen[s] {
			return
		}
		seen[s] = true
		*dst = append(*dst, s)
	}
	for _, ifc := range ifaces {
		if ifc.Flags&net.FlagUp == 0 || ifc.Flags&net.FlagLoopback != 0 {
			continue
		}
		if isVirtualIface(ifc.Name) {
			continue
		}
		addrs, err := ifc.Addrs()
		if err != nil {
			continue
		}
		for _, a := range addrs {
			ipn, ok := a.(*net.IPNet)
			if !ok {
				continue
			}
			ip := ipn.IP.To4()
			if ip == nil || ip.IsLoopback() || ip.IsLinkLocalUnicast() {
				continue
			}
			if isPrimaryIface(ifc.Name) {
				add(&primary, ip.String())
			} else {
				add(&other, ip.String())
			}
		}
	}
	if len(primary) > 0 {
		return primary
	}
	return other
}

// handleNet 给设置页「局域网访问」卡片提供数据。
func (a *API) handleNet(w http.ResponseWriter, r *http.Request) {
	ips := lanIPv4s()
	httpPort := portOf(a.httpAddr, "52100")

	urls := make([]map[string]any, 0, len(ips)+1)
	for _, ip := range ips {
		urls = append(urls, map[string]any{
			"label": "浏览器（HTTP）", "url": "http://" + ip + ":" + httpPort, "ip": ip,
		})
	}
	urls = append(urls, map[string]any{
		"label": "本机（HTTP）", "url": "http://127.0.0.1:" + httpPort, "ip": "127.0.0.1",
	})

	writeJSON(w, 200, map[string]any{
		"httpAddr": a.httpAddr,
		"httpPort": httpPort,
		"ips":      ips,
		"urls":     urls,
	})
}

// portOf 从 ":52100" / "0.0.0.0:52100" 里取端口，取不到用兜底值。
func portOf(addr, def string) string {
	if addr == "" {
		return def
	}
	if i := strings.LastIndexByte(addr, ':'); i >= 0 && i+1 < len(addr) {
		return addr[i+1:]
	}
	return def
}
