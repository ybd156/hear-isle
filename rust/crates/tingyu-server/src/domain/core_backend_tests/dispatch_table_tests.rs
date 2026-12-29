    use super::*;

    /// 分派表里的全部 op：**唯一真源**。增删 `call` 的臂必须同步改这里。
    const DISPATCH_OPS: &[&str] = &[
        // 洛雪脚本宿主
        "lx.scripts",
        "lx.routing",
        "lx.scripts.save",
        "lx.scripts.export",
        "lx.scripts.import",
        "lx.scripts.delete",
        "lx.scripts.enable",
        "lx.scripts.test",
        "lx.scripts.update",
        "lx.scripts.update.all",
        "lx.order",
        "lx.compat.check",
        // 搜索 / 试听 / 增强
        "search.stream",
        "preview",
        "enrich",
        // 榜单与发现
        "charts",
        "chart",
        "artists",
        "playlist",
        "playlist.search",
        "playlist.tracks",
        // 用户 / 用户歌单（网易云）
        "user.search",
        "user.playlists",
        "alternatives",
        "meta",
        "probe",
        // 库内维护
        "cover_backfill",
        // 歌单导入
        "playlist.import",
        "playlist.import.get",
        "playlist.favorite",
        // 自检 / 准备 / 健康
        "setup",
        "setup.install",
        "health",
    ];

    /// 兜底臂的错误串（出现即说明 op 没被分派到实现上）。
    const GENERIC_ARM: &str = "暂不支持的在线操作";

    /// 从源码文本里抠出 `match op { "a" => ... }` 的臂名。
    ///
    /// 不引 `regex`：逐行扫足够稳，臂的形态是固定的「行首引号字面量 + `=>`」。
    fn arms_in(src: &str) -> Vec<String> {
        let start = src.find("fn call<'a>").expect("源码里找不到 call");
        let tail = &src[start..];
        let end = tail.find(GENERIC_ARM).expect("源码里找不到兜底臂");
        let mut out = Vec::new();
        for line in tail[..end].lines() {
            let t = line.trim_start();
            if !t.starts_with('"') {
                continue;
            }
            let Some(close) = t[1..].find('"') else {
                continue;
            };
            let name = &t[1..1 + close];
            let rest = t[1 + close + 1..].trim_start();
            if rest.starts_with("=>") && !name.is_empty() {
                out.push(name.to_string());
            }
        }
        out
    }

    /// `api/online_api.rs` 里所有能打到 `call(op)` 的 op 名：
    /// `online_op!(handler, "op", guard[, form])` 的第二参 + 手写 `call("op", &req)` 的字面量。
    fn ops_reachable_from_api() -> Vec<String> {
        let src = include_str!("../../api/online_api.rs");
        let mut out: Vec<String> = Vec::new();
        let push = |name: &str, out: &mut Vec<String>| {
            let name = name.trim();
            if !name.is_empty() && !out.iter().any(|x| x == name) {
                out.push(name.to_string());
            }
        };
        for line in src.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("online_op!(") {
                let mut parts = rest.split(',');
                let _handler = parts.next();
                if let Some(op) = parts.next() {
                    push(op.trim().trim_matches('"'), &mut out);
                }
            }
            // 手写臂：`st.online.call("cover_backfill", &req)`
            let mut cursor = t;
            while let Some(i) = cursor.find(".call(\"") {
                let after = &cursor[i + 7..];
                if let Some(close) = after.find('"') {
                    push(&after[..close], &mut out);
                    cursor = &after[close + 1..];
                } else {
                    break;
                }
            }
        }
        out
    }

    #[test]
    fn dispatch_table_matches_source() {
        let src = include_str!("../core_backend.rs");
        let mut arms = arms_in(src);
        arms.sort();
        arms.dedup();
        let mut want: Vec<String> = DISPATCH_OPS.iter().map(|s| s.to_string()).collect();
        want.sort();
        want.dedup();
        assert_eq!(arms, want, "分派表的臂与 DISPATCH_OPS 不一致（增删臂要同步改常量）");
    }

    #[test]
    fn api_reachable_ops_all_have_arms() {
        let reachable = ops_reachable_from_api();
        assert!(
            reachable.len() >= 20,
            "只解析出 {} 个 op，解析逻辑坏了：{reachable:?}",
            reachable.len()
        );
        let mut missing: Vec<&String> = reachable
            .iter()
            .filter(|op| !DISPATCH_OPS.contains(&op.as_str()))
            .collect();
        missing.sort();
        assert!(
            missing.is_empty(),
            "api 层能打到、但 `call` 没有对应臂（会 400「暂不支持的在线操作」）：{missing:?}"
        );
    }

    /// 逐个 op 真跑：允许业务错误（缺参数/未配置/网络失败），**只禁止**兜底臂。
    ///
    /// 少数 op 会摸真实网络（`probe` / `setup` / `search.stream` 有 term 时），
    /// 所以给每个 op 一个 9s 上限；超时也算「确实进了实现」（兜底臂是立即返回的）。
    #[tokio::test]
    async fn every_op_answers_instead_of_generic_arm() {
        let (be, dir, _db) = super::import_tests::backend("t34dispatch", true).await;
        let mut generic: Vec<(String, String)> = Vec::new();
        let mut timed_out: Vec<String> = Vec::new();
        for op in DISPATCH_OPS {
            let req = json!({});
            match tokio::time::timeout(
                std::time::Duration::from_secs(9),
                be.call(op, &req),
            )
            .await
            {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    if e.contains(GENERIC_ARM) {
                        generic.push((op.to_string(), e));
                    }
                }
                Err(_) => timed_out.push(op.to_string()),
            }
        }
        assert!(
            generic.is_empty(),
            "这些 op 落到了兜底臂（函数在但分派表漏了）：{generic:?}"
        );
        assert!(
            timed_out.is_empty(),
            "这些 op 9s 内没有返回（可能是挂住的实现，需要单独看）：{timed_out:?}"
        );
        // 哨兵：确认兜底臂真的会吐出那个串，否则上面的负向断言就是空转。
        let e = be
            .call("no.such.op", &json!({}))
            .await
            .expect_err("未知 op 必须报错");
        assert!(e.contains(GENERIC_ARM), "哨兵失效，负向断言不可信：{e}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `search.stream` / `preview` 是 HTTP 层语义，`enrich` 的入参还要兼容字符串。
    #[tokio::test]
    async fn string_params_are_accepted_like_query_merge() {
        let (be, dir, _db) = super::import_tests::backend("t34str", true).await;
        // 流式搜索 / 试听不走 `call`：必须明确报「去 HTTP 端点」，不能静默降级。
        let e = be
            .call("search.stream", &json!({"q": "  ", "limit": "10"}))
            .await
            .expect_err("call 里不该实现流式搜索");
        assert!(e.contains("HTTP"), "{e}");
        assert!(!e.contains(GENERIC_ARM), "{e}");
        let e = be
            .call("preview", &json!({"quality": "128k"}))
            .await
            .expect_err("call 里不该实现字节代理");
        assert!(e.contains("HTTP"), "{e}");
        assert!(!e.contains(GENERIC_ARM), "{e}");
        // enrich：字符串 limit 也要能解析（落到 covers_enrich，未装 deps 时报未配置）
        let v = be.call("enrich", &json!({"limit": "7"})).await;
        match v {
            Ok(val) => assert_eq!(val["limit"], json!(7), "{val}"),
            Err(e) => assert!(!e.contains(GENERIC_ARM), "{e}"),
        }
        let _ = std::fs::remove_dir_all(dir);
    }
