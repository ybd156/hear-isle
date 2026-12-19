# Cloudflare 免费版缓存与源站性能优化清单

> 适用于飞牛音乐（tingyu）生产站点：Cloudflare Free 套餐 + 源站 Rust `tingyu-server`。
> 目标：静态哈希资源与封面尽量在 CF 边缘命中，音频流/API 明确回源，源站不再重复压缩、重复读盘。

## 0. 前置：源站已经做好的事

- 前端 Trunk 开启 `filehash = true`：产物为 `tingyu-web-<hash>.js`、`tingyu-web-<hash>_bg.wasm`。
- 源站缓存策略（`web.rs::cache_of`）：
  - 带内容哈希的 js / wasm / css：`Cache-Control: public, max-age=31536000, immutable`。
  - `index.html`、`sw.js`、`offline.html`、`manifest.json`、`assets/css/*.css`（无哈希）：`Cache-Control: no-cache`。
- 封面（`/api/cover/<key>`、`/api/cover/get?key=`）响应：`Cache-Control: public, max-age=604800, immutable`，且**不带 `Set-Cookie`**。key 已版本化（`v3<hex>`），内容变了 key 就变。
- 源站已内置 br(q11) / gzip(9) 预压缩与内存缓存，按 `Accept-Encoding` 直接返回预压缩字节，带 `Vary: Accept-Encoding`。
- 登录态校验在源站入口：封面缓存未命中回源时仍校验；命中边缘缓存时直接由 CF 返回（响应无用户私有信息）。

## 1. Cache Rules（规则按顺序从上到下匹配，第一条命中即生效）

进入 Cloudflare 控制台 → 站点 → **Caching → Cache Rules → Create rule**。
把 **Bypass** 规则放前面，**Eligible** 规则放后面。

| 顺序 | 规则名 | 匹配表达式（Edit expression） | 动作 |
|---|---|---|---|
| 1 | 音频流/在线试听 Bypass | `(starts_with(http.request.uri.path, "/api/stream/") or http.request.uri.path eq "/api/online/preview")` | Cache eligibility: **Bypass cache** |
| 2 | 封面长缓存 | `(starts_with(http.request.uri.path, "/api/cover/") or http.request.uri.path eq "/api/cover/get")` | Cache eligibility: **Eligible for cache**；Edge TTL: **Ignore cache-control header and use this TTL** = **7 days**；Browser TTL: **Respect origin cache-control**（源站已给 7 天 immutable） |
| 3 | 其他 API Bypass | `starts_with(http.request.uri.path, "/api/")` | Cache eligibility: **Bypass cache** |
| 4 | 带哈希静态资源长缓存 | `(http.request.uri.path matches "^/tingyu-web-[0-9a-f]{8,}(_bg)?\\.(js|wasm|css)$" or http.request.uri.path matches "^/assets/[^/]+-[0-9a-f]{8,}\\.(js|css)$")` | Cache eligibility: **Eligible for cache**；Edge TTL: **Ignore cache-control and use 1 year**；Browser TTL: **Respect origin cache-control** |
| 5 | 入口与无哈希文件不缓存 | `(http.request.uri.path eq "/" or http.request.uri.path eq "/index.html" or http.request.uri.path eq "/sw.js" or http.request.uri.path eq "/offline.html" or http.request.uri.path eq "/manifest.json" or starts_with(http.request.uri.path, "/assets/css/"))` | Cache eligibility: **Bypass cache** |

说明：

- `/api/cover/get?key=...` 是兼容别名，规则 2 已覆盖；`?size=160` 缩略图参数会进入默认缓存键（默认 cache key 含完整 query string），不会和原图混淆。
- 封面规则若面板提供 **Cache key → Cookie: Ignore cookies**（部分套餐/界面可用），可以勾上；不勾也能命中——源站封面响应不带 `Set-Cookie`，且 `Cache-Control: public` 已显式允许共享缓存。
- 规则 2 的 Edge TTL 也可以选 “Use cache-control header if present”，效果同为 7 天；显式写 7 days 可避免回源头异常时退回默认行为。
- 规则 4 的哈希资源文件名随内容变化，1 年 Edge TTL 安全；发布新版本后 HTML 引用新文件名，旧文件自然淘汰。
- 规则 5 把入口文件全部 Bypass，保证 `index.html`、`sw.js` 更新立即可见（HTML 里通过注入的实际哈希文件名加载新资源）。

## 2. 其它免费开关

