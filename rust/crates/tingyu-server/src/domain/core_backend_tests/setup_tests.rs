    use super::import_tests::backend;
    use super::*;
    use crate::domain::online::OnlineBackend;

    /// 起一个只回一次的本地 HTTP 服务，返回它 + 可当封面直链用的 URL。
    ///
    /// 用 `tingyu_core::online::mock`（真 TCP，回放原始响应字节）：封面这条路
    /// 的风险全在 HTTP 语义上，mock 掉 reqwest 就测不出真实的 `Content-Length`。
    async fn one_shot(
        body: Vec<u8>,
        ctype: &str,
        times: usize,
    ) -> (tingyu_core::online::mock::MockServer, String) {
        // mock 是「每个连接回一条」：同一个 URL 要请求几次就排几条。
        let responses: Vec<Vec<u8>> = (0..times)
            .map(|_| tingyu_core::online::mock::full_body(ctype, &body))
            .collect();
        let srv = tingyu_core::online::mock::MockServer::start(responses).await;
        let url = format!("{}/cover.png", srv.base());
        (srv, url)
    }

    #[tokio::test]
    async fn setup_returns_self_check_shape() {
        let (b, dir, _) = backend("setup", false).await;
        let v = b.call("setup", &json!({})).await.expect("setup 不该失败");
        println!("setup => {v}");
        for key in ["ready", "sources", "scripts", "host", "missing", "hints"] {
            assert!(v.get(key).is_some(), "缺字段 {key}");
        }
        assert!(v["ready"].is_boolean(), "ready 必须是 bool：{v}");
        // 直连源（wy/kw/mg…）构造时就注册了，不该是 0。
        assert!(
            v["sources"].as_i64().unwrap_or(0) > 0,
            "已注册源数应为正：{v}"
        );
        assert!(v["scripts"].is_i64(), "scripts 是数字：{v}");
        // host 段现在固定表示内嵌引擎：不再有独立宿主脚本或子进程。
        let host = &v["host"];
        assert!(host.get("installed").is_some(), "host.installed 必填");
        let source = host["source"].as_str().unwrap_or_default();
        assert_eq!(source, "embedded", "host.source 应固定为 embedded：{host}");
        assert_eq!(host["path"].as_str(), Some(""), "不再有宿主脚本路径：{host}");
        assert_eq!(host["running"], json!(false), "没有独立宿主进程：{host}");
        assert_eq!(host["canStart"], json!(false), "不再需要启动宿主：{host}");
        // 内嵌引擎是唯一后端：缺少 feature 时只能报引擎未编入。
        let missing = v["missing"].to_string();
        assert!(!missing.contains("host.mjs"), "不应再提宿主脚本：{missing}");
        assert!(v["missing"].is_array() && v["hints"].is_array());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn setup_install_always_ok() {
        let (b, dir, _) = backend("setup-install", false).await;
        let v = b
            .call("setup.install", &json!({}))
            .await
            .expect("install 永远成功后返回形状");
        println!("setup.install => {v}");
        assert!(v["installed"].is_array(), "缺 installed：{v}");
        assert!(v["skipped"].is_array(), "缺 skipped：{v}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 回归 e2e FAIL-2：6617 字节的 PNG 在 `size=300` 时曾被按字节上限判死。
    #[tokio::test]
    async fn cover_size_is_pixel_hint_not_byte_cap() {
        let (b, dir, _) = backend("cover", false).await;
        let mut png = vec![0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.resize(6617, 0x41);
        let (srv, url) = one_shot(png.clone(), "image/png", 2).await;

        let zero = b.cover(&url, 0).await.expect("size<=0 原样返回");
        assert_eq!(zero.len(), png.len());
        assert_eq!(&zero[..8], &png[..8], "PNG 魔数要在");

        let hint = b
            .cover(&url, 300)
            .await
            .expect("size>0 必须成功，不再当字节上限");
        assert_eq!(hint.len(), png.len(), "没有图片解码器，不缩放，原图返回");
        assert_eq!(&hint[..8], &png[..8], "返回的仍是可解码的 PNG");

        drop(srv);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 真正的硬上限只有 8 MiB。
    #[tokio::test]
    async fn cover_hard_cap_is_eight_mib() {
        let (b, dir, _) = backend("cover-big", false).await;
        let big = vec![0x41u8; SCRAPE_COVER_MAX_BYTES as usize + 16];
        let (srv, url) = one_shot(big, "image/png", 1).await;
        let e = b.cover(&url, 300).await.expect_err("超过 8 MiB 才拒绝");
        println!("cover big => {e}");
        assert!(e.contains("8 MiB"), "文案要说清上限：{e}");
        assert!(!e.contains("300"), "不能再把像素值当上限：{e}");
        drop(srv);
        let _ = std::fs::remove_dir_all(dir);
    }
