package main

import (
	"bytes"
	"context"
	"crypto/rand"
	"embed"
	"encoding/hex"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"log"
	"net/http"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"sync/atomic"
	"syscall"
	"time"
)

const appVersion = "1.2.10"

// buildStamp 由 build.bat 通过 -ldflags "-X main.buildStamp=<时间戳>" 注入；
// 直接 go run / go test 时停在这个值上，也是「不是正式构建」的标志。
var buildStamp = "dev"

// assetVersion 是 index.html 里 __ASSET_V__ 占位符的替换值（前端资产缓存键）。
// 单一来源：产品版本 + 构建戳，改前端不用再手改 index.html 的 ?v=。
func assetVersion() string { return appVersion + "-" + buildStamp }

// go:embed 的 index.html 里写的是 ?v=__ASSET_V__，出网前替换成真实版本。
func serveIndex(w http.ResponseWriter, sub fs.FS) error {
	b, err := fs.ReadFile(sub, "index.html")
	if err != nil {
		return err
	}
	b = bytes.ReplaceAll(b, []byte("__ASSET_V__"), []byte(assetVersion()))
	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	_, err = w.Write(b)
	return err
}

//go:embed web
var webEmbed embed.FS

func logf(format string, args ...any) { log.Printf(format, args...) }

func nowUnix() int64              { return time.Now().Unix() }
func timeUnix(ts int64) time.Time { return time.Unix(ts, 0) }

func randomHex(n int) string {
	b := make([]byte, n)
	io.ReadFull(rand.Reader, b)
	return hex.EncodeToString(b)
}

// weakAdminPassword 标记管理员仍在使用默认/弱口令：设置页据此提示改密。
// 只在启动时按 -pass / SY_ADMIN_PASS 判定；运行期改密后由 handleChangePassword 清除。
var weakAdminPassword atomic.Bool

// isWeakPassword 判定「默认或常见弱口令」：长度不足 8 位，或命中常见口令表。
func isWeakPassword(pw string) bool {
	pw = strings.ToLower(strings.TrimSpace(pw))
	if len(pw) < 8 {
		return true
	}
	switch pw {
	case "admin", "admin123", "administrator", "password", "password1",
		"12345678", "123456789", "1234567890", "qwertyui", "tingyu", "feiniu", "music":
		return true
	}
	return false
}

func readFileString(p string) (string, error) {
	b, err := os.ReadFile(p)
	return string(b), err
}

func formatISO(ts int64) string {
	if ts == 0 {
		ts = nowUnix()
	}
	return timeUnix(ts).UTC().Format("2006-01-02T15:04:05.000Z")
}

type config struct {
	Libraries    []string
	Data         string
	Addr         string
	AdminUser    string
	AdminPass    string
	ScanInterval time.Duration
	FFmpeg       string
	OnlineURL    string
	OnlineToken  string
	// TLS：官方客户端要求 HTTPS。给了证书就在 TLSAcAddr 上再起一个 HTTPS 服务，
	// 原来的 HTTP 端口保持不变（浏览器/Subsonic 继续用）。
	TLSCert string
	TLSKey  string
	TLSAddr string
	// 日志文件与反向代理信任：默认关闭，不改变原有行为。
	LogFile      string
	LogRotateMB  int
	LogKeep      int
	TrustProxy   bool
	TrustedCIDRs string
	// BasePath 让服务可以挂在反代的子路径下（如 https://example.com/tingyu/）。
	// 留空表示挂在根路径，行为与以前完全一致。
	BasePath string
}

func envStr(k, def string) string {
	if v := strings.TrimSpace(os.Getenv(k)); v != "" {
		return v
	}
	return def
}

// envTruthy 把 1/true/yes/on 当作真值，其它（含空）当作假值。
func envTruthy(k string) bool {
	switch strings.ToLower(envStr(k, "")) {
	case "1", "true", "yes", "on":
		return true
	}
	return false
}

// envInt 读整数环境变量；缺失或非法时回落到默认值。
func envInt(k string, def int) int {
	if v := envStr(k, ""); v != "" {
		if n, err := strconv.Atoi(v); err == nil {
			return n
		}
	}
	return def
}

// splitPaths 支持一次配置多个曲库目录：用 ; 或 , 分隔（不用 :，避免和 Linux 路径冲突）。
func splitPaths(s string) []string {
	var out []string
	for _, part := range strings.FieldsFunc(s, func(r rune) bool { return r == ';' || r == ',' }) {
		if p := strings.TrimSpace(part); p != "" {
			out = append(out, p)
		}
	}
	return out
}

