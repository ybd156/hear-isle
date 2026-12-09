package main

import (
	"crypto/x509"
	"encoding/pem"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
)

// ---------- 局域网接入信息 ----------
//
// 设置页要回答三个问题：这台机器在局域网里叫什么地址、手机该填哪个 URL、
// 自签证书里到底签了哪些 IP（SAN 不含手机访问的 IP，HTTPS 就一定失败）。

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

// certSANs 读证书里的 SAN 列表与到期时间（读不出来就返回 ok=false，不报错）。
func certSANs(path string) (sans []string, notAfter string, ok bool) {
	b, err := os.ReadFile(path)
	if err != nil {
		return nil, "", false
	}
	block, _ := pem.Decode(b)
	if block == nil {
		return nil, "", false
	}
	crt, err := x509.ParseCertificate(block.Bytes)
	if err != nil {
		return nil, "", false
	}
	sans = append(sans, crt.DNSNames...)
	for _, ip := range crt.IPAddresses {
		sans = append(sans, ip.String())
	}
	return sans, crt.NotAfter.Format("2006-01-02"), true
}

func (a *API) netCertPath() string {
	return filepath.Join(a.db.Dir(), "tls", "cert.pem")
}

// handleNet 给设置页「局域网访问」卡片提供数据。
func (a *API) handleNet(w http.ResponseWriter, r *http.Request) {
	ips := lanIPv4s()
	httpPort := portOf(a.httpAddr, "52100")
	tlsPort := portOf(a.tlsAddr, "52101")

	urls := make([]map[string]any, 0, 4)
	for _, ip := range ips {
		urls = append(urls, map[string]any{
			"label": "官方 App（HTTPS）", "url": "https://" + ip + ":" + tlsPort + "/music", "ip": ip,
		})
		urls = append(urls, map[string]any{
			"label": "浏览器（HTTP）", "url": "http://" + ip + ":" + httpPort, "ip": ip,
		})
	}
	urls = append(urls, map[string]any{
		"label": "本机（HTTP）", "url": "http://127.0.0.1:" + httpPort, "ip": "127.0.0.1",
	})

	certPath := a.netCertPath()
	sans, notAfter, certOK := certSANs(certPath)
	// 证书是否覆盖了当前所有局域网 IP —— 不覆盖的话手机 HTTPS 必然报证书错误
	missing := make([]string, 0, len(ips))
	for _, ip := range ips {
		hit := false
		for _, s := range sans {
			if s == ip {
				hit = true
				break
			}
		}
		if !hit {
			missing = append(missing, ip)
		}
	}

	writeJSON(w, 200, map[string]any{
		"httpAddr": a.httpAddr, "tlsAddr": a.tlsAddr,
		"httpPort": httpPort, "tlsPort": tlsPort,
		"ips":  ips,
		"urls": urls,
		"cert": map[string]any{
			"path": certPath, "exists": certOK, "san": sans, "notAfter": notAfter,
			"missingIPs": missing,
		},
	})
}

// handleNetCert 按当前所有局域网 IP 重签自签证书（覆盖 tls/cert.pem、key.pem）。
// 证书在 HTTPS 启动时一次性加载，所以这里返回 restartRequired，由前端提示重启。
func (a *API) handleNetCert(w http.ResponseWriter, r *http.Request) {
	hosts := append([]string{"localhost", "127.0.0.1"}, lanIPv4s()...)
	if hn, err := os.Hostname(); err == nil && strings.TrimSpace(hn) != "" {
		hosts = append(hosts, hn)
	}
	certPath, keyPath, err := selfSignedCert(filepath.Join(a.db.Dir(), "tls"), hosts)
	if err != nil {
		writeErr(w, 500, "重签证书失败："+err.Error())
		return
	}
	sans, notAfter, _ := certSANs(certPath)
	writeJSON(w, 200, map[string]any{
		"ok": true, "cert": certPath, "key": keyPath,
		"san": sans, "notAfter": notAfter, "restartRequired": true,
	})
}

// handleNetCertDownload 直接给一份 cert.pem，方便传到手机上装成受信任证书。
func (a *API) handleNetCertDownload(w http.ResponseWriter, r *http.Request) {
	path := a.netCertPath()
	b, err := os.ReadFile(path)
	if err != nil {
		writeErr(w, 404, "证书不存在，先在设置页重签一次")
		return
	}
	w.Header().Set("Content-Type", "application/x-pem-file")
	w.Header().Set("Content-Disposition", `attachment; filename="tingyu-cert.pem"`)
	w.Header().Set("Cache-Control", "no-store")
	_, _ = w.Write(b)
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
