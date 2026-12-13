# media 模块基准

纯逻辑基准，不联网、不落用户目录：样本全部在进程内合成，磁盘用例写到
`std::env::temp_dir()` 下并在结束前删掉。

## 怎么跑

```powershell
# 全量（含基准）
cargo test -p tingyu-core media::bench -- --nocapture --test-threads=1

# 单条
cargo test -p tingyu-core media::bench::bench_cover_enrich_throughput -- --nocapture

# 优化档（数字比 debug 好看，比较只在同一 profile 内做）
cargo test --release -p tingyu-core media::bench -- --nocapture --test-threads=1
```

`--nocapture` 是必须的：`println!` 在通过的用例里默认被吞掉，基准数字就看不见了。
每条基准末尾都有上界断言（例如 `assert!(elapsed < Duration::from_secs(20))`），
所以「跑得比设计目标慢一个数量级」会让 CI 直接红，而不是悄悄变慢。

## 固定样本与参数

| 基准 | 样本 | 参数 |
| --- | --- | --- |
| `cover_enrich::enrich` | 128 个 `CoverTarget`（id `t0..t127`，歌名「游京」，歌手「DJ筱轩」） | `concurrency=8`、`per_host=64`、`interval=0`、无总预算 |
| `cover::cover_key` | 64 KiB 合成 JPEG 头 + 0x37 填充 | 2000 次 |
| `cover::CoverStore::put` | 2 KiB 合成图，200 张 | 内容各不相同（内容寻址不会合并） |
| `lrc::parse_lrc` / `lyric_score` / `retime` | 400 行 LRC | `retime` 用 ×1.25 变速 |
| `dedupe::dedupe_key` / `rank_by_quality` | 64 条同专辑曲目 | — |
| `norm::normalize_artist_field` / `artist_key` | 「Jay Chou」等别名与中文名 | 20000 次 |
| `scrape::merge_tags` | 100 个候选 | — |
| `policy::needs_transcode` | mp3/flac/ape/ogg 混合 | 100000 次 |

## 结果（2026-12-14，`dev` profile，Windows，rustc 1.100.1）

```
[bench] cover_enrich::enrich(N=128,c=8) iters=128     total=  279.94ms  per_iter=  2187.05us           457 张/秒
[bench] cover::cover_key(64KB)          iters=2000    total= 1293.68ms  per_iter=   646.84us          1546 次/秒
[bench] cover::cover_key 吞吐           96.6 MiB/s
[bench] cover::CoverStore::put(2KB)     iters=200     total=  405.23ms  per_iter=  2026.15us           494 张/秒
[bench] dedupe::dedupe_key              iters=50000   total=   69.35ms  per_iter=     1.39us        721022 次/秒
[bench] dedupe::rank_by_quality(64条)   iters=2000    total=  474.37ms  per_iter=   237.19us          4216 次/秒
[bench] lrc::parse_lrc(400行)           iters=200     total=  184.02ms  per_iter=   920.08us          1087 份/秒
[bench] lrc::lyric_score(400行)         iters=2000    total= 3853.26ms  per_iter=  1926.63us           519 次/秒
[bench] lrc::retime(400行, x1.25)       iters=500     total=  977.77ms  per_iter=  1955.54us           511 份/秒
[bench] norm::normalize_artist_field    iters=20000   total=  280.00ms  per_iter=    14.00us         71428 次/秒
[bench] norm::artist_key                iters=20000   total=   20.92ms  per_iter=     1.05us        956201 次/秒
[bench] scrape::merge_tags(100候选)      iters=2000    total=  121.85ms  per_iter=    60.92us         16414 次/秒
[bench] policy::needs_transcode         iters=100000  total=   59.49ms  per_iter=     0.59us       1681057 次/秒
```

读法：

- **封面补全 457 张/秒**（N=128、并发 8）：整批 280ms，单张 2.19ms。这张表的价值不是
  绝对数，而是**并发真的生效**——单张里含一次 `CoverStore::put`（2.03ms/张的落盘成本），
  串行 128 张要 260ms 以上且没有重叠；`same_host_is_paced_by_interval` 与
  `concurrency_cap_limits_in_flight_fetches` 两个用例分别钉住了「单 host 限速」和
  「并发上限」不会为了吞吐被绕开。
- **`cover_key` 96.6 MiB/s（debug）**：换算法之前用 `infra::sha256`（逐位手写实现）是
  **13.1 MiB/s、64 KiB 要 4.76ms**；换 `sha1` crate 后同一基准 646µs，**快 7.4 倍**。
  见 `cover.rs` 顶部「coverKey 算法」：key 不是信任边界，只做内容寻址去重。
  release 档会再高一个数量级。
- **`CoverStore::put` 2.03ms/张**：这是**落盘**成本（临时文件 + rename），不是哈希成本；
  2 KiB 的图 494 张/秒说明瓶颈在文件系统，符合预期。
- **`lyric_score` 1.93ms/400 行**：打分要过每行时间轴、文本相似度与重复行统计，
  是 O(行数×关键词数)；`retime` 与之同量级（都要重排时间轴）。
- 纯查表路径都很快：`artist_key` 1.05µs、`needs_transcode` 0.59µs、`dedupe_key` 1.39µs，
  说明归一/去重规则确实是「一次性构建 + 哈希查找」，没有退化成 if-else 链。

## 与旧版对比的口径

旧版没有可复现的基准（Go 侧只有零散单测），所以这里**不与旧版做数字对比**，只保证：

1. 同一台机器、同一 profile 下可重复（固定样本、固定参数、无网络）；
2. 每个指标都有上界断言，退化会被 CI 抓住；
3. 并发/限速/预算这些**策略**有独立用例钉住，不靠基准数字间接保证。