func loadConfig() config {
	var c config
	libs := flag.String("library", envStr("SY_LIBRARY", "/music"), "音乐库目录，多个用 ; 分隔")
	flag.StringVar(&c.Data, "data", envStr("SY_DATA", "/data"), "数据目录（索引/封面/歌词）")
	flag.StringVar(&c.Addr, "addr", envStr("SY_ADDR", ":52100"), "监听地址")
	flag.StringVar(&c.AdminUser, "user", envStr("SY_ADMIN_USER", "admin"), "管理员用户名")
	flag.StringVar(&c.AdminPass, "pass", envStr("SY_ADMIN_PASS", "admin"), "管理员密码")
	interval := flag.String("scan-interval", envStr("SY_SCAN_INTERVAL", "0"), "自动扫描间隔，如 30m；0 表示关闭")
	flag.StringVar(&c.FFmpeg, "ffmpeg", envStr("SY_FFMPEG", ""), "ffmpeg 可执行文件路径（留空自动探测）")
	flag.StringVar(&c.OnlineURL, "online-url", envStr("SY_ONLINE_URL", ""), "musicdl sidecar 地址，如 http://127.0.0.1:53000")
	flag.StringVar(&c.OnlineToken, "online-token", envStr("SY_ONLINE_TOKEN", ""), "sidecar 的 API_TOKEN")
	flag.StringVar(&c.TLSCert, "tls-cert", envStr("SY_TLS_CERT", ""), "HTTPS 证书路径（PEM）")
	flag.StringVar(&c.TLSKey, "tls-key", envStr("SY_TLS_KEY", ""), "HTTPS 私钥路径（PEM）")
	flag.StringVar(&c.TLSAddr, "tls-addr", envStr("SY_TLS_ADDR", ":52101"), "HTTPS 监听地址")
	flag.StringVar(&c.LogFile, "log-file", envStr("SY_LOG_FILE", ""), "日志文件路径（留空则写到 <data>/tingyu.log）")
	flag.IntVar(&c.LogRotateMB, "log-rotate-mb", envInt("SY_LOG_ROTATE_MB", 8), "日志文件轮转大小（MiB）")
	flag.IntVar(&c.LogKeep, "log-keep", envInt("SY_LOG_KEEP", 5), "日志轮转保留的文件数（含当前文件）")
	flag.BoolVar(&c.TrustProxy, "trust-proxy", envTruthy("SY_TRUST_PROXY"), "是否信任反向代理的 X-Forwarded-* 头")
	flag.StringVar(&c.TrustedCIDRs, "trusted-cidrs", envStr("SY_TRUSTED_CIDRS", ""), "可信反代 CIDR 或单个 IP，逗号分隔；留空用私有网段默认值")
	flag.StringVar(&c.BasePath, "base-path", envStr("SY_BASE_PATH", ""), "挂在反代子路径下时填该前缀，如 /tingyu；留空表示根路径")
	selfsign := flag.String("selfsign", "", "生成自签证书到数据目录后退出，参数是 SAN 列表，如 192.168.31.123,localhost")
	flag.Parse()

	// 端口可以在设置页在线改：命令行没显式给 -addr/-tls-addr 时用 <data>/runtime.json 的值
	explicit := map[string]bool{}
	flag.Visit(func(f *flag.Flag) { explicit[f.Name] = true })
	applyRuntimeConfig(&c, c.Data, explicit["addr"], explicit["tls-addr"])

	if *selfsign != "" {
		cert, key, err := selfSignedCert(c.Data+string(os.PathSeparator)+"tls", strings.Split(*selfsign, ","))
		if err != nil {
			log.Fatalf("[tls] 生成自签证书失败: %v", err)
		}
		fmt.Printf("SY_TLS_CERT=%s\nSY_TLS_KEY=%s\n", cert, key)
		os.Exit(0)
	}

	c.Libraries = splitPaths(*libs)
	if len(c.Libraries) == 0 {
		c.Libraries = []string{"/music"}
	}
	if interval != nil && *interval != "" && *interval != "0" {
		if d, err := time.ParseDuration(*interval); err == nil {
			c.ScanInterval = d
		}
	}
	if c.FFmpeg == "" {
		if p, err := exec.LookPath("ffmpeg"); err == nil {
			c.FFmpeg = p
		}
	}
	return c
}

