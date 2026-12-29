    use super::*;

    #[test]
    fn downloaded_track_inherits_online_cover_from_virtual() {
        let dir = std::env::temp_dir().join(format!("tingyu-dlcover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir).unwrap();
        // 在线歌单里的虚拟曲目（带在线封面）
        db.upsert_track(Track {
            id: "on-virtual".into(),
            title: "夜曲".into(),
            artist: "周杰伦".into(),
            album: "十一月的萧邦".into(),
            online_source: "wy".into(),
            online_id: "186016".into(),
            online_cover: "https://p1.music.126.net/a.jpg".into(),
            ..Default::default()
        });
        db.reindex();
        // 下载落地后被扫进曲库的本地曲目（文件没嵌封面）
        let path = dir.join("周杰伦 - 夜曲.flac");
        std::fs::write(&path, b"fake").unwrap();
        let pstr = path.to_string_lossy().to_string();
        db.upsert_track(Track {
            id: "local-1".into(),
            path: pstr.clone(),
            rel_path: "周杰伦 - 夜曲.flac".into(),
            title: "夜曲".into(),
            artist: "周杰伦".into(),
            album: "十一月的萧邦".into(),
            ..Default::default()
        });
        db.reindex();

        attach_online_cover_after_download(&db, "wy", "186016", &pstr);

        let local = db.track("local-1").unwrap();
        assert_eq!(local.online_cover, "https://p1.music.126.net/a.jpg");
        assert!(local.online_source.is_empty(), "本地曲目不能带 online_source");

        // 对不上 id 的调用不覆盖已有封面
        attach_online_cover_after_download(&db, "wy", "999", &pstr);
        assert_eq!(db.track("local-1").unwrap().online_cover, "https://p1.music.126.net/a.jpg");
    }

    #[test]
    fn boot_backfill_matches_local_track_by_title_and_artist() {
        let dir = std::env::temp_dir().join(format!("tingyu-dlcover2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir).unwrap();
        db.upsert_track(Track {
            id: "on-virtual".into(),
            title: "剑魂 (DJ版)".into(),
            artist: "鱼多余".into(),
            online_source: "wy".into(),
            online_id: "1930863429".into(),
            online_cover: "https://p1.music.126.net/jh.jpg".into(),
            ..Default::default()
        });
        let path = dir.join("鱼多余 - 剑魂 (DJ版).flac");
        std::fs::write(&path, b"fake").unwrap();
        db.upsert_track(Track {
            id: "local-a".into(),
            path: path.to_string_lossy().to_string(),
            title: " 剑魂 (DJ版) ".into(),
            artist: "鱼多余".into(),
            ..Default::default()
        });
        // 已有刮削封面的本地曲目不动
        let path2 = dir.join("鱼多余 - 剑魂2.flac");
        std::fs::write(&path2, b"fake").unwrap();
        db.upsert_track(Track {
            id: "local-b".into(),
            path: path2.to_string_lossy().to_string(),
            title: "剑魂 (DJ版)".into(),
            artist: "鱼多余".into(),
            cover_key: "scraped-key".into(),
            ..Default::default()
        });

        assert_eq!(backfill_local_online_covers(&db), 1);
        assert_eq!(db.track("local-a").unwrap().online_cover, "https://p1.music.126.net/jh.jpg");
        assert!(db.track("local-b").unwrap().online_cover.is_empty());
        // 再跑一遍幂等
        assert_eq!(backfill_local_online_covers(&db), 0);
    }

    /// 下载落地后按真实内容修复残缺元数据：扩展名与内容不符（flac 存成 .mp3）
    /// 时 format/bitrate/sample_rate 要按魔数解析回填，而不是保留 0/错格式。
    #[test]
    fn refresh_local_track_meta_repairs_zero_metadata_from_content() {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-refresh-meta-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.mp3");
        std::fs::write(
            &path,
            include_bytes!("../../../../tingyu-core/src/media/testdata/tone.flac"),
        )
        .unwrap();
        let db = Db::open(dir.join("data")).unwrap();
        let pstr = path.to_string_lossy().to_string();
        db.upsert_track(Track {
            id: "local-x".into(),
            path: pstr.clone(),
            title: "晴天".into(),
            artist: "周杰伦".into(),
            duration: 0,
            bitrate: 0,
            sample_rate: 0,
            format: "mp3".into(),
            ..Default::default()
        });
        let covers = CoverStore::open(dir.join("covers")).unwrap();

        assert!(refresh_local_track_meta(&db, &covers, &pstr));
        let t = db.track("local-x").unwrap();
        assert_eq!(t.format, "flac", "格式应按真实内容回填");
        assert!(t.sample_rate > 0, "采样率应回填");
        assert!(t.bitrate > 0, "码率应回填");
        assert_eq!(t.title, "晴天", "已有标题不能被覆盖");
        // 幂等：没有可修的了。
        assert!(!refresh_local_track_meta(&db, &covers, &pstr));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn boot_upgrade_rewrites_old_virtual_tracks_to_lossless_meta() {
        let dir = std::env::temp_dir().join(format!("tingyu-vq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir).unwrap();
        db.upsert_track(Track {
            id: "on-old".into(),
            duration: 200,
            format: "mp3".into(),
            bitrate: 128,
            sample_rate: 44100,
            channels: 2,
            bits_per_sample: 16,
            size: 200 * 16000,
            online_source: "wy".into(),
            online_id: "12345".into(),
            ..Default::default()
        });
        // 本地曲目不动
        let path = dir.join("a.mp3");
        std::fs::write(&path, b"x").unwrap();
        db.upsert_track(Track {
            id: "local-1".into(),
            path: path.to_string_lossy().to_string(),
            duration: 200,
            format: "mp3".into(),
            bitrate: 128,
            size: 200 * 16000,
            ..Default::default()
        });
        let none: std::collections::HashSet<String> = std::collections::HashSet::new();
        assert_eq!(upgrade_virtual_track_quality(&db, &none), 1);
        let t = db.track("on-old").unwrap();
        assert_eq!(t.format, "flac");
        assert_eq!(t.bitrate, 999);
        assert_eq!(t.sample_rate, 44100);
        assert_eq!(t.bits_per_sample, 16);
        assert_eq!(t.size, 200 * 124_875);
        let l = db.track("local-1").unwrap();
        assert_eq!(l.format, "mp3");
        assert_eq!(l.bitrate, 128);
        // 再跑一遍幂等
        assert_eq!(upgrade_virtual_track_quality(&db, &none), 0);
    }

    #[test]
    fn parse_probed_quality_uses_real_size_and_format() {
        let t = Track {
            duration: 231,
            format: "flac".into(),
            bitrate: 999,
            ..Default::default()
        };
        // 无损 FLAC 27,980,588B / 231s ≈ 969kbps
        let (fmt, br, size) = parse_probed_quality(
            &t,
            &json!({"quality": "flac", "ext": "flac", "size": 27_980_588}),
        )
        .unwrap();
        assert_eq!(fmt, "flac");
        assert_eq!(br, 969);
        assert_eq!(size, 27_980_588);
        // 源站没有无损 → mp3 320k
        let (fmt, br, size) =
            parse_probed_quality(&t, &json!({"quality": "320k", "ext": "mp3", "size": 9_247_391}))
                .unwrap();
        assert_eq!(fmt, "mp3");
        assert_eq!(br, 320);
        assert_eq!(size, 9_247_391);
        // 空结果不写回
        assert!(parse_probed_quality(&t, &json!({})).is_none());
        // 源站只回了试听节选（20kbps m4a）→ 不登记，留待以后重探
        assert!(parse_probed_quality(
            &t,
            &json!({"quality": "128k", "ext": "m4a", "size": 825_227})
        )
        .is_none());
    }

    #[test]
    fn boot_upgrade_skips_probed_tracks() {
        let dir = std::env::temp_dir().join(format!("tingyu-vq-probed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir).unwrap();
        db.upsert_track(Track {
            id: "on-probed".into(),
            duration: 200,
            format: "mp3".into(),
            bitrate: 320,
            size: 8_000_000,
            online_source: "wy".into(),
            online_id: "999".into(),
            ..Default::default()
        });
        let mut probed: std::collections::HashSet<String> = std::collections::HashSet::new();
        probed.insert("on-probed".to_string());
        assert_eq!(upgrade_virtual_track_quality(&db, &probed), 0);
        let t = db.track("on-probed").unwrap();
        assert_eq!(t.format, "mp3");
        assert_eq!(t.bitrate, 320);
        assert_eq!(t.size, 8_000_000);
    }