- **Tiered Cache**：Caching → Tiered Cache → 开启（免费版可用，回源收敛到上层 PoP，降低源站压力）。
- **HTTP/3 (QUIC)**：Network → HTTP/3 → 开启。
- **TLS 1.3**：SSL/TLS → Edge Certificates → Minimum TLS Version 选 TLS 1.2，TLS 1.3 保持开启（默认开启）。
- **0-RTT**：SSL/TLS → Edge Certificates → 开启 0-RTT（仅对安全方法生效，GET 静态/封面受益）。
- **Brotli**：Speed → Optimization → Content Optimization → Brotli **开启**。源站已预压缩 br，CF 会直接复用源站 `Content-Encoding: br` 字节，不再二次压缩。
- **Rocket Loader**：Speed → Optimization → Content Optimization → Rocket Loader **关闭**（会改写脚本加载顺序，和 wasm 初始化/救援脚本冲突）。
- **Early Hints**：免费版可在 Speed → Optimization 开启（若面板提供）。注意 wasm module 的 `<link rel="modulepreload">` / `fetch(..., {credentials})` 的 `crossorigin` 属性必须与最终请求模式一致；当前 Trunk 配置 `no_sri = true`、`pattern_preload = ""`，**不要**重新打开 preload，线上 chunked 无 `Content-Length` 链路会与 modulepreload 互锁导致白屏。
- **Auto Minify**：静态资源已由 Trunk 构建压缩，无需开启（避免改写内容破坏哈希/immutable 语义）。

## 3. 验证命令

部署后在本地终端执行（`$HOST` 换成你的域名）：

```bash
# 1) 入口 HTML：应为 cf-cache-status: DYNAMIC 或 BYPASS，cache-control: no-cache
curl -sSI "https://$HOST/" | grep -iE 'cf-cache-status|cache-control|cf-ray|age|server-timing'

# 2) 带哈希的 JS/WASM：首次 MISS，第二次 HIT，immutable + 1 年
JS=$(curl -s "https://$HOST/" | grep -oE 'tingyu-web-[0-9a-f]+\.js' | head -n1)
curl -sSI "https://$HOST/$JS" | grep -iE 'cf-cache-status|cache-control|content-encoding|age|cf-ray'
curl -sSI "https://$HOST/$JS" | grep -iE 'cf-cache-status|age'
curl -sSI -H 'Accept-Encoding: br' "https://$HOST/$JS" | grep -iE 'content-encoding|vary|cf-cache-status'

# 3) 封面：带登录 cookie 首次 MISS，之后 HIT；cache-control: public, max-age=604800, immutable
curl -sSI -b "COOKIE=..." "https://$HOST/api/cover/COVER_KEY" | grep -iE 'cf-cache-status|cache-control|age|cf-ray'
curl -sSI "https://$HOST/api/cover/COVER_KEY" | grep -iE 'cf-cache-status|cache-control|age'

# 4) 音频流/试听：应为 BYPASS/DYNAMIC，不得缓存
curl -sSI -H 'Range: bytes=0-1023' "https://$HOST/api/stream/TRACK_ID" | grep -iE 'cf-cache-status|cache-control|content-range'

# 5) 普通 API：BYPASS/DYNAMIC
curl -sSI "https://$HOST/api/health" | grep -iE 'cf-cache-status|cache-control'

# 6) TTFB 与节点：看 cf-ray 末尾 colo 与 time_starttransfer
curl -sS -o /dev/null -w 'dns=%{time_namelookup} connect=%{time_connect} tls=%{time_appconnect} ttfb=%{time_starttransfer} total=%{time_total}\n' "https://$HOST/"
curl -sSI "https://$HOST/" | grep -i cf-ray
```

判读：

- `cf-cache-status`：`HIT` 边缘命中；`MISS` 首次回源；`BYPASS`/`DYNAMIC` 未走缓存；`EXPIRED` 过期回源验证；`REVALIDATED` 304 复用。
- `age`：边缘缓存已存活秒数，第二次请求应明显大于 0。
- `cf-ray` 形如 `xxxxxxxx-HKG`/`-SIN`/`-LAX`/`-NRT`，末尾即 colo。
- `ttfb`（`time_starttransfer`）对比开启前后，静态资源与封面命中时应在几十毫秒量级。

## 4. 中国大陆免费版现实说明

- Cloudflare Free 在中国大陆没有自有节点，大陆用户通常被调度到 **HKG（香港）、SIN（新加坡）、NRT（东京）、LAX（洛杉矶）** 等就近 PoP，实际 RTT 与晚高峰丢包取决于运营商国际出口。
- 免费版不提供中国大陆网络（China Network）与 Argo Smart Routing；跨运营商绕路、晚高峰抖动属于常态，**不能指望免费版做到大陆全境低延迟**。
- 可做的免费优化：Tiered Cache 开启、静态哈希 + immutable 让浏览器强缓存、封面走边缘缓存、源站预压缩减少回源字节、HTTP/3/0-RTT 降低握手开销。
- 若后续要显著改善大陆访问，再考虑备案 + 国内 CDN（需 ICP 备案）或付费 China Network；在此之前以“边缘命中率 + 源站 TTFB”作为主要观测指标。
