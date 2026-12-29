    use super::*;
    // `paginate` 只在测试的对照实现里用；主模块的 `use super::{…}` 已不再导入它，
    // 显式补一行（glob 与具名导入同名时以具名为准，不会重复报错）。
    use crate::domain::paginate;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};
    use serde::{Deserialize, Serialize};
    use std::path::PathBuf;

    /// 改前 `Library::tracks` 的逐字复制。只用于对照，别在生产路径上调。
    fn reference_tracks(lib: &Library, q: &TrackQuery) -> Page<Track> {
        let mut items: Vec<Track> = if q.include_hidden {
            lib.db().tracks()
        } else {
            lib.db().visible_tracks()
        };
        items.retain(|t| lib.matches(t, q));
        if q.dup_only {
            let mut seen: HashMap<String, usize> = HashMap::new();
            items = items
                .into_iter()
                .filter(|t| {
                    let key = dedupe_key(t);
                    let n = seen.entry(key).or_insert(0);
                    *n += 1;
                    *n > 1
                })
                .collect();
        }
        sort_tracks(&mut items, &q.sort);
        let total = items.len();
        Page::new(total, paginate(&items, q.limit, q.offset))
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("tingyu-t101-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn env_usize(key: &str, def: usize) -> usize {
        std::env::var(key)
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(def)
    }

    /// 一首曲目的「身份字段」：重复组按它对齐（造 hidden 用）。
    #[derive(Clone)]
    struct Spec {
        title: String,
        artist: String,
        album: String,
        dur: i32,
    }

    /// 造一个形状像真库的库：大小写混排、空字段、未知专辑、重复曲目、
    /// 大量并列的 `added_at` / `disc_no` / `track_no`（专门压稳定排序的并列分支）。
    fn build_lib(n: usize) -> Library {
        let dir = tmpdir("lib");
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        // 新库 `Db::open` 会把 dedupe 补成 true，重扫后 hidden 才是非空的。
        assert!(db.settings().dedupe, "夹具依赖 dedupe=true 才有 hidden 曲目");

        let titles = [
            "Nightfall", "nightfall", "夜曲", "Intro", "", "Song (Remix)",
            "SONG (remix)", "一点点", "Über", "über",
        ];
        let albums = [
            "Aurora", "Bloom", "city lights", "CITY LIGHTS", "", "未知专辑", "混音集",
        ];
        let artists = ["Nova", "nova", "林夕", "无名", "", "The_River"];
        let genres = ["Rock", "rock", "", "电子", "Soundtrack"];
        let formats = ["flac", "mp3", "MP3", "wav", ""];

        let mut specs: Vec<Spec> = Vec::with_capacity(n);
        for i in 0..n {
            // 每 10 首里有一首是 i-10 的完整重复（store 的 dedupe_key 只看
            // artist+title+duration/5，所以必然有一首被判 hidden）。
            let spec = if i % 10 == 0 && i >= 10 {
                specs[i - 10].clone()
            } else {
                Spec {
                    title: format!("{}{}", titles[i % titles.len()], if i % 33 == 0 { String::new() } else { format!(" {}", i / 5) }),
                    artist: artists[i % artists.len()].to_string(),
                    album: albums[(i / 3) % albums.len()].to_string(),
                    dur: 120 + ((i % 40) * 5) as i32,
                }
            };
            specs.push(spec);
        }

        for (i, s) in specs.iter().enumerate() {
            let rel = format!("{}/{}-{i}.flac", s.album, s.title);
            let t = Track {
                id: format!("t{i:05}"),
                root: "D:/Music".to_string(),
                rel_path: rel.clone(),
                path: format!("D:/Music/{rel}"),
                title: s.title.clone(),
                artist: s.artist.clone(),
                album_artist: if i % 4 == 0 { s.artist.clone() } else { String::new() },
                album: s.album.clone(),
                genre: genres[i % genres.len()].to_string(),
                year: (1990 + (i % 30)) as i32,
                track_no: (i % 11) as i32,
                disc_no: (i % 3) as i32,
                duration: s.dur,
                // 重复组里后来的那首码率更低 → 被判 hidden。
                bitrate: if i % 10 == 0 { 128_000 } else { 320_000 + i as i32 },
                format: formats[i % formats.len()].to_string(),
                size: 1_000 + i as i64,
                mtime: 1_700_000_000 + i as i64,
                // 大量并列：排序必须退化成「保持原顺序」，这就是稳定排序的验收点。
                added_at: 1_700_000_000 + (i % 7) as i64,
                ..Default::default()
            };
            db.upsert_track(t);
        }
        db.reindex();
        Library::new(db)
    }

    const SORTS: [&str; 7] = [
        "default",
        "title",
        "recent",
        "album",
        "artist",
        "duration",
        // 未识别的 sort 必须落到 `_` 分支（= default），不能变成「不排序」。
        "sort-that-does-not-exist",
    ];

    #[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
    struct Combo {
        sort: String,
        limit: usize,
        offset: usize,
        include_hidden: bool,
        dup_only: bool,
        album: Option<String>,
        artist: Option<String>,
        genre: Option<String>,
        format: Option<String>,
        q: Option<String>,
    }

    impl Combo {
        fn query(&self) -> TrackQuery {
            TrackQuery {
                album_id: self.album.clone(),
                artist_id: self.artist.clone(),
                genre: self.genre.clone(),
                format: self.format.clone(),
                q: self.q.clone(),
                include_hidden: self.include_hidden,
                include_online: true,
                dup_only: self.dup_only,
                sort: self.sort.clone(),
                limit: self.limit,
                offset: self.offset,
            }
        }
    }

    /// 确定性组合生成：同 seed 下改前改后拿到的是同一批问题。
    fn combos(lib: &Library, n_combos: usize) -> Vec<Combo> {
        let mut rng = StdRng::seed_from_u64(0x1010_2026);
        let total = lib.db().tracks().len();
        let album_ids: Vec<String> = lib.db().albums().iter().map(|a| a.id.clone()).collect();
        let artist_ids: Vec<String> = lib.db().artists().iter().map(|a| a.id.clone()).collect();

        let mut out = Vec::with_capacity(n_combos);
        for k in 0..n_combos {
            let limit = match k % 6 {
                0 => 50,
                1 => 500,
                2 => usize::MAX,
                3 => 0, // limit=0：total 仍是全量，页内为空
                4 => 1,
                _ => rng.gen_range(0..800),
            };
            let offset = match k % 5 {
                0 => 0,
                1 => rng.gen_range(0..800),
                2 => total.saturating_sub(1),
                3 => total,      // 刚好越界
                _ => total + 7,  // 明显越界
            };
            // 过滤器只在部分组合上开，保证「无过滤」这条最热的路径也被覆盖。
            let pick = |on: bool, src: &[String], rng: &mut StdRng| -> Option<String> {
                if on && !src.is_empty() {
                    Some(src[rng.gen_range(0..src.len())].clone())
                } else {
                    None
                }
            };
            out.push(Combo {
                sort: SORTS[k % SORTS.len()].to_string(),
                limit,
                offset,
                include_hidden: k % 2 == 0,
                dup_only: k % 7 == 0,
                album: pick(k % 4 == 0, &album_ids, &mut rng),
                artist: pick(k % 9 == 0, &artist_ids, &mut rng),
                genre: if k % 5 == 0 {
                    Some(["Rock", "rock", "电子", "nope"][k % 4].to_string())
                } else {
                    None
                },
                format: if k % 6 == 0 {
                    Some(["flac", ".mp3", "WAV", "nope"][k % 4].to_string())
                } else {
                    None
                },
                q: if k % 8 == 0 {
                    Some(["night", "夜", "nova", "remix", "zzz"][k % 5].to_string())
                } else {
                    None
                },
            });
        }
        out
    }

    fn ids(page: &Page<Track>) -> Vec<String> {
        page.items.iter().map(|t| t.id.clone()).collect()
    }

    fn first_diff(new: &Page<Track>, old: &Page<Track>) -> String {
        if new.total != old.total {
            return format!("total {} vs {}", new.total, old.total);
        }
        let (a, b) = (ids(new), ids(old));
        for i in 0..a.len().max(b.len()) {
            if a.get(i) != b.get(i) {
                return format!("第 {i} 条 {} vs {}", a.get(i).map(String::as_str).unwrap_or("<无>"), b.get(i).map(String::as_str).unwrap_or("<无>"));
            }
        }
        "<无差异>".to_string()
    }

    /// 主闸门：200 组随机组合，新旧实现的 `total` 与 id 序列逐条相等。
    #[test]
    fn tracks_page_matches_reference_impl() {
        let lib = build_lib(env_usize("T101_N", 1200));
        let all = lib.db().tracks();
        let hidden = all.iter().filter(|t| t.hidden).count();
        assert!(hidden > 0, "夹具没有 hidden 曲目，include_hidden 分支等于没测");
        let visible = all.len() - hidden;
        assert!(visible > 20, "夹具太小（visible={visible}）");

        let combos = combos(&lib, 200);
        let mut non_empty_pages = 0usize;
        let mut filtered_hits = 0usize;
        let mut dup_hits = 0usize;
        for (k, c) in combos.iter().enumerate() {
            let new = lib.tracks(&c.query());
            let old = reference_tracks(&lib, &c.query());
            assert_eq!(new.total, old.total, "combo #{k} total 不一致（{c:?}）");
            assert_eq!(
                ids(&new),
                ids(&old),
                "combo #{k} id 序列不一致（{c:?}）：{}",
                first_diff(&new, &old)
            );
            if !new.items.is_empty() {
                non_empty_pages += 1;
            }
            if new.total > 0 {
                filtered_hits += 1;
            }
            if c.dup_only && new.total > 0 {
                dup_hits += 1;
            }
        }
        // 组合是各维度独立取模生成的，存在「五个筛选全开」与「offset 超出结果集」
        // 的过约束组合，所以空页比例天然偏高；真正要求的是筛选/排序真的跑出了结果。
        assert!(
            filtered_hits > 150,
            "命中太少（total>0 的组合 {filtered_hits}/200），覆盖不足"
        );
        assert!(non_empty_pages > 40, "空页太多（{non_empty_pages}/200），覆盖不足");
        assert!(dup_hits > 0, "dup_only 全空，dup 分支等于没测");
        eprintln!(
            "T101|tracks={}|hidden={hidden}|combos=200|total_gt0={filtered_hits}|non_empty_pages={non_empty_pages}|dup_pages={dup_hits}|diff=0",
            all.len()
        );
    }

    #[derive(Serialize, Deserialize)]
    struct DumpRow {
        combo: Combo,
        total: usize,
        ids: Vec<String>,
    }

    fn dump_rows(lib: &Library, combos: &[Combo]) -> Vec<DumpRow> {
        combos
            .iter()
            .map(|c| {
                let p = lib.tracks(&c.query());
                DumpRow {
                    combo: c.clone(),
                    total: p.total,
                    ids: ids(&p),
                }
            })
            .collect()
    }

    /// 改前/改后各跑一次，把「当时的答案」落盘（不写仓库，路径由环境变量给）。
    ///
    /// ```bash
    /// T101_N=5000 T101_DUMP=/tmp/t101-before.json \
    ///   cargo test -p tingyu-server --locked t101_dump_page_fixture -- --nocapture
    /// ```
    #[test]
    fn t101_dump_page_fixture() {
        let Ok(out) = std::env::var("T101_DUMP") else {
            eprintln!("skip: T101_DUMP 未设置（这是录制用的，不参与默认回归）");
            return;
        };
        let n = env_usize("T101_N", 1500);
        let lib = build_lib(n);
        let combos = combos(&lib, 200);
        let rows = dump_rows(&lib, &combos);
        std::fs::write(&out, serde_json::to_vec(&rows).unwrap()).unwrap();
        eprintln!("T101|dump|tracks={n}|rows={}→{out}", rows.len());
    }

    /// 与录好的「改前」fixture 逐组比对。
    #[test]
    fn t101_matches_recorded_fixture() {
        let Ok(path) = std::env::var("T101_FIXTURE") else {
            eprintln!("skip: T101_FIXTURE 未设置（录制对比按需跑）");
            return;
        };
        let bytes = std::fs::read(&path).expect("fixture 读不到");
        let rows: Vec<DumpRow> = serde_json::from_slice(&bytes).expect("fixture 不是合法 JSON");
        let n = env_usize("T101_N", 1500);
        let lib = build_lib(n);
        let mut bad = Vec::new();
        for (k, r) in rows.iter().enumerate() {
            let got = lib.tracks(&r.combo.query());
            if got.total != r.total || ids(&got) != r.ids {
                bad.push(format!(
                    "#{k} {:?}：total {} vs {}，{}",
                    r.combo,
                    got.total,
                    r.total,
                    first_diff(
                        &got,
                        &Page::new(r.total, r.ids.iter().map(|id| Track { id: id.clone(), ..Default::default() }).collect())
                    )
                ));
            }
        }
        assert!(bad.is_empty(), "与改前 fixture 不一致 {} 组：\n{}", bad.len(), bad.join("\n"));
        eprintln!("T101|fixture|tracks={n}|rows={}|diff=0", rows.len());
    }

    // ── t134 拼音首字母 ────────────────────────────────────────────────────

    /// 三首中文 + 一首英文的小库（首字母用例的标准夹具）。
    fn build_pinyin_lib(tag: &str) -> Library {
        let dir = tmpdir(&format!("py-{tag}"));
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        let rows = [
            ("t-zhou", "七里香", "周杰伦", "七里香"),
            ("t-zhang", "逆战", "张杰", "逆战"),
            ("t-lin", "江南", "林俊杰", "江南"),
            ("t-jay", "Jay", "Jay Chou", "Magic"),
        ];
        for (id, title, artist, album) in rows {
            db.upsert_track(Track {
                id: id.to_string(),
                root: "D:/Music".to_string(),
                rel_path: format!("{artist}/{title}.flac"),
                path: format!("D:/Music/{artist}/{title}.flac"),
                title: title.to_string(),
                artist: artist.to_string(),
                album: album.to_string(),
                duration: 200,
                bitrate: 320_000,
                format: "flac".to_string(),
                size: 1_000,
                mtime: 1_700_000_000,
                added_at: 1_700_000_000,
                ..Default::default()
            });
        }
        db.reindex();
        Library::new(db)
    }

    fn titles_of(lib: &Library, q: &str) -> Vec<String> {
        let page = lib.tracks(&TrackQuery {
            q: Some(q.to_string()),
            limit: usize::MAX,
            ..Default::default()
        });
        page.items.into_iter().map(|t| t.title).collect()
    }

    /// `q=zjl` → 周杰伦，`q=zj` → 张杰 + 周杰伦，`q=jj` → 林俊杰。
    #[test]
    fn pinyin_initials_find_chinese_tracks() {
        let lib = build_pinyin_lib("hit");
        assert_eq!(titles_of(&lib, "zjl"), vec!["七里香"]);
        assert_eq!(titles_of(&lib, "jj"), vec!["江南"]);
        // `zj` 同时前缀命中「张杰」(zj) 与「周杰伦」(zjl)
        let mut zj = titles_of(&lib, "zj");
        zj.sort();
        assert_eq!(zj, vec!["七里香", "逆战"]);
        // 门槛：单字母不进首字母通道 —— `q=j` 只剩原字符串匹配，命中英文 `Jay`
        assert_eq!(titles_of(&lib, "j"), vec!["Jay"]);
        // 首字母索引懒建：一次查询后整库补齐
        assert_eq!(lib.initials_index_len(), 4);
    }

    /// 英文曲名行为不变：`q=jay` 只命中真正的 `Jay`，不会误伤中文曲目。
    #[test]
    fn pinyin_initials_do_not_disturb_english_queries() {
        let lib = build_pinyin_lib("en");
        assert_eq!(titles_of(&lib, "jay"), vec!["Jay"]);
        assert_eq!(titles_of(&lib, "zhoujielun"), Vec::<String>::new());
        // 中文全名照旧命中（原字符串包含）
        assert_eq!(titles_of(&lib, "周杰伦"), vec!["七里香"]);
        // 首字母只走 starts_with/contains：`zjl` 不会再命中张杰
        assert_eq!(titles_of(&lib, "zjl"), vec!["七里香"]);
    }

    /// `/api/search?q=…` 这条聚合搜索也要吃首字母，且排序不压过原字符串精确命中。
    #[test]
    fn pinyin_initials_are_used_by_search() {
        let lib = build_pinyin_lib("search");
        let res = lib.search("zjl", 100);
        let names: Vec<&str> = res.tracks.iter().map(|s| s.track.artist.as_str()).collect();
        assert_eq!(names, vec!["周杰伦"]);
        // 原字符串精确命中优先：`江南` 标题 == 查询时 score=100
        let res2 = lib.search("江南", 100);
        assert_eq!(res2.tracks[0].track.title, "江南");
        assert_eq!(res2.tracks[0].score, 100.0);
    }

    /// 性能对照（手动跑）：与 t101 同一口径 —— in-process 调 `Library::tracks`，
    /// 5000 首库、`limit=50`、默认排序，300 次取 p50/p95（微秒）。
    ///
    /// `cargo test -p tingyu-server --offline t134_perf -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn t134_perf_tracks_p50_p95() {
        let n = env_usize("T134_PERF_N", 5000);
        let iters = env_usize("T134_PERF_ITERS", 300);
        let lib = build_lib(n);
        let q = TrackQuery {
            limit: 50,
            ..Default::default()
        };
        for _ in 0..20 {
            std::hint::black_box(lib.tracks(&q));
        }
        let mut us: Vec<u128> = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t0 = std::time::Instant::now();
            let page = lib.tracks(&q);
            std::hint::black_box(&page);
            us.push(t0.elapsed().as_micros());
        }
        us.sort_unstable();
        let pick = |p: f64| us[((us.len() as f64 * p) as usize).min(us.len() - 1)] as f64 / 1000.0;
        eprintln!(
            "T134|perf|n={n}|limit=50|iters={iters}|p50={:.3}ms|p95={:.3}ms",
            pick(0.50),
            pick(0.95)
        );
    }

    /// 同一口径量一把「首字母查询」的代价（首查整库建索引 vs 热度后）。
    #[test]
    #[ignore]
    fn t134_perf_initials_query() {
        let n = env_usize("T134_PERF_N", 5000);
        let lib = build_lib(n);
        let q = TrackQuery {
            q: Some("zjl".to_string()),
            limit: 50,
            ..Default::default()
        };
        let t0 = std::time::Instant::now();
        std::hint::black_box(lib.tracks(&q));
        let cold = t0.elapsed().as_micros() as f64 / 1000.0;
        let mut us: Vec<u128> = Vec::with_capacity(100);
        for _ in 0..100 {
            let t1 = std::time::Instant::now();
            std::hint::black_box(lib.tracks(&q));
            us.push(t1.elapsed().as_micros());
        }
        us.sort_unstable();
        let p50 = us[50] as f64 / 1000.0;
        eprintln!(
            "T134|perf-initials|n={n}|cold={cold:.3}ms|warm_p50={p50:.3}ms|indexed={}",
            lib.initials_index_len()
        );
    }

    // ── t140：albums / artists / search 的读路径索引 ─────────────────────────
    //
    // 双闸门（与 t101 同一套办法）：
    // 1. 改前实现逐字复制成 oracle（`reference_albums` / `reference_artists` /
    //    `reference_search`），按 seed 生成 200 组参数逐组 diff=0；
    // 2. 真实 5000 首夹具上把首屏与末屏 JSON **逐字节**比对。
    // 另加四条写路径的失效测试（upsert / reload / prune / set_settings）。
    // （`paginate` 的导入由 t134 在 mod tests 顶部统一给出，这里不再重复。）

    /// 改前 `Library::albums` 的逐字复制（整份 clone → 比较器里 lowercase →
    /// 全库补封面 → 切片）。只做对照，别在生产路径调。
    fn reference_albums(lib: &Library, sort: &str, limit: usize, offset: usize) -> Page<Album> {
        let mut items = lib.db().albums();
        match sort {
            "artist" => items.sort_by(|a, b| {
                a.artist
                    .to_lowercase()
                    .cmp(&b.artist.to_lowercase())
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
            "recent" => items.sort_by(|a, b| {
                b.added_at
                    .cmp(&a.added_at)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
            _ => items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        }
        for a in items.iter_mut() {
            if a.cover.is_empty() {
                if let Some(url) = lib.album_online_cover(&a.id) {
                    a.cover = url;
                }
            }
        }
        let total = items.len();
        Page::new(total, paginate(&items, limit, offset))
    }

    /// 改前 `Library::artists` 的逐字复制。
    fn reference_artists(lib: &Library, sort: &str, limit: usize, offset: usize) -> Page<Artist> {
        let mut items = lib.db().artists();
        match sort {
            "album" | "albumCount" => items.sort_by(|a, b| {
                b.album_count
                    .cmp(&a.album_count)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
            "track" | "trackCount" => items.sort_by(|a, b| {
                b.track_count
                    .cmp(&a.track_count)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
            _ => items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        }
        let total = items.len();
        Page::new(total, paginate(&items, limit, offset))
    }

    /// 改前 `Library::search` 的逐字复制（整份 clone + 每首 3 次 `to_lowercase`）。
    ///
    /// 首字母通道照抄（`initials_hit`），所以 `q=zjl` 这类也能逐字节比。
    fn reference_search(lib: &Library, query: &str, track_cap: usize) -> SearchResult {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return SearchResult::default();
        }
        if pinyin::looks_like_initials(&needle) {
            lib.ensure_initials_index();
        }
        let mut tracks: Vec<ScoredTrack> = lib
            .db()
            .visible_tracks()
            .into_iter()
            .filter_map(|t| {
                if match_track(&t, &needle) {
                    return Some(ScoredTrack {
                        score: score_track(&t, &needle),
                        track: t,
                    });
                }
                if pinyin::looks_like_initials(&needle) {
                    if let Some(strong) = lib.initials_hit(&t, &needle) {
                        return Some(ScoredTrack {
                            score: if strong { 70.0 } else { 30.0 },
                            track: t,
                        });
                    }
                }
                None
            })
            .collect();
        tracks.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.track.title.to_lowercase().cmp(&b.track.title.to_lowercase()))
        });
        if track_cap > 0 {
            tracks.truncate(track_cap);
        }
        let albums = lib
            .db()
            .albums()
            .into_iter()
            .filter(|a| {
                a.name.to_lowercase().contains(&needle) || a.artist.to_lowercase().contains(&needle)
            })
            .collect();
        let artists = lib
            .db()
            .artists()
            .into_iter()
            .filter(|a| a.name.to_lowercase().contains(&needle))
            .collect();
        SearchResult {
            tracks,
            albums,
            artists,
        }
    }

    fn json_of<T: Serialize>(v: &T) -> Vec<u8> {
        serde_json::to_vec(v).expect("序列化失败")
    }

    /// 200 组 `(sort, limit, offset)`：limit/offset 覆盖 0 / 1 / MAX / 越界。
    fn page_combos(total: usize, n: usize) -> Vec<(String, usize, usize)> {
        let mut rng = StdRng::seed_from_u64(0x1401_2026);
        let mut out = Vec::with_capacity(n);
        for k in 0..n {
            let limit = match k % 6 {
                0 => 50,
                1 => 500,
                2 => usize::MAX,
                3 => 0,
                4 => 1,
                _ => rng.gen_range(0..300),
            };
            let offset = match k % 5 {
                0 => 0,
                1 => rng.gen_range(0..300),
                2 => total.saturating_sub(1),
                3 => total,
                _ => total + 7,
            };
            out.push((SORTS[k % SORTS.len()].to_string(), limit, offset));
        }
        out
    }

    /// 宽夹具：`artists × albums_per × tracks_per`，名字大小写混排、`added_at` 大量并列。
    ///
    /// `build_lib` 的艺术家只有 5 组、专辑只有 25 组（`artists[i % 6]` 决定了上限），
    /// 拿它压 artists 分页等于只测了很小的一片；这里单独造一个宽的，
    /// 让 `limit=1 / 50 / MAX`、`offset=total-1 / total / total+7` 真的跨过边界。
    fn wide_lib(tag: &str, artists: usize, albums_per: usize, tracks_per: usize) -> Library {
        let dir = tmpdir(&format!("t140-wide-{tag}"));
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        let mut n = 0usize;
        for a in 0..artists {
            // 大小写混排：偶数行小写、奇数行原样，排序必须按小写比较。
            let artist = if a % 2 == 0 {
                format!("Artist {}", a / 2)
            } else {
                format!("artist {}", a / 2)
            };
            for b in 0..albums_per {
                let album = if b % 2 == 0 {
                    format!("Album {a}-{b}")
                } else {
                    format!("album {a}-{b}")
                };
                for t in 0..tracks_per {
                    db.upsert_track(Track {
                        id: format!("w{n}"),
                        root: "D:/Music".to_string(),
                        rel_path: format!("{artist}/{album}/{t}.flac"),
                        path: format!("D:/Music/{artist}/{album}/{t}.flac"),
                        // 标题保持唯一：宽夹具要的是「多专辑/多艺术家」，
                        // 若撞上 store 的去重键会留下 hidden，专辑数就不受控了。
                        title: format!("Track {a}-{b}-{t}"),
                        artist: artist.clone(),
                        album: album.clone(),
                        genre: "Rock".to_string(),
                        duration: 100 + (t as i32) * 3,
                        bitrate: 320_000,
                        format: "flac".to_string(),
                        // 只取 3 个值：并列元素很多，稳定排序的并列分支才被测到。
                        added_at: 1_700_000_000 + ((a + b) % 3) as i64,
                        ..Default::default()
                    });
                    n += 1;
                }
            }
        }
        db.reindex();
        eprintln!("T140|fixture|wide|tracks={n}|artists={artists}|albums={}", artists * albums_per);
        Library::new(db)
    }

    /// 主闸门①：albums / artists 各 200 组 + search 125 组，逐组比 JSON 字节。
    #[test]
    fn albums_artists_search_match_reference_impl() {
        let lib = build_lib(env_usize("T140_N", 900));
        // 宽夹具专压 albums / artists 的分页与并列排序。
        let wide = wide_lib("w", 40, 3, 4);
        let n_albums = lib.db().albums().len();
        let n_artists = lib.db().artists().len();
        assert!(
            n_albums > 20 && n_artists >= 5,
            "夹具太小（albums={n_albums}, artists={n_artists}）"
        );
        let w_albums = wide.db().albums().len();
        let w_artists = wide.db().artists().len();
        // 注意：`Artist 0` 与 `artist 0` 会归到同一个艺术家（`norm_key` 全小写），
        // 所以 40 行只产出 20 组艺术家 —— 大小写归并本身就是被测行为之一。
        assert!(
            w_albums > 100 && w_artists >= 20,
            "宽夹具太小（albums={w_albums}, artists={w_artists}）"
        );

        let mut album_pages = 0;
        for (tag, target, total) in [("real", &lib, n_albums), ("wide", &wide, w_albums)] {
            for (k, (sort, limit, offset)) in page_combos(total, 200).iter().enumerate() {
                let new = target.albums(sort, *limit, *offset);
                let old = reference_albums(target, sort, *limit, *offset);
                assert_eq!(
                    json_of(&new),
                    json_of(&old),
                    "albums[{tag}] combo #{k}（sort={sort}, limit={limit}, offset={offset}）不一致"
                );
                if !new.items.is_empty() {
                    album_pages += 1;
                }
            }
        }

        let mut artist_pages = 0;
        for (tag, target, total) in [("real", &lib, n_artists), ("wide", &wide, w_artists)] {
            for (k, (sort, limit, offset)) in page_combos(total, 200).iter().enumerate() {
                let new = target.artists(sort, *limit, *offset);
                let old = reference_artists(target, sort, *limit, *offset);
                assert_eq!(
                    json_of(&new),
                    json_of(&old),
                    "artists[{tag}] combo #{k}（sort={sort}, limit={limit}, offset={offset}）不一致"
                );
                if !new.items.is_empty() {
                    artist_pages += 1;
                }
            }
        }

        // 搜索：空串 / 大小写 / 中文 / 标点 / 首字母 / 无命中。
        let needles = [
            "", " ", "night", "NIGHT", "Night", "夜", "夜曲", "nova", "Nova", "remix", "Remix",
            "song (remix)", "SONG (remix)", "a", "Über", "über", "，", "(remix)", "zzz", "zjl",
            "intro", "unknown-artist", "The_River", "_", "city lights",
        ];
        let caps = [0usize, 1, 5, 100, usize::MAX];
        let mut searched = 0;
        for (i, needle) in needles.iter().enumerate() {
            for (j, cap) in caps.iter().enumerate() {
                let new = lib.search(needle, *cap);
                let old = reference_search(&lib, needle, *cap);
                assert_eq!(
                    json_of(&new),
                    json_of(&old),
                    "search 不一致（needle={needle:?}, cap={cap}，组合 {i}/{j}）"
                );
                if !new.tracks.is_empty() || !new.albums.is_empty() || !new.artists.is_empty() {
                    searched += 1;
                }
            }
        }
        assert!(searched > 40, "搜索命中组合太少（{searched}），覆盖不足");
        eprintln!(
            "T140|oracle|tracks={}|albums={n_albums}|artists={n_artists}|wide_albums={w_albums}|wide_artists={w_artists}|album_pages={album_pages}/400|artist_pages={artist_pages}/400|search_combos={}|hits={searched}|diff=0",
            lib.db().tracks().len(),
            needles.len() * caps.len()
        );
    }

    /// 主闸门②：真实 5000 首夹具上，首屏与末屏的 JSON 逐字节相同。
    ///
    /// 用 `wide_lib(50, 20, 5)` = 5000 首 / 1000 专辑 / 25 艺术家：
    /// `build_lib` 的专辑名只有 7 种（受夹具数组限制），5000 首也只有 25 个专辑，
    /// 拿它测分页测不到东西。
    #[test]
    fn albums_first_and_last_page_bytes_match_on_5000() {
        let n = env_usize("T140_BIG_N", 5000);
        let artists = env_usize("T140_BIG_ARTISTS", 50);
        let albums_per = env_usize("T140_BIG_ALBUMS", 20);
        let tracks_per = (n / (artists * albums_per)).max(1);
        let lib = wide_lib("big", artists, albums_per, tracks_per);
        let n_tracks = lib.db().tracks().len();
        let total = lib.db().albums().len();
        assert!(total > 100, "夹具专辑数只有 {total}，覆盖不够");
        let cases: [(&str, usize, usize); 6] = [
            ("name", 50, 0),
            ("name", 50, total.saturating_sub(50)),
            ("artist", 50, 0),
            ("artist", 50, total.saturating_sub(50)),
            ("recent", 50, 0),
            ("recent", 50, total.saturating_sub(50)),
        ];
        for (sort, limit, offset) in cases {
            let new = lib.albums(sort, limit, offset);
            let old = reference_albums(&lib, sort, limit, offset);
            assert_eq!(
                json_of(&new),
                json_of(&old),
                "albums 逐字节不一致（sort={sort}, limit={limit}, offset={offset}）"
            );
        }
        let at = lib.db().artists().len();
        for sort in ["name", "albumCount", "trackCount"] {
            for offset in [0usize, at.saturating_sub(50)] {
                assert_eq!(
                    json_of(&lib.artists(sort, 50, offset)),
                    json_of(&reference_artists(&lib, sort, 50, offset)),
                    "artists 逐字节不一致（sort={sort}, offset={offset}）"
                );
            }
        }
        eprintln!("T140|bytes|tracks={n_tracks}|albums={total}|artists={at}|pages=12|diff=0");
    }

    // ── 四条写路径的失效测试 ────────────────────────────────────────────────

    fn tiny(tag: &str, n: usize) -> Library {
        let dir = tmpdir(&format!("t140-{tag}"));
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        for i in 0..n {
            db.upsert_track(Track {
                id: format!("t{i}"),
                root: "D:/Music".to_string(),
                rel_path: format!("A/{i}.flac"),
                path: format!("D:/Music/A/{i}.flac"),
                title: format!("歌 {i}"),
                artist: "甲".to_string(),
                album: "同名专辑".to_string(),
                duration: 100,
                bitrate: 320_000,
                format: "flac".to_string(),
                added_at: 1_700_000_000 + i as i64,
                ..Default::default()
            });
        }
        db.reindex();
        Library::new(db)
    }

    /// t167：`/api/folders` 空 `path` 必须列出 root 这一层。
    /// 2026-12-16 线上事故：handler 把空 path 填成 `root`（`/music`），
    /// `normalize_sub` 后变 `music`，拿 `music/` 当 rel_path 前缀一条也匹配不上。
    #[test]
    fn folder_view_empty_sub_lists_root_level() {
        let lib = tiny("folders", 2);
        let v = lib.folder_view("D:/Music", "");
        assert_eq!(v.dirs.len(), 1, "根下应列出子目录 A");
        assert_eq!(v.dirs[0].name, "A");
        assert_eq!(v.dirs[0].track_count, 2);
        assert!(v.tracks.is_empty(), "两层深的曲目不该直接列在根层");

        let sub = lib.folder_view("D:/Music", "A");
        assert_eq!(sub.tracks.len(), 2, "进到 A 应看到 2 首");
        assert!(sub.dirs.is_empty());
    }

    fn album_count_of(lib: &Library, album: &str) -> i32 {
        lib.albums("name", usize::MAX, 0)
            .items
            .into_iter()
            .find(|a| a.name == album)
            .map(|a| a.track_count)
            .unwrap_or(0)
    }

    /// 写路径 1：`upsert_track` + `reindex` 之后，列表/专辑计数/搜索立刻变。
    #[test]
    fn index_refreshes_after_upsert_and_reindex() {
        let lib = tiny("upsert", 3);
        assert_eq!(album_count_of(&lib, "同名专辑"), 3);
        assert!(lib.search("歌 9", 0).tracks.is_empty());

        lib.db().upsert_track(Track {
            id: "t-new".to_string(),
            root: "D:/Music".to_string(),
            rel_path: "B/9.flac".to_string(),
            path: "D:/Music/B/9.flac".to_string(),
            title: "歌 9".to_string(),
            artist: "乙".to_string(),
            album: "新专辑".to_string(),
            duration: 100,
            bitrate: 320_000,
            format: "flac".to_string(),
            added_at: 1_700_000_100,
            ..Default::default()
        });
        lib.db().reindex();

        assert_eq!(album_count_of(&lib, "新专辑"), 1, "新专辑没出现在 albums");
        assert_eq!(album_count_of(&lib, "同名专辑"), 3);
        let hit = lib.search("歌 9", 0);
        assert_eq!(hit.tracks.len(), 1, "新曲目没进搜索");
        assert_eq!(hit.tracks[0].track.id, "t-new");
        // 注意 `/api/search` 的 artists 是**按艺术家名**命中的（不是按曲目），
        // 所以这里用名字查，别用曲名 —— 用曲名断言是测试自己的坑。
        assert_eq!(lib.artists("name", usize::MAX, 0).total, 2, "新艺术家没进 artists");
        assert_eq!(lib.search("乙", 0).artists.len(), 1, "按艺术家名搜不到新艺术家");
        assert_eq!(lib.search("乙", 0).tracks.len(), 1, "按艺术家名搜不到新曲目");
    }

    /// 写路径 2：`remove_track` 之后，列表与专辑计数立刻少一条（不能「删了还在」）。
    #[test]
    fn index_refreshes_after_remove_track() {
        let lib = tiny("remove", 4);
        assert_eq!(album_count_of(&lib, "同名专辑"), 4);
        assert_eq!(lib.search("歌 2", 0).tracks.len(), 1);

        assert!(lib.db().remove_track("t2"));
        assert_eq!(album_count_of(&lib, "同名专辑"), 3, "删歌后专辑计数没变");
        assert!(lib.search("歌 2", 0).tracks.is_empty(), "删歌后还能搜到");
        assert_eq!(lib.artists("name", usize::MAX, 0).items[0].track_count, 3);
        let ids: Vec<String> = lib
            .tracks(&TrackQuery {
                limit: usize::MAX,
                ..Default::default()
            })
            .items
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert!(!ids.contains(&"t2".to_string()));
    }

    /// 写路径 3：`prune`（扫描收尾的 retain 删除）之后索引同步。
    #[test]
    fn index_refreshes_after_prune() {
        let lib = tiny("prune", 5);
        assert_eq!(album_count_of(&lib, "同名专辑"), 5);
        let seen: std::collections::HashSet<String> = (0..2)
            .map(|i| tingyu_core::store::track_key("D:/Music", &format!("A/{i}.flac")))
            .collect();
        assert_eq!(lib.db().prune(&seen), 3);
        assert_eq!(album_count_of(&lib, "同名专辑"), 2, "prune 后专辑计数没变");
        assert!(lib.search("歌 4", 0).tracks.is_empty(), "prune 后还能搜到");
        assert_eq!(lib.search("歌", 0).tracks.len(), 2);
    }

    /// 写路径 4：`set_settings`（dedupe 切换 → hidden 重算）之后可见性与计数立刻变。
    #[test]
    fn index_refreshes_after_set_settings_hidden_change() {
        let dir = tmpdir("t140-settings");
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        assert!(db.settings().dedupe, "新库默认 dedupe=true");
        for (id, bitrate, title) in [
            ("hi", 320_000, "重复歌"),
            ("lo", 128_000, "重复歌"),
            ("other", 320_000, "别的歌"),
        ] {
            db.upsert_track(Track {
                id: id.to_string(),
                root: "D:/Music".to_string(),
                rel_path: format!("A/{id}.flac"),
                path: format!("D:/Music/A/{id}.flac"),
                title: title.to_string(),
                artist: "甲".to_string(),
                album: "同名专辑".to_string(),
                duration: 100,
                bitrate,
                format: "flac".to_string(),
                added_at: 1_700_000_000,
                ..Default::default()
            });
        }
        db.reindex();
        let lib = Library::new(db);
        assert_eq!(
            lib.search("重复歌", 0).tracks.len(),
            1,
            "dedupe=true 应只留一条"
        );
        assert_eq!(album_count_of(&lib, "同名专辑"), 2);

        let mut s = lib.db().settings();
        s.dedupe = false;
        lib.db().set_settings(s);
        assert_eq!(
            lib.search("重复歌", 0).tracks.len(),
            2,
            "关掉 dedupe 后 hidden 没刷新"
        );
        assert_eq!(album_count_of(&lib, "同名专辑"), 3);

        let mut s = lib.db().settings();
        s.dedupe = true;
        lib.db().set_settings(s);
        assert_eq!(
            lib.search("重复歌", 0).tracks.len(),
            1,
            "开回 dedupe 后 hidden 没刷新"
        );
        assert_eq!(album_count_of(&lib, "同名专辑"), 2);
    }
    fn p50_p95<F: FnMut()>(iters: usize, mut f: F) -> (f64, f64) {
        for _ in 0..20 {
            f();
        }
        let mut us: Vec<u128> = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t0 = std::time::Instant::now();
            f();
            us.push(t0.elapsed().as_micros());
        }
        us.sort_unstable();
        let pick = |p: f64| us[((us.len() as f64 * p) as usize).min(us.len() - 1)] as f64 / 1000.0;
        (pick(0.50), pick(0.95))
    }

    /// t140 性能对照（手动跑，release）。
    ///
    /// ```bash
    /// cargo test -p tingyu-server --release --locked --bin tingyu t140_perf -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn t140_perf_albums_artists_search_tracks() {
        let iters = env_usize("T140_PERF_ITERS", 300);
        let lib = wide_lib("perf", 50, 20, 5); // 5000 首 / 1000 专辑 / 25 艺术家
        let n = lib.db().tracks().len();
        assert!(n >= 5000, "性能夹具只有 {n} 首");

        let cases: [(&str, Box<dyn Fn(&Library) -> usize>, Box<dyn Fn(&Library) -> usize>); 4] = [
            (
                "albums.name50",
                Box::new(|l| json_of(&l.albums("name", 50, 0)).len()),
                Box::new(|l| json_of(&reference_albums(l, "name", 50, 0)).len()),
            ),
            (
                "albums.recent50",
                Box::new(|l| json_of(&l.albums("recent", 50, 0)).len()),
                Box::new(|l| json_of(&reference_albums(l, "recent", 50, 0)).len()),
            ),
            (
                "artists.name50",
                Box::new(|l| json_of(&l.artists("name", 50, 0)).len()),
                Box::new(|l| json_of(&reference_artists(l, "name", 50, 0)).len()),
            ),
            (
                "search.track",
                Box::new(|l| json_of(&l.search("track 1", 100)).len()),
                Box::new(|l| json_of(&reference_search(l, "track 1", 100)).len()),
            ),
        ];
        for (name, new_f, old_f) in cases {
            let (np50, np95) = p50_p95(iters, || {
                std::hint::black_box(new_f(&lib));
            });
            let (op50, op95) = p50_p95(iters, || {
                std::hint::black_box(old_f(&lib));
            });
            eprintln!(
                "T140|perf|case={name}|n={n}|iters={iters}|new_p50={np50:.3}|new_p95={np95:.3}|old_p50={op50:.3}|old_p95={op95:.3}|x={:.2}",
                op50 / np50
            );
        }

        // tracks500：把「整份 clone / 筛+排 / 页内 clone / 序列化」拆开量，
        // 决定还值不值得动（任务要求：先量三段占比再动）。
        let q = TrackQuery {
            limit: 500,
            ..Default::default()
        };
        let (clone_all, _) = p50_p95(iters, || {
            std::hint::black_box(lib.db().tracks());
        });
        let (filter_sort, _) = p50_p95(iters, || {
            let mut items = lib.db().visible_tracks();
            items.retain(|t| lib.matches(t, &q));
            sort_tracks(&mut items, &q.sort);
            std::hint::black_box(&items);
        });
        let (new_page, _) = p50_p95(iters, || {
            std::hint::black_box(lib.tracks(&q));
        });
        let page = lib.tracks(&q);
        let (serde, _) = p50_p95(iters, || {
            std::hint::black_box(json_of(&page));
        });
        eprintln!(
            "T140|seg|tracks500|n={n}|clone_all={clone_all:.3}|filter_sort={filter_sort:.3}|new_page_total={new_page:.3}|page_serde={serde:.3}"
        );
    }

    // ── t148 `/api/search` 的歌单命中 ─────────────────────────────────────

    /// 造一个歌单。`Library` 只有读路径，写歌单要走 `Db` 的数据面。
    fn playlist(id: &str, name: &str, updated_at: i64, ids: &[&str]) -> Playlist {
        Playlist {
            id: id.to_string(),
            name: name.to_string(),
            owner: "admin".to_string(),
            track_ids: ids.iter().map(|s| s.to_string()).collect(),
            updated_at,
            ..Default::default()
        }
    }

    fn push_playlist(lib: &Library, p: Playlist) {
        lib.db().write().data.playlists.push(p);
    }

    /// ①按歌单名命中。
    #[test]
    fn search_playlists_hits_by_name() {
        let lib = tiny("pl-hit", 3);
        push_playlist(&lib, playlist("p1", "同花顺进行曲", 100, &["t0", "t1"]));
        push_playlist(&lib, playlist("p2", "夜曲合集", 200, &["t2"]));

        let hits = lib.search_playlists("同花顺", 100);
        assert_eq!(hits.len(), 1, "只该命中歌单名包含「同花顺」的那一个");
        assert_eq!(hits[0].id, "p1");
        assert_eq!(hits[0].name, "同花顺进行曲");
        assert_eq!(hits[0].owner, "admin");
        assert_eq!(hits[0].track_count, 2);
        assert_eq!(hits[0].matched, "name", "命中的列是 name");
    }

    /// ②大小写/首尾空格归一命中（与 `matches()` 同一口径）。
    #[test]
    fn search_playlists_normalizes_case_and_outer_spaces() {
        let lib = tiny("pl-norm", 1);
        push_playlist(&lib, playlist("p1", "Midnight Drive", 100, &["t0"]));
        for q in ["midnight", "MIDNIGHT", "  Midnight  ", "night dri"] {
            assert_eq!(
                lib.search_playlists(q, 100).len(),
                1,
                "query {q:?} 该命中「Midnight Drive」"
            );
        }
        // 与 `matches()` 一致：只 trim 首尾 + to_lowercase，**不折叠中间空白**。
        assert!(
            lib.search_playlists("mid night", 100).is_empty(),
            "中间空格不该被当成归一化目标"
        );
    }

    /// ③无命中回空数组（含「一个歌单都没有」与空关键词）。
    #[test]
    fn search_playlists_no_hit_is_empty() {
        let lib = tiny("pl-none", 1);
        push_playlist(&lib, playlist("p1", "同花顺进行曲", 100, &[]));
        assert!(lib.search_playlists("zzz", 100).is_empty());
        assert!(lib.search_playlists("   ", 100).is_empty(), "空关键词回空");

        let empty = tiny("pl-empty", 0);
        assert!(
            empty.search_playlists("同花顺", 100).is_empty(),
            "没有歌单时回空数组，不是 panic"
        );
    }

    /// ④`trackCount` 把「path 为空但在线」的曲目算进去，悬空 id 不算。
    ///
    /// 对应 2026-12-15 的事故：在线虚拟曲目 `path` 为空，任何「按文件是否存在」
    /// 的过滤都会把它们当成不存在 —— 这里只按 id 是否在库里判。
    #[test]
    fn search_playlist_track_count_counts_online_tracks() {
        let lib = tiny("pl-online", 2);
        lib.db().upsert_track(Track {
            id: "on00000000000001".to_string(),
            title: "游京 (奋斗进行曲)".to_string(),
            artist: "DJ筱轩".to_string(),
            online_source: "netease".to_string(),
            ..Default::default() // root / rel_path / path 全空 = 在线虚拟曲目
        });
        lib.db().reindex();

        push_playlist(
            &lib,
            playlist("p1", "同花顺进行曲", 100, &["t0", "on00000000000001", "gone"]),
        );
        let hits = lib.search_playlists("同花顺", 100);
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].track_count, 2,
            "path 为空的在线曲目必须算进 trackCount，悬空 id 不算"
        );
    }

    /// ⑤排序：完全相等 > 前缀 > 包含，同档 `updatedAt` 降序；上限与 tracks 一致。
    #[test]
    fn search_playlists_orders_exact_prefix_contains_then_updated_at() {
        let lib = tiny("pl-order", 0);
        push_playlist(&lib, playlist("p-contains", "我的夜曲收藏", 900, &[]));
        push_playlist(&lib, playlist("p-exact", "夜曲", 100, &[]));
        push_playlist(&lib, playlist("p-prefix-new", "夜曲 remix", 800, &[]));
        push_playlist(&lib, playlist("p-prefix-old", "夜曲 live", 200, &[]));

        let ids: Vec<String> = lib
            .search_playlists("夜曲", 100)
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(
            ids,
            vec!["p-exact", "p-prefix-new", "p-prefix-old", "p-contains"],
            "名称完全相等 > 前缀命中 > 包含命中；同级按 updatedAt 降序"
        );

        let capped: Vec<String> = lib
            .search_playlists("夜曲", 2)
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(capped, vec!["p-exact", "p-prefix-new"], "cap 与 tracks 一样截断");
    }

    /// 封面口径：显式 cover 优先，其次第一首带 coverKey 的曲目，再其次在线封面。
    #[test]
    fn search_playlist_cover_matches_list_page_rules() {
        let lib = tiny("pl-cover", 2);
        let mut explicit = playlist("p-exp", "显式封面", 300, &["t0"]);
        explicit.cover = "https://example.com/a.jpg".to_string();
        push_playlist(&lib, explicit);

        lib.db().upsert_track(Track {
            id: "t-covered".to_string(),
            root: "D:/Music".to_string(),
            rel_path: "A/c.flac".to_string(),
            path: "D:/Music/A/c.flac".to_string(),
            title: "有封面".to_string(),
            cover_key: "ck-1".to_string(),
            ..Default::default()
        });
        lib.db().reindex();
        push_playlist(&lib, playlist("p-key", "封面取曲目", 200, &["t-covered"]));
        push_playlist(&lib, playlist("p-none", "没有封面", 100, &["t0"]));

        let hits = lib.search_playlists("封面", 100);
        let by_id = |id: &str| hits.iter().find(|h| h.id == id).unwrap().cover.clone();
        assert_eq!(
            by_id("p-exp"),
            "/api/proxy/image?url=https%3A%2F%2Fexample.com%2Fa.jpg"
        );
        assert_eq!(by_id("p-key"), "/api/cover/ck-1");
        assert_eq!(by_id("p-none"), "");
    }

    /// 歌手没有自己的封面时，用他名下第一张有封面的专辑兜底（在线专辑封面也算）。
    #[test]
    fn artist_cover_falls_back_to_album_cover() {
        let dir = tmpdir("artist-cover");
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        db.upsert_track(Track {
            id: "t-online".to_string(),
            path: "D:/Music/在线/a.flac".to_string(),
            rel_path: "在线/a.flac".to_string(),
            root: "D:/Music".to_string(),
            title: "夜曲".to_string(),
            artist: "周杰伦".to_string(),
            album: "十一月的萧邦".to_string(),
            // 本地文件没有 cover_key，但下载/在线元数据里带了在线封面
            online_cover: "https://p1.music.126.net/abc.jpg".to_string(),
            ..Default::default()
        });
        db.reindex();
        let lib = Library::new(db);

        // 专辑层：先用在线封面兜底
        let album = lib.albums("name", 10, 0).items.remove(0);
        assert!(album.cover.contains("/api/proxy/image?url="));
        // 歌手层：cover_key 为空，靠 artist_cover_fallback 拿专辑封面
        let ar = lib
            .artists("name", 10, 0)
            .items
            .into_iter()
            .find(|a| a.name == "周杰伦")
            .unwrap();
        assert!(ar.cover_key.is_empty(), "该夹具里歌手本身没有独立封面 key");
        let fb = lib.artist_cover_fallback("周杰伦").expect("应回退到专辑封面");
        assert!(fb.starts_with("/api/proxy/image?url="), "回退值应是代理地址：{fb}");
        assert!(lib.artist_cover_fallback("查无此人").is_none());
    }

    // ── 歌单已下载曲目本地化（用户反馈：歌单里已下载的歌曲消失） ─────────────

    /// 回归：歌单 22 首在线曲目，其中 14 首下载落地后 reindex 会把虚拟曲目置
    /// `hidden`。`visible_tracks_by_ids` 必须先映射到本地曲目再判 hidden，
    /// 歌单详情仍应是 22 首且已下载条目带本地 path；歌单详情与收藏同口径。
    #[test]
    fn visible_tracks_by_ids_keeps_playlist_22_after_download() {
        let dir = tmpdir("pl-local-22");
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        let total = 22usize;
        let downloaded = 14usize;
        let mut playlist_ids: Vec<String> = Vec::new();
        for i in 0..total {
            let vid = format!("on{i:014}");
            db.upsert_track(Track {
                id: vid.clone(),
                title: format!("同花顺进行曲 {i}"),
                artist: "DJ".to_string(),
                online_source: "netease".to_string(),
                online_id: format!("oid{i}"),
                ..Default::default()
            });
            playlist_ids.push(vid);
        }

        // 模拟下载落地：14 首本地文件入库 + 写 online_refs 映射。
        let mut local_paths: Vec<String> = Vec::new();
        for i in 0..downloaded {
            let file = dir.join(format!("downloaded-{i}.flac"));
            std::fs::write(&file, b"FLAC").unwrap();
            let path = file.to_string_lossy().to_string();
            db.upsert_track(Track {
                id: format!("local{i:02}"),
                root: dir.to_string_lossy().to_string(),
                rel_path: format!("downloaded-{i}.flac"),
                path: path.clone(),
                title: format!("同花顺进行曲 {i}"),
                artist: "DJ".to_string(),
                format: "flac".to_string(),
                ..Default::default()
            });
            assert!(db.set_online_ref("netease", &format!("oid{i}"), &path));
            local_paths.push(path);
        }
        db.reindex();

        for i in 0..downloaded {
            assert!(
                db.track(&playlist_ids[i]).unwrap().hidden,
                "第 {i} 首下载落地后虚拟曲目应被 reindex 置 hidden"
            );
        }
        assert!(
            !db.track(&playlist_ids[downloaded]).unwrap().hidden,
            "未下载虚拟曲目不应 hidden"
        );

        let lib = Library::new(db.clone());
        let got = lib.visible_tracks_by_ids(&playlist_ids);
        assert_eq!(
            got.len(),
            22,
            "下载 14 首后歌单仍应 22 首，而不是只剩 8 首（got={:?}）",
            got.iter().map(|t| &t.id).collect::<Vec<_>>()
        );
        for i in 0..downloaded {
            assert_eq!(got[i].id, format!("local{i:02}"), "第 {i} 首应映射到本地曲目");
            assert_eq!(got[i].path, local_paths[i], "映射后的本地 path 应非空且正确");
            assert!(!got[i].path.trim().is_empty(), "已下载条目 path 必须非空");
            assert!(
                got[i].online_source.is_empty() && got[i].online_id.is_empty(),
                "替换成本地曲目后应清空在线身份"
            );
        }
        for i in downloaded..total {
            assert_eq!(got[i].id, playlist_ids[i], "未下载虚拟曲目保持原样");
            assert!(got[i].is_virtual(), "未下载曲目仍是虚拟曲目");
        }

        // 歌单详情（`Collections::detail`）走同一链路：22 首、本地 path 非空。
        let coll = crate::domain::collections::Collections::new(db.clone());
        {
            let mut g = db.write();
            g.data.playlists.push(Playlist {
                id: "pl-tonghuashun".to_string(),
                name: "同花顺进行曲".to_string(),
                owner: "admin".to_string(),
                track_ids: playlist_ids.clone(),
                ..Default::default()
            });
        }
        let detail = coll.detail("pl-tonghuashun", "admin", true).expect("歌单应存在");
        assert_eq!(detail.tracks.len(), 22, "歌单详情也应保留全部 22 首");
        assert_eq!(detail.tracks[0].id, "local00");
        assert_eq!(detail.tracks[0].path, local_paths[0]);
        assert!(detail.tracks[0].online_id.is_empty());

        // 收藏同口径：收藏的虚拟曲目下载后应返回本地曲目，而不是因 hidden 消失。
        assert!(coll.set_favorite("admin", &playlist_ids[1], true));
        let favs = coll.favorites("admin");
        assert_eq!(favs.items.len(), 1, "收藏的已下载曲目不应消失");
        assert_eq!(favs.items[0].id, "local01");
        assert_eq!(favs.items[0].path, local_paths[1]);
        assert!(favs.items[0].online_id.is_empty());
    }

    /// 兜底：没有 `online_refs` 映射时，hidden 虚拟曲目只要库里存在同源同 id
    /// 且带本地文件的曲目，也应映射为本地曲目；真正无本地副本的 hidden 过滤掉。
    #[test]
    fn visible_tracks_by_ids_maps_hidden_virtual_via_same_origin_fallback() {
        let dir = tmpdir("pl-fallback");
        let file = dir.join("fallback.flac");
        std::fs::write(&file, b"FLAC").unwrap();
        let path = file.to_string_lossy().to_string();
        let db = std::sync::Arc::new(Db::open(&dir).unwrap());
        db.upsert_track(Track {
            id: "on-fb".to_string(),
            title: "晴天".to_string(),
            online_source: "netease".to_string(),
            online_id: "fb-1".to_string(),
            ..Default::default()
        });
        db.upsert_track(Track {
            id: "local-fb".to_string(),
            root: dir.to_string_lossy().to_string(),
            rel_path: "fallback.flac".to_string(),
            path: path.clone(),
            title: "晴天".to_string(),
            format: "flac".to_string(),
            // 老数据：本地曲目自带在线身份，没有 online_refs 映射。
            online_source: "netease".to_string(),
            online_id: "fb-1".to_string(),
            ..Default::default()
        });
        db.reindex();
        {
            let mut g = db.write();
            let v = g.data.tracks.iter_mut().find(|t| t.id == "on-fb").unwrap();
            v.hidden = true;
        }
        let lib = Library::new(db.clone());
        let got = lib.visible_tracks_by_ids(&["on-fb".to_string()]);
        assert_eq!(got.len(), 1, "hidden 虚拟曲目能映射本地时不能被丢掉");
        assert_eq!(got[0].id, "local-fb");
        assert_eq!(got[0].path, path);
        assert!(got[0].online_source.is_empty() && got[0].online_id.is_empty());

        // 无本地副本的 hidden 虚拟曲目 + hidden 本地副本仍须过滤。
        db.upsert_track(Track {
            id: "on-missing".to_string(),
            title: "没下载".to_string(),
            online_source: "netease".to_string(),
            online_id: "missing-1".to_string(),
            hidden: true,
            ..Default::default()
        });
        db.upsert_track(Track {
            id: "local-hidden".to_string(),
            path: dir.join("hidden.flac").to_string_lossy().to_string(),
            title: "重复副本".to_string(),
            hidden: true,
            ..Default::default()
        });
        let got = lib.visible_tracks_by_ids(&[
            "on-missing".to_string(),
            "local-hidden".to_string(),
            "local-fb".to_string(),
        ]);
        assert_eq!(
            got.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["local-fb"],
            "真正缺失/未下载隐藏曲目与 hidden 本地副本仍应被过滤"
        );
    }
