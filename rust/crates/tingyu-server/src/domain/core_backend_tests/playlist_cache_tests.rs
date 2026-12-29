    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type TestCache = std::sync::Mutex<tingyu_sources::cache::LruTtl<PlaylistBody>>;

    fn cache(ttl_ms: u64) -> TestCache {
        std::sync::Mutex::new(tingyu_sources::cache::LruTtl::new(
            PLAYLIST_CACHE_CAP,
            Some(Duration::from_millis(ttl_ms)),
        ))
    }

    fn body(name: &str, n: usize) -> PlaylistBody {
        let tracks: Vec<Value> = (0..n)
            .map(|i| json!({ "id": i.to_string(), "name": format!("歌{i}") }))
            .collect();
        PlaylistBody {
            name: name.to_string(),
            cover: "https://cover/x.jpg".to_string(),
            tracks,
            ..Default::default()
        }
    }

    async fn call<R>(
        cache: &TestCache,
        key: &str,
        fresh: bool,
        calls: &AtomicUsize,
        make: R,
    ) -> Result<PlaylistBody, String>
    where
        R: Fn() -> Result<PlaylistBody, String>,
    {
        cached_playlist(cache, key, fresh, || async {
            calls.fetch_add(1, Ordering::SeqCst);
            make()
        })
        .await
    }

    #[tokio::test]
    async fn two_consecutive_calls_hit_upstream_once() {
        let c = cache(60_000);
        let calls = AtomicUsize::new(0);
        let first = call(&c, "wy:3778678", false, &calls, || Ok(body("飙升榜", 2)))
            .await
            .expect("首次应成功");
        let second = call(&c, "wy:3778678", false, &calls, || Ok(body("别打上游", 1)))
            .await
            .expect("二次应命中缓存");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "第二次必须走缓存，不再打上游");
        assert_eq!(first, second, "两次返回同一份缓存内容");
        assert_eq!(second.name, "飙升榜");
        assert_eq!(second.tracks.len(), 2);
    }

    #[tokio::test]
    async fn fresh_bypasses_read_but_refills_cache() {
        let c = cache(60_000);
        let calls = AtomicUsize::new(0);
        let old = call(&c, "wy:3778678", false, &calls, || Ok(body("旧版", 1)))
            .await
            .unwrap();
        assert_eq!(old.name, "旧版");
        let new = call(&c, "wy:3778678", true, &calls, || Ok(body("新版", 3)))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "fresh=true 必须回源");
        assert_eq!(new.name, "新版");
        let after = call(&c, "wy:3778678", false, &calls, || Ok(body("不该出现", 1)))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "fresh 回源结果应已回填缓存");
        assert_eq!(after.name, "新版");
        assert_eq!(after.tracks.len(), 3);
    }

    #[tokio::test]
    async fn expired_entry_is_refetched() {
        let c = cache(25);
        let calls = AtomicUsize::new(0);
        let a = call(&c, "wy:1", false, &calls, || Ok(body("第一版", 1)))
            .await
            .unwrap();
        assert_eq!(a.name, "第一版");
        tokio::time::sleep(Duration::from_millis(45)).await;
        let b = call(&c, "wy:1", false, &calls, || Ok(body("第二版", 2)))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "TTL 过期后必须重取上游");
        assert_eq!(b.name, "第二版");
    }

    #[tokio::test]
    async fn failed_result_is_not_cached() {
        let c = cache(60_000);
        let calls = AtomicUsize::new(0);
        let e = call(&c, "wy:404", false, &calls, || Err("上游限流".to_string()))
            .await
            .expect_err("首次返回错误");
        assert_eq!(e, "上游限流");
        assert_eq!(c.lock().unwrap().len(), 0, "失败结果不得入缓存");
        let ok = call(&c, "wy:404", false, &calls, || Ok(body("恢复", 1)))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "失败后下一次必须重试上游");
        assert_eq!(ok.name, "恢复");
        assert_eq!(c.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn empty_tracks_result_is_not_cached() {
        let c = cache(60_000);
        let calls = AtomicUsize::new(0);
        let empty = call(&c, "qq:26", false, &calls, || Ok(body("空榜单", 0)))
            .await
            .unwrap();
        assert_eq!(empty.tracks.len(), 0);
        assert_eq!(c.lock().unwrap().len(), 0, "曲目为空的结果不得入缓存");
        let full = call(&c, "qq:26", false, &calls, || Ok(body("有歌了", 2)))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2, "空结果后下一次必须回源");
        assert_eq!(full.tracks.len(), 2);
        assert_eq!(c.lock().unwrap().len(), 1);
    }

    #[test]
    fn wants_fresh_parses_query_and_body_flags() {
        assert!(!wants_fresh(&json!({})));
        assert!(!wants_fresh(&json!({ "fresh": "" })));
        assert!(!wants_fresh(&json!({ "fresh": "0" })));
        assert!(!wants_fresh(&json!({ "fresh": false })));
        assert!(!wants_fresh(&json!({ "force": "false" })));
        assert!(wants_fresh(&json!({ "fresh": "1" })));
        assert!(wants_fresh(&json!({ "fresh": "true" })));
        assert!(wants_fresh(&json!({ "fresh": "TRUE" })));
        assert!(wants_fresh(&json!({ "fresh": true })));
        assert!(wants_fresh(&json!({ "force": "yes" })));
        assert!(wants_fresh(&json!({ "force": "on" })));
        assert!(wants_fresh(&json!({ "force": 1 })));
        assert!(wants_fresh(&json!({ "fresh": "1", "force": "0" })));
    }
