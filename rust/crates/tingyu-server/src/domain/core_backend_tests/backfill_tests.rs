    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// 一张「JPEG」：魔数对、体积过 `SCRAPE_COVER_MIN_BYTES`，内容随便。
    fn jpeg(n: usize) -> Vec<u8> {
        let mut b = vec![0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F'];
        b.resize(n.max(9 * 1024), 0x41);
        b
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        p.push(format!("tingyu-bf-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&p).expect("建临时目录");
        p
    }

    fn track(id: &str, title: &str) -> Track {
        Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: "周杰伦".to_string(),
            ..Default::default()
        }
    }

    fn seed(tag: &str, tracks: Vec<Track>) -> (ScrapeDeps, PathBuf) {
        let dir = temp_dir(tag);
        let db = Arc::new(Db::open(dir.join("lib")).expect("建库"));
        for t in tracks {
            db.upsert_track(t);
        }
        let deps = ScrapeDeps::new(
            db,
            super::tests_scrape::shared_covers(dir.join("covers")),
            dir.join("lyrics"),
        );
        (deps, dir)
    }

    /// 假取图器：命中 `fail` 的曲目直接报错；其余打真 HTTP 到 MockServer。
    struct FakeFetcher {
        url: String,
        fail: Vec<String>,
        calls: AtomicUsize,
    }

    impl FakeFetcher {
        fn new(url: String, fail: Vec<String>) -> Self {
            Self {
                url,
                fail,
                calls: AtomicUsize::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl CoverFetcher for FakeFetcher {
        fn fetch<'a>(
            &'a self,
            t: &'a Track,
            _hint: Option<&'a str>,
        ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let bad = self.fail.iter().any(|id| id == &t.id);
            let url = self.url.clone();
            Box::pin(async move {
                if bad {
                    // 与生产同形状：错误串带 `[code] ` 前缀（这里是「源里没有这张图」= 404）。
                    return Err(UpstreamFault::NotFound(
                        "源里查不到这首歌：fake（search 无命中）".to_string(),
                    )
                    .wire());
                }
                let ctx = Ctx::new(tingyu_sources::Config::default()).expect("建 Ctx");
                fetch_cover_bytes(&ctx, &url, SCRAPE_COVER_MAX_BYTES)
                    .await
                    .map_err(|f| f.wire())
            })
        }
    }

    fn params(limit: usize, dry_run: bool) -> BackfillParams {
        BackfillParams {
            limit,
            dry_run,
            source: None,
        }
    }

    #[test]
    fn params_parse_clamps_and_reads_flags() {
        let p = BackfillParams::parse(&json!({"limit": 9999, "dryRun": "true", "source": " KuGou "}));
        assert_eq!(p.limit, COVER_BACKFILL_LIMIT_MAX);
        assert!(p.dry_run);
        assert_eq!(p.source.as_deref(), Some("kugou"));
        let p = BackfillParams::parse(&json!({"limit": 0, "dry_run": 1}));
        assert_eq!(p.limit, COVER_BACKFILL_LIMIT_DEFAULT, "0/缺省 → 默认 50");
        assert!(p.dry_run, "`dry_run: 1` 也算真");
        assert!(!BackfillParams::parse(&json!({"dryRun": false})).dry_run);
    }

    /// t84：`dryRun` / `dry_run` 走同一个解析入口，两种拼写的干跑都不落盘。
    #[tokio::test]
    async fn dry_run_alias_spellings_both_skip_writes() {
        for spelling in ["dryRun", "dry_run"] {
            let body = jpeg(12288);
            let srv = tingyu_core::online::mock::MockServer::start(vec![
                tingyu_core::online::mock::full_body("image/jpeg", &body),
            ])
            .await;
            let url = format!("{}/c.jpg", srv.base());
            let (deps, dir) = seed("alias", vec![track("a", "晴天")]);
            let store = deps.cover_store();
            let f = FakeFetcher::new(url, Vec::new());

            let mut req = json!({});
            req[spelling] = json!(true);
            let p = BackfillParams::parse(&req);
            assert!(p.dry_run, "{spelling} 必须被认成 dry-run");

            let out = backfill_drive(&p, &deps, &store, &f).await;
            assert_eq!(out["written"], json!(1), "{spelling} 也要报能补几首：{out}");
            assert_eq!(store.count(), 0, "{spelling} 不许落盘");
            assert!(
                deps.db.track("a").expect("曲目还在").cover_key.is_empty(),
                "{spelling} 不许写 cover_key"
            );
            drop(srv);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// dryRun：该统计的都统计，但一张图都不落盘、一个字段都不写库。
    #[tokio::test]
    async fn dry_run_counts_but_writes_nothing() {
        let body = jpeg(12288);
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &body),
            tingyu_core::online::mock::full_body("image/jpeg", &body),
        ])
        .await;
        let url = format!("{}/c.jpg", srv.base());
        let (deps, dir) = seed("dry", vec![track("a", "晴天"), track("b", "稻香")]);
        let store = deps.cover_store();
        let f = FakeFetcher::new(url, Vec::new());
        let out = backfill_drive(&params(10, true), &deps, &store, &f).await;
        assert_eq!(out["dryRun"], json!(true));
        assert_eq!(out["written"], json!(2), "dryRun 也要报「能补几首」：{out}");
        assert_eq!(out["errors"], json!(0), "{out}");
        assert_eq!(f.calls(), 2);
        assert_eq!(store.count(), 0, "dryRun 不许落盘");
        for id in ["a", "b"] {
            let t = deps.db.track(id).expect("曲目还在");
            assert!(t.cover_key.is_empty(), "dryRun 不许写 cover_key");
            assert!(!t.has_cover, "dryRun 不许翻 has_cover");
        }
        drop(srv);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 已经有在盘封面的曲目不进待办：不取图、不改 key、不重复写文件。
    #[tokio::test]
    async fn already_covered_track_is_not_refetched() {
        let (deps, dir) = seed("skip", vec![track("a", "晴天")]);
        let store = deps.cover_store();
        let key = store.put(&jpeg(12288)).expect("先塞一张图");
        assert!(set_cover_key(deps.db.as_ref(), "a", &key));
        let f = FakeFetcher::new("http://127.0.0.1:1/none.jpg".to_string(), Vec::new());
        let out = backfill_drive(&params(10, false), &deps, &store, &f).await;
        assert_eq!(out["candidates"], json!(0), "有封面就不该进待办：{out}");
        assert_eq!(out["processed"], json!(0));
        assert_eq!(f.calls(), 0, "有封面就不该再取图");
        assert_eq!(deps.db.track("a").expect("在").cover_key, key, "不许改已有 key");
        assert_eq!(store.count(), 1, "不许重复写同一张图");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 单首失败只记账，整批继续；失败那首不留半张图。
    #[tokio::test]
    async fn fetch_error_is_counted_and_batch_continues() {
        let body = jpeg(12288);
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &body),
            tingyu_core::online::mock::full_body("image/jpeg", &body),
        ])
        .await;
        let url = format!("{}/c.jpg", srv.base());
        let (deps, dir) = seed(
            "err",
            vec![track("a", "晴天"), track("b", "坏歌"), track("c", "稻香")],
        );
        let store = deps.cover_store();
        let f = FakeFetcher::new(url, vec!["b".to_string()]);
        let out = backfill_drive(&params(10, false), &deps, &store, &f).await;
        assert_eq!(out["processed"], json!(3));
        assert_eq!(out["errors"], json!(1), "失败要记账：{out}");
        assert_eq!(out["written"], json!(2), "剩下两首要照补：{out}");
        assert_eq!(out["stopped"], json!(false));
        assert_eq!(f.calls(), 3);
        // S7：失败项要带可检索的原因（http 状态 + 文案），空 reason 不算。
        let items = out["items"].as_array().expect("items 必须是数组");
        let bad = items
            .iter()
            .find(|it| it["id"] == json!("b"))
            .expect("b 必须在 items 里");
        assert_eq!(bad["status"], json!("error"));
        assert_eq!(bad["http"], json!(404), "失败项要带归因状态码：{bad}");
        assert!(
            bad["reason"]
                .as_str()
                .is_some_and(|r| r.contains("源里查不到这首歌") && !r.starts_with('[')),
            "失败项要带原因文案：{bad}"
        );
        for ok in items.iter().filter(|it| it["status"] == json!("written")) {
            assert!(ok["http"].is_null(), "成功项不该带 http 码：{ok}");
        }
        for id in ["a", "c"] {
            let t = deps.db.track(id).expect("在");
            assert!(!t.cover_key.is_empty(), "{id} 应该补上了封面");
            assert!(t.has_cover);
        }
        assert!(
            deps.db.track("b").expect("在").cover_key.is_empty(),
            "失败的不许留 key"
        );
        // 两张图内容一样 ⇒ 内容哈希相同 ⇒ 只落一份文件、两条曲目共用同一个 key。
        let ka = deps.db.track("a").expect("在").cover_key;
        let kc = deps.db.track("c").expect("在").cover_key;
        assert_eq!(ka, kc, "同内容封面共用一个 key");
        assert_eq!(store.count(), 1, "内容寻址：同一张图只落一份");
        drop(srv);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 同一批重复跑：第二次全部跳过（幂等）。
    #[tokio::test]
    async fn second_run_is_idempotent() {
        let body = jpeg(12288);
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &body),
        ])
        .await;
        let url = format!("{}/c.jpg", srv.base());
        let (deps, dir) = seed("idem", vec![track("a", "晴天")]);
        let store = deps.cover_store();
        let f = FakeFetcher::new(url, Vec::new());
        let first = backfill_drive(&params(10, false), &deps, &store, &f).await;
        assert_eq!(first["written"], json!(1), "{first}");
        let second = backfill_drive(&params(10, false), &deps, &store, &f).await;
        assert_eq!(second["candidates"], json!(0), "第二遍没有待办：{second}");
        assert_eq!(f.calls(), 1, "第二遍不许再取图");
        assert_eq!(store.count(), 1);
        drop(srv);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `call("cover_backfill")` 必须真的落到实现上，而不是通用臂的「暂不支持」。
    ///
    /// 这条是回归测试：真机探针第一次跑出来的正是通用臂（`暂不支持的在线操作：
    /// cover_backfill`）——`fn cover_backfill` 与 `cover_backfill_run` 都在，唯独
    /// `call` 的分派表漏了这一臂，单测全绿也发现不了。
    #[tokio::test]
    async fn dispatch_arm_answers_cover_backfill() {
        let (be, dir, _db) = super::import_tests::backend("t31call", true).await;
        let v = be
            .call("cover_backfill", &json!({"limit": 5, "dryRun": true}))
            .await
            .expect("分派表要认得 cover_backfill");
        assert_eq!(v["ok"], json!(true), "{v}");
        assert_eq!(v["dryRun"], json!(true), "{v}");
        assert_eq!(v["scanned"], json!(0), "空库没有可扫的曲目：{v}");
        let _ = std::fs::remove_dir_all(dir);
    }

    // ---------------------------------------------------------------- t46 回归

    /// 记下每首被问到时用的 `source_hint`，用来证明「显式 source 真的传下去了」。
    struct HintFetcher {
        body: Vec<u8>,
        hints: std::sync::Mutex<Vec<String>>,
    }

    impl CoverFetcher for HintFetcher {
        fn fetch<'a>(
            &'a self,
            _t: &'a Track,
            hint: Option<&'a str>,
        ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
            self.hints
                .lock()
                .expect("锁")
                .push(hint.unwrap_or("<inherit>").to_string());
            let body = self.body.clone();
            Box::pin(async move { Ok(body) })
        }
    }

    /// 源顺序：显式值只信它自己；不显式时「曲目自带源」优先，再按封面专属顺序补齐。
    #[test]
    fn cover_source_order_is_decoupled_from_search_fallback() {
        let mut t = track("a", "晴天");
        // 显式：只试这一个，且大小写/空白都归一
        assert_eq!(
            RegistryFetcher::candidate_sources(&t, Some(" KuGou ")),
            vec!["kugou".to_string()]
        );
        // 不显式 + 本地曲目（无 online_source）：走封面专属顺序，不跟着 FALLBACK_ORDER 去 wy
        let inherit = RegistryFetcher::candidate_sources(&t, None);
        assert_eq!(inherit.first().map(String::as_str), Some(COVER_SOURCE_ORDER[0]));
        assert_eq!(inherit.len(), COVER_SOURCE_ORDER.len());
        // 不显式 + 曲目自带源：自带源排第一，且不重复
        t.online_source = "mg".to_string();
        let inherit = RegistryFetcher::candidate_sources(&t, None);
        assert_eq!(inherit.first().map(String::as_str), Some("mg"));
        assert_eq!(inherit.iter().filter(|k| k.as_str() == "mg").count(), 1);
        assert_eq!(
            inherit.len(),
            COVER_SOURCE_ORDER.len(),
            "`mg` 本来就在封面顺序里，自带源要合并而不是重复：{inherit:?}"
        );
    }

    /// 失败文案必须带「源名 + 原因」，而不是一句泛化话（t37 复跑正是被它挡住的）。
    #[test]
    fn summarize_attempts_names_each_source() {
        let s = summarize_source_attempts(&[
            ("kg".to_string(), "源站没有给出封面地址".to_string()),
            ("wy".to_string(), "未知音源".to_string()),
        ]);
        assert!(s.contains("试过 2 个源"), "{s}");
        assert!(s.contains("kg（源站没有给出封面地址）"), "{s}");
        assert!(s.contains("wy（未知音源）"), "{s}");
    }

    /// 显式 `source` 绕过 `online_source` 过滤：本地曲目（该字段为空）照样进待办，
    /// 并把「覆盖」语义写进响应体；同时 `source=hint` 真的传给了取图实现。
    #[tokio::test]
    async fn explicit_source_bypasses_filter_and_is_labelled() {
        let (deps, dir) = seed(
            "explicit",
            vec![track("a", "晴天"), track("b", "稻香")],
        );
        let store = deps.cover_store();
        for t in deps.db.tracks() {
            assert!(
                t.online_source.is_empty(),
                "夹具必须是「没有 online_source 的本地曲目」"
            );
        }
        let f = HintFetcher {
            body: jpeg(12288),
            hints: std::sync::Mutex::new(Vec::new()),
        };
        let mut p = params(10, false);
        p.source = Some("kugou".to_string());
        let out = backfill_drive(&p, &deps, &store, &f).await;
        assert_eq!(out["processed"], json!(2), "显式 source 不许把曲目过滤掉：{out}");
        assert_eq!(out["written"], json!(2), "{out}");
        assert_eq!(out["source"], json!("kugou(override)"), "{out}");
        assert_eq!(out["sourceMode"], json!("explicit"), "{out}");
        assert_eq!(out["sourceFilter"], json!("bypassed"), "{out}");
        assert_eq!(out["coverSources"], json!(COVER_SOURCE_ORDER), "{out}");
        let hints = f.hints.lock().expect("锁").clone();
        assert_eq!(hints.len(), 2);
        assert!(
            hints.iter().all(|h| h == "kugou"),
            "显式源必须一路传到取图实现：{hints:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `processed>0 && written==0` 要在顶层留一句可见的失败说明（颗粒度到源在 items 里）。
    #[tokio::test]
    async fn zero_written_batch_is_visible() {
        let (deps, dir) = seed("zero", vec![track("a", "晴天"), track("b", "稻香")]);
        let store = deps.cover_store();
        let f = FakeFetcher::new(
            "http://127.0.0.1:1/none.jpg".to_string(),
            vec!["a".to_string(), "b".to_string()],
        );
        let out = backfill_drive(&params(10, false), &deps, &store, &f).await;
        assert_eq!(out["processed"], json!(2), "{out}");
        assert_eq!(out["written"], json!(0), "{out}");
        assert_eq!(out["errors"], json!(2), "{out}");
        let note = out["note"].as_str().unwrap_or("");
        assert!(note.contains("一张封面都没补上"), "顶层要说明白：{out}");
        let reason = out["items"][0]["reason"].as_str().unwrap_or("");
        assert!(reason.contains("fake（"), "逐条要带源名与原因：{reason}");
        let _ = std::fs::remove_dir_all(dir);
    }

    // ------------------------------------------------ t60：共享封面库（同一实例）

    /// `AppState::boot` 用的那份 cfg（临时 data_dir + 弱口令管理员）。
    fn state_cfg(tag: &str) -> crate::config::Config {
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = temp_dir(&format!("state-{tag}"));
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        cfg
    }

    /// 用 boot 出来的真 `AppState` 装一个 `CoreBackend`：`ScrapeDeps` 拿的是**同一份**
    /// 封面句柄（`st.covers`），与 `/api/cover` 读索引用的是同一个 `Arc`。
    async fn state_backend(tag: &str) -> (crate::state::AppState, CoreBackend) {
        let st = crate::state::AppState::boot(state_cfg(tag))
            .await
            .expect("boot 应成功");
        let core = st.core_online.clone().expect("在线后端应就绪");
        let deps = ScrapeDeps::new(
            st.db.clone(),
            st.covers.clone(),
            st.cfg.lyrics_dir(),
        );
        let be = CoreBackend::new(core).with_deps(deps);
        (st, be)
    }

    /// t60 回归①：`cover_backfill` 写出的封面必须**立刻**出现在进程内共享库里。
    ///
    /// 改前 `cover_backfill_run` 自己 open 一份 `CoverStore`：文件写进磁盘，
    /// 索引只留在那个临时实例的内存里 → `AppState::covers().read(key)` 拿不到，
    /// `GET /api/cover/<新key>` 404，要等 `reload_covers()` 或重启（t35 那个 P0 的形状）。
    #[tokio::test]
    async fn backfill_write_is_visible_to_shared_store() {
        let (st, be) = state_backend("share").await;
        st.db.upsert_track(track("a", "晴天"));
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(12288)),
        ])
        .await;
        let url = format!("{}/c.jpg", srv.base());
        let f = FakeFetcher::new(url, Vec::new());
        let out = be
            .cover_backfill_using(&params(1, false), &f)
            .await
            .expect("回填应成功");
        assert_eq!(out["written"], json!(1), "{out}");
        let key = out["items"][0]["cover"]
            .as_str()
            .expect("回执里要有 cover key")
            .to_string();

        // 关键断言：共享实例（正是 `/api/cover` 用的那个）立刻能读到
        let bytes = st
            .covers()
            .read(&key)
            .expect("共享封面库里必须立刻能读到刚写的图");
        assert_eq!(bytes.len(), 12288, "读到的字节数应与写盘一致");
        assert!(
            st.covers().path(&key).expect("文件在盘").starts_with(st.covers_dir()),
            "文件应落在共享库目录里"
        );
        // core 侧拿到的也是同一实例（不是「碰巧扫到同一个目录」）
        assert!(
            Arc::ptr_eq(&st.covers(), &be.deps.as_ref().unwrap().cover_store()),
            "core 侧快照与 AppState 必须是同一个 CoverStore"
        );
        drop(srv);
        let _ = std::fs::remove_dir_all(st.cfg.data_dir.clone());
    }

    /// t60 回归②：`reload_covers_at()`（coversDir 热更新）之后，core 侧写入必须落到新目录。
    ///
    /// 这条同时钉死「不许在 `CoreBackend::new` 里缓存一份 `Arc<CoverStore>` 常驻」：
    /// 缓存住就会继续写旧目录，而 AppState 已经换成新实例。
    #[tokio::test]
    async fn reload_covers_switches_where_writes_land() {
        let (st, be) = state_backend("reload").await;
        st.db.upsert_track(track("a", "晴天"));
        // 第一次 1 条，热更新后「a（旧 key 已不在新索引里）+ b」各 1 条 ⇒ 多备几条，
        // MockServer 是「一连接一条响应」，备少了会让 b 落到 errors 里。
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(12288)),
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(13312)),
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(13312)),
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(13312)),
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(13312)),
        ])
        .await;
        let f = FakeFetcher::new(format!("{}/c.jpg", srv.base()), Vec::new());
        let first = be
            .cover_backfill_using(&params(1, false), &f)
            .await
            .expect("第一次回填");
        let k1 = first["items"][0]["cover"].as_str().unwrap().to_string();

        let other = st.covers_dir().join("hot");
        st.reload_covers_at(&other);
        assert_eq!(
            be.deps.as_ref().unwrap().cover_store().dir(),
            other.as_path(),
            "reload 之后 core 侧必须现取快照（拿到新实例）"
        );

        st.db.upsert_track(track("b", "稻香"));
        let second = be
            .cover_backfill_using(&params(10, false), &f)
            .await
            .expect("第二次回填");
        let item_b = second["items"]
            .as_array()
            .expect("items 数组")
            .iter()
            .find(|i| i["id"] == json!("b"))
            .expect("second 里应有 b");
        let k2 = item_b["cover"].as_str().expect("b 要有 cover key").to_string();
        assert!(
            st.covers().path(&k2).expect("新图在盘").starts_with(&other),
            "热更新后的写入必须落到新目录：{k2}"
        );
        assert!(
            st.covers().read(&k1).is_none(),
            "旧 key 不该出现在新目录的索引里"
        );
        drop(srv);
        let _ = std::fs::remove_dir_all(st.cfg.data_dir.clone());
    }

    /// t60 回归③：`scrape_cover`（刮削写封面）落盘后同样立刻对共享库可见。
    #[tokio::test]
    async fn scrape_cover_write_is_visible_to_shared_store() {
        let (st, be) = state_backend("scrape").await;
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("image/jpeg", &jpeg(12288)),
        ])
        .await;
        let url = format!("{}/c.jpg", srv.base());
        let deps = be.deps.as_ref().expect("deps 已注入").clone();
        let key = be
            .scrape_cover(
                &url,
                &deps,
                std::time::Instant::now() + Duration::from_secs(20),
            )
            .await
            .expect("抓封面应成功");
        let bytes = st
            .covers()
            .read(&key)
            .expect("共享封面库里必须立刻能读到刮削写下的图");
        assert_eq!(bytes.len(), 12288);
        drop(srv);
        let _ = std::fs::remove_dir_all(st.cfg.data_dir.clone());
    }
