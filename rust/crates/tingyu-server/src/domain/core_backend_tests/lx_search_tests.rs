    use super::*;
    use crate::domain::online::OnlineBackend;

    /// 没有启用脚本 → 空结果 + `enabled:false`，但 `via` 照样要说清走的是哪条路。
    #[test]
    fn no_script_body_keeps_existing_fields_and_marks_via() {
        let v = lx_search_body_no_scripts();
        assert_eq!(v["enabled"], json!(false));
        assert_eq!(v["via"], json!("source-search"));
        assert_eq!(v["semantics"], json!("enabled-sources-only"));
        assert_eq!(v["lx"], json!(true));
        assert_eq!(v["items"], json!([]));
        assert_eq!(v["count"], json!(0));
        assert!(v["note"].as_str().unwrap_or("").contains("没有启用"));
    }

    /// 有启用脚本 → 只加扩展字段，原有字段（items/errors/count/total/partial）不许动。
    #[test]
    fn with_script_body_marks_source_search_and_keeps_items() {
        let base = json!({
            "items": [{"source":"kw","id":"1","name":"x"}],
            "errors": [],
            "count": 1,
            "total": 1,
            "cached": false,
        });
        let v = mark_lx_search_body(base, &["kw".to_string(), "tx".to_string()]);
        assert_eq!(v["via"], json!("source-search"));
        assert_eq!(v["enabled"], json!(true));
        assert_eq!(v["lxSources"], json!(["kw", "tx"]));
        // 前端 OnlineSearch 依赖的字段原样保留
        assert_eq!(v["items"][0]["id"], json!("1"));
        assert_eq!(v["count"], json!(1));
        assert_eq!(v["total"], json!(1));
        assert_eq!(v["cached"], json!(false));
    }

    /// 真调用：没有脚本时回落分支立刻返回（不外呼），`via` 已就位。
    #[tokio::test]
    async fn lx_search_without_scripts_returns_branch_shape() {
        let (be, dir, _db) = super::import_tests::backend("t38-lx-search", false).await;
        let v = be
            .lx_search(&json!({"keyword":"晴天","limit":3}))
            .await
            .expect("没有脚本也不该报错");
        assert_eq!(v["via"], json!("source-search"));
        assert_eq!(v["enabled"], json!(false));
        assert_eq!(v["items"], json!([]));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 关键词缺失 → 业务错误（不是 500、不是兜底臂）。
    #[tokio::test]
    async fn lx_search_requires_keyword() {
        let (be, dir, _db) = super::import_tests::backend("t38-lx-kw", false).await;
        let e = be
            .lx_search(&json!({}))
            .await
            .expect_err("缺关键词应报错");
        assert!(e.contains("关键词"), "{e}");
        assert!(!e.contains("暂不支持的在线操作"), "{e}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 没有启用脚本时取链 → 业务错误（带脚本侧原因），不能是 500。
    #[tokio::test]
    async fn lx_play_without_script_is_business_error() {
        let (be, dir, _db) = super::import_tests::backend("t38-lx-play", false).await;
        let e = be
            .lx_play(&json!({"source":"kugou","id":"deadbeef"}))
            .await
            .expect_err("没有脚本应当失败");
        assert!(
            e.contains("自定义源") || e.contains("脚本"),
            "错误文案要说明脚本侧原因：{e}"
        );
        assert!(!e.contains("500"), "业务错误不该带 500：{e}");
        assert!(!e.contains("暂不支持的在线操作"), "{e}");
        let _ = std::fs::remove_dir_all(dir);
    }
