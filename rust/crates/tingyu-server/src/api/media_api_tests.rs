    use super::*;

    // 四组真实封面字节（只取魔数够用的前缀）。
    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10, b'J', b'F', b'I', b'F', 0, 1];
    const AVIF: &[u8] = &[0, 0, 0, 0x20, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f'];
    const SVG: &[u8] = b"<?xml version=\"1.0\"?>\n<!-- logo -->\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>";

    /// `/api/cover` 的关键回归：png/avif/svg 不能再被当成 image/jpeg 发出去。
    #[test]
    fn cover_mime_does_not_fall_back_to_jpeg() {
        assert_eq!(cover_mime(PNG), "image/png");
        assert_eq!(cover_mime(AVIF), "image/avif");
        assert_eq!(cover_mime(SVG), "image/svg+xml");
        assert_ne!(cover_mime(PNG), "image/jpeg");
        assert_ne!(cover_mime(AVIF), "image/jpeg");
        assert_ne!(cover_mime(SVG), "image/jpeg");
        // jpeg 本身当然是 jpeg（区分「正确识别」与「兜底」）。
        assert_eq!(cover_mime(JPEG), "image/jpeg");
        // 纯文本 <svg 不在开头 1KB 内时不当 SVG；认不出的字节仍走 util 的兜底。
        let mut late = vec![b' '; 1024];
        late.extend_from_slice(b"<svg/>");
        assert_eq!(cover_mime(&late), "image/jpeg");
    }

    /// `/api/proxy-image`：上游头**只有落在位图白名单里**才采信，其余按字节重判。
    ///
    /// 这条测试的前身叫 `pick_mime_prefers_upstream_image_type`，断言
    /// `pick_mime("image/svg+xml", PNG) == "image/svg+xml"` —— 等于把 SEC-2 的
    /// 漏洞写成了契约。名字里带 `bitmap_only` 是故意的：看到「上游说 svg 就发
    /// svg」这种期望时，先读这个名字。
    #[test]
    fn pick_mime_passes_through_upstream_type_only_for_bitmaps() {
        // 正例：声明 png、字节也是 png → 必须原样透传（前端靠它决定解码器）。
        assert_eq!(
            pick_mime("image/png", PNG).expect("png 是位图白名单"),
            "image/png"
        );
        // 参数与大小写不影响白名单判定。
        assert_eq!(
            pick_mime("IMAGE/PNG; charset=binary", PNG).expect("大写 + 参数仍应过"),
            "image/png"
        );
        assert_eq!(
            pick_mime("image/jpg", JPEG).expect("image/jpg 归一成 jpeg"),
            "image/jpeg"
        );
        // svg 声明 + svg 字节 → 拒绝（不能把脚本当图片发给浏览器）。
        let err = pick_mime("image/svg+xml", SVG).expect_err("svg 一律拒绝");
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
        assert_eq!(err.message, "上游不是可用图片");
        // svg 声明 + png 字节 → 不采信声明，按字节改判。
        assert_eq!(
            pick_mime("image/svg+xml", PNG).expect("字节是 png 就发 png"),
            "image/png"
        );
        // png 声明 + svg 真字节 → 拒绝（声明会说谎，字节不会）。
        pick_mime("image/png", SVG).expect_err("声明挡不住真 svg 字节");
        // 非位图声明（heic/octet-stream/text）→ 按字节判定。
        assert_eq!(
            pick_mime("image/heic", PNG).expect("heic 不在白名单，按字节判"),
            "image/png"
        );
        assert_eq!(
            pick_mime("application/octet-stream", PNG).expect("octet-stream 按字节判"),
            "image/png"
        );
        assert_eq!(
            pick_mime("text/plain; charset=utf-8", AVIF).expect("text/plain 按字节判"),
            "image/avif"
        );
        assert_eq!(pick_mime("", JPEG).expect("空声明按字节判"), "image/jpeg");
        // 声明与字节都认不出 → 502，而不是退化成 image/jpeg。
        let err = pick_mime("", b"<html>404</html>").expect_err("认不出必须拒绝");
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
        let err = pick_mime("image/svg+xml", b"<html>nope</html>").expect_err("非图片字节");
        assert_eq!(err.message, "上游不是可用图片");
    }

    /// 端到端锁住 SEC-2：上游回 svg（带 `<script>`）时本地代理必须 502，且
    /// 成功路径要带 `nosniff` + `private` 缓存头。
    #[tokio::test]
    async fn proxy_image_never_returns_svg_and_marks_bitmaps_nosniff() {
        use tingyu_core::online::mock;
        let evil = mock::MockServer::start(vec![raw_response(
            "200 OK",
            &[("Content-Type", "image/svg+xml")],
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(document.domain)</script></svg>",
        )])
        .await;
        let err = proxy_fetch(&format!("{}/evil.svg", evil.base()))
            .await
            .expect_err("上游 svg 必须被拒绝");
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
        assert_eq!(err.message, "上游不是可用图片");

        let ok = mock::MockServer::start(vec![raw_response(
            "200 OK",
            &[("Content-Type", "image/png")],
            b"\x89PNG\r\n\x1a\nbody",
        )])
        .await;
        let resp = proxy_fetch(&format!("{}/ok.png", ok.base()))
            .await
            .expect("png 必须放行");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(
            resp.headers()[header::HeaderName::from_static("x-content-type-options")],
            "nosniff"
        );
        assert_eq!(
            resp.headers()[header::CACHE_CONTROL],
            "private, max-age=3600",
            "第三方内容不能进共享缓存"
        );
    }

    /// `find_svg_tag` 只在前 1024 字节里找 `<svg`。
    #[test]
    fn find_svg_tag_is_bounded() {
        assert!(find_svg_tag(b"<svg/>"));
        assert!(find_svg_tag(b"<?xml version=\"1.0\"?><svg/>"));
        assert!(!find_svg_tag(b"<?xml version=\"1.0\"?><html/>"));
        assert!(!find_svg_tag(b""));
    }

    /// 封面 key 版本化 → 响应必须是 `public` + immutable，Cloudflare 才会缓存。
    #[test]
    fn cover_cache_control_is_public_immutable() {
        let resp = cover_response(b"png".to_vec(), "image/png", None);
        assert_eq!(
            resp.headers()[header::CACHE_CONTROL],
            "public, max-age=604800, immutable"
        );
        assert_eq!(
            resp.headers()[header::HeaderName::from_static("x-content-type-options")],
            "nosniff"
        );
    }

    /// 每个用例一个干净目录（没有 tempfile dev-dep，就用进程号 + 标签）。
    fn scratch(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("tingyu-cover-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// 形状必须过 `tingyu_core::media::cover::valid_key`：`v3` + 29 位小写 hex（共 32）。
    /// 旧用例用的是 25 位短 key（`read_cover_bytes` 不校验所以能过），换成
    /// `CoverStore` 后校验在索引侧，key 形状不对会直接查不到 —— 用例跟着规范化。
    const KEY: &str = "v30123456789abcdef0123456789abcd";

    fn store(dir: &std::path::Path) -> tingyu_core::media::cover::CoverStore {
        tingyu_core::media::cover::CoverStore::open(dir).expect("封面目录应能打开")
    }

    /// 主回归：库里存的是无扩展名 key，磁盘上是 `key.png` —— 必须能取到。
    #[test]
    fn read_cover_bytes_completes_missing_extension() {
        let dir = scratch("noext");
        std::fs::write(dir.join(format!("{KEY}.png")), PNG).unwrap();
        let s = store(&dir);
        assert_eq!(s.read(KEY), Some(PNG.to_vec()));
        // 补全出来的字节应当是图片本身，而不是目录列表之类的东西。
        assert_eq!(cover_mime(&s.read(KEY).unwrap()), "image/png");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 兼容性：带扩展名的旧链接（`/api/cover/<key>.jpg`）仍要 200。
    #[test]
    fn read_cover_bytes_accepts_legacy_extended_key() {
        let dir = scratch("withext");
        std::fs::write(dir.join(format!("{KEY}.jpg")), JPEG).unwrap();
        let s = store(&dir);
        assert_eq!(s.read(&format!("{KEY}.jpg")), Some(JPEG.to_vec()));
        // 无扩展名同时也要能命中同一个文件（两种链接共存）。
        assert_eq!(s.read(KEY), Some(JPEG.to_vec()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 真不存在的 key 仍然是 404，不能因为补全逻辑变成「读出别的东西」。
    #[test]
    fn read_cover_bytes_missing_key_is_none() {
        let dir = scratch("missing");
        // 目录里放一张「别人的图」（形状合法但 key 不同），再查 KEY 必须查不到。
        const OTHER: &str = "v3000000000000000000000000000000";
        std::fs::write(dir.join(format!("{OTHER}.png")), PNG).unwrap();
        let s = store(&dir);
        assert_eq!(s.read(KEY), None);
        // 同目录里存在的那个 key 反而要能读到（证明返回 None 不是「目录读不到」）。
        assert_eq!(s.read(OTHER), Some(PNG.to_vec()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 安全拦截在拼路径之前：`..`、`/`、`\` 一个都不许过。
    #[test]
    fn cover_key_guard_rejects_traversal() {
        assert!(cover_key_ok(KEY));
        assert!(cover_key_ok(&format!("{KEY}.jpg")));
        assert!(!cover_key_ok(""));
        assert!(!cover_key_ok(".."));
        assert!(!cover_key_ok("../secret"));
        assert!(!cover_key_ok("a/b"));
        assert!(!cover_key_ok("a\\b"));
        assert!(!cover_key_ok(&format!("{KEY}/../secret")));
    }

    // ── /api/proxy/image（t54 的容错契约）────────────────────────────────

    /// 拼一条「上游」原始 HTTP 响应，给 [`tingyu_core::online::mock::MockServer`] 用。
    fn raw_response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut head = format!("HTTP/1.1 {status}\r\n");
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        head.push_str("Connection: close\r\n\r\n");
        let mut out = head.into_bytes();
        out.extend_from_slice(body);
        out
    }

    async fn body_bytes(resp: axum::response::Response) -> Vec<u8> {
        axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("读响应体")
            .to_vec()
    }

    /// t54 契约①：上游 404 要**原样透传** —— 状态 404、Content-Type 用上游的、
    /// body 非空。以前统一改成 502，前端会把「这张图不存在」当「上游故障」反复重试。
    #[tokio::test]
    async fn proxy_image_passes_upstream_404_through() {
        use tingyu_core::online::mock;
        let body = b"<html>404 not found</html>";
        let srv = mock::MockServer::start(vec![raw_response(
            "404 Not Found",
            &[("Content-Type", "text/html")],
            body,
        )])
        .await;

        let resp = proxy_fetch(&format!("{}/missing.png", srv.base()))
            .await
            .expect("上游 404 不是我们的内部错误");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "上游 404 必须原样透传");
        let ct = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        assert!(
            ct.starts_with("text/html"),
            "Content-Type 应沿用上游声明，实际: {ct}"
        );
        let got = body_bytes(resp).await;
        assert!(!got.is_empty(), "404 也要把上游 body 交出去，不能空");
        assert_eq!(got, body, "body 必须与上游一致");
    }

    /// t54 契约②：连不上上游 → 502（网关类），不是 500，也不是 404。
    #[tokio::test]
    async fn proxy_image_connection_failure_is_bad_gateway() {
        // 绑一个端口再立刻释放：该端口基本不可能被别的进程抢到，于是稳定报连接失败。
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("绑临时端口");
            l.local_addr().expect("取端口").port()
        };
        let err = proxy_fetch(&format!("http://127.0.0.1:{port}/x.png"))
            .await
            .expect_err("连不上必须报错");
        assert_eq!(
            err.status,
            StatusCode::BAD_GATEWAY,
            "连接失败应是 502，实际 {} ({})",
            err.status,
            err.message
        );
    }

    /// 上游 5xx 归到 502（「上游坏了」），与 4xx 的透传区分开。
    #[test]
    fn proxy_status_maps_server_errors_to_502() {
        use reqwest::StatusCode as R;
        assert_eq!(proxy_status(R::OK), StatusCode::OK);
        assert_eq!(proxy_status(R::NOT_FOUND), StatusCode::NOT_FOUND);
        assert_eq!(proxy_status(R::FORBIDDEN), StatusCode::FORBIDDEN);
        assert_eq!(proxy_status(R::INTERNAL_SERVER_ERROR), StatusCode::BAD_GATEWAY);
        assert_eq!(proxy_status(R::BAD_GATEWAY), StatusCode::BAD_GATEWAY);
    }

    // ── t92 / SEC-1：`/api/proxy/image` 的主机策略 ────────────────────────
    //
    // 每条断言对一条 `tools/verify/sec_probe.py` 里实测打通过的绕过路径。
    // 这里刻意用 `with_extra`（不读环境变量）构造策略，测试结果不受 CI 环境干扰。
    fn policy_of(extra: &[&str]) -> DirectPolicy {
        DirectPolicy::with_extra(extra.to_vec())
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().expect("测试用的 IP 字面量必须合法")
    }

    /// 只认 http/https；主机名剥 userinfo、去端口、小写。
    #[test]
    fn proxy_target_scheme_and_host_are_validated() {
        // file:// / gopher:// 在 SEC-1 里各是一条 open 用例
        assert!(proxy_host_port("file:///C:/Windows/win.ini").is_err());
        assert!(proxy_host_port("gopher://127.0.0.1:6379/_INFO").is_err());
        assert!(proxy_host_port("http:///nohost").is_err());

        assert_eq!(
            proxy_host_port("https://p2.music.126.net/cover.jpg").unwrap(),
            ("p2.music.126.net".to_string(), 443),
            "缺省端口按 scheme 补，https 是 443"
        );
        assert_eq!(
            proxy_host_port("http://KUGOU.COM:8080/x").unwrap(),
            ("kugou.com".to_string(), 8080),
            "主机名必须归一成小写并保留显式端口"
        );
        assert_eq!(
            proxy_host_port("http://[::1]:18080/healthz").unwrap(),
            ("::1".to_string(), 18080),
            "IPv6 方括号要剥掉，端口要取到"
        );
    }

    /// userinfo 不能冒充主机名（`kugou.com@evil.com` 的真实主机是 `evil.com`）。
    #[test]
    fn proxy_host_strips_userinfo_before_matching() {
        assert_eq!(
            proxy_host_port("http://kugou.com@evil.com/x").unwrap().0,
            "evil.com"
        );
        assert_eq!(
            proxy_host_port("http://kugou.com:80@evil.com/x").unwrap().0,
            "evil.com"
        );
        let p = policy_of(&[]);
        assert!(
            !proxy_host_allowed(&p, "evil.com"),
            "userinfo 之后的主机不在白名单，必须拒"
        );
    }

    /// 白名单只做「等于」或「`.后缀`」匹配 —— SEC-1 的 6 种欺骗全拒。
    #[test]
    fn allowlist_matches_on_dot_boundary_only() {
        let p = policy_of(&[]);
        assert!(proxy_host_allowed(&p, "kugou.com"));
        assert!(proxy_host_allowed(&p, "a.b.kugou.com"));
        assert!(proxy_host_allowed(&p, "P2.MUSIC.126.NET"), "大小写不影响判定");

        for bad in [
            "evil-kugou.com",   // 前缀拼贴
            "kugou.com.evil.com", // 后缀拼贴
            "ku-gou.com",
            "xkugou.com",
            "a.com",
        ] {
            assert!(!proxy_host_allowed(&p, bad), "{bad} 不该命中白名单");
        }
    }

    /// 解析后的 IP 黑名单：回环/私网/链路本地/元数据/mapped v4 全拦，公网放行。
    #[test]
    fn blocked_ips_cover_internal_segments() {
        for blocked in [
            "127.0.0.1",
            "127.1.2.3",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.9",
            "169.254.169.254", // 云元数据
            "0.0.0.0",
            "255.255.255.255",
            "100.64.0.1",
            "::1",
            "::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:127.0.0.1", // IPv4-mapped 回环
            "::ffff:192.168.1.9",
        ] {
            assert!(ip_is_blocked(ip(blocked)), "{blocked} 必须判为内网/保留地址");
        }
        for public in [
            "1.1.1.1",
            "8.8.8.8",
            "223.5.5.5",
            "93.184.216.34",
            "172.32.0.1", // 172.16/12 之外
            "2606:4700:4700::1111",
        ] {
            assert!(!ip_is_blocked(ip(public)), "{public} 是公网地址，不该拦");
        }
    }

    /// 十进制/八进制/十六进制/DNS 重绑定的写法，解析前一律过不了白名单；
    /// 就算被写进白名单，解析后的 IP 判定仍兜住（黑名单不看允许表）。
    #[test]
    fn obfuscated_internal_targets_are_blocked_by_name_and_by_address() {
        let p = policy_of(&[]);
        for host in [
            "2130706433",       // 十进制 127.0.0.1
            "0177.0.0.1",       // 八进制
            "0x7f.0.0.1",       // 十六进制
            "127.0.0.1.nip.io", // 每次解析都回 127.0.0.1
            "169.254.169.254",
        ] {
            assert!(
                !proxy_host_allowed(&p, host),
                "{host} 不该命中白名单（名字这一层就该挡）"
            );
        }

        // 兜底：管理员把 127.0.0.1 / nip.io 写进白名单（自建 NAS 的常见诉求）时，
        // 名字这一层会放行，但地址这一层仍然拦 —— 这是「黑名单不看允许表」的含义。
        let p2 = policy_of(&["127.0.0.1", "127.0.0.1.nip.io"]);
        assert!(proxy_host_allowed(&p2, "127.0.0.1"));
        assert!(
            !all_ips_public(&[ip("127.0.0.1")]),
            "解析到回环时必须拒，不能被白名单覆盖"
        );
        assert!(
            !all_ips_public(&[]),
            "解析出 0 条 = 判不了，按拒绝处理（不能赌）"
        );
    }

    /// 正例：公网图床仍能过策略（证明没有把功能关死）。
    #[test]
    fn public_image_hosts_still_pass_the_policy() {
        let p = policy_of(&["images.example.com"]);
        assert!(proxy_host_allowed(&p, "images.example.com"));
        assert!(proxy_host_allowed(&p, "cdn.images.example.com"));
        assert!(all_ips_public(&[ip("93.184.216.34")]));
        assert_eq!(
            proxy_host_port("https://images.example.com/a.png").unwrap(),
            ("images.example.com".to_string(), 443)
        );
        // 内置源站域名（封面常见来源）也照旧放行
        assert!(proxy_host_allowed(&policy_of(&[]), "p2.music.126.net"));
    }

    /// 不跟随重定向：`302 → 别处` 归 502，而不是把第二跳的响应交出去。
    #[tokio::test]
    async fn proxy_fetch_does_not_follow_redirects() {
        use tingyu_core::online::mock;
        let target = mock::MockServer::start(vec![raw_response(
            "200 OK",
            &[("Content-Type", "image/png")],
            b"\x89PNG\r\n\x1a\nsecond-hop",
        )])
        .await;
        let location = format!("{}/final.png", target.base());
        let hop = mock::MockServer::start(vec![raw_response(
            "302 Found",
            &[("Location", location.as_str())],
            b"",
        )])
        .await;

        let resp = proxy_fetch(&format!("{}/redir", hop.base()))
            .await
            .expect("3xx 不是内部错误");
        assert_eq!(
            resp.status(),
            StatusCode::BAD_GATEWAY,
            "重定向必须不被跟随：跟随的话就会拿到第二跳的 200"
        );
    }

    /// 上游拒绝/超时的对外文案不许带 reqwest 原始串（内网端口 oracle，SEC P3）。
    #[tokio::test]
    async fn proxy_fetch_hides_upstream_error_details() {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("绑临时端口");
            l.local_addr().expect("取端口").port()
        };
        let err = proxy_fetch(&format!("http://127.0.0.1:{port}/x.png"))
            .await
            .expect_err("连不上必须报错");
        assert_eq!(err.message, "上游不可用", "对外只能是固定文案");
        assert!(
            !err.message.contains("error sending request") && !err.message.contains(&port.to_string()),
            "不许把 reqwest 原始错误串/端口回显出去，实际: {}",
            err.message
        );
    }

    /// t94 / SEC-4：上传必须 admin。
    ///
    /// 为什么不打真 handler：`upload` 要走完整 multipart + 登录态，单测里搭这套
    /// 成本远高于收益；这里锁的是「调用的是哪个鉴权函数」，一旦有人把它改回
    /// `auth(...)`（普通用户即可写曲库根）就会红。
    #[test]
    fn upload_handlers_require_admin() {
        let src = include_str!("media_api.rs");
        for fname in ["pub async fn upload(", "pub async fn upload_cover("] {
            let idx = src.find(fname).expect("handler 一定还在");
            let window = &src[idx..(idx + 900).min(src.len())];
            assert!(
                window.contains("admin(&st, &headers"),
                "{fname} 必须用 admin 鉴权"
            );
            assert!(
                !window.contains("auth(&st, &headers"),
                "{fname} 不能让普通用户写"
            );
        }
    }

    // ── t133：封面缩略图（生成 / 复用 / 失效 / 回落） ─────────────────────

    /// 每个用例独立目录，避免并行跑测试时互相删文件。
    fn thumb_tmp(tag: &str) -> PathBuf {
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("tingyu-thumb-{tag}-{}-{uniq}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建临时封面目录");
        dir
    }

    fn write_png(dir: &FsPath, name: &str, w: u32, h: u32, alpha: bool) -> PathBuf {
        let p = dir.join(name);
        if alpha {
            let img = image::RgbaImage::from_fn(w, h, |x, y| {
                image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 200])
            });
            img.save(&p).expect("写带 alpha 的 png");
        } else {
            let img = image::RgbImage::from_fn(w, h, |x, y| {
                image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
            });
            img.save(&p).expect("写 png");
        }
        p
    }

    /// 档位只认 160/320：999/0/非数字/缺省一律「原图语义」。
    #[test]
    fn thumb_width_accepts_only_160_and_320() {
        assert_eq!(thumb_width(Some("160")), Some(160));
        assert_eq!(thumb_width(Some(" 320 ")), Some(320), "两端空白要容忍");
        for raw in ["999", "0", "80", "1600", "", "abc", "-160"] {
            assert_eq!(thumb_width(Some(raw)), None, "size={raw} 必须不是缩略图档位");
        }
        assert_eq!(thumb_width(None), None, "不给 size 就是原图");
    }

    /// 生成：160 档真的缩到 160px 宽以内，且写进 `.thumbs/<key>@160.<ext>`。
    #[tokio::test]
    async fn thumbnail_generates_and_lands_in_thumbs_dir() {
        let dir = thumb_tmp("gen");
        let src = write_png(&dir, "v3cover.png", 640, 640, false);
        let (bytes, mime) = thumbnail(&src, &dir, "v3cover", 160)
            .await
            .expect("正常 png 必须能生成缩略图");
        assert_eq!(mime, "image/jpeg", "不透明图编码成 JPEG");
        let thumb = thumb_path(&dir, "v3cover", 160, "jpg");
        assert!(thumb.is_file(), "缩略图必须落在 {}", thumb.display());
        assert_eq!(std::fs::read(&thumb).unwrap(), bytes, "下发字节与缓存字节一致");
        let got = image::ImageReader::open(&thumb)
            .unwrap()
            .with_guessed_format()
            .unwrap()
            .decode()
            .expect("缩略图必须可解码");
        assert_eq!(
            (got.width(), got.height()),
            (160, 160),
            "640×640 缩到 160×160，实际 {:?}",
            (got.width(), got.height())
        );
        assert!(
            bytes.len() < 40 * 1024,
            "160 档应当远小于原图，实际 {} B",
            bytes.len()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 带 alpha 的图走 PNG，不能把透明压成黑底。
    #[tokio::test]
    async fn thumbnail_keeps_alpha_as_png() {
        let dir = thumb_tmp("alpha");
        let src = write_png(&dir, "v3alpha.png", 400, 400, true);
        let (bytes, mime) = thumbnail(&src, &dir, "v3alpha", 320).await.expect("生成");
        assert_eq!(mime, "image/png", "带 alpha 必须编码 PNG");
        assert!(thumb_path(&dir, "v3alpha", 320, "png").is_file());
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "PNG 魔数");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 复用：第二次请求直接吃缓存，**不再重新解码/写盘**。
    ///
    /// 判据用「把缓存文件内容改成哨兵」而不是比 mtime：时间戳精度在 Windows 上
    /// 可能相同，哨兵能确定性地证明「没有再生成」。
    #[tokio::test]
    async fn thumbnail_reuses_cache_without_regenerating() {
        let dir = thumb_tmp("reuse");
        let src = write_png(&dir, "v3reuse.png", 500, 500, false);
        thumbnail(&src, &dir, "v3reuse", 160).await.expect("首次生成");
        let thumb = thumb_path(&dir, "v3reuse", 160, "jpg");
        std::fs::write(&thumb, b"sentinel-not-an-image").unwrap();
        let (bytes, _) = thumbnail(&src, &dir, "v3reuse", 160).await.expect("二次命中");
        assert_eq!(bytes, b"sentinel-not-an-image", "命中缓存就必须原样读回，不再解码");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 失效：源图比缩略图新 → 重建（哨兵被真图覆盖）。
    #[tokio::test]
    async fn thumbnail_rebuilds_when_source_is_newer() {
        let dir = thumb_tmp("stale");
        let src = write_png(&dir, "v3stale.png", 500, 500, false);
        thumbnail(&src, &dir, "v3stale", 160).await.expect("首次生成");
        let thumb = thumb_path(&dir, "v3stale", 160, "jpg");
        std::fs::write(&thumb, b"sentinel-not-an-image").unwrap();
        // 把源图 mtime 推到未来，制造「源图更新」。
        let f = std::fs::OpenOptions::new().write(true).open(&src).unwrap();
        f.set_modified(std::time::SystemTime::now() + Duration::from_secs(60))
            .expect("改 mtime");
        drop(f);
        let (bytes, _) = thumbnail(&src, &dir, "v3stale", 160).await.expect("重建");
        assert_ne!(bytes, b"sentinel-not-an-image", "源图更新后必须重新生成");
        assert_eq!(&bytes[..2], b"\xff\xd8", "重建结果仍是 JPEG");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回落：svg 与损坏图都不能让请求变 500 —— 返回 `None`（调用方下发原图）。
    #[tokio::test]
    async fn thumbnail_returns_none_for_svg_and_broken_bytes() {
        let dir = thumb_tmp("fallback");
        let svg = dir.join("v3svg");
        std::fs::write(&svg, b"<svg xmlns='http://www.w3.org/2000/svg'><rect width='8' height='8'/></svg>").unwrap();
        assert!(
            thumbnail(&svg, &dir, "v3svg", 160).await.is_none(),
            "svg 必须回落原图"
        );
        let broken = dir.join("v3broken");
        std::fs::write(&broken, b"\x89PNG\r\n\x1a\nnot-really-a-png").unwrap();
        assert!(
            thumbnail(&broken, &dir, "v3broken", 160).await.is_none(),
            "损坏图必须回落原图"
        );
        assert!(
            !dir.join(THUMB_DIR).join("v3broken@160.jpg").exists(),
            "失败不应留下半成品缓存"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 并发单飞：同一 key 同时来 6 个请求，全部拿到同一份字节，只落一个缓存文件。
    #[tokio::test]
    async fn thumbnail_single_flight_under_concurrency() {
        let dir = thumb_tmp("concurrent");
        let src = write_png(&dir, "v3conc.png", 800, 800, false);
        let mut handles = Vec::new();
        for _ in 0..6 {
            let src = src.clone();
            let dir = dir.clone();
            handles.push(tokio::spawn(async move {
                thumbnail(&src, &dir, "v3conc", 320).await
            }));
        }
        let mut seen: Vec<Vec<u8>> = Vec::new();
        for h in handles {
            let got = h.await.expect("任务不能 panic").expect("每路都要有结果");
            seen.push(got.0);
        }
        assert!(seen.windows(2).all(|w| w[0] == w[1]), "并发下发必须是同一份字节");
        let entries: Vec<_> = std::fs::read_dir(dir.join(THUMB_DIR))
            .expect("缩略图目录必须存在")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(entries.len(), 1, "只应有一个缓存文件，实际 {entries:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `.thumbs` 的路径拼装同样受 `cover_key_ok` 约束：key 里不许出现分隔符/`..`。
    #[test]
    fn thumb_paths_cannot_escape_covers_dir() {
        let dir = FsPath::new("C:/data/covers");
        let p = thumb_path(dir, "v3abc", 160, "jpg");
        assert_eq!(p, dir.join(THUMB_DIR).join("v3abc@160.jpg"));
        for bad in ["../secret", "a/b", "a\\b", ".."] {
            assert!(!cover_key_ok(bad), "{bad} 必须先被 cover_key_ok 拦掉");
        }
    }

    // ── 远程封面服务端缓存（fnOS static/cover 与 /api/proxy/image）───────

    fn remote_cache_tmp(tag: &str) -> PathBuf {
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "tingyu-remote-cache-{tag}-{}-{uniq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("建临时远程缓存目录");
        dir
    }

    const REMOTE_PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'r', b'e', b'm', b'o', b't',
        b'e',
    ];

    /// 缓存往返：字节与 MIME 原样保留，其他 URL 不串键，过期条目不再返回并被清理。
    #[test]
    fn remote_cache_roundtrip_keeps_bytes_and_mime_until_ttl() {
        let dir = remote_cache_tmp("roundtrip");
        let url = "https://img.example/cover.png";
        let now = 1_700_000_000i64;
        remote_cache_put_in(&dir, url, "image/png", REMOTE_PNG, now, 60, 1 << 20);
        let (bytes, mime) = remote_cache_get_in(&dir, url, now + 1).expect("未过期必须命中");
        assert_eq!(bytes, REMOTE_PNG);
        assert_eq!(mime, "image/png", "MIME 必须保留");
        assert!(remote_cache_get_in(&dir, "https://img.example/other.png", now + 1).is_none());
        assert!(
            remote_cache_get_in(&dir, url, now + 61).is_none(),
            "过期必须未命中"
        );
        assert!(
            !remote_cache_path(&dir, url).exists(),
            "过期条目应被清理"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 非位图 MIME、SVG 字节、空响应都不允许写入缓存。
    #[test]
    fn remote_cache_put_refuses_invalid_entries() {
        let dir = remote_cache_tmp("reject");
        let now = 1_700_000_000i64;
        remote_cache_put_in(
            &dir,
            "https://x/a",
            "text/html",
            b"<html>nope</html>",
            now,
            60,
            1 << 20,
        );
        remote_cache_put_in(
            &dir,
            "https://x/b",
            "image/png",
            b"<svg xmlns='http://www.w3.org/2000/svg'/>",
            now,
            60,
            1 << 20,
        );
        remote_cache_put_in(&dir, "https://x/c", "image/png", b"", now, 60, 1 << 20);
        remote_cache_put_in(
            &dir,
            "https://x/d",
            "image/svg+xml",
            b"<svg/>",
            now,
            60,
            1 << 20,
        );
        for url in ["https://x/a", "https://x/b", "https://x/c", "https://x/d"] {
            assert!(
                remote_cache_get_in(&dir, url, now + 1).is_none(),
                "{url} 不该进缓存"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 容量上限：超过上限时按 mtime 淘汰最旧条目，最新条目保留。
    #[test]
    fn remote_cache_evicts_oldest_when_capacity_exceeded() {
        let dir = remote_cache_tmp("evict");
        let now = 1_700_000_000i64;
        let body = vec![b'P'; 400];
        let entry_len = encode_remote_cache_entry(now + 3600, "image/png", &body).len() as u64;
        let max = entry_len * 2 + 16;
        let urls = [
            "https://x/old.png",
            "https://x/mid.png",
            "https://x/new.png",
        ];
        remote_cache_put_in(&dir, urls[0], "image/png", &body, now, 3600, max);
        // 把第一条 mtime 拨到过去，确保淘汰顺序确定（Windows 时间粒度粗）。
        let old_path = remote_cache_path(&dir, urls[0]);
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&old_path)
            .unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        drop(f);
        remote_cache_put_in(&dir, urls[1], "image/png", &body, now, 3600, max);
        remote_cache_put_in(&dir, urls[2], "image/png", &body, now, 3600, max);
        assert!(
            remote_cache_get_in(&dir, urls[0], now).is_none(),
            "最旧条目应被淘汰"
        );
        assert!(remote_cache_get_in(&dir, urls[1], now).is_some());
        assert!(remote_cache_get_in(&dir, urls[2], now).is_some());
        let total: u64 = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter_map(|e| e.metadata().ok())
            .map(|m| m.len())
            .sum();
        assert!(
            total <= max,
            "淘汰后总量 {total} 应不超过上限 {max}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 第二次请求命中磁盘缓存，不再打上游（mock 只预置了一条响应）。
    #[tokio::test]
    async fn proxy_fetch_cached_serves_second_request_without_upstream() {
        use tingyu_core::online::mock;
        let dir = remote_cache_tmp("proxy-hit");
        let srv = mock::MockServer::start(vec![raw_response(
            "200 OK",
            &[("Content-Type", "image/png")],
            REMOTE_PNG,
        )])
        .await;
        let url = format!("{}/cover.png", srv.base());
        let (status, mime, body) = proxy_fetch_cached(&url, None, &dir)
            .await
            .expect("首次回源");
        assert_eq!(status, StatusCode::OK);
        assert_eq!(mime, "image/png");
        assert_eq!(&body[..], REMOTE_PNG);
        let (status2, mime2, body2) = proxy_fetch_cached(&url, None, &dir)
            .await
            .expect("二次命中缓存");
        assert_eq!(status2, StatusCode::OK);
        assert_eq!(mime2, "image/png");
        assert_eq!(body2, body);
        assert_eq!(srv.request_count(), 1, "第二次请求不得再回源");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 失败响应（上游 404）不缓存：下一次同一 URL 仍会回源并拿到 200。
    #[tokio::test]
    async fn proxy_fetch_cached_does_not_cache_failures() {
        use tingyu_core::online::mock;
        let dir = remote_cache_tmp("proxy-fail");
        let srv = mock::MockServer::start(vec![
            raw_response("404 Not Found", &[("Content-Type", "text/html")], b"missing"),
            raw_response("200 OK", &[("Content-Type", "image/png")], REMOTE_PNG),
        ])
        .await;
        let url = format!("{}/retry.png", srv.base());
        let (status, mime, body) = proxy_fetch_cached(&url, None, &dir)
            .await
            .expect("404 透传");
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(mime, "text/html");
        assert_eq!(&body[..], b"missing");
        let (status2, mime2, _) = proxy_fetch_cached(&url, None, &dir)
            .await
            .expect("失败不缓存，需再次回源");
        assert_eq!(status2, StatusCode::OK);
        assert_eq!(mime2, "image/png");
        assert_eq!(srv.request_count(), 2, "404 不应被缓存");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// fnOS static/cover 复用的 fetch_remote_image 路径：二次调用读缓存（MIME 保留）。
    #[tokio::test]
    async fn fetch_remote_image_cached_serves_second_call_from_disk() {
        use tingyu_core::online::mock;
        let dir = remote_cache_tmp("fnos-hit");
        let jpeg = [&[0xFF, 0xD8, 0xFF, 0xE0][..], b"remote-jpeg-body"].concat();
        let srv = mock::MockServer::start(vec![raw_response(
            "200 OK",
            &[("Content-Type", "image/jpeg")],
            &jpeg,
        )])
        .await;
        let addr = srv.addr();
        let url = format!("{}/cover.jpg", srv.base());
        let (b1, m1) = fetch_remote_image_cached(&dir, &url, "127.0.0.1", &[addr])
            .await
            .expect("首次回源");
        let (b2, m2) = fetch_remote_image_cached(&dir, &url, "127.0.0.1", &[addr])
            .await
            .expect("二次命中缓存");
        assert_eq!(b1, jpeg);
        assert_eq!(b2, jpeg);
        assert_eq!(m1, "image/jpeg");
        assert_eq!(m2, "image/jpeg", "缓存命中后 MIME 保持一致");
        assert_eq!(srv.request_count(), 1, "fnOS 封面二次请求不得再回源");
        let _ = std::fs::remove_dir_all(&dir);
    }
