# tingyu-sources ↔ HTTP 端点契约

`tingyu-sources` 是纯库，不监听端口。Python sidecar 的每个端点在这里对应一个
公开函数；server 侧只做「HTTP 解析 → 调函数 → 序列化 JSON」，不含任何源逻辑。

| 方法 | 端点 | Rust 入口 | 入参 | 出参 |
| --- | --- | --- | --- | --- |
| GET | `/healthz` | `metrics::snapshot()` | — | `{"status":"ok","sources":{...},"uptime_s":..}` |
| GET | `/setup/status` | `Ctx::new(cfg)` + `Registry::new(&ctx)` + `default_sources()` + `caches.*` | — | `{"installed":bool,"defaults":[..],"supported":[..],"cookie":bool,...}` |
| GET | `/search` | `search::search_multi(&ctx, &registry, &SearchOptions)` | `q`,`sources`,`limit`,`quality` | `SearchResult{items,errors,cached,elapsed_ms}` |
| GET | `/search/stream` | `search::spawn_search_stream(&ctx, &registry, opts, sink)` | 同上 | SSE：`meta` / `source` / `error` / `done` |
| GET | `/resolve` | `resolve::resolve_song(&ctx, &registry, &ResolveRequest)` | `source`,`id`,`name`,`singer`,`album`,`duration` | `ResolvePayload{song,url,token,quality,degraded}` |
| GET | `/lyric` | `enrich::lyric(&ctx, &registry, req)` | `source`,`id`,`name`,`singer`,`album` | `{"lyric":"...","source":".."}` |
| GET | `/enrich` | `enrich::enrich(&ctx, &registry, &EnrichRequest)` | `items[]`（最多 `ENRICH_MAX_ITEMS`） | 补全后的 `items[]` |
| GET | `/preview` | `probe::probe_song(&ctx, &song)` / `probe::probe_batch` | `source`,`id`,`url`,`headers` | `ProbeResult{playable,reason,size,ctype,status,ms}` |
| GET | `/playlist/search` | `playlist::search_playlists(&ctx, &registry, &PlaylistSearchOptions)` | `q`,`source`,`limit` | `Vec<Playlist>` |
| GET | `/playlist` | `playlist::playlist_detail(&ctx, &registry, &PlaylistRequest)` | `source`,`id`,`url` | `PlaylistDetail{playlist,tracks,next_page}` |
| POST | `/setup/install` | `Ctx::new(cfg)`（配置校验）+ `caches.prune()` | `{"cookie":"..","sources":[..]}` | `{"installed":true,...}` |
| POST | `/download` | `download::download_batch(&ctx, &registry, &DownloadRequest)` | `items[]`,`dir`,`quality` | `DownloadReport{files[],errors[],total_bytes}` |
| POST | `/probe` | `probe::probe_batch(&ctx, &registry, &ProbeRequest)` | `items[]` | `Vec<ProbeResult>` |

## 语义对齐要点

1. **`cached` 字段**：命中 `query_cache` 时 `cached:true` 且 `elapsed_ms:0`；
   未命中写 `cached:false`。Python 版用 `from_cache` 布尔，这里换成
   `Option<bool>`，`null` 表示"不是搜索路径"。
2. **冷却不报错**：单源冷却中仍返回 `items`（可能为空）+ `errors[]` 里一条
   `kind:"cooldown"`，与 Python `_search_one` 一致；整体不 5xx。
3. **`/search` 永不因单源失败而失败**：只有 `q` 缺失/超长（>60 字）才 400。
4. **`/resolve` 的降级链**：原源 → `FALLBACK_ORDER`（wy,kw,mg,tx,kg），
   换源后 `quality_degraded:true`，`token` 指向实际源。
5. **`/download` 的落盘**：写 `staging/` → 校验大小/时长 → `rename` 到唯一路径；
   已存在同名不同大小视为冲突，追加 `(1)`、`(2)`。
6. **`/probe` 的判定**：`Range: bytes=0-1` + 首块非空 + `Content-Type` 不是文本 +
   大小 ≥ `PROBE_MIN_BYTES`，四条全过才算 `playable`。

## 未实现的源

`SOURCE_ALIASES` 里除 `wy/kg/kw/mg/tx` 之外的 16 个 key
（gequbao / yinyuedao / xiageba / fangpi / fivesong / kkws / gequhai / heishan /
htqyy / twot58 / yinyueku / gequke / mgmp3 / leedodo / sgogo / xmfwav）注册为
`UnsupportedSource`：`search/resolve/lyric/cover/playlist` 一律返回
`ErrorKind::Unsupported`（HTTP 400，`message` 带 `alias`），
`supported:false`，`/setup/status` 的 `supported` 列表里不出现。
