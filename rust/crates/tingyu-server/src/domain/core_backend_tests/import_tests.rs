    use super::*;
    use crate::domain::online::OnlineBackend;

    pub(super) fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("tingyu-cb-{tag}-{}-{stamp}", std::process::id()))
    }

    /// 建一份真 `CoreOnline`（不联网）+ 可选曲库句柄。
    pub(super) async fn backend(
        tag: &str,
        with_db: bool,
    ) -> (CoreBackend, std::path::PathBuf, Option<Arc<Db>>) {
        let dir = tmp_dir(tag);
        let online = CoreOnline::new(tingyu_core::online::OnlineConfig {
            data_dir: dir.join("data"),
            download_dir: dir.join("data").join("downloads"),
            concurrency: 1,
            lx: tingyu_core::online::LxConfig::default(),
        })
        .await
        .expect("建 CoreOnline");
        let mut backend = CoreBackend::new(Arc::new(online));
        let db = if with_db {
            let db = Arc::new(Db::open(dir.join("lib")).expect("建库"));
            backend = backend.with_deps(ScrapeDeps::new(
                db.clone(),
                super::tests_scrape::shared_covers(dir.join("covers")),
                dir.join("lyrics"),
            ));
            Some(db)
        } else {
            None
        };
        (backend, dir, db)
    }

    fn pending(id: &str, status: &str, local: &str, target: &str, err: &str) -> Pending {
        Pending {
            id: id.to_string(),
            track_id: id.to_string(),
            target: target.to_string(),
            status: status.to_string(),
            local_track_id: local.to_string(),
            error: err.to_string(),
            name: "歌".to_string(),
            ..Default::default()
        }
    }

    /// 脚本导入/导出包（`/api/lx/scripts/export|import`）：本地备份与迁机用。
    #[tokio::test]
    async fn lx_export_import_round_trip_restores_scripts_and_enabled_flags() {
        let (be, dir, _db) = backend("lxexport", false).await;
        let code = r#"/*!
 * @name 备份测试脚本
 * @version 1.0.0
 * @author test
 */
const sources = {
  wy: { name: '网易云音乐', actions: ['musicUrl'], qualitys: ['320k', 'flac'] },
  kw: { name: '酷我音乐', actions: ['musicUrl'], qualitys: ['320k'] },
};
lx.on(lx.EVENT_NAMES.request, ({ action }) => {
  if (action === 'musicUrl') return 'https://example.com/test.mp3';
  return null;
});
lx.send(lx.EVENT_NAMES.inited, { status: true, sources });
"#;
        let store = &be.core.lx.store;
        let entry = store
            .add_with_url(code, Some("备份测试脚本"), None, "https://example.com/s.js")
            .unwrap();
        let decl = be
            .core
            .lx
            .list_script(None, Some(code))
            .await
            .expect("测试脚本应能被宿主解析声明");
        store.update_decl(&entry.id, &decl).unwrap();
        store.set_enabled(&entry.id, "wy", true).unwrap();
        store.set_enabled(&entry.id, "kw", false).unwrap();

        let pack = be.call("lx.scripts.export", &json!({})).await.unwrap();
        assert_eq!(pack["format"], "tingyu-lx-scripts");
        assert_eq!(pack["count"], 1);
        let scripts = pack["scripts"].as_array().unwrap();
        assert_eq!(scripts.len(), 1);
        assert_eq!(scripts[0]["name"], "备份测试脚本");
        assert_eq!(scripts[0]["url"], "https://example.com/s.js");
        assert_eq!(scripts[0]["enabled"]["wy"], true);
        assert_eq!(scripts[0]["enabled"]["kw"], false);
        assert!(scripts[0]["script"].as_str().unwrap().contains("EVENT_NAMES"));

        // 删掉本地脚本后导入导出包 → 脚本正文、来源地址、启用平台都回来
        store.delete(&entry.id).unwrap();
        assert!(store.list().unwrap().is_empty());
        let imported = be.call("lx.scripts.import", &pack).await.unwrap();
        assert_eq!(imported["imported"], 1);
        assert_eq!(imported["updated"], 0);
        assert_eq!(imported["failed"].as_array().unwrap().len(), 0);
        let list = store.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "备份测试脚本");
        assert_eq!(list[0].url, "https://example.com/s.js");
        assert!(list[0].is_enabled("wy"));
        assert!(!list[0].is_enabled("kw"));
        assert!(store.script_path(&list[0].id).exists());

        // 同名脚本再次导入 → 替换正文而不是多出一份
        let again = be.call("lx.scripts.import", &pack).await.unwrap();
        assert_eq!(again["imported"], 0);
        assert_eq!(again["updated"], 1);
        assert_eq!(store.list().unwrap().len(), 1);

        // 空包要报错，不能静默成功
        let empty = be.call("lx.scripts.import", &json!({"scripts": []})).await;
        assert!(empty.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_job_shape_matches_web_import_job() {
        let list = vec![
            pending("a", Pending::STATUS_DONE, "t1", "playlist:pl-1", ""),
            pending("b", Pending::STATUS_FAILED, "", "playlist:pl-1", "403 防盗链"),
            pending("c", Pending::STATUS_PENDING, "", "playlist:pl-1", ""),
            // 别的歌单 / 别的目标不该被算进这条作业
            pending("d", Pending::STATUS_DONE, "t9", "playlist:pl-2", ""),
            pending("e", Pending::STATUS_DONE, "t9", "fav", ""),
        ];
        let v = import_job_value("pl-1", &list);
        // 字段与 tingyu-web/src/api.rs:819 的 ImportJob 一致（playlistId 是 rename）。
        for key in [
            "id",
            "state",
            "total",
            "done",
            "failed",
            "added",
            "error",
            "playlistId",
        ] {
            assert!(v.get(key).is_some(), "缺字段 {key}");
        }
        assert_eq!(v["id"], "pl-1");
        assert_eq!(v["playlistId"], "pl-1");
        assert_eq!(v["total"], 3, "只算 target=playlist:pl-1");
        assert_eq!(v["done"], 1);
        assert_eq!(v["failed"], 1);
        assert_eq!(v["added"], 1, "只有回填了本地 id 才算进歌单");
        assert_eq!(v["error"], "403 防盗链");
        assert_eq!(v["state"], "running", "还有一条 pending");
        assert!(v["total"].is_i64() && v["done"].is_i64() && v["failed"].is_i64());
    }

    #[test]
    fn import_job_states() {
        let empty: Vec<Pending> = Vec::new();
        assert_eq!(import_job_value("x", &empty)["state"], "empty");
        let done = vec![pending("a", Pending::STATUS_DONE, "t1", "playlist:x", "")];
        assert_eq!(import_job_value("x", &done)["state"], "done");
        let failed = vec![pending("a", Pending::STATUS_FAILED, "", "playlist:x", "e")];
        let v = import_job_value("x", &failed);
        assert_eq!(v["state"], "failed");
        assert_eq!(v["added"], 0);
        let partial = vec![
            pending("a", Pending::STATUS_DONE, "t1", "playlist:x", ""),
            pending("b", Pending::STATUS_FAILED, "", "playlist:x", "e"),
        ];
        assert_eq!(import_job_value("x", &partial)["state"], "partial");
    }

    #[tokio::test]
    async fn import_arms_are_dedicated_not_generic() {
        let (b, dir, _) = backend("arms", false).await;
        // 不再是「暂不支持的在线操作」，而是能照着做的专门说明。
        // 归属先决：没有身份就不猜是谁的歌单。
        let e = b
            .call("playlist.import", &json!({ "tracks": [{ "source": "wy", "id": "1" }] }))
            .await
            .expect_err("缺身份就该报错");
        assert!(e.contains("缺少登录用户"), "{e}");
        assert!(!e.contains("暂不支持的在线操作"), "不能落通用臂：{e}");

        // 有身份但没曲库句柄 → 说清缺什么（不是空 200）。
        let e = b
            .call(
                "playlist.import",
                &json!({ "user": "u1", "tracks": [{ "source": "wy", "id": "1" }] }),
            )
            .await
            .expect_err("无 deps 就该报错");
        assert!(e.contains("曲库句柄"), "{e}");

        let e = b
            .call(
                "playlist.favorite",
                &json!({ "user": "u1", "tracks": [{ "source": "wy", "id": "1" }] }),
            )
            .await
            .expect_err("无 deps 就该报错");
        assert!(e.contains("曲库句柄"), "{e}");
        assert!(!e.contains("暂不支持的在线操作"), "不能落通用臂：{e}");

        // 参数错走自己的校验（先校验再谈未接通）。
        let e = b
            .call("playlist.import", &json!({ "tracks": [] }))
            .await
            .expect_err("空 tracks");
        assert!(e.contains("没有要导入的曲目"), "{e}");
        let e = b
            .call("playlist.favorite", &json!({}))
            .await
            .expect_err("空 tracks");
        assert!(e.contains("没有要收藏的曲目"), "{e}");

        // 没有接线时 import.get 说明缺什么，而不是空 200。
        let e = b
            .call("playlist.import.get", &json!({ "id": "pl-1" }))
            .await
            .expect_err("无 deps");
        assert!(e.contains("曲库句柄"), "{e}");
        let e = b
            .call("playlist.import.get", &json!({}))
            .await
            .expect_err("缺 id");
        assert!(e.contains("缺少歌单 id"), "{e}");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn import_get_reads_pending_from_db() {
        let (b, dir, db) = backend("get", true).await;
        let db = db.expect("deps 里有库");
        // 没有记录 → 专门错误，不是 total=0 的空壳。
        let e = b
            .call("playlist.import.get", &json!({ "id": "pl-1" }))
            .await
            .expect_err("没有作业");
        assert!(e.contains("还没有导入任务"), "{e}");

        {
            let mut g = db.write();
            g.data.pending.push(pending(
                "a",
                Pending::STATUS_DONE,
                "track-1",
                "playlist:pl-1",
                "",
            ));
            g.data.pending.push(pending(
                "b",
                Pending::STATUS_FAILED,
                "",
                "playlist:pl-1",
                "直链 403",
            ));
        }
        let v = b
            .call("playlist.import.get", &json!({ "id": "pl-1" }))
            .await
            .expect("有记录就该回形状");
        assert_eq!(v["id"], "pl-1");
        assert_eq!(v["playlistId"], "pl-1");
        assert_eq!(v["total"], 2);
        assert_eq!(v["done"], 1);
        assert_eq!(v["failed"], 1);
        assert_eq!(v["added"], 1);
        assert_eq!(v["state"], "partial");
        assert_eq!(v["error"], "直链 403");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 真链路（三环之一 + 之三）：导入 → 建歌单 → 虚拟曲目注册 → 作业 done。
    #[tokio::test]
    async fn import_creates_playlist_with_virtual_tracks() {
        let (b, dir, db) = backend("import-run", true).await;
        let db = db.expect("deps 里有库");
        let req = json!({
            "user": "u1",
            "name": "我的导入",
            "tracks": [
                { "source": "wy", "id": "s1", "name": "第一首", "singer": "甲", "durationS": 180 },
                { "source": "wy", "id": "s2", "name": "第二首", "singer": "乙" },
            ],
        });
        // 不下载：虚拟曲目登记后本来就在歌单里 → 作业直接 done。
        let job = b.playlist_import(&req).await.expect("导入不该失败");
        assert_eq!(job["state"], "done", "{job}");
        assert_eq!(job["total"], 2);
        assert_eq!(job["added"], 2);
        let pid = job["playlistId"].as_str().unwrap_or("").to_string();
        assert!(pid.starts_with("pl"), "歌单 id 不对：{pid}");

        // 归属落在歌单上，曲目真的进了歌单（虚拟 Track 也能被 detail 查出来）。
        let p = db.playlist(&pid).expect("歌单要落库");
        assert_eq!(p.owner, "u1");
        assert_eq!(p.track_ids.len(), 2);
        let coll = Collections::new(db.clone());
        let detail = coll.detail(&pid, "u1", false).expect("歌单详情");
        assert_eq!(detail.tracks.len(), 2, "虚拟曲目要被歌单查得到");
        assert!(detail.tracks.iter().all(|t| t.path.is_empty()), "虚拟曲目 path 为空");

        // get 读的是同一份 pending
        let v = b.playlist_import_get(&json!({ "id": pid })).await.expect("有作业");
        assert_eq!(v["state"], "done");
        assert_eq!(v["added"], 2);

        // t17：导入作业按歌单归属校验，别人拿着 id 也查不到。
        let e = b
            .playlist_import_get(&json!({ "id": pid, "user": "u2", "admin": false }))
            .await
            .expect_err("非本人不该看到导入作业");
        assert!(e.contains("没有权限"), "{e}");
        b.playlist_import_get(&json!({ "id": pid, "user": "u1", "admin": false }))
            .await
            .expect("本人可查");
        b.playlist_import_get(&json!({ "id": pid, "user": "admin", "admin": true }))
            .await
            .expect("管理员可查");

        // 同一首再导一次：复用已有曲目，不重复登记（online_source+online_id 去重）
        let again = b
            .playlist_import(&json!({
                "user": "u1",
                "name": "我的导入 2",
                "tracks": [{ "source": "wy", "id": "s1", "name": "第一首" }],
            }))
            .await
            .expect("重复导入不该失败");
        assert_eq!(again["state"], "done");
        assert_eq!(db.tracks().len(), 2, "同一 source+id 只能有一条曲目");

        // 别人的歌单写不进去
        let e = b
            .playlist_import(&json!({
                "user": "u2",
                "playlistId": pid,
                "tracks": [{ "source": "wy", "id": "s3", "name": "偷塞" }],
            }))
            .await
            .expect_err("没有写权限");
        assert!(e.contains("没有权限"), "{e}");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 千首歌单一次导入：所有曲目都要进歌单（旧实现逐首重建索引 + 落盘，
    /// 前端 30s 超时后只留下部分曲目）。
    #[tokio::test]
    async fn import_large_playlist_keeps_all_tracks() {
        let (b, dir, db) = backend("import-large", true).await;
        let db = db.expect("deps 里有库");
        let tracks: Vec<Value> = (0..1109)
            .map(|i| {
                json!({
                    "source": "wy",
                    "id": format!("bulk-{i}"),
                    "name": format!("批量曲目 {i}"),
                    "singer": "批量歌手",
                })
            })
            .collect();
        let job = b
            .playlist_import(&json!({
                "user": "u1",
                "name": "千首歌单",
                "tracks": tracks,
            }))
            .await
            .expect("千首歌单导入不该失败");
        assert_eq!(job["state"], "done", "{job}");
        assert_eq!(job["total"], 1109);
        assert_eq!(job["added"], 1109);
        let pid = job["playlistId"].as_str().unwrap_or("").to_string();
        let p = db.playlist(&pid).expect("歌单要落库");
        assert_eq!(p.track_ids.len(), 1109, "歌单里不能只进一部分曲目");
        assert_eq!(db.tracks().len(), 1109, "虚拟曲目要全部登记");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 真链路（三环之二）：作业 running（下载在跑）→ 回填 → done 且 added=1。
    ///
    /// 假源用 `tingyu_core::online::mock`（真 TCP，127.0.0.1），不出网。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn import_download_job_runs_then_backfills() {
        let (b, dir, db) = backend("import-dl", true).await;
        let db = db.expect("deps 里有库");
        // `download_verify` 只认魔数：ID3 开头就算 mp3。
        let mut audio = b"ID3\x03\x00\x00\x00\x00\x00\x00".to_vec();
        audio.extend_from_slice(&[0x7f; 4096]);
        let srv = tingyu_core::online::mock::MockServer::start(vec![
            tingyu_core::online::mock::full_body("audio/mpeg", &audio),
        ])
        .await;
        let url = format!("{}/a.mp3", srv.base());
        let job = b
            .playlist_import(&json!({
                "user": "u1",
                "name": "带下载的导入",
                "tracks": [{ "source": "wy", "id": "d1", "name": "要下载的", "singer": "甲", "url": url }],
            }))
            .await
            .expect("导入不该失败");
        assert_eq!(job["state"], "running", "下载在跑：{job}");
        assert_eq!(job["total"], 1);
        assert_eq!(job["added"], 0, "没回填前不算进歌单");
        let pid = job["playlistId"].as_str().unwrap_or("").to_string();

        // pending.token 存的是队列 task id（回填靠它反查）
        let task_id = db.read().data.pending[0].token.clone();
        assert!(!task_id.is_empty(), "pending 要记队列 task id");
        assert_eq!(
            b.core.queue.task(&task_id).map(|t| t.user),
            Some("u1".to_string()),
            "导入触发的下载任务要带发起人，供队列按用户过滤"
        );
        let mut terminal = false;
        for _ in 0..100 {
            if let Some(t) = b.core.queue.task(&task_id) {
                if t.state.is_terminal() {
                    terminal = true;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(terminal, "下载任务要走到终态");

        // state.rs 的订阅者调的就是这个函数（这里不传 path：不依赖扫库也能定 id）
        let n = backfill_after_download(&db, &task_id, "", true, "").await;
        assert_eq!(n, 1, "该回填一条 pending");
        let v = b.playlist_import_get(&json!({ "id": pid })).await.expect("有作业");
        assert_eq!(v["state"], "done", "{v}");
        assert_eq!(v["added"], 1);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 收藏：能 toggle，且按用户隔离（u1 / u2 互不可见）。
    #[tokio::test]
    async fn favorite_toggles_and_is_per_user() {
        let (b, dir, db) = backend("fav", true).await;
        let db = db.expect("deps 里有库");
        let coll = Collections::new(db.clone());
        let tracks = json!({
            "user": "u1",
            "tracks": [{ "source": "wy", "id": "f1", "name": "收藏歌" }],
        });
        let r = b.playlist_favorite(&tracks).await.expect("收藏不该失败");
        assert_eq!(r["added"], 1, "{r}");
        let id = r["ids"][0].as_str().unwrap_or("").to_string();
        assert!(coll.is_favorite("u1", &id));
        assert!(!coll.is_favorite("u2", &id), "u2 不该看到 u1 的收藏");

        // 再来一次 = 取消（逐首 toggle）
        let r = b.playlist_favorite(&tracks).await.expect("取消收藏不该失败");
        assert_eq!(r["removed"], 1, "{r}");
        assert!(!coll.is_favorite("u1", &id));

        // 显式 on=true 幂等
        let on = json!({
            "user": "u1",
            "on": true,
            "tracks": [{ "source": "wy", "id": "f1", "name": "收藏歌" }],
        });
        assert_eq!(b.playlist_favorite(&on).await.unwrap()["added"], 1);
        assert!(coll.is_favorite("u1", &id));
        // u2 收藏同一首：各存一条，互不覆盖
        let mut on2 = on.clone();
        on2["user"] = json!("u2");
        assert_eq!(b.playlist_favorite(&on2).await.unwrap()["added"], 1);
        assert!(coll.is_favorite("u1", &id) && coll.is_favorite("u2", &id));

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 在线条目「本地」标识：`online_refs` 映射（含对外源名 ↔ 短 key 写法）、
    /// 兜底同源同 id 本地曲目都能标出来；文件已删的残留映射不标；嵌套数组递归。
    #[tokio::test]
    async fn annotate_local_items_marks_downloaded_tracks() {
        let (_b, dir, db) = backend("annotate", true).await;
        let db = db.expect("deps 里有库");
        std::fs::create_dir_all(&dir).expect("建目录");

        // 正规下载入库：本地曲目 online_source 为空，靠 online_refs 映射命中；
        // 映射以短 key "kg" 记，在线条目给的是对外源名 "kugou"。
        let file = dir.join("local-9.mp3");
        std::fs::write(&file, b"mp3-bytes").expect("写本地文件");
        let path = file.to_string_lossy().to_string();
        db.upsert_track(Track {
            id: "local-9".to_string(),
            title: "本地歌".to_string(),
            path: path.clone(),
            format: "mp3".to_string(),
            ..Default::default()
        });
        db.set_online_ref("kg", "hash-1", &path);

        // 老数据 / 扫库：本地曲目自己带着 online_source/online_id，没有映射。
        let file2 = dir.join("local-10.mp3");
        std::fs::write(&file2, b"mp3-bytes-2").expect("写本地文件");
        let path2 = file2.to_string_lossy().to_string();
        db.upsert_track(Track {
            id: "local-10".to_string(),
            title: "老数据本地歌".to_string(),
            path: path2.clone(),
            format: "mp3".to_string(),
            online_source: "wy".to_string(),
            online_id: "w-2".to_string(),
            ..Default::default()
        });

        // 残留映射：文件已经删了，不能标「本地」。
        let gone = dir.join("gone.mp3").to_string_lossy().to_string();
        db.set_online_ref("kg", "hash-gone", &gone);

        let mut payload = json!({
            "list": [
                {"source": "kugou", "id": "hash-1", "name": "本地歌"},
                {"source": "netease", "id": "w-2", "name": "老数据本地歌"},
                {"source": "wy", "id": "w-3", "name": "没下载的歌"},
                {"source": "kg", "id": "hash-gone", "name": "文件已删"},
            ],
            "nested": {"items": [{"source": "kugou", "id": "hash-1"}]},
            "unrelated": {"source": "", "id": "hash-1"},
        });
        annotate_local_items(&db, &mut payload);

        let list = payload["list"].as_array().expect("list");
        assert_eq!(list[0]["local"], true, "{list:?}");
        assert_eq!(list[0]["localId"], "local-9", "{list:?}");
        assert_eq!(list[0]["localPath"], path.as_str(), "{list:?}");
        assert_eq!(list[1]["local"], true, "兜底同源同 id 也应标本地: {list:?}");
        assert_eq!(list[1]["localId"], "local-10", "{list:?}");
        assert!(list[2].get("local").is_none(), "没下载的歌不应带 local: {list:?}");
        assert!(
            list[3].get("local").is_none(),
            "文件已删的残留映射不应标本地: {list:?}"
        );
        assert_eq!(payload["nested"]["items"][0]["local"], true, "{payload}");
        assert!(payload["unrelated"].get("local").is_none(), "{payload}");

        // 一首都没下载：整棵 JSON 原样返回（不插任何字段）。
        let mut empty = json!({"list": [{"source": "wy", "id": "nope", "name": "没下"}]});
        let before = empty.clone();
        annotate_local_items(&db, &mut empty);
        assert_eq!(empty, before);

        let _ = std::fs::remove_dir_all(dir);
    }
