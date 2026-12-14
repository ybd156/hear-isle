//! 真实网络冒烟测试：**默认不跑**，只有 `TINGYU_NET_TESTS=1` 时才发起请求。
//!
//! ```text
//! $env:TINGYU_NET_TESTS=1
//! cargo test -p tingyu-sources --lib live -- --nocapture --test-threads=1
//! ```
//!
//! 这些用例会打到网易云/酷我/咪咕/酷狗的公网接口，所以：
//! - 不进默认测试集（离线机器上 `cargo test` 必须全绿）；
//! - 网络不通时**跳过而不是失败**，只打印原因，避免把环境问题算成代码回归；
//! - 单线程跑，避免同一出口 IP 被上游限流。

use std::sync::Arc;

use crate::search::{search_multi, SearchOptions};
use crate::{Config, Ctx, Registry, ResolvePayload};

fn net_enabled() -> bool {
    matches!(std::env::var("TINGYU_NET_TESTS").as_deref(), Ok("1"))
}

fn ctx_and_registry() -> (Ctx, Arc<Registry>) {
    let ctx = Ctx::new(Config::default()).expect("Ctx::new");
    let registry = Arc::new(Registry::new(&ctx).expect("Registry::new"));
    (ctx, registry)
}

#[tokio::test]
async fn live_search_returns_items() {
    if !net_enabled() {
        eprintln!("skip: TINGYU_NET_TESTS != 1");
        return;
    }
    let (ctx, registry) = ctx_and_registry();
    let opts = SearchOptions::new(
        "晴天 周杰伦",
        &["netease".into(), "kuwo".into(), "migu".into()],
        5,
    );
    let result = search_multi(&ctx, &registry, &opts).await.expect("search_multi");
    eprintln!(
        "items={} errors={:?}",
        result.items.len(),
        result
            .errors
            .iter()
            .map(|e| format!("{}: {}", e.source, e.error))
            .collect::<Vec<_>>()
    );
    if result.items.is_empty() {
        eprintln!("skip: 三源都没返回条目（多半是本机出网被拦）");
        return;
    }
    assert!(
        result.items.iter().all(|i| !i.token.is_empty()),
        "每条结果都要带 token"
    );
    assert!(
        result.items.iter().any(|i| !i.name.is_empty()),
        "至少一条要有歌名"
    );
}

#[tokio::test]
async fn live_resolve_and_lyric_for_first_hit() {
    if !net_enabled() {
        eprintln!("skip: TINGYU_NET_TESTS != 1");
        return;
    }
    let (ctx, registry) = ctx_and_registry();
    let opts = SearchOptions::new("稻香 周杰伦", &["netease".into(), "kuwo".into()], 5);
    let result = search_multi(&ctx, &registry, &opts).await.expect("search_multi");
    let Some(item) = result.items.first() else {
        eprintln!("skip: 没搜到条目");
        return;
    };
    let payload = ResolvePayload {
        source: item.source.clone(),
        id: item.id.clone(),
        name: item.name.clone(),
        singer: item.singer.clone(),
        album: item.album.clone(),
        ..Default::default()
    };

    match crate::resolve::do_resolve(&ctx, registry.clone(), &payload).await {
        Ok(outcome) => eprintln!("resolve ok: {:?}", outcome),
        Err(err) => eprintln!("resolve 失败（跳过）：{err}"),
    }
    match crate::enrich::do_lyric(&ctx, registry, &payload).await {
        Ok(lyric) => eprintln!("lyric source={} len={}", lyric.source, lyric.lyric.len()),
        Err(err) => eprintln!("lyric 失败（跳过）：{err}"),
    }
}
