//! `/api/scrape` 的契约测试（t5）。
//!
//! 只测「校验 → 计划 → 落库」这条不联网的骨架：候选由测试自己喂进去，
//! 网络那一段（搜索 / 下封面 / 抓歌词）由 `ScrapeProvider` 之外的实现在运行时补，
//! 这里刻意不碰 HTTP，保证 `cargo test -p tingyu-server` 全绿且可复现。

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use serde_json::json;

use super::*;
use tingyu_core::media::cover::CoverStore;
use tingyu_core::media::scrape::{self as core_scrape, ScrapeCandidate, ScrapeRequest, TrackSnapshot};
use tingyu_core::model::Track;
use tingyu_core::store::Db;

// ---------------------------------------------------------------- 夹具

/// 测试用共享封面库：按 `AppState::covers` 的形状（`RwLock<Arc<CoverStore>>`）装一个。
///
/// 生产路径由 `state.rs` 注入同一份 `Arc`；测试里要「同一实例」的语义就在这拼。
pub(super) fn shared_covers(dir: impl AsRef<std::path::Path>) -> Arc<RwLock<Arc<CoverStore>>> {
    Arc::new(RwLock::new(Arc::new(
        CoverStore::open(dir).expect("封面目录"),
    )))
}

fn temp_dir(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    p.push(format!("tingyu-scrape-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&p).expect("建临时目录");
    p
}

fn deps_with_track(track: Track) -> (ScrapeDeps, String) {
    let dir = temp_dir("db");
    let db = Arc::new(Db::open(&dir).expect("开库"));
    db.upsert_track(track.clone());
    let deps = ScrapeDeps::new(
        db,
        shared_covers(dir.join("covers")),
        dir.join("lyrics"),
    );
    (deps, track.id)
}

fn track(id: &str) -> Track {
    Track {
        id: id.to_string(),
        title: "晴天".to_string(),
        artist: "周杰伦".to_string(),
        album: String::new(),
        genre: String::new(),
        year: 0,
        ..Default::default()
    }
}

fn snap() -> TrackSnapshot {
    TrackSnapshot {
        name: "晴天".to_string(),
        artist: "周杰伦".to_string(),
        album: String::new(),
        year: String::new(),
        genre: String::new(),
        has_cover: false,
        has_lyric: false,
    }
}

fn cand() -> ScrapeCandidate {
    ScrapeCandidate {
        source: "wy",
        name: "晴天".to_string(),
        artist: "周杰伦".to_string(),
        album: "叶惠美".to_string(),
        year: "2003".to_string(),
        genre: "Pop".to_string(),
        cover_url: "http://example.invalid/cover.jpg".to_string(),
        lyric: String::new(),
        duration: 269.0,
    }
}

// ---------------------------------------------------------------- 请求校验

#[test]
fn parse_rejects_unknown_field() {
    let req = json!({ "ids": ["a"], "fields": ["title"] });
    let err = scrape_parse(&req).expect_err("title 不在白名单");
    assert!(err.contains("不支持的字段：title"), "文案应点名该字段：{err}");
    assert!(err.contains("cover"), "文案应给出可选项：{err}");
}

#[test]
fn parse_rejects_empty_fields() {
    let req = json!({ "ids": ["a"], "fields": [] });
    let err = scrape_parse(&req).expect_err("空字段应报错");
    assert_eq!(err, "至少选一项要刮的信息");
}

#[test]
fn parse_rejects_empty_ids() {
    let req = json!({ "ids": ["  ", ""], "fields": ["album"] });
    let err = scrape_parse(&req).expect_err("没有曲目应报错");
    assert_eq!(err, "没有选中曲目");
}

#[test]
fn parse_caps_id_count() {
    let ids: Vec<String> = (0..SCRAPE_MAX_TRACKS + 1).map(|i| format!("t{i}")).collect();
    let req = json!({ "ids": ids, "fields": ["album"] });
    let err = scrape_parse(&req).expect_err("超过上限应报错");
    assert!(err.contains(&format!("一次最多 {SCRAPE_MAX_TRACKS} 首")), "{err}");
}

#[test]
fn parse_dedupes_ids_and_orders_fields() {
    let req = json!({
        "ids": ["a", " a ", "b", ""],
        "fields": ["Lyric", "artist", "cover", "artist"],
        "overwrite": true,
        "dryRun": "true",
    });
    let input = scrape_parse(&req).expect("应通过");
    assert_eq!(input.ids, vec!["a".to_string(), "b".to_string()]);
    assert_eq!(input.fields, vec!["cover", "artist", "lyric"]);
    assert!(input.overwrite);
    assert!(input.dry_run, "dryRun 也接受字符串 \"true\"");
}

// ---------------------------------------------------------------- 计划 → 落库

#[test]
fn dry_run_never_touches_db() {
    let (deps, id) = deps_with_track(track("t-dry"));
    let req = ScrapeRequest::new(&["album", "artist", "year", "genre"], true);
    let plan = core_scrape::plan(&snap(), std::slice::from_ref(&cand()), &req);
    assert!(plan.write_count() > 0, "计划里应有可写项");

    let wrote = write_plan_to_db(&deps.db, &id, &plan);
    assert_eq!(wrote, 0, "dryRun 不许写库");

    let after = deps.db.track(&id).expect("曲目还在");
    assert_eq!(after.album, "", "干跑不该改专辑");
    assert_eq!(after.year, 0, "干跑不该改年份");
}

/// t84：`dryRun` / `dry_run` 是同一个开关，解析层必须一视同仁。
#[test]
fn parse_accepts_both_dry_run_spellings() {
    for key in ["dryRun", "dry_run"] {
        let mut req = json!({"ids": ["a"], "fields": ["cover"]});
        req[key] = json!(true);
        let input = scrape_parse(&req).expect("应通过");
        assert!(input.dry_run, "{key} 必须被认成 dry-run：{req}");
    }
    // 反向：不给就是不给（别把「没写」当 true）。
    let input = scrape_parse(&json!({"ids": ["a"], "fields": ["cover"]})).expect("应通过");
    assert!(!input.dry_run);
}

/// t84：只给下划线拼写时，端点级行为要和不给一样 —— 统计照做，一律不写盘。
#[test]
fn snake_case_dry_run_never_touches_db() {
    let (deps, id) = deps_with_track(track("t-dry-snake"));
    let req = json!({
        "ids": [id.clone()],
        "fields": ["album", "artist", "year", "genre"],
        "dry_run": true,
    });
    let input = scrape_parse(&req).expect("应通过");
    assert!(input.dry_run, "下划线拼写要被认成 dry-run");

    let plan = core_scrape::plan(
        &snap(),
        std::slice::from_ref(&cand()),
        &ScrapeRequest::new(&input.fields, input.dry_run),
    );
    assert!(plan.write_count() > 0, "计划里应有可写项");
    let wrote = write_plan_to_db(&deps.db, &id, &plan);
    assert_eq!(wrote, 0, "dry_run 不许写库");

    let after = deps.db.track(&id).expect("曲目还在");
    assert_eq!(after.album, "", "干跑不该改专辑");
    assert_eq!(after.year, 0, "干跑不该改年份");
}

/// t84：`overwrite` 只认 Go 名（`scrape.go` 的 tag 就是驼峰），
/// 不要顺手加下划线别名 —— 多认一个键就是给前端造一个隐式契约。
#[test]
fn overwrite_only_accepts_the_go_spelling() {
    let req = json!({"ids": ["a"], "fields": ["cover"], "over_write": true});
    let input = scrape_parse(&req).expect("应通过");
    assert!(!input.overwrite, "`over_write` 不该被认成 overwrite");
    let req = json!({"ids": ["a"], "fields": ["cover"], "overwrite": true});
    assert!(scrape_parse(&req).expect("应通过").overwrite);
}

#[test]
fn apply_writes_scalars_and_counts() {
    let (deps, id) = deps_with_track(track("t-apply"));
    let req = ScrapeRequest::new(&["album", "year", "genre"], false);
    let plan = core_scrape::plan(&snap(), std::slice::from_ref(&cand()), &req);

    let wrote = write_plan_to_db(&deps.db, &id, &plan);
    assert_eq!(wrote, plan.write_count(), "写了几项要和计划一致");

    let after = deps.db.track(&id).expect("曲目还在");
    assert_eq!(after.album, "叶惠美");
    assert_eq!(after.year, 2003);
    assert_eq!(after.genre, "Pop");
    // 没勾的字段一个都不许动
    assert_eq!(after.artist, "周杰伦", "artist 不在请求里，不该被改");
}

#[test]
fn overwrite_only_replaces_when_asked() {
    // 库里已有专辑：不覆盖 → KeepExisting；覆盖 → Replace
    let mut t = track("t-over");
    t.album = "旧专辑".to_string();
    let (deps, id) = deps_with_track(t);

    let mut have = snap();
    have.album = "旧专辑".to_string();

    let mut plain = core_scrape::plan(
        &have,
        std::slice::from_ref(&cand()),
        &ScrapeRequest::new(&["album"], false),
    );
    apply_overwrite_policy(&mut plain, false);
    assert_eq!(write_plan_to_db(&deps.db, &id, &plain), 0, "不覆盖时不该写");
    assert_eq!(deps.db.track(&id).unwrap().album, "旧专辑");
    assert!(plain
        .changes
        .iter()
        .any(|c| c.field == "album" && matches!(c.action, ChangeAction::KeepExisting)));

    let mut force = core_scrape::plan(
        &have,
        std::slice::from_ref(&cand()),
        &ScrapeRequest::new(&["album"], false).with_overwrite(true),
    );
    apply_overwrite_policy(&mut force, true);
    assert_eq!(write_plan_to_db(&deps.db, &id, &force), 1);
    assert_eq!(deps.db.track(&id).unwrap().album, "叶惠美");
}

#[test]
fn missing_track_writes_nothing() {
    let (deps, _) = deps_with_track(track("t-here"));
    let plan = core_scrape::plan(&snap(), std::slice::from_ref(&cand()), &ScrapeRequest::new(&["album"], false));
    assert_eq!(write_plan_to_db(&deps.db, "t-gone", &plan), 0);
}

// ---------------------------------------------------------------- 封面 / 歌词

#[test]
fn cover_and_lyric_setters_stick() {
    let (deps, id) = deps_with_track(track("t-cover"));
    assert!(set_cover_key(&deps.db, &id, "abc123"));
    assert!(set_lyric_path(&deps.db, &id, "/tmp/t-cover.lrc"));

    let after = deps.db.track(&id).unwrap();
    assert_eq!(after.cover_key, "abc123");
    assert!(after.has_cover);
    assert_eq!(after.lyric_path, "/tmp/t-cover.lrc");

    // 空值 / 不存在的曲目都不许把已有值清掉
    assert!(!set_cover_key(&deps.db, &id, "  "));
    assert_eq!(deps.db.track(&id).unwrap().cover_key, "abc123");
    assert!(!set_cover_key(&deps.db, "nope", "k"));
}

#[test]
fn lyric_file_is_written_atomically() {
    let dir = temp_dir("lyrics");
    let text = "[00:00.00]晴天\n[00:03.00]故事的小黄花";
    let path = write_lyric(&dir, "t1", text).expect("写歌词");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert!(PathBuf::from(&path).is_file());
    assert!(!dir.join("t1.lrc.tmp").exists(), "临时文件不该留下");
    assert!(lyric_on_disk(&track("t1"), &ScrapeDeps::new(
        Arc::new(Db::open(temp_dir("db2")).unwrap()),
        shared_covers(dir.join("covers")),
        dir.clone()
    )));
}

#[test]
fn lyric_usable_rejects_junk() {
    assert!(!lyric_usable(""));
    assert!(!lyric_usable("   "));
    assert!(!lyric_usable("纯音乐"));
    assert!(!lyric_usable("<html><body>404</body></html>"));
    assert!(lyric_usable("[00:00.00]故事的小黄花 从出生那年就飘着"));
}

// ---------------------------------------------------------------- 回执形状

#[test]
fn snapshot_flag_cover_from_has_cover() {
    let (deps, _) = deps_with_track(track("t-snap"));
    let mut t = track("t-snap");
    t.has_cover = true;
    t.cover_key = String::new();
    assert!(!scrape_snapshot(&t, &deps).has_cover, "有标记但没 key 不算有封面");
    t.cover_key = "k".to_string();
    assert!(scrape_snapshot(&t, &deps).has_cover);
}

#[test]
fn source_key_is_static_and_narrow() {
    assert_eq!(static_source_key("WY"), "wy");
    assert_eq!(static_source_key(" kw "), "kw");
    assert_eq!(static_source_key("lx"), "unknown");
}

// ---------------------------------------------------------------- url() 负缓存

#[test]
fn neg_cache_hits_only_inside_ttl() {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    let ttl = Duration::from_secs(60);
    let mut cache: HashMap<String, Instant> = HashMap::new();
    assert!(!neg_cache_hit(&mut cache, "123|auto", ttl), "空缓存不该命中");

    cache.insert("123|auto".to_string(), Instant::now());
    assert!(neg_cache_hit(&mut cache, "123|auto", ttl), "刚失败过应命中");
    assert!(
        !neg_cache_hit(&mut cache, "456|auto", ttl),
        "不同 id 互不影响"
    );

    // 过期条目：不命中，并且被就地清掉（TTL 到期可以重试）
    cache.insert(
        "789|auto".to_string(),
        Instant::now() - Duration::from_secs(120),
    );
    assert!(!neg_cache_hit(&mut cache, "789|auto", ttl));
    assert!(!cache.contains_key("789|auto"), "过期项应被删除而不是留着");
}

// ------------------------------------------------- 三态可判读（t61）
//
// 以前「源搜索没拿到候选」和「已经是最新的」在响应里长得一模一样：
// `changed=0`、`applied=[]`、`skipped=[]`、`error=""`。下面三条断言把
// 这两种处境（外加「有候选但不匹配」「源搜索失败」）钉成不同的组合。

/// 生产里 `scrape_one` 就是靠这四个字段把结局写进 item 的。
fn verdict_item(v: &ScrapeVerdict, applied: &[&str], skipped: Vec<Value>, changed: u64) -> Value {
    let mut item = json!({
        "changed": changed,
        "applied": applied,
        "skipped": skipped,
        "errors": [],
    });
    write_verdict(&mut item, v, applied.len());
    item
}

#[test]
fn no_candidate_is_not_up_to_date() {
    let cands = ScrapeCands::none();
    let v = scrape_verdict(true, &cands, false, &[], 0);
    assert_eq!(v.state, "no-candidate");
    assert_eq!(v.reason, "no-candidate");
    assert!(v.detail.contains("源里查不到这首歌"), "{}", v.detail);

    // 老前端只读 skipped：补进去的提示必须自带「没搜到」的语义
    let skips = candidate_miss_skips(&["cover".to_string()], &v.detail);
    assert_eq!(skips.len(), 1, "只给要求候选的字段留痕");
    assert_eq!(skips[0][0], "cover");
    let text = skips[0][1].as_str().unwrap_or("");
    assert!(text.contains("源搜索没有返回候选"), "{text}");
    assert!(!text.contains("已经是最新"), "{text}");

    let item = verdict_item(&v, &[], skips, 0);
    assert_eq!(item["changed"], 0, "无候选确实没改东西");
    assert_eq!(item["applied"], json!([]));
    assert_eq!(item["reason"], "no-candidate");

    // 同一批入参下，「已是最新」必须是另一个组合
    let up = scrape_verdict(true, &ScrapeCands::none(), true, &[], 0);
    let up_item = verdict_item(&up, &[], Vec::new(), 0);
    assert_eq!(up.state, "up-to-date");
    assert_eq!(up_item["changed"], 0);
    assert_eq!(up_item["applied"], json!([]));
    assert!(up_item["skipped"].as_array().unwrap().is_empty());
    assert_ne!(up_item["reason"], item["reason"], "可判读：不能都叫 0 首变更");
}

#[test]
fn candidates_without_match_say_so_with_count() {
    let cands = ScrapeCands {
        items: vec![cand(), cand()],
        error: None,
    };
    let v = scrape_verdict(true, &cands, false, &[], 0);
    assert_eq!(v.state, "no-match");
    assert_eq!(v.reason, "no-match");
    assert!(v.detail.contains("2 个候选"), "{}", v.detail);
    let skips = candidate_miss_skips(&["cover".to_string(), "lyric".to_string()], &v.detail);
    assert_eq!(skips.len(), 1, "lyric 不需要候选，不该被算成没匹配");
    assert_eq!(skips[0][0], "cover");
}

#[test]
fn search_failure_is_not_reported_as_no_candidate() {
    let err = "源搜索失败：kg（network）：timeout".to_string();
    let cands = ScrapeCands {
        items: Vec::new(),
        error: Some(err.clone()),
    };
    // scrape_one 把这条推进 errs，所以这里照原样传
    let v = scrape_verdict(true, &cands, false, &[err], 0);
    assert_eq!(v.state, "search-failed");
    assert_eq!(v.reason, "search-failed");
    assert!(v.detail.contains("kg（network）"), "{}", v.detail);
    assert!(!v.detail.contains("源搜索没有返回候选"), "别把失败说成没这首歌");
}

#[test]
fn dry_run_counts_as_applied_concrete_writes_do_not() {
    // 干跑：applied 有两条，但 changed=0；结局仍是 applied（不是 up-to-date）
    let v = scrape_verdict(true, &ScrapeCands::none(), true, &[], 2);
    let item = verdict_item(&v, &["cover", "album"], Vec::new(), 0);
    assert_eq!(item["state"], "applied");
    assert_eq!(item["changed"], 0, "干跑不写库");
    assert_eq!(item["appliedCount"], 2, "applied 是数组也不能让前端看到 -");
}

#[test]
fn partial_and_error_states_stay_distinct() {
    let partial = scrape_verdict(
        true,
        &ScrapeCands::none(),
        true,
        &["写库失败：封面".to_string()],
        1,
    );
    assert_eq!(partial.state, "partial");
    let hard = scrape_verdict(
        true,
        &ScrapeCands::none(),
        true,
        &["写库失败：封面".to_string()],
        0,
    );
    assert_eq!(hard.state, "error");
    assert_ne!(hard.reason, partial.reason);
}

// ---------------------------------------------------------------- t132：标签写回

/// 最小可用 mp3（4 个 MPEG-1 Layer III 帧，128kbps/44.1kHz）。
fn tiny_mp3(dir: &PathBuf, name: &str) -> PathBuf {
    let path = dir.join(name);
    let mut bytes = Vec::new();
    for _ in 0..4 {
        bytes.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x64]);
        bytes.extend(std::iter::repeat(0u8).take(413));
    }
    std::fs::write(&path, &bytes).expect("写 mp3");
    path
}

