    use super::*;

    fn catalog_chart(source: &str, id: &str) -> &'static charts::Chart {
        charts::find(source, id).expect("目录里应有这个榜单")
    }

    #[test]
    fn search_sources_never_lists_the_unimplemented_tx() {
        let keys = search_sources();
        assert!(!keys.contains(&"tx"), "tx 没有搜索实现，不该挂进搜索源列表：{keys:?}");
        assert!(keys.contains(&"wy") && keys.contains(&"kw") && keys.contains(&"mg"));
        // 归一表里 qq/tx 仍在（榜单 id 与别名解析要用）
        assert_eq!(tingyu_sources::normalize_source("qq"), Some("tx"));
        // 但目录里 qq 榜单能取数
        assert!(chart_data::fetchable("qq"));
    }

    #[test]
    fn qs_is_listed_in_search_and_lx_script_sources() {
        let keys = search_sources();
        assert!(keys.contains(&"qs"), "汽水音乐应出现在搜索源列表：{keys:?}");
        let lx = lx_script_sources_for(&[]);
        assert!(
            lx.iter().any(|k| k == "qs"),
            "汽水音乐应出现在 /api/lx/scripts 源列表：{lx:?}"
        );
        // LX 原有 5 个平台保持不变
        for k in ["wy", "tx", "kw", "kg", "mg"] {
            assert!(lx.iter().any(|x| x == k), "缺 LX 源 {k}：{lx:?}");
        }
        assert_eq!(tingyu_sources::normalize_source("汽水音乐"), Some("qs"));
        assert_eq!(tingyu_sources::alias_of("qs"), "soda");
        assert_eq!(tingyu_sources::key_label("qs"), "汽水音乐");
    }

    #[test]
    fn lx_script_sources_include_declared_extra_platforms() {
        let mut entry = ScriptEntry::default();
        for k in [
            "bilibili",
            "qishui",
            "xmly",
            "kuaishou",
            "youtube",
            "qmkg",
        ] {
            entry.sources.insert(k.to_string(), Default::default());
        }
        let keys = lx_script_sources_for(&[entry]);
        for k in [
            "wy",
            "tx",
            "kw",
            "kg",
            "mg",
            "qs",
            "bili",
            "xmly",
            "kuaishou",
            "youtube",
            "qmkg",
        ] {
            assert!(keys.iter().any(|x| x == k), "缺源 {k}：{keys:?}");
        }
        assert_eq!(
            keys.iter().filter(|x| *x == "qs").count(),
            1,
            "qishui 应归一到 qs，不重复"
        );
    }

    #[test]
    fn chart_value_carries_real_count_cover_and_preview_tracks() {
        let c = catalog_chart("wy", "3778678");
        let mut d = chart_data::ChartData {
            source: "wy".to_string(),
            id: "3778678".to_string(),
            name: "飙升榜".to_string(),
            cover: "https://p1.music.126.net/cover.jpg".to_string(),
            ..Default::default()
        };
        for i in 1..=5 {
            d.items.push(chart_data::ChartItem {
                source: "wy".to_string(),
                id: format!("{i}"),
                name: format!("歌{i}"),
                singer: "歌手".to_string(),
                album: "专辑".to_string(),
                cover: format!("https://p2.music.126.net/{i}.jpg"),
                duration: 200 + i,
                rank: i,
            });
        }
        let v = chart_value(c, &d);
        assert_eq!(v["count"], json!(5));
        assert_eq!(v["cover"], json!("https://p1.music.126.net/cover.jpg"));
        assert_eq!(v["name"], json!(c.name));
        assert_eq!(v["kind"], json!(c.kind.as_str()));
        assert_eq!(v["tracks"].as_array().unwrap().len(), 3);
        assert_eq!(v["tracks"][0]["id"], json!("1"));
        assert_eq!(v["tracks"][0]["source"], json!("wy"));
        assert_eq!(v["error"], json!(""));
    }

    #[test]
    fn chart_value_falls_back_to_first_track_cover_and_reports_error() {
        let c = catalog_chart("tx", "26");
        let mut d = chart_data::ChartData {
            source: "tx".to_string(),
            id: "26".to_string(),
            error: Some("取数超时（6s）".to_string()),
            ..Default::default()
        };
        let v = chart_value(c, &d);
        assert_eq!(v["count"], json!(0));
        assert_eq!(v["cover"], json!(""));
        assert_eq!(v["error"], json!("取数超时（6s）"));

        d.error = None;
        d.items.push(chart_data::ChartItem {
            source: "tx".to_string(),
            id: "aaa".to_string(),
            name: "晴天".to_string(),
            cover: "https://y.gtimg.cn/alb1.jpg".to_string(),
            ..Default::default()
        });
        let v = chart_value(c, &d);
        assert_eq!(v["count"], json!(1));
        assert_eq!(v["cover"], json!("https://y.gtimg.cn/alb1.jpg"));
    }

    #[test]
    fn chart_items_share_the_playlist_item_shape() {
        let d = chart_data::ChartData {
            source: "kg".to_string(),
            id: "8888".to_string(),
            items: vec![chart_data::ChartItem {
                source: "kg".to_string(),
                id: "H1".to_string(),
                name: "晴天".to_string(),
                singer: "周杰伦".to_string(),
                album: "叶惠美".to_string(),
                cover: "https://x/1.jpg".to_string(),
                duration: 269,
                rank: 1,
            }],
            ..Default::default()
        };
        let items = chart_items(&d);
        assert_eq!(items.len(), 1);
        for key in ["source", "id", "token", "name", "singer", "album", "cover", "ext", "duration", "duration_s", "quality", "songmid"] {
            assert!(items[0].get(key).is_some(), "缺字段 {key}");
        }
        assert_eq!(items[0]["duration"], json!(269));
        assert_eq!(items[0]["duration_s"], json!(269.0));
    }

    #[test]
    fn catalog_chart_page_total_matches_list_count_and_paginates() {
        let c = catalog_chart("wy", "3778678");
        let mut d = chart_data::ChartData {
            source: "wy".to_string(),
            id: "3778678".to_string(),
            name: "热歌榜".to_string(),
            cover: "https://p1.music.126.net/cover.jpg".to_string(),
            ..Default::default()
        };
        for i in 1..=200 {
            d.items.push(chart_data::ChartItem {
                source: "wy".to_string(),
                id: format!("{i}"),
                name: format!("歌{i}"),
                singer: "歌手".to_string(),
                album: "专辑".to_string(),
                cover: String::new(),
                duration: 200,
                rank: i,
            });
        }
        // 列表卡片 count 与详情页 total 必须同数（主诉：列表 100 / 详情 200）。
        assert_eq!(chart_value(c, &d)["count"], json!(200));

        let p0 = chart_playlist_page(c, "wy", "3778678", &d, 50, 0);
        assert_eq!(p0["name"], json!(c.name));
        assert_eq!(p0["total"], json!(200));
        assert_eq!(p0["items"].as_array().unwrap().len(), 50);
        assert_eq!(p0["items"][0]["id"], json!("1"));
        assert_eq!(p0["items"][0]["duration"], json!(200));
        assert_eq!(p0["has_more"], json!(true));

        let p3 = chart_playlist_page(c, "wy", "3778678", &d, 50, 150);
        assert_eq!(p3["total"], json!(200));
        assert_eq!(p3["items"].as_array().unwrap().len(), 50);
        assert_eq!(p3["items"][0]["id"], json!("151"));
        assert_eq!(p3["has_more"], json!(false));

        // 越界页：total 不变、空页、无更多，不会出现「显示 2036 首却翻不到」。
        let p9 = chart_playlist_page(c, "wy", "3778678", &d, 50, 999);
        assert_eq!(p9["total"], json!(200));
        assert_eq!(p9["items"].as_array().unwrap().len(), 0);
        assert_eq!(p9["has_more"], json!(false));
    }
