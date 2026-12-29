    use super::*;
    use crate::domain::online::OnlineBackend;

    async fn one_shot_status(
        code: u16,
        reason: &str,
    ) -> (tingyu_core::online::mock::MockServer, String) {
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::status(code, reason),
        ])
        .await;
        let url = format!("{}/cover.jpg", srv.base());
        (srv, url)
    }

    #[test]
    fn fault_status_codes_and_wire_format() {
        let cases = [
            (UpstreamFault::BadRequest("坏参数".into()), 400u16),
            (UpstreamFault::NotFound("没这张图".into()), 404),
            (UpstreamFault::Forbidden("防盗链".into()), 403),
            (UpstreamFault::Upstream(500, "源站炸了".into()), 502),
            (UpstreamFault::Upstream(429, "限流".into()), 503),
            (UpstreamFault::Connect("超时".into()), 504),
            (UpstreamFault::TooLarge(9 * 1024 * 1024), 502),
        ];
        for (f, want) in cases {
            assert_eq!(f.status(), want, "状态码错：{f:?}");
            let wire = f.wire();
            assert!(
                wire.starts_with(&format!("[{want}] ")),
                "过线串必须以 `[{want}] ` 开头：{wire}"
            );
            // 与 api 侧 map_err 的解析互为逆运算
            assert_eq!(error_status(&wire), Some(want), "反解状态码失败：{wire}");
            assert_eq!(strip_status_prefix(&wire), f.detail(), "去前缀后应是人话");
        }
        // 无前缀 / 怪串不误判
        assert_eq!(error_status("缺少 id"), None);
        assert_eq!(error_status("[abc] x"), None);
        assert_eq!(strip_status_prefix("缺少 id"), "缺少 id");
        assert_eq!(strip_status_prefix("[abc] x"), "[abc] x");
    }

    #[tokio::test]
    async fn fetch_cover_bytes_maps_upstream_status() {
        for (upstream, want) in [(404u16, 404u16), (403, 403), (500, 502), (429, 503)] {
            let (srv, url) = one_shot_status(upstream, "x").await;
            let ctx = Ctx::new(tingyu_sources::Config::default()).expect("建 Ctx");
            let err = fetch_cover_bytes(&ctx, &url, SCRAPE_COVER_MAX_BYTES)
                .await
                .expect_err("上游非 2xx 必须失败");
            assert_eq!(
                err.status(),
                want,
                "上游 {upstream} 应映射到 {want}，实际 {:?}",
                err
            );
            drop(srv);
        }
    }

    #[tokio::test]
    async fn cover_user_path_error_carries_status_prefix() {
        let (be, _dir, _db) = super::import_tests::backend("fault-cover", false).await;
        let (srv, url) = one_shot_status(404, "Not Found").await;
        let e = be.cover(&url, 0).await.expect_err("404 必须失败");
        println!("cover(404) => {e}");
        assert!(e.starts_with("[404] "), "必须带 404 前缀：{e}");
        assert!(!e.contains("[400]"), "不能折成参数错：{e}");
        drop(srv);
    }