func main() {
	log.SetFlags(log.LstdFlags)
	cfg := loadConfig()

	if isWeakPassword(cfg.AdminPass) {
		weakAdminPassword.Store(true)
		log.Printf("[boot] 警告：管理员 %s 使用的是默认/弱口令（<8 位或常见口令）。"+
			"公网/反代暴露前请用 -pass 或 SY_ADMIN_PASS 设置强口令，或登录后在设置页改密。", cfg.AdminUser)
	}

	// 可选：日志同时写入带轮转的文件；失败只告警，不影响服务启动。
	// 日志落盘：GUI 构建（-H=windowsgui）没有控制台，stderr 无处可写；
	// 控制台构建同时写 stderr，方便开发时直接看。
	logPath := strings.TrimSpace(cfg.LogFile)
	if logPath == "" {
		_ = os.MkdirAll(cfg.Data, 0o755)
		logPath = filepath.Join(cfg.Data, "tingyu.log")
	}
	// logHandle 留到 API 构造后交给它：设置页「日志与诊断」要读这个文件的尾部。
	var logHandle *LogFile
	if lf, err := OpenLogFile(logPath, int64(cfg.LogRotateMB)<<20, cfg.LogKeep); err != nil {
		log.Printf("[boot] 打开日志文件失败：%v（继续只写 stderr）", err)
	} else {
		logHandle = lf
		if consoleAttached() {
			log.SetOutput(io.MultiWriter(os.Stderr, lf))
		} else {
			log.SetOutput(lf)
		}
		defer lf.Close()
	}

	db, err := OpenDB(cfg.Data)
	if err != nil {
		log.Fatalf("[boot] 打开数据目录失败: %v", err)
	}
	db.EnsureRoots(cfg.Libraries)
	if n := db.CleanTitles(); n > 0 {
		log.Printf("[boot] 已修正 %d 首曲目的脏标题（音轨号前缀 / 歌手名重复）", n)
	}
	// 老数据里「下载过但没记 source/id」的曲目：补建 在线→本地 映射，
	// 否则每次播放都要先取链（2~3 秒）才回落到本地文件。
	if n := db.BackfillOnlineRefs(); n > 0 {
		log.Printf("[boot] 已补建 %d 条「在线曲目 → 本地文件」映射（播放直接走本地）", n)
	}
	for _, root := range db.Roots() {
		if st, err := os.Stat(root); err != nil || !st.IsDir() {
			log.Printf("[boot] 曲库目录不可用：%s（可稍后在网页里删除或修正）", root)
		}
	}

	covers := OpenCovers(filepath.Join(cfg.Data, "covers"))
	sc := NewScanner(db, covers, filepath.Join(cfg.Data, "lyrics"))

	if db.User(cfg.AdminUser) == nil {
		u := &User{Name: cfg.AdminUser}
		u.setPassword(cfg.AdminPass)
		db.PutUser(u)
		log.Printf("[boot] 已创建管理员 %s", cfg.AdminUser)
	}

	// 先起 sidecar 再建 API：自动拉起时会生成 API_TOKEN，
	// 主程序必须拿同一个令牌去连，否则 /search、/preview 全部 401。
	sidecar := autoStartSidecar(cfg.OnlineURL, db.Roots(), cfg.OnlineToken)
	defer sidecar.Stop()
	onlineToken := cfg.OnlineToken
	if sidecar != nil && sidecar.token != "" {
		onlineToken = sidecar.token
	}
	api := NewAPI(db, sc, covers, webHandler(), cfg.FFmpeg, newOnlineClient(cfg.OnlineURL, onlineToken))
	if logHandle != nil {
		api.SetLogFile(logHandle, logPath)
	}
	// 回环请求（虚拟曲目取流 / 后台预热）要按同一个前缀拼 URL，先于任何请求注入。
	api.SetBasePath(cfg.BasePath)
	// 下载入库的新曲目：扫描收尾后自动走一次「补专辑/封面」，不用用户手动点补全。
	sc.SetEnrichHook(api.enrichIngestedTracks)
	api.SetListen(cfg.Addr, cfg.TLSAddr)
	// 退出时回收按需拉起的 LX 自定义源宿主（node 子进程）
	defer api.StopLX()
	// 重启（/api/system/restart）前先回收本实例的资源，再拉新实例
	api.SetShutdown(func() { sidecar.Stop() })
	// 可选：仅在来源可信时采信反代的 X-Forwarded-* 头；配置无效则退化为不采信。
	h := api.Routes()
	if cfg.TrustProxy {
		pt, err := NewProxyTrust(true, cfg.TrustedCIDRs)
		if err != nil {
			log.Printf("[boot] 反代信任配置无效：%v（忽略 X-Forwarded-* 头）", err)
		} else {
			h = pt.Middleware(h)
		}
	}
	// 反代子路径：只在用户显式给了 -base-path 时生效，默认完全不变。
	if strings.TrimSpace(cfg.BasePath) != "" {
		h = NewBasePathHandler(cfg.BasePath, h)
		log.Printf("[boot] 已挂在子路径 %s 下", NormalizeBasePath(cfg.BasePath))
	}
	// 监听失败不再是 Fatal（Fatal 会跳过 defer，把 sidecar 留成孤儿）
	srvErr := make(chan error, 1)
	srv := &http.Server{
		Addr:              cfg.Addr,
		Handler:           h,
		ReadHeaderTimeout: 10 * time.Second,
		IdleTimeout:       120 * time.Second,
	}

	if tracks, _, _ := db.Snapshot(); len(tracks) == 0 {
		log.Printf("[boot] 曲库为空，启动首次扫描")
		go sc.Start()
	}
	// 定时扫描：间隔可在设置页随时改，所以用"每 30 秒检查一次"的软定时器，
	// 而不是固定 ticker（改了设置要重启才能生效那种最烦）。
	if cfg.ScanInterval > 0 {
		st := db.Settings()
		st.ScanInterval = cfg.ScanInterval.String()
		db.SetSettings(st)
	}
	go func() {
		defer recoverG("scan-ticker")
		last := time.Now()
		for {
			time.Sleep(30 * time.Second)
			iv := db.Settings().ScanInterval
			if iv == "" || iv == "0" {
				continue
			}
			d, err := time.ParseDuration(iv)
			if err != nil || d <= 0 {
				continue
			}
			if time.Since(last) >= d {
				sc.Start()
				last = time.Now()
			}
		}
	}()

	if cfg.FFmpeg == "" {
		log.Printf("[boot] 未找到 ffmpeg：APE/WMA/DSF 等格式将无法转码播放")
	} else {
		log.Printf("[boot] 转码可用：%s", cfg.FFmpeg)
	}
	if cfg.OnlineURL == "" {
		log.Printf("[boot] 未配置在线搜歌（SY_ONLINE_URL），该入口将不可用")
	} else {
		log.Printf("[boot] 在线搜歌指向：%s", cfg.OnlineURL)
	}

	go func() {
		log.Printf("[boot] 听屿 v%s 已启动 http://0.0.0.0%s （库=%s 数据=%s）",
			appVersion, cfg.Addr, strings.Join(db.Roots(), " ; "), cfg.Data)
		if err := srv.ListenAndServe(); err != nil && !errors.Is(err, http.ErrServerClosed) {
			srvErr <- err
		}
	}()

	// HTTPS 附加监听：官方客户端只认 https，且要求地址里带 /music。
	if cfg.TLSCert != "" && cfg.TLSKey != "" {
		tlsSrv := &http.Server{
			Addr:              cfg.TLSAddr,
			Handler:           h,
			ReadHeaderTimeout: 20 * time.Second,
		}
		go func() {
			log.Printf("[boot] HTTPS 已启动 https://0.0.0.0%s/music （证书=%s）", cfg.TLSAddr, cfg.TLSCert)
			if err := tlsSrv.ListenAndServeTLS(cfg.TLSCert, cfg.TLSKey); err != nil && err != http.ErrServerClosed {
				log.Printf("[boot] HTTPS 监听失败: %v", err)
			}
		}()
	} else {
		log.Printf("[boot] 未配置 SY_TLS_CERT/SY_TLS_KEY：官方客户端需要 HTTPS，将无法连接")
	}

	// 退出路径：信号（控制台 Ctrl+C / systemd / docker stop）或监听失败。
	// 被 taskkill /F 强杀时走不到这里，子进程由作业对象兜底回收。
	stop := make(chan os.Signal, 1)
	signal.Notify(stop, syscall.SIGINT, syscall.SIGTERM)
	select {
	case <-stop:
		log.Printf("[boot] 收到退出信号，落盘后退出")
	case err := <-srvErr:
		log.Printf("[boot] 监听失败，退出：%v", err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	_ = srv.Shutdown(ctx)
	cancel()
	db.Save()
}

// webHandler 提供内嵌的单页前端；未知路径回落到 index.html。
func webHandler() http.Handler {
	sub, err := fs.Sub(webEmbed, "web")
	if err != nil {
		panic(err)
	}
	files := http.FileServer(http.FS(sub))
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		p := strings.TrimPrefix(r.URL.Path, "/")
		if p == "" {
			p = "index.html"
		}
		if _, err := fs.Stat(sub, p); err != nil {
			// 未知路径回落 SPA 首页：必须走 serveIndex，否则资产版本占位符会原样吐给浏览器
			if err := serveIndex(w, sub); err != nil {
				http.Error(w, "index.html missing", http.StatusInternalServerError)
			}
			return
		}
		if p == "index.html" {
			if err := serveIndex(w, sub); err != nil {
				http.Error(w, "index.html missing", http.StatusInternalServerError)
			}
			return
		}
		// 前端改动必须立刻生效：html/js/css 一律走协商缓存（no-cache 会带
		// If-Modified-Since 回源校验），只有图片这类静态资源才允许长缓存。
		switch {
		case strings.HasSuffix(p, ".js"), strings.HasSuffix(p, ".css"):
			w.Header().Set("Cache-Control", "no-cache, must-revalidate")
		default:
			w.Header().Set("Cache-Control", "public, max-age=3600")
		}
		files.ServeHTTP(w, r)
	})
}