#[test]
fn parse_accepts_write_files_both_spellings() {
    let base = json!({"ids": ["a"], "fields": ["album"]});
    assert!(!scrape_parse(&base).expect("应通过").write_files, "默认不写文件");
    for key in ["writeFiles", "write_files"] {
        let mut req = base.clone();
        req[key] = json!(true);
        assert!(scrape_parse(&req).expect("应通过").write_files, "{key} 要被认");
    }
}

/// 写完库之后取值：文件里该落库的**最终**状态，不能拿写之前的快照。
#[test]
fn write_back_values_reads_the_db_after_the_write() {
    let (deps, id) = deps_with_track(track("t-wb-values"));
    let stale = deps.db.track(&id).expect("曲目在");
    let mut fresh = deps.db.track(&id).expect("曲目在");
    fresh.title = "晴天".into();
    fresh.album = "叶惠美".into();
    fresh.year = 2003;
    deps.db.upsert_track(fresh);
    let v = write_back_values(&stale, deps.db.as_ref(), &id);
    assert_eq!(v.title, "晴天", "应取库里的新值，而不是传入的快照");
    assert_eq!(v.album, "叶惠美");
    assert_eq!(v.year, 2003);
}

#[tokio::test]
async fn write_back_writes_tags_and_keeps_a_backup() {
    let dir = temp_dir("t-wb-write");
    let path = tiny_mp3(&dir, "a.mp3");
    let values = tags_write::TagValues {
        title: "稻香".into(),
        artist: "周杰伦".into(),
        year: 2008,
        ..Default::default()
    };
    let out = write_back(&path.display().to_string(), values).await;
    assert!(out.ok, "写回应成功：{}", out.error);
    assert!(PathBuf::from(&out.backup).is_file(), "备份要留在盘上");
    let got = tingyu_core::meta::parse_audio(&path, "mp3").expect("读回");
    assert_eq!(got.title, "稻香");
    let _ = std::fs::remove_dir_all(dir);
}

/// 写回失败必须是「能看懂的一行」，而不是 panic 或静默。
#[tokio::test]
async fn write_back_reports_missing_and_unsupported_files() {
    let dir = temp_dir("t-wb-miss");
    let missing = write_back(&dir.join("nope.mp3").display().to_string(), tags_write::TagValues {
        title: "x".into(),
        ..Default::default()
    })
    .await;
    assert!(!missing.ok);
    assert!(missing.error.contains("不存在"), "{}", missing.error);

    let txt = dir.join("note.txt");
    std::fs::write(&txt, b"x").expect("写");
    let unsupported = write_back(&txt.display().to_string(), tags_write::TagValues {
        title: "x".into(),
        ..Default::default()
    })
    .await;
    assert!(!unsupported.ok);
    assert!(unsupported.error.contains("不支持"), "{}", unsupported.error);
    assert!(unsupported.backup.is_empty(), "不支持的格式不该留备份");
    let _ = std::fs::remove_dir_all(dir);
}
