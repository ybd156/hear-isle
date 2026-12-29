    use super::*;

    /// 假源：`resolve` 一律失败（模拟 VIP / 无版权拿不到播放链），`search`/`cover` 按配置返回。
    struct FakeSource {
        rows: Vec<Song>,
        cover: String,
    }

    impl Source for FakeSource {
        fn key(&self) -> &'static str {
            "kugou"
        }

        fn label(&self) -> &'static str {
            "酷狗"
        }

        fn search<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _keyword: &'a str,
            _limit: usize,
        ) -> BoxFut<'a, Result<Vec<Song>, SourceError>> {
            let rows = self.rows.clone();
            Box::pin(async move { Ok(rows) })
        }

        fn resolve<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _req: ResolveRequest<'a>,
        ) -> BoxFut<'a, Result<Song, SourceError>> {
            Box::pin(async move {
                Err(SourceError::not_found(
                    "kugou: no playable url for fake".to_string(),
                ))
            })
        }

        fn cover<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _name: &'a str,
            _singer: &'a str,
        ) -> BoxFut<'a, Result<String, SourceError>> {
            let c = self.cover.clone();
            Box::pin(async move { Ok(c) })
        }
    }

    fn song(id: &str, name: &str, singer: &str, cover: &str) -> Song {
        Song {
            source: "kugou".to_string(),
            id: id.to_string(),
            name: name.to_string(),
            singer: singer.to_string(),
            album: String::new(),
            ext: "mp3".to_string(),
            duration_s: None,
            cover: cover.to_string(),
            download_url: String::new(),
            bitrate: 0,
            size: None,
            lyric: String::new(),
            headers: Vec::new(),
        }
    }

    fn ctx() -> Ctx {
        Ctx::new(tingyu_sources::Config::default()).expect("建 Ctx")
    }

    /// 起一个只回一次的本地 HTTP 服务（真 TCP），返回它 + 可当封面直链用的 URL。
    async fn one_shot(
        body: Vec<u8>,
        ctype: &str,
    ) -> (tingyu_core::online::mock::MockServer, String) {
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body(ctype, &body),
        ])
        .await;
        let url = format!("{}/cover.jpg", srv.base());
        (srv, url)
    }

    /// F4 主场景：`resolve` 拿不到播放链，但 search 结果里有 `cover` 直链 → 必须能出图。
    #[tokio::test]
    async fn bare_id_reuses_search_cover_when_resolve_fails() {
        let mut png = vec![0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.resize(6617, 0x41);
        let (srv, url) = one_shot(png.clone(), "image/jpeg").await;
        let hash = "CBFA7DDE592B23322E21E4BDAA9BE9F9";
        let src: Arc<dyn Source> = Arc::new(FakeSource {
            rows: vec![song(hash, "最佳损友", "陈奕迅", &url)],
            cover: String::new(),
        });
        let c = ctx();

        let got = cover_url_by_bare_id(&c, "kugou", &src, hash)
            .await
            .expect("resolve 失败也不该 400：search 的 cover 要能用");
        assert_eq!(got, url, "应优先复用 search 的 cover 直链");
        let bytes = fetch_cover_bytes(&c, &got, SCRAPE_COVER_MAX_BYTES)
            .await
            .expect("按该地址取回字节");
        assert!(!bytes.is_empty(), "字节必须非空");
        assert_eq!(&bytes[..8], &png[..8], "PNG 魔数要在");
        drop(srv);
    }

    /// 查不到歌 → 错误必须是「源里查不到这首歌」（404 语义），不是 500 语义。
    #[tokio::test]
    async fn bare_id_without_any_hit_is_not_found_not_internal() {
        // key 用非 kugou：这条路径不该为取封面去外呼 songinfo
        let src: Arc<dyn Source> = Arc::new(FakeSource {
            rows: Vec::new(),
            cover: String::new(),
        });
        let c = ctx();
        let e = cover_url_by_bare_id(&c, "kuwo", &src, "12345")
            .await
            .expect_err("既查不到歌也没有封面，必须失败");
        println!("bare id miss => {e}");
        assert!(e.contains("源里查不到这首歌"), "要 not_found 语义：{e}");
        assert!(!e.contains("500"), "不能是内部错误语义：{e}");
        assert!(
            e.contains("search") && e.contains("resolve"),
            "错误里要能看到试过哪几步：{e}"
        );
    }

    /// 查到了歌但源站没图 → 错误要能和「查不到这首歌」区分开。
    #[tokio::test]
    async fn bare_id_found_but_no_cover_says_so() {
        let src: Arc<dyn Source> = Arc::new(FakeSource {
            rows: vec![song("12345", "最佳损友", "陈奕迅", "")],
            cover: String::new(),
        });
        let c = ctx();
        let e = cover_url_by_bare_id(&c, "kuwo", &src, "12345")
            .await
            .expect_err("有歌没图仍然要失败");
        println!("bare id no cover => {e}");
        assert!(
            e.contains("查到了这首歌，但该源没有可用的封面地址"),
            "要和 not_found 分开：{e}"
        );
    }

    /// id 归一：大小写与分隔符不参与比较（captain 在 t55 定的判据 1）。
    #[test]
    fn cover_id_key_ignores_case_and_separators() {
        assert_eq!(cover_id_key(" B3A52A7A958BF0AED0EBFBA2E9A818B7 "), "b3a52a7a958bf0aed0ebfba2e9a818b7");
        assert_eq!(cover_id_key("晴天（周杰伦）"), cover_id_key("晴天 周杰伦"));
        assert_eq!(cover_id_key("212185056"), "212185056");
        assert_eq!(cover_id_key("a-b_c.d·e"), "abcde");
        assert!(cover_id_key("   ").is_empty());
    }

    /// 判据 1 + 2：归一后相等优先；唯一一条即命中；多条都不像则不猜。
    #[test]
    fn pick_cover_candidate_normalizes_then_accepts_single() {
        let rows = vec![
            song("B3A52A7A958BF0AED0EBFBA2E9A818B7", "晴天", "周杰伦", "http://x/1.jpg"),
            song("OTHER", "晴天 (Live)", "周杰伦", "http://x/2.jpg"),
        ];
        let hit = pick_cover_candidate(&rows, " b3a52a7a958bf0aed0ebfba2e9a818b7 ")
            .expect("归一后应命中");
        assert_eq!(hit.id, "B3A52A7A958BF0AED0EBFBA2E9A818B7");

        // 唯一一条：即使 id 形态完全不像也认定命中（源按 id 精确搜的常见回包）。
        let one = vec![song("999", "晴天", "周杰伦", "http://x/1.jpg")];
        assert_eq!(pick_cover_candidate(&one, "kw-999").map(|s| s.id.as_str()), Some("999"));

        // 多条且没有一条像 ⇒ 不猜（拿错图比没图更糟）。
        let many = vec![
            song("11", "晴天", "周杰伦", ""),
            song("22", "晴天 (Live)", "周杰伦", ""),
        ];
        assert!(pick_cover_candidate(&many, "33").is_none());
        assert!(pick_cover_candidate(&many, "  ").is_none());
    }

    /// 假源：不支持按 id 取图（search 能搜到别的歌、resolve 也查不到）。
    struct UnsupportedSource;

    impl Source for UnsupportedSource {
        fn key(&self) -> &'static str {
            "kuwo"
        }

        fn label(&self) -> &'static str {
            "酷我"
        }

        fn search<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _keyword: &'a str,
            _limit: usize,
        ) -> BoxFut<'a, Result<Vec<Song>, SourceError>> {
            Box::pin(async move {
                Ok(vec![
                    song("212185056", "晴天（周杰伦）", "十二月", ""),
                    song("201476729", "晴天（周杰伦）", "青崖", ""),
                ])
            })
        }

        fn resolve<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _req: ResolveRequest<'a>,
        ) -> BoxFut<'a, Result<Song, SourceError>> {
            Box::pin(async move {
                Err(SourceError::not_found("kuwo: no such id".to_string()))
            })
        }

        fn cover<'a>(
            &'a self,
            _ctx: &'a Ctx,
            _name: &'a str,
            _singer: &'a str,
        ) -> BoxFut<'a, Result<String, SourceError>> {
            Box::pin(async move { Ok(String::new()) })
        }
    }

    /// 第四步：搜到条目但没一条匹配 ⇒ 明确的「该源不支持按 id 取封面」。
    #[tokio::test]
    async fn bare_id_on_unsupported_source_says_so() {
        let src: Arc<dyn Source> = Arc::new(UnsupportedSource);
        let c = ctx();
        let e = cover_url_by_bare_id(&c, "kuwo", &src, "999999999")
            .await
            .expect_err("没有图必须失败");
        println!("unsupported => {e}");
        assert!(
            e.contains("该源不支持按 id 取封面"),
            "要单独一种语义：{e}"
        );
        assert!(e.contains("歌名|歌手"), "要给出替代形态：{e}");
        assert!(!e.contains("源里查不到这首歌"), "这不是查不到：{e}");
    }
