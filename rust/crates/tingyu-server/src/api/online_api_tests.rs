    use super::*;

    /// 归属注入：前端传的 `owner`/`user` 一律被服务端解出的身份覆盖。
    #[test]
    fn inject_identity_overrides_client_owner() {
        let mut req = json!({ "owner": "victim", "user": "victim", "admin": false, "name": "歌单" });
        let ctx = crate::auth::Ctx {
            user: "alice".to_string(),
            token: "tk".to_string(),
            admin: false,
            perms: Vec::new(),
        };
        inject_identity(&mut req, &ctx);
        assert_eq!(req["owner"], "alice", "前端塞的 owner 必须被覆盖");
        assert_eq!(req["user"], "alice");
        assert_eq!(req["name"], "歌单", "其它字段不能被动");
    }

    // ── 流式搜索 / 试听代理 ─────────────────────────────────────────────

    use tingyu_core::online::mock;

    fn item(source: &str, id: &str) -> tingyu_sources::Item {
        tingyu_sources::Item {
            source: source.to_string(),
            id: id.to_string(),
            name: "歌".to_string(),
            ..Default::default()
        }
    }

    fn lines_of(chunk: &[u8]) -> Value {
        serde_json::from_slice(chunk).expect("每块应当是一行合法 JSON")
    }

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

    #[test]
    fn page_window_defaults_and_clamps_page() {
        let q = HashMap::new();
        assert_eq!(page_window(&q), (1, 30));

        let mut q = HashMap::new();
        q.insert("page".to_string(), "3".to_string());
        q.insert("limit".to_string(), "50".to_string());
        let (page, limit) = page_window(&q);
        assert_eq!((page, limit), (3, 50));
        assert_eq!((page - 1) * limit, 100);

        // page=0 / 负数 / 非法值一律回落到第 1 页；limit 越界被夹到 1..=200。
        for bad in ["0", "-3", "abc", ""] {
            let mut q = HashMap::new();
            q.insert("page".to_string(), bad.to_string());
            q.insert("limit".to_string(), "500".to_string());
            assert_eq!(page_window(&q), (1, 200), "page={bad:?}");
        }
        let mut q = HashMap::new();
        q.insert("limit".to_string(), "0".to_string());
        assert_eq!(page_window(&q), (1, 1));
    }

    #[test]
    fn shape_search_exposes_page_limit_offset_and_has_more() {
        let full = shape_search(
            json!({"items": [{"id": "1"}, {"id": "2"}], "errors": []}),
            2,
            2,
        );
        assert_eq!(full["page"], 2);
        assert_eq!(full["limit"], 2);
        assert_eq!(full["offset"], 2);
        assert_eq!(full["has_more"], true, "满页应提示可能还有下一页");
        assert_eq!(full["total"], 2);
        assert_eq!(full["partial"], false);
        assert_eq!(full["items"][0]["duration"], 0);
        assert_eq!(full["items"][0]["cover"], "");

        let last = shape_search(
            json!({"items": [{"id": "3"}], "errors": [{"source": "wy", "error": "x"}]}),
            3,
            2,
        );
        assert_eq!(last["page"], 3);
        assert_eq!(last["offset"], 4);
        assert_eq!(last["has_more"], false, "不满页说明已到末页");
        assert_eq!(last["partial"], true);
        assert_eq!(last["total"], 1);
    }

    #[test]
    fn search_event_lines_match_go_shape() {
        use sources_search::SearchEvent as Ev;

        let line = search_event_line(&Ev::Source {
            source: "kw".into(),
            items: vec![item("kw", "1"), item("kw", "2")],
            elapsed_ms: 42,
        })
        .expect("source 事件要出行");
        assert_eq!(*line.last().unwrap(), b'\n', "NDJSON 每行必须以换行结尾");
        let v = lines_of(&line);
        assert_eq!(v["type"], "source");
        assert_eq!(v["source"], "kw");
        assert_eq!(v["count"], 2);
        assert_eq!(v["ms"], 42);
        assert_eq!(v["items"].as_array().unwrap().len(), 2);

        // Go 的流里没有 meta 行：它只能当进度提示，直接吞掉。
        assert!(search_event_line(&Ev::Meta {
            keyword: "x".into(),
            sources: vec!["kw".into()],
            limit: 30,
        })
        .is_none());

        let err = lines_of(
            &search_event_line(&Ev::Error {
                source: "wy".into(),
                error: "超时".into(),
                kind: "timeout".into(),
            })
            .expect("error 事件要出行"),
        );
        assert_eq!(err["type"], "error");
        assert_eq!(err["kind"], "timeout");

        let done = lines_of(
            &search_event_line(&Ev::Done {
                total: 3,
                elapsed_ms: 1200,
                cancelled: false,
            })
            .expect("done 事件要出行"),
        );
        assert_eq!(done["type"], "done");
        assert_eq!(done["total"], 3);
        assert_eq!(done["ms"], 1200);
    }

    #[tokio::test]
    async fn ndjson_stream_flushes_each_event_as_it_arrives() {
        use sources_search::SearchEvent as Ev;
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        let mut stream = Box::pin(ndjson_stream(rx));

        tx.send(Ev::Source {
            source: "kw".into(),
            items: vec![item("kw", "1")],
            elapsed_ms: 10,
        })
        .await
        .unwrap();

        // 关键：tx 还开着，第一行就必须已经取得到（不是收齐再吐）。
        let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("事件到达后应当立刻产出字节块")
            .expect("流不该提前结束")
            .expect("不该有 IO 错误");
        assert_eq!(lines_of(&first)["type"], "source");

        tx.send(Ev::Done {
            total: 1,
            elapsed_ms: 11,
            cancelled: false,
        })
        .await
        .unwrap();
        let second = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(lines_of(&second)["type"], "done");

        drop(tx);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .is_none(),
            "发送端关闭后流应当结束"
        );
    }

    #[tokio::test]
    async fn ndjson_stream_keeps_going_after_source_error() {
        use sources_search::SearchEvent as Ev;
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        tx.send(Ev::Error {
            source: "wy".into(),
            error: "502".into(),
            kind: "network".into(),
        })
        .await
        .unwrap();
        tx.send(Ev::Source {
            source: "kw".into(),
            items: vec![item("kw", "9")],
            elapsed_ms: 30,
        })
        .await
        .unwrap();
        tx.send(Ev::Done {
            total: 1,
            elapsed_ms: 31,
            cancelled: false,
        })
        .await
        .unwrap();
        drop(tx);

        let collected: Vec<Vec<u8>> = ndjson_stream(rx)
            .map(|r| r.unwrap().to_vec())
            .collect()
            .await;
        let types: Vec<String> = collected
            .iter()
            .map(|l| lines_of(l)["type"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(types, vec!["error", "source", "done"]);
    }

    #[test]
    fn range_start_parses_only_open_ended_numeric_offsets() {
        assert_eq!(range_start("bytes=400-"), Some(400));
        assert_eq!(range_start("bytes=0-1023"), Some(0));
        assert_eq!(range_start(" bytes=100-499 "), Some(100));
        // 尾段 / 多区间 / 垃圾一律交给上游自己解释。
        assert_eq!(range_start("bytes=-500"), None);
        assert_eq!(range_start("bytes=0-10,20-30"), None);
        assert_eq!(range_start("items=0-10"), None);
        assert_eq!(range_start("bytes=abc-"), None);
    }

    #[test]
    fn range_end_parses_only_bounded_numeric_ends() {
        assert_eq!(range_end("bytes=400-499"), Some(499));
        assert_eq!(range_end(" bytes=100-499 "), Some(499));
        assert_eq!(range_end("bytes=0-1023"), Some(1023));
        // 开到 EOF / 尾段 / 多区间 / 垃圾：都不给尾偏移，走「切到 EOF」。
        assert_eq!(range_end("bytes=400-"), None);
        assert_eq!(range_end("bytes=-500"), None);
        assert_eq!(range_end("bytes=0-10,20-30"), None);
        assert_eq!(range_end("items=0-10"), None);
        assert_eq!(range_end("bytes=0-abc"), None);
    }

    #[test]
    fn direct_url_guard_blocks_internal_targets() {
        // 空配置 = Go `onlineDirectAllowed` 的默认口径：只有内置源站域名，内网默认拒。
        let policy = tingyu_core::online::link::DirectPolicy::default();
        for bad in [
            "http://localhost/a.mp3",
            "http://127.0.0.1/a.mp3",
            "http://10.1.2.3/a.mp3",
            "http://192.168.0.9/a.mp3",
            "http://172.20.3.4/a.mp3",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]/a.mp3",
            "ftp://example.com/a.mp3",
            "file:///etc/passwd",
            // 白名单是允许列表：非内置、未配置的公网域名同样拒（与 Go 一致）
            "http://example.com/a.mp3",
            "http://172.32.0.1/a.mp3",
        ] {
            assert!(
                guard_direct_url(bad, &policy).is_err(),
                "{bad} 应当被协议/内网白名单拦下"
            );
        }
        assert!(guard_direct_url("https://m801.music.126.net/x.mp3?a=1", &policy).is_ok());
    }

    /// 配了自建 NAS 才能转发它（Go `SY_ONLINE_DIRECT_HOSTS` 等价能力）。
    #[test]
    fn direct_url_guard_honours_configured_nas_host() {
        let policy = tingyu_core::online::link::DirectPolicy::resolve(false, &["192.168.1.5"]);
        assert!(
            guard_direct_url("http://192.168.1.5:5005/music/a.mp3", &policy).is_ok(),
            "白名单里的主机必须放行"
        );
        let err = guard_direct_url("http://192.168.1.9/x.mp3", &policy).unwrap_err();
        let msg = format!("{err:?}");
        assert!(msg.contains("不在直链白名单"), "{msg}");
        assert!(msg.contains("onlineDirectHosts"), "错误里要给出配置入口：{msg}");
    }

    #[tokio::test]
    async fn preview_passes_through_upstream_range() {
        let body: Vec<u8> = (0..400u32).map(|i| (i % 251) as u8).collect();
        let resp = raw_response(
            "206 Partial Content",
            &[
                ("Content-Type", "audio/mpeg"),
                ("Content-Range", "bytes 100-499/500"),
            ],
            &body,
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=100-499"),
            false,
        )
        .await
        .expect("上游 206 应当原样透传");
        assert_eq!(out.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 100-499/500"),
            "上游自己给了 Content-Range 就不要改写"
        );
        assert_eq!(
            out.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("audio/mpeg")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 400);
        assert_eq!(&got[..4], &body[..4]);
    }

    #[tokio::test]
    async fn preview_slices_when_upstream_ignores_range() {
        let body: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let resp = raw_response(
            "200 OK",
            &[("Content-Type", "audio/mpeg"), ("Accept-Ranges", "none")],
            &body,
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=400-"),
            false,
        )
        .await
        .expect("上游不认 Range 时要本地切");
        assert_eq!(out.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 400-999/1000")
        );
        assert_eq!(
            out.headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("600")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 600);
        assert_eq!(&got[..], &body[400..]);
    }

    /// 上游不认 Range、而请求带**尾偏移**时，要精确切到 `b`，别把余下的几 MB 全吐出去。
    #[tokio::test]
    async fn preview_slices_exact_tail_when_upstream_ignores_range() {
        let body: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let resp = raw_response(
            "200 OK",
            &[("Content-Type", "audio/mpeg"), ("Accept-Ranges", "none")],
            &body,
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=400-499"),
            false,
        )
        .await
        .expect("上游不认 Range 时要本地精确切");
        assert_eq!(out.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 400-499/1000")
        );
        assert_eq!(
            out.headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("100")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 100);
        assert_eq!(&got[..], &body[400..500]);
    }

    /// `bytes=0-N` 也要本地切（起点是 0 不等于「没有 Range」）。
    #[tokio::test]
    async fn preview_slices_from_zero_when_upstream_ignores_range() {
        let body: Vec<u8> = (0..2000u32).map(|i| (i % 251) as u8).collect();
        let resp = raw_response(
            "200 OK",
            &[("Content-Type", "audio/mpeg"), ("Accept-Ranges", "none")],
            &body,
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=0-1023"),
            false,
        )
        .await
        .expect("bytes=0-N 也要切");
        assert_eq!(out.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 0-1023/2000")
        );
        assert_eq!(
            out.headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("1024")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 1024);
        assert_eq!(&got[..], &body[..1024]);
    }

    /// 尾偏移越过 EOF 时按总长截断（RFC 9110 §14.1.2），不报错也不多吐。
    #[tokio::test]
    async fn preview_clamps_tail_past_eof_when_upstream_ignores_range() {
        let body: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let resp = raw_response(
            "200 OK",
            &[("Content-Type", "audio/mpeg"), ("Accept-Ranges", "none")],
            &body,
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=900-999999"),
            false,
        )
        .await
        .expect("尾偏移越界要截断");
        assert_eq!(out.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 900-999/1000")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 100);
        assert_eq!(&got[..], &body[900..]);
    }

    #[tokio::test]
    async fn preview_range_past_eof_is_416() {
        let body: Vec<u8> = vec![7u8; 100];
        let resp = raw_response("200 OK", &[("Content-Type", "audio/mpeg")], &body);
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=500-"),
            false,
        )
        .await
        .expect("越界不是错误，是 416");
        assert_eq!(out.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes */100")
        );
    }

    /// 回归（verify 真机抓到）：上游 416 必须**原码透传**，并带上
    /// `Content-Range: bytes */<总长>`；曾经这里把 4xx 一律折成 502，
    /// 而当时的单测只打「本机切片」那条路径（`preview_range_past_eof_is_416`），
    /// 所以代理层这条一直没人测到。
    #[tokio::test]
    async fn preview_passes_upstream_416_through() {
        let resp = raw_response(
            "416 Range Not Satisfiable",
            &[("Content-Range", "bytes */4332717")],
            b"",
        );
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let fault = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            Some("bytes=4432717-"),
            false,
        )
        .await
        .expect_err("上游 416 不应被当成成功");
        assert_eq!(fault.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        let out = fault
            .into_result("http://up/x.mp3")
            .expect("4xx 应透传成响应而不是 502");
        assert_eq!(out.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes */4332717")
        );
    }

    /// 上游限流 429 同样原码透传（只有 5xx/连接失败才是 502）。
    #[tokio::test]
    async fn preview_passes_upstream_429_through() {
        let resp = raw_response("429 Too Many Requests", &[("Retry-After", "3")], b"");
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let fault = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            None,
            false,
        )
        .await
        .expect_err("上游 429 不应被当成成功");
        assert_eq!(fault.status(), StatusCode::TOO_MANY_REQUESTS);
        let out = fault.into_result("http://up/x.mp3").expect("4xx 应透传");
        assert_eq!(out.status(), StatusCode::TOO_MANY_REQUESTS);
        // 限流响应丢了 `Retry-After`，客户端只会立刻重试，越撞越封。
        assert_eq!(
            out.headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("3")
        );
    }

    /// 封面/抓图的上游故障串（`"[404] …"`）要还原成真码：bridge 在 core 侧统一
    /// 用这个前缀格式（`error_status` / `strip_status_prefix`），两边必须一致。
    #[test]
    fn map_err_restores_upstream_status_prefix() {
        let status = |m: &str| map_err(m.to_string()).status;
        assert_eq!(status("[404] 源站没有这张图（HTTP 404）"), StatusCode::NOT_FOUND);
        assert_eq!(status("[403] 防盗链，上游 403"), StatusCode::FORBIDDEN);
        assert_eq!(status("[502] 源站返回 500"), StatusCode::BAD_GATEWAY);
        assert_eq!(status("[504] 连接失败"), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(status("[503] 在线音源后端未配置"), StatusCode::SERVICE_UNAVAILABLE);
        // 非前缀串维持旧语义：参数错 400。
        assert_eq!(status("缺少 source 或 id"), StatusCode::BAD_REQUEST);
        // 前缀里不是数字（别人家的日志串）也不能把 400 兜底弄丢。
        assert_eq!(status("[abc] 怪串"), StatusCode::BAD_REQUEST);
    }

    /// 取词错误映射：预算用尽给 504 + 可操作文案；没歌词 / 源不支持给 404
    /// 「该版本没有歌词」；其它错误保留原状态码。
    #[test]
    fn lyric_err_maps_timeout_and_empty_lyric() {
        use tingyu_core::online::OnlineError;
        let e = lyric_err(OnlineError::budget("lyric:wy: 总预算已用完"));
        assert_eq!(e.status, StatusCode::GATEWAY_TIMEOUT);
        assert!(e.message.contains("超时"), "{}", e.message);

        let e = lyric_err(OnlineError::not_found("该版本没有歌词"));
        assert_eq!(e.status, StatusCode::NOT_FOUND);
        assert!(e.message.contains("没有歌词"), "{}", e.message);

        let e = lyric_err(OnlineError::unsupported("kuwo: no lyric api"));
        assert_eq!(e.status, StatusCode::NOT_FOUND);
        assert!(e.message.contains("没有歌词"), "{}", e.message);

        let e = lyric_err(OnlineError::network("连接失败"));
        assert_eq!(e.status, StatusCode::BAD_REQUEST);
    }

    /// 5xx 仍按网关故障处理（语义不变，别把 502 也改成透传）。
    #[tokio::test]
    async fn preview_upstream_5xx_is_bad_gateway() {
        let resp = raw_response("500 Internal Server Error", &[], b"");
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let fault = preview_proxy(
            &client,
            &format!("{}/a.mp3", server.base()),
            &[],
            None,
            false,
        )
        .await
        .expect_err("上游 500 不应被当成成功");
        let err = fault
            .into_result("http://up/x.mp3")
            .expect_err("5xx 应折成 502");
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn preview_follows_redirect_to_audio() {
        let body: Vec<u8> = (0..256u32).map(|i| i as u8).collect();
        let first = mock::redirect("/audio.mp3");
        let second = raw_response("200 OK", &[("Content-Type", "audio/mpeg")], &body);
        let server = mock::MockServer::start(vec![first, second]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(&client, &format!("{}/s.mp3", server.base()), &[], None, false)
            .await
            .expect("源站 302 到 CDN 要跟随");
        assert_eq!(out.status(), StatusCode::OK);
        assert_eq!(
            out.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("audio/mpeg")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert_eq!(got.len(), 256);
        assert_eq!(server.request_count(), 2, "应当打两次：原始 + 跟随后的地址");
    }

    #[tokio::test]
    async fn preview_head_returns_headers_without_body() {
        let body: Vec<u8> = vec![1u8; 4096];
        let resp = raw_response("200 OK", &[("Content-Type", "audio/mpeg")], &body);
        let server = mock::MockServer::start(vec![resp]).await;
        let client = reqwest::Client::new();
        let out = preview_proxy(&client, &format!("{}/a.mp3", server.base()), &[], None, true)
            .await
            .expect("HEAD 只要头");
        assert_eq!(
            out.headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("4096")
        );
        let got = axum::body::to_bytes(out.into_body(), 1 << 20).await.unwrap();
        assert!(got.is_empty(), "HEAD 不返回响应体");
    }

    // ── 故障语义：超时 504 / 连不上 502 / 上游 5xx 502（t69）─────────────

    /// 超时相关的用例不能等 30 秒：用短 `read_timeout` 的客户端打同一个
    /// `preview_proxy`，走的是完全相同的分支（reqwest 的 `is_timeout()`）。
    fn quick_client() -> reqwest::Client {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(800))
            .read_timeout(Duration::from_millis(300))
            .build()
            .expect("测试客户端应当构造成功")
    }

    /// 「连上就不说话」的上游：accept 之后只读请求头，永不写一个字节。
    /// 这正是 verify 在 t66 里用 `/silent` 造出来的半开连接。
    async fn spawn_half_open() -> String {
        use tokio::io::AsyncReadExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("测试端口应当可绑");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    // 读到请求就沉默，把超时判定完全交给客户端设置。
                    tokio::time::sleep(Duration::from_secs(30)).await;
                });
            }
        });
        format!("http://{addr}/silent")
    }

    #[tokio::test]
    async fn half_open_upstream_is_504_with_timeout_wording() {
        let url = spawn_half_open().await;
        let fault = preview_proxy(&quick_client(), &url, &[], None, false)
            .await
            .expect_err("半开连接必须报错，不能一直挂着");
        assert_eq!(
            fault.status(),
            StatusCode::GATEWAY_TIMEOUT,
            "「源站不理我们」必须是 504；折成 502 会让人去查本机网络"
        );
        let msg = fault.message(&url);
        assert!(
            msg.starts_with("源站响应超时（"),
            "504 的文案要能一眼认出是超时，实际：{msg}"
        );
        assert!(
            !msg.starts_with("源站不可达"),
            "超时不能套用「不可达」文案：{msg}"
        );
        let err = fault.into_result(&url).expect_err("504 走 ApiError 分支");
        assert_eq!(err.status, StatusCode::GATEWAY_TIMEOUT, "落到响应上也必须还是 504");
        assert!(err.message.starts_with("源站响应超时（"));
    }

    #[tokio::test]
    async fn upstream_500_is_502_with_upstream_wording() {
        let resp = raw_response("500 Internal Server Error", &[], b"boom");
        let server = mock::MockServer::start(vec![resp]).await;
        let url = format!("{}/x.mp3", server.base());
        let fault = preview_proxy(&quick_client(), &url, &[], None, false)
            .await
            .expect_err("上游 5xx 必须报错");
        assert_eq!(
            fault.status(),
            StatusCode::BAD_GATEWAY,
            "上游自己坏了才是 502"
        );
        let msg = fault.message(&url);
        assert!(
            msg.starts_with("源站返回 500"),
            "502 的文案要指明上游状态，实际：{msg}"
        );
        let err = fault.into_result(&url).expect_err("5xx 折 502");
        assert_eq!(err.status, StatusCode::BAD_GATEWAY);
    }

    /// 建连阶段就失败（DNS 解析不到）→ 502「源站不可达」。
    /// 用 `.invalid` 顶级域：RFC 2606 保证它永远解析不到，离线也成立。
    #[tokio::test]
    async fn dns_failure_is_502_with_unreachable_wording() {
        let url = "http://does-not-exist.invalid/x.mp3";
        let fault = preview_proxy(&quick_client(), url, &[], None, false)
            .await
            .expect_err("DNS 必须失败");
        assert_eq!(fault.status(), StatusCode::BAD_GATEWAY);
        let msg = fault.message(url);
        assert!(
            msg.starts_with("源站不可达："),
            "连不上的文案要与超时区分，实际：{msg}"
        );
        assert!(
            !msg.starts_with("源站响应超时"),
            "连不上不能被说成超时：{msg}"
        );
    }

    /// loopback 死端口：Linux 立即回 RST，reqwest 归类为建连失败，应报 502 不可达。
    #[tokio::test]
    async fn dead_loopback_port_is_502_on_linux() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("测试端口应当可绑");
        let addr = listener.local_addr().expect("addr");
        drop(listener);
        let url = format!("http://{addr}/x.mp3");
        let fault = preview_proxy(&quick_client(), &url, &[], None, false)
            .await
            .expect_err("死端口必须报错");
        assert_eq!(
            fault.status(),
            StatusCode::BAD_GATEWAY,
            "Linux 回 RST ⇒ reqwest 报建连失败，应回 502 源站不可达"
        );
        let msg = fault.message(&url);
        assert!(msg.starts_with("源站不可达："), "实际：{msg}");
    }

    /// 响应头已发出时**状态码不能再改**：流式代理只能中断连接让客户端看截断。
    #[test]
    fn headers_sent_fault_never_rewrites_status() {
        let fault = PreviewFault::HeadersSent {
            status: StatusCode::PARTIAL_CONTENT,
            sent: 4096,
            reason: "connection reset by peer".into(),
        };
        assert_eq!(
            fault.status(),
            StatusCode::PARTIAL_CONTENT,
            "头已发出后状态码必须保持原值，不能变成 504"
        );
        assert!(
            fault.message("http://up/x.mp3").contains("响应头已发出"),
            "文案要说清「已经发出去了、改不了」"
        );
        let err = fault.into_result("http://up/x.mp3").expect_err("只能以错误结束流");
        assert_eq!(
            err.status,
            StatusCode::BAD_GATEWAY,
            "误用兜底也不能假装成 504（客户端拿到 504 会以为还能重试整套）"
        );
    }

    #[test]
    fn clip_url_keeps_logs_readable() {
        // 临时探针：看清 Windows 上「连接被拒」究竟落在哪个分类上。
        // 探完就删（见 t69 记录）。
        let short = "http://up/x.mp3";
        assert_eq!(clip_url(short), short, "短 URL 原样返回");
        let long = format!("http://up/x.mp3?sign={}", "a".repeat(400));
        let got = clip_url(&long);
        assert!(got.ends_with('…'), "超长要截断并加省略号");
        assert_eq!(got.chars().count(), 121, "120 字符 + 省略号");
    }

    /// 源返回的翻译要原样透传到 `/api/online/lyric` 的 `trans` 字段，
    /// 同时保留 `lyric`/`source`/`has_lyric` 兼容字段。
    #[tokio::test]
    async fn online_lyric_returns_trans_from_source() {
        use tingyu_sources::{
            BoxFut, Ctx, LyricText, Registry, ResolveRequest, Result as SrcResult, Song, Source,
            SourceError,
        };

        struct FakeTransSource;
        impl Source for FakeTransSource {
            fn key(&self) -> &'static str {
                tingyu_sources::KEY_WY
            }
            fn label(&self) -> &'static str {
                "假翻译源"
            }
            fn search<'a>(
                &'a self,
                _ctx: &'a Ctx,
                _keyword: &'a str,
                _limit: usize,
            ) -> BoxFut<'a, SrcResult<Vec<Song>>> {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn resolve<'a>(
                &'a self,
                _ctx: &'a Ctx,
                _req: ResolveRequest<'a>,
            ) -> BoxFut<'a, SrcResult<Song>> {
                Box::pin(async { Err(SourceError::unsupported("fake resolve")) })
            }
            fn lyric_full<'a>(
                &'a self,
                _ctx: &'a Ctx,
                _name: &'a str,
                _singer: &'a str,
            ) -> BoxFut<'a, SrcResult<LyricText>> {
                Box::pin(async {
                    Ok(LyricText {
                        lyric: "[00:01.00]안녕하세요".to_string(),
                        trans: "[00:01.00]你好".to_string(),
                    })
                })
            }
            fn lyric_by_id_full<'a>(
                &'a self,
                _ctx: &'a Ctx,
                _id: &'a str,
            ) -> BoxFut<'a, SrcResult<LyricText>> {
                Box::pin(async {
                    Ok(LyricText {
                        lyric: "[00:01.00]안녕하세요".to_string(),
                        trans: "[00:01.00]你好".to_string(),
                    })
                })
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "tingyu-online-lyric-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时数据目录");
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.clone();
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        let mut st = crate::state::AppState::boot(cfg).await.expect("boot 应成功");
        let mut core = tingyu_core::online::Online::new(
            tingyu_core::online::OnlineConfig::default().with_data_dir(dir.join("online-test")),
        )
        .await
        .expect("在线体系初始化应成功");
        let ctx = core.ctx.clone();
        let src: std::sync::Arc<dyn Source> = std::sync::Arc::new(FakeTransSource);
        core.resolver = std::sync::Arc::new(tingyu_core::online::Resolver::new(
            ctx,
            std::sync::Arc::new(Registry::with_sources(vec![src])),
        ));
        st.core_online = Some(std::sync::Arc::new(core));
        st.put_token("tk-lyric-trans", "admin", 0);
        let st = std::sync::Arc::new(st);

        let mut q = HashMap::new();
        q.insert("source".to_string(), "wy".to_string());
        q.insert("name".to_string(), "测试".to_string());
        q.insert("id".to_string(), "42".to_string());
        q.insert("token".to_string(), "tk-lyric-trans".to_string());
        let resp = lyric(State(st.clone()), HeaderMap::new(), Method::GET, Query(q))
            .await
            .expect("取词应成功");
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("读响应体");
        let v: Value = serde_json::from_slice(&bytes).expect("响应应为 JSON");
        assert_eq!(v["data"]["lyric"], "[00:01.00]안녕하세요", "{v}");
        assert_eq!(v["data"]["trans"], "[00:01.00]你好", "{v}");
        assert_eq!(v["data"]["source"], "wy", "{v}");
        assert_eq!(v["data"]["has_lyric"], true, "{v}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lyric_body_keeps_legacy_fields_with_trans() {
        let v = lyric_body("[00:01.00]원문", "[00:01.00]译文", "wy");
        assert_eq!(v["lyric"], "[00:01.00]원문");
        assert_eq!(v["trans"], "[00:01.00]译文");
        assert_eq!(v["source"], "wy");
        assert_eq!(v["has_lyric"], true);
        let empty = lyric_body("", "", "wy");
        assert_eq!(empty["trans"], "");
        assert_eq!(empty["has_lyric"], false);
    }

    // ── 下载后本地优先：/api/online/local 与 /api/online/preview ─────────

    /// 起一份真 AppState：曲库里有一条本地 track，`online_refs` 记下
    /// `(kugou, hash-1) → 该文件`（下载任务终态做的就是这个），返回 `(st, path, 数据目录)`。
    /// 不配任何在线源：走回在线取链就会失败。
    async fn boot_with_downloaded(
        tag: &str,
        bytes: &[u8],
    ) -> (std::sync::Arc<crate::AppState>, String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-online-local-{tag}-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let dl = dir.join("dl");
        std::fs::create_dir_all(&dl).expect("建临时下载目录");
        let file = dl.join("晴天.flac");
        std::fs::write(&file, bytes).expect("写本地音频文件");
        let path = file.to_string_lossy().to_string();

        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.clone();
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        let st = crate::state::AppState::boot(cfg).await.expect("boot 应成功");
        let track = tingyu_core::Track {
            id: "local-dl-1".to_string(),
            path: path.clone(),
            title: "晴天".to_string(),
            artist: "周杰伦".to_string(),
            album: "叶惠美".to_string(),
            duration: 269,
            format: "flac".to_string(),
            bitrate: 320000,
            sample_rate: 44100,
            channels: 2,
            bits_per_sample: 16,
            size: bytes.len() as i64,
            ..Default::default()
        };
        st.db.upsert_track(track);
        assert!(st.db.set_online_ref("kugou", "hash-1", &path));
        st.put_token("tk-local-1", "admin", 0);
        (std::sync::Arc::new(st), path, dir)
    }

    async fn json_body(resp: Response) -> Value {
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("读响应体");
        serde_json::from_slice(&body).expect("响应应为 JSON")
    }

    /// 回归（反馈 2）：在线曲目已下载时 `/api/online/local` 返回完整本地 Track
    /// （本地路径 + 本地参数，不带 onlineSource），前端据此把队列项换成本地曲目；
    /// 没下载过的返回 null。
    #[tokio::test]
    async fn online_local_returns_downloaded_track_with_params() {
        let bytes = b"FLAC-LOCAL-FILE-DATA".to_vec();
        let (st, path, dir) = boot_with_downloaded("track", &bytes).await;

        let mut q = HashMap::new();
        q.insert("source".to_string(), "kugou".to_string());
        q.insert("id".to_string(), "hash-1".to_string());
        q.insert("token".to_string(), "tk-local-1".to_string());
        let resp = online_local(State(st.clone()), HeaderMap::new(), Method::GET, Query(q))
            .await
            .expect("查本地副本应成功");
        let v = json_body(resp).await;
        assert_eq!(v["code"], 0, "{v}");
        let t = &v["data"]["track"];
        assert_eq!(t["id"], "local-dl-1", "{v}");
        assert_eq!(t["path"], path.as_str(), "必须是本地文件路径");
        assert_eq!(t["format"], "flac");
        assert_eq!(t["bitrate"], 320000, "本地参数应随曲目返回");
        assert_eq!(t["sampleRate"], 44100);
        assert_eq!(t["title"], "晴天");
        assert!(
            t.get("onlineSource").is_none(),
            "本地曲目不能带 onlineSource（前端按 online_source 判在线）: {v}"
        );
        assert_eq!(t["originSource"], "kugou", "保留下载来源供找回歌词/评论: {v}");
        assert_eq!(t["originId"], "hash-1", "{v}");

        // 也接受虚拟曲目 id `online:<source>:<id>`（播放队列里存的就是它）。
        let mut q2 = HashMap::new();
        q2.insert("id".to_string(), "online:kugou:hash-1".to_string());
        q2.insert("token".to_string(), "tk-local-1".to_string());
        let resp2 = online_local(State(st.clone()), HeaderMap::new(), Method::GET, Query(q2))
            .await
            .expect("虚拟 id 也应能查");
        let v2 = json_body(resp2).await;
        assert_eq!(v2["data"]["track"]["id"], "local-dl-1", "{v2}");

        // 没有下载记录的在线曲目：track = null（前端保持虚拟曲目继续走在线）。
        let mut q3 = HashMap::new();
        q3.insert("source".to_string(), "kugou".to_string());
        q3.insert("id".to_string(), "hash-none".to_string());
        q3.insert("token".to_string(), "tk-local-1".to_string());
        let t0 = std::time::Instant::now();
        let resp3 = online_local(State(st), HeaderMap::new(), Method::GET, Query(q3))
            .await
            .expect("查询应成功");
        let v3 = json_body(resp3).await;
        assert!(v3["data"]["track"].is_null(), "{v3}");
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "没有映射应立即返回 null，不等扫库观察窗"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归（反馈 2）：已下载的在线曲目，`/api/online/preview` 直接出本地文件
    /// （不取 LX 直链），Range 照常可用；后端没配任何在线源也能成功就是证据。
    #[tokio::test]
    async fn online_preview_serves_local_file_for_downloaded_track() {
        let bytes = b"0123456789LOCAL-AUDIO-TAIL".to_vec();
        let (st, _path, dir) = boot_with_downloaded("preview", &bytes).await;
        let mut headers = HeaderMap::new();
        headers.insert(header::RANGE, HeaderValue::from_static("bytes=0-3"));
        let mut q = HashMap::new();
        q.insert("source".to_string(), "kugou".to_string());
        q.insert("id".to_string(), "hash-1".to_string());
        q.insert("token".to_string(), "tk-local-1".to_string());
        let resp = online_preview(State(st), headers, Method::GET, Query(q))
            .await
            .expect("已下载曲目的试听应走本地文件");
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|x| x.to_str().ok()),
            Some("audio/flac")
        );
        assert!(
            resp.headers().get(header::CONTENT_RANGE).is_some(),
            "Range 响应应带 Content-Range"
        );
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .expect("读响应体");
        assert_eq!(body.as_ref(), &bytes[..4], "返回的是本地文件对应切片");
        let _ = std::fs::remove_dir_all(&dir);
    }
