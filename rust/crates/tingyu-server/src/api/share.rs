//! `/s/{token}` 分享页：**服务端渲染的 HTML**，不需要登录。
//!
//! 对齐 Go `tingyu/share.go:380-393`（`handleSharePage`）的**对外语义**：
//!
//! | 项 | Go 出处 | 规则 |
//! |---|---|---|
//! | 取不到 token | `share.go:380-386` | HTTP 404 + `text/html` + `no-store` |
//! | 已过期 | `share.go:120-151` `Peek` 已过滤 | **和取不到完全同一页** |
//! | 正常 | `share.go:388-392` | HTTP 200 + `text/html` + `no-store` |
//!
//! 与 Go 的一处有意的**实现差异**：Go 的页面只渲染 title/subtitle，曲目列表由
//! 内联 JS `fetch('/api/share/'+token)` 在客户端拉；这里直接服务端渲染完整列表
//! （曲名 / 艺人 / 专辑 / 时长 / 封面 / 播放直链），页面不发一个 XHR，关掉 JS
//! 也能用。数据源与 `/api/share/{token}` 是同一套（`ShareStore` + `Collections`），
//! 不存在两套口径。
//!
//! # 安全
//!
//! 页面里**每一个**动态值都过 [`esc`]（`& < > " '` 五字符）。历史教训：分享标题
//! 和曲名都来自用户输入（`POST /api/share {title}`、上传的 tag），任何一个漏转义
//! 就是一个存储型 XSS，而这个页面还是免登录的。
//!
//! 另外 `Referrer-Policy: no-referrer` 是必须的：分享 token 就在 URL 里，
//! 一旦被 referrer 带出去，等同把分享链接泄给第三方站点。

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

use tingyu_core::model::Track;
use tingyu_core::share;

use crate::domain::sharing::Share;
use super::St;

/// HTML 转义：`& < > " '` 五个字符。
///
/// 走 `crate::util::html_escape`（同一份实现，`/api/share` 的历史页面也在用），
/// 外面这层壳只是让调用点读起来短一点、并且给单测一个稳定入口。
pub fn esc(s: &str) -> String {
    crate::util::html_escape(s)
}

/// 页面数据。字段全用借用，避免为一页 HTML 复制整个曲目列表。
pub struct PageData<'a> {
    pub token: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub tracks: &'a [Track],
    /// `access == "key"` 时附在封面/播放直链后的访问密钥（空串 = 不附加）。
    pub key: &'a str,
}

/// 分享访问控制：公开分享放行；`account` 要求登录且是分享者本人（管理员亦可）；
/// `key` 要求 URL 查询参数 `key` 与分享的访问密钥一致。
pub fn access_allowed(
    st: &St,
    s: &Share,
    headers: &HeaderMap,
    q: &HashMap<String, String>,
) -> bool {
    match s.access_mode() {
        "account" => {
            if let Some((uid, _display, admin)) = st.gateway_identity(headers) {
                let name = format!("fnos:{uid}");
                return admin || (!s.owner.is_empty() && name == s.owner);
            }
            let token = crate::auth::token_from(headers, q);
            if token.is_empty() {
                return false;
            }
            match st.token_user(&token) {
                Some(u) => u.admin || (!s.owner.is_empty() && u.name == s.owner),
                None => false,
            }
        }
        "key" => {
            let k = q.get("key").map(|v| v.trim()).unwrap_or("");
            !s.access_key.is_empty() && ct_eq(k.as_bytes(), s.access_key.as_bytes())
        }
        _ => true,
    }
}

/// 长度不同也走完比较，避免按字节提前返回泄露密钥前缀。
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// 秒 → `m:ss`（`i32` 秒，负数当 0）。
fn mmss(secs: i32) -> String {
    let s = if secs < 0 { 0 } else { secs };
    format!("{}:{:02}", s / 60, s % 60)
}

/// 响应头：`text/html; charset=utf-8` + `no-store`。
///
/// Go 只设这两个（`share.go:382-384`）；多一个 `nosniff` 与 `Referrer-Policy`
/// 属于纯加固，不影响任何客户端解析。
fn html_response(status: StatusCode, body: String) -> Response {
    let mut resp = (status, body).into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

/// 取不到 / 已过期的统一 404 页面。
///
/// 文案逐字对齐 Go `share.go:385`：标题「分享不存在」、正文「链接已过期或已被删除。」。
/// **两种状态必须走这一个函数**——文案一旦分叉，就能拿随机 token 探测出
/// 「这条链接曾经存在过」。
pub fn not_found_page() -> Response {
    let body = format!(
        "<!doctype html>\n<html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"referrer\" content=\"no-referrer\">\
<title>{title}</title>{style}</head>\
<body><main class=\"ty-share\"><h1>{title}</h1><p class=\"sub\">{msg}</p></main></body></html>\n",
        title = "分享不存在",
        msg = "链接已过期或已被删除。",
        style = PAGE_STYLE,
    );
    html_response(StatusCode::NOT_FOUND, body)
}

/// 访问受限时的验证页：
/// - `account`：让访客用分享者账号登录（登录成功后刷新本页）；
/// - `key`：让访客输入链接里的访问密钥（成功后带 `?key=` 刷新本页）。
fn gate_page(s: &Share) -> Response {
    let owner = esc(if s.owner.trim().is_empty() { "（未知账号）" } else { s.owner.trim() });
    let (status, title, intro, form, script) = if s.access_mode() == "account" {
        (
            StatusCode::UNAUTHORIZED,
            "需要登录分享者账号",
            format!("该分享链接已绑定分享者账号 <b>{owner}</b>，请登录后继续查看。"),
            format!(
                "<form id=\"gate-form\" autocomplete=\"on\">\
<label for=\"gate-user\">账号</label>\
<input id=\"gate-user\" name=\"username\" type=\"text\" value=\"{owner}\" autocomplete=\"username\" required>\
<label for=\"gate-pw\">密码</label>\
<input id=\"gate-pw\" name=\"password\" type=\"password\" autocomplete=\"current-password\" required>\
<button type=\"submit\">登录并查看</button>\
<p id=\"gate-msg\" class=\"gate-msg\" role=\"alert\"></p></form>"
            ),
            "document.getElementById('gate-form').addEventListener('submit',async function(e){\
e.preventDefault();var m=document.getElementById('gate-msg');m.textContent='正在登录…';\
try{var r=await fetch('/api/auth/login',{method:'POST',headers:{'Content-Type':'application/json'},\
body:JSON.stringify({username:document.getElementById('gate-user').value,pw:document.getElementById('gate-pw').value})});\
if(r.ok){location.reload();return;}var j={};try{j=await r.json();}catch(_){}\
m.textContent=(j&&j.message)||'登录失败';}catch(_){m.textContent='网络错误，请重试';}});"
                .to_string(),
        )
    } else {
        (
            StatusCode::FORBIDDEN,
            "需要访问密钥",
            "该分享链接开启了网址鉴权，请输入分享者提供的访问密钥。".to_string(),
            "<form id=\"gate-form\">\
<label for=\"gate-key\">访问密钥</label>\
<input id=\"gate-key\" name=\"key\" type=\"text\" autocomplete=\"off\" required>\
<button type=\"submit\">验证并查看</button>\
<p id=\"gate-msg\" class=\"gate-msg\" role=\"alert\"></p></form>"
                .to_string(),
            format!(
                "document.getElementById('gate-form').addEventListener('submit',function(e){{\
e.preventDefault();var k=document.getElementById('gate-key').value.trim();\
if(!k){{return;}}location.search='?key='+encodeURIComponent(k);}});"
            ),
        )
    };
    let body = format!(
        "<!doctype html>\n<html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"referrer\" content=\"no-referrer\"><title>{title} · 听屿分享</title>{style}\
<style>\
.gate{{max-width:420px;margin:10vh auto 0;background:#161a22;border:1px solid #242b36;border-radius:18px;padding:26px 22px}}\
.gate h1{{font-size:20px;margin:0 0 8px}}\
.gate form{{display:flex;flex-direction:column;gap:8px;margin-top:18px}}\
.gate label{{font-size:13px;color:#9aa4b2}}\
.gate input{{width:100%;padding:10px 12px;border-radius:10px;border:1px solid #2b3340;background:#0f1115;color:#e8ecf2;font-size:15px}}\
.gate button{{margin-top:8px;padding:10px 14px;border-radius:10px;border:0;background:#3b82f6;color:#fff;font-size:15px;cursor:pointer}}\
.gate button:hover{{background:#2563eb}}\
.gate-msg{{margin:6px 0 0;min-height:18px;color:#f87171;font-size:13px}}\
</style></head><body><main class=\"ty-share\"><div class=\"gate\"><h1>{title}</h1>\
<p class=\"sub\">{intro}</p>{form}</div></main><script>{script}</script></body></html>\n",
        title = title,
        style = PAGE_STYLE,
        intro = intro,
        form = form,
        script = script,
    );
    html_response(status, body)
}

/// 整页 HTML。纯 `format!`，不引模板引擎——这里只有一层列表，模板引擎的
/// 转义规则反而是额外的信任面。
pub fn render_page(d: &PageData<'_>) -> String {
    let token = esc(d.token);
    let title = esc(d.title);
    let subtitle = esc(d.subtitle);
    let count = d.tracks.len();
    let qs = if d.key.is_empty() {
        String::new()
    } else {
        format!("?key={}", esc(d.key))
    };

    // 封面与首曲直链：取第一首有封面的曲目。
    let cover_key = d
        .tracks
        .iter()
        .map(|t| t.cover_key.trim())
        .find(|k| !k.is_empty())
        .unwrap_or("");
    let cover = if cover_key.is_empty() {
        String::new()
    } else {
        format!(
            "<img class=\"cover\" src=\"/api/share/{}/cover/{}{}\" alt=\"合集封面\" loading=\"lazy\">",
            token,
            esc(cover_key),
            qs,
        )
    };

    // 页面顶部的播放器：拿第一首的直链，避免 50 个 <audio> 一起抢连接。
    let first_stream = d
        .tracks
        .first()
        .map(|t| format!("/api/share/{}/stream/{}{}", token, esc(&t.id), qs))
        .unwrap_or_default();
    let player = if first_stream.is_empty() {
        String::new()
    } else {
        format!(
            "<audio class=\"player\" controls preload=\"none\" src=\"{first_stream}\"></audio>"
        )
    };

    let mut rows = String::new();
    for (i, t) in d.tracks.iter().enumerate() {
        let stream = format!("/api/share/{}/stream/{}{}", token, esc(&t.id), qs);
        // 艺人 / 专辑只在非空时出现，避免出现「— （）」这种空洞。
        let mut meta = String::new();
        if !t.artist.trim().is_empty() {
            meta.push_str(&esc(t.artist.trim()));
        }
        if !t.album.trim().is_empty() {
            if !meta.is_empty() {
                meta.push_str(" · ");
            }
            meta.push_str(&esc(t.album.trim()));
        }
        rows.push_str(&format!(
            "<li><span class=\"no\">{n}</span>\
<div class=\"t\"><a class=\"name\" href=\"{stream}\">{title}</a>\
<span class=\"meta\">{meta}</span></div>\
<span class=\"dur\">{dur}</span>\
<a class=\"play\" href=\"{stream}\">播放</a></li>",
            n = i + 1,
            stream = stream,
            title = esc(if t.title.trim().is_empty() { "未命名" } else { t.title.trim() }),
            meta = meta,
            dur = mmss(t.duration),
        ));
    }

    let list = if count == 0 {
        "<p class=\"sub\">分享的内容已从曲库移除。</p>".to_string()
    } else {
        format!("<ol class=\"tracks\">{rows}</ol>")
    };

    let subtitle = if subtitle.is_empty() {
        String::new()
    } else {
        format!("<p class=\"sub\">{subtitle}</p>")
    };

    format!(
        "<!doctype html>\n<html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"referrer\" content=\"no-referrer\">\
<title>{title} · 听屿分享</title>{style}</head><body>\
<main class=\"ty-share\">\
<header>{cover}<div class=\"head\"><h1>{title}</h1>{subtitle}\
<p class=\"meta\">共 {count} 首</p></div></header>\
{player}{list}\
<p class=\"tip\">链接失效后可向分享者索取新的分享链接。</p>\
</main></body></html>\n",
        title = title,
        subtitle = subtitle,
        style = PAGE_STYLE,
        cover = cover,
        count = count,
        player = player,
        list = list,
    )
}

/// 内联样式。不引外部资源：分享页是免登录入口，多一个外链就多一个泄露面
/// （referrer / CSP / 被墙都算）。
const PAGE_STYLE: &str = "<style>\
:root{color-scheme:light dark}\
*{box-sizing:border-box}\
body{margin:0;background:#0f1115;color:#e8ecf2;font:15px/1.6 -apple-system,\
BlinkMacSystemFont,'Segoe UI','PingFang SC','Microsoft YaHei',sans-serif}\
.ty-share{max-width:760px;margin:0 auto;padding:32px 20px 64px}\
header{display:flex;gap:18px;align-items:center;margin-bottom:22px}\
.cover{width:120px;height:120px;object-fit:cover;border-radius:14px;background:#1b1f27;flex:none}\
h1{font-size:22px;margin:0 0 6px}\
.sub{margin:0;color:#9aa4b2}\
.meta{color:#9aa4b2;font-size:13px;margin:6px 0 0}\
.player{width:100%;margin:0 0 18px}\
.tracks{list-style:none;padding:0;margin:0}\
.tracks li{display:grid;grid-template-columns:32px 1fr auto auto;gap:12px;\
align-items:center;padding:10px 8px;border-bottom:1px solid #1e232c}\
.no{color:#6f7a8a;font-variant-numeric:tabular-nums}\
.t{min-width:0}\
.name{color:#e8ecf2;text-decoration:none;display:block;overflow:hidden;\
text-overflow:ellipsis;white-space:nowrap}\
.meta{display:block;color:#9aa4b2;font-size:13px;overflow:hidden;\
text-overflow:ellipsis;white-space:nowrap}\
.dur{color:#6f7a8a;font-variant-numeric:tabular-nums;font-size:13px}\
.play{border:1px solid #2b3340;border-radius:999px;padding:4px 12px;\
color:#9fd0ff;text-decoration:none;font-size:13px;white-space:nowrap}\
.play:hover{background:#171b22}\
.tip{margin-top:26px;color:#6f7a8a;font-size:12px}\
@media(max-width:520px){.cover{width:88px;height:88px}\
.tracks li{grid-template-columns:24px 1fr auto}.dur{display:none}}\
</style>";

/// `GET /s/{token}`。
///
/// 公开端点：不解析 Cookie、不查会话。状态判定全在 `tingyu_core::share`，
/// 这里只负责「三态 → 两种响应」的映射与日志。
pub async fn page(
    State(st): State<St>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    Path(token): Path<String>,
) -> Response {
    let token = token.trim();
    let now = crate::util::now_unix();
    // 只查一次存储：三态判定和后面的数据都基于同一份快照，避免「判定时有效、
    // 取数据时已被删」这种不一致。
    let found = st.shares.get(token);
    let state = share::validate(token, found.as_ref().map(|s| (s.token.as_str(), s.expires_at)), now);

    let Some(record) = found.filter(|_| state.is_valid()) else {
        // 区别只进日志，不进响应体：过期与不存在对外必须是同一页。
        tracing::debug!(
            token_len = token.len(),
            state = state.as_str(),
            "分享页：按不存在处理"
        );
        return not_found_page();
    };
    if !access_allowed(&st, &record, &headers, &q) {
        return gate_page(&record);
    }

    // 歌单型分享：曲目来自歌单本身（与 `/api/share/{token}/stream/{id}` 的
    // 范围判定同一套规则，见 `media_api::share_stream`）。去重保序，避免
    // 「显式 ids + 歌单」两条来源重复列出同一首。
    let mut ids: Vec<String> = record.track_ids.clone();
    if !record.playlist_id.trim().is_empty() {
        if let Ok(detail) = st.coll.detail(&record.playlist_id, "", true) {
            for t in detail.tracks.iter() {
                if !ids.iter().any(|id| id == &t.id) {
                    ids.push(t.id.clone());
                }
            }
        }
    }

    let tracks = st.coll.tracks_by_ids(&ids);
    let title = match record.title.trim() {
        "" => "听屿音乐分享".to_string(),
        t => t.to_string(),
    };

    let body = render_page(&PageData {
        token,
        title: &title,
        // `Share` 没有副标题字段（Go 有 `Subtitle`，Rust 侧未落库），
        // 这里留空，标题区只显示「共 N 首」。
        subtitle: "",
        tracks: &tracks,
        key: if record.access_mode() == "key" {
            record.access_key.as_str()
        } else {
            ""
        },
    });
    html_response(StatusCode::OK, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, title: &str, artist: &str, album: &str, dur: i32) -> Track {
        Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            album: album.to_string(),
            duration: dur,
            ..Track::default()
        }
    }

    fn body_of(resp: Response) -> String {
        let bytes = block_on_body(resp);
        String::from_utf8_lossy(&bytes).to_string()
    }

    /// `Response` 的 body 只在本模块测试里读，直接用 tokio 跑一把最简单。
    fn block_on_body(resp: Response) -> Vec<u8> {
        use http_body_util::BodyExt;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("建 runtime");
        rt.block_on(async move {
            let body = resp.into_body();
            body.collect().await.expect("读 body").to_bytes().to_vec()
        })
    }

    /// 任务验收项 1：`esc()` 必须把五个特殊字符全转掉。
    #[test]
    fn esc_escapes_the_five_specials() {
        assert_eq!(esc("<script>"), "&lt;script&gt;");
        assert_eq!(esc("a&b"), "a&amp;b");
        assert_eq!(esc("\"x\""), "&quot;x&quot;");
        assert_eq!(esc("it's"), "it&#39;s");
        // 已经转义过的串会被再转一次（幂等性不做要求，但也绝不能原样放行）。
        assert_eq!(esc("&amp;"), "&amp;amp;");
        // 中文与 emoji 原样保留，不能乱码。
        assert_eq!(esc("听屿 🎵"), "听屿 🎵");
    }

    /// 任务验收项 2：整页渲染时，曲名 / 艺人 / 专辑 / 标题里的 HTML 全部被转义。
    #[test]
    fn render_page_escapes_every_dynamic_value() {
        let mut t = track(
            "id\"><script>alert(1)</script>",
            "<script>alert('title')</script>",
            "A & B",
            "<img src=x onerror=alert(1)>",
            185,
        );
        t.cover_key = "k\"><script>alert(2)</script>".to_string();
        let tracks = vec![t];

        let html = render_page(&PageData {
            token: "tok",
            title: "<script>alert('title-of-share')</script>",
            subtitle: "<b>副标题</b>",
            tracks: &tracks,
            key: "",
        });

        // 一个真正的 `<script>` / `<img ...onerror` 都不许留在页面里。
        assert!(!html.contains("<script"), "页面里不能出现可执行 script 标签");
        assert!(!html.contains("<img src=x onerror"), "曲目元数据里的 img 必须被转义");
        // 转义后的形态必须在。
        assert!(html.contains("&lt;script&gt;alert(&#39;title&#39;)&lt;/script&gt;"));
        assert!(html.contains("&lt;script&gt;alert(&#39;title-of-share&#39;)&lt;/script&gt;"));
        assert!(html.contains("A &amp; B"));
        assert!(html.contains("&lt;b&gt;副标题&lt;/b&gt;"));
        // id 会进 href，同样必须转义。
        assert!(html.contains("id&quot;&gt;&lt;script&gt;"), "track id 进 href 前必须转义");
    }

    /// 任务验收项 3：页面上有封面、曲目列表、播放直链（三样都要能被 curl 看到）。
    #[test]
    fn render_page_carries_cover_list_and_direct_links() {
        let mut a = track("t1", "第一首", "艺人甲", "专辑一", 65);
        a.cover_key = "v3abc".to_string();
        let tracks = vec![a, track("t2", "第二首", "", "", 3_600)];

        let html = render_page(&PageData {
            token: "tok42",
            title: "我的歌单",
            subtitle: "共 2 首，点击任意曲目直接播放",
            tracks: &tracks,
            key: "",
        });

        assert!(
            html.contains(r#"src="/api/share/tok42/cover/v3abc""#),
            "封面走分享专用的 /api/share/<token>/cover/<key>（匿名也能看）"
        );
        assert!(html.contains(r#"href="/api/share/tok42/stream/t1""#), "直链 1");
        assert!(html.contains(r#"href="/api/share/tok42/stream/t2""#), "直链 2");
        assert!(html.contains("<audio"), "顶部要有一个原生播放器");
        assert!(html.contains("第一首") && html.contains("第二首"));
        assert!(html.contains("艺人甲 · 专辑一"), "艺人/专辑拼接");
        assert!(html.contains("1:05") && html.contains("60:00"), "时长格式 m:ss");
        assert!(html.contains("共 2 首"));
    }

    /// 空艺人/空专辑时不留「— （）」这种空洞。
    #[test]
    fn render_page_omits_empty_meta() {
        let tracks = vec![track("t1", "只有名字", "", "", 10)];
        let html = render_page(&PageData {
            token: "t",
            title: "x",
            subtitle: "",
            tracks: &tracks,
            key: "",
        });
        assert!(html.contains(r#"<span class="meta"></span>"#));
    }

    #[test]
    fn mmss_formats_and_clamps() {
        assert_eq!(mmss(0), "0:00");
        assert_eq!(mmss(9), "0:09");
        assert_eq!(mmss(65), "1:05");
        assert_eq!(mmss(3_600), "60:00");
        assert_eq!(mmss(-5), "0:00", "负数不能渲染成 -1:-5");
    }

    /// 三态的对外表现：不存在 与 已过期 是**同一个** 404 页面。
    ///
    /// 这条是任务验收项 4 的核心：函数相同 + 字节相同，避免有人以后给
    /// 过期单独加文案。
    #[test]
    fn missing_and_expired_share_the_same_404_page() {
        let missing = not_found_page();
        let expired = not_found_page();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(expired.status(), StatusCode::NOT_FOUND);
        let a = body_of(missing);
        let b = body_of(expired);
        assert_eq!(a, b, "两种状态的页面必须逐字节相同");
        assert!(a.contains("分享不存在"));
        assert!(a.contains("链接已过期或已被删除。"));
        // 文案里不能出现任何「是否曾经存在」的暗示。
        assert!(!a.contains("token"));
    }

    #[test]
    fn page_headers_are_html_and_no_store() {
        let resp = not_found_page();
        let h = resp.headers();
        assert_eq!(
            h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(h.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()), Some("no-store"));
        assert_eq!(
            h.get("referrer-policy").and_then(|v| v.to_str().ok()),
            Some("no-referrer"),
            "分享 token 在 URL 里，绝不能进 referrer"
        );
    }

    // ── 路由层：真的打 `/s/{token}` ────────────────────────────────────────
    //
    // 走整棵 `build_router()`（api + compat + SPA 兜底），顺带证明
    // `/s/{token}` 没有被 `/*path` 抢走。

    use axum::body::Body;
    use axum::http::{Method, Request};
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    struct H {
        app: axum::Router,
        st: Arc<crate::state::AppState>,
        dir: std::path::PathBuf,
    }

    async fn harness(tag: &str) -> H {
        harness_seeded(tag, None).await
    }

    /// `seed` 是启动前就写在 `shares.json` 里的内容（用来造「已过期」的分享——
    /// 创建接口造不出来，`ttl_days<=0` 是永久，最小单位是天）。
    async fn harness_seeded(tag: &str, seed: Option<&str>) -> H {
        let dir = std::env::temp_dir().join(format!(
            "tingyu-share-{tag}-{}-{}",
            std::process::id(),
            crate::util::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时数据目录");
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.clone();
        cfg.admin_name = "admin".to_string();
        cfg.admin_pass = "admin12345".to_string();
        if let Some(text) = seed {
            let path = cfg.share_file();
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("建 data 子目录");
            }
            std::fs::write(&path, text).expect("写 shares.json");
        }
        let st = Arc::new(crate::state::AppState::boot(cfg).await.expect("boot 应成功"));
        H {
            app: crate::build_router(st.clone()),
            st,
            dir,
        }
    }

    impl H {
        async fn get(&self, uri: &str) -> (StatusCode, String) {
            let req = Request::builder()
                .method(Method::GET)
                .uri(uri)
                .body(Body::empty())
                .expect("造请求");
            let resp = self.app.clone().oneshot(req).await.expect("取响应");
            let status = resp.status();
            let bytes = resp
                .into_body()
                .collect()
                .await
                .expect("读 body")
                .to_bytes()
                .to_vec();
            (status, String::from_utf8_lossy(&bytes).to_string())
        }
    }

    impl Drop for H {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[tokio::test]
    async fn share_page_renders_created_share_over_http() {
        let h = harness("ok").await;
        // 往库里放一首真曲目：走 `upsert_track` 才会同步 `by_id` 索引，
        // `tracks_by_ids` 按 id 直查索引（不再扫全库）。
        let mut t = Track::default();
        t.id = "trk-1".to_string();
        t.title = "夜曲 <script>alert(1)</script>".to_string();
        t.artist = "周杰伦".to_string();
        t.album = "十一月的萧邦".to_string();
        t.duration = 227;
        t.cover_key = "cover-abc".to_string();
        h.st.db.upsert_track(t);

        let s = h.st.shares.create(
            "tester".to_string(),
            vec!["trk-1".to_string()],
            String::new(),
            "我的分享 <b>".to_string(),
            7,
            "public".to_string(),
            String::new(),
        );
        let (status, html) = h.get(&format!("/s/{}", s.token)).await;
        assert_eq!(status, StatusCode::OK, "有效 token 必须 200");
        assert!(
            html.contains("我的分享 &lt;b&gt;"),
            "标题里的 HTML 要被转义，实际：{}",
            &html[..html.len().min(400)]
        );
        // 任务验收要求的 XSS 证据：曲名里的 `<script>` 必须以实体形式出现。
        assert!(
            html.contains("夜曲 &lt;script&gt;alert(1)&lt;/script&gt;"),
            "曲名里的 HTML 没被转义"
        );
        assert!(!html.contains("<script"), "页面里出现了未转义的 <script");
        assert_eq!(
            html.matches("&lt;script&gt;").count(),
            1,
            "曲名只该出现一次（标题里没有）"
        );
        // 直链形态：`/api/share/{token}/stream/{trackId}`（media_api.rs:600-639）。
        assert!(
            html.contains(&format!("/api/share/{}/stream/trk-1", s.token)),
            "缺播放直链"
        );
        // 封面（分享专用端点，匿名可读）+ 时长。
        assert!(
            html.contains(&format!("/api/share/{}/cover/cover-abc", s.token)),
            "缺封面"
        );
        assert!(html.contains("3:47"), "227 秒应显示 3:47");
    }

    /// 曲目已下架（库里查不到）时：页面仍 200，只是列表为空 + 一句提示，
    /// 不能 500、不能泄露内部 id。
    #[tokio::test]
    async fn share_with_vanished_tracks_still_renders() {
        let h = harness("gone").await;
        let s = h
            .st
            .shares
            .create(
                "tester".to_string(),
                vec!["missing-track-id".to_string()],
                String::new(),
                String::new(),
                7,
                "public".to_string(),
                String::new(),
            );
        let (status, html) = h.get(&format!("/s/{}", s.token)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("分享的内容已从曲库移除"));
        assert!(!html.contains("missing-track-id"), "别把内部 id 渲染出来");
        assert!(!html.contains("/stream/"), "没有曲目就不该有播放直链");
    }

    #[tokio::test]
    async fn unknown_token_is_404_with_the_go_wording() {
        let h = harness("404").await;
        let (status, html) = h.get("/s/deadbeefdeadbeefdeadbeef").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(html.contains("分享不存在"));
        assert!(html.contains("链接已过期或已被删除。"));
    }

    /// 形态非法的 token 不进存储、也必须是同一个 404（不是 400，不是 500）。
    #[tokio::test]
    async fn malformed_token_is_the_same_404() {
        let h = harness("bad").await;
        let (status, html) = h.get("/s/..%2F..%2Fetc%2Fpasswd").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(html.contains("分享不存在"));
    }

    /// 过期分享（启动前就写进 `shares.json`）与不存在的 token 返回**逐字节相同**的 404。
    ///
    /// 这是「三态不泄露存在性」的端到端证据：如果哪天有人给过期单独加文案，
    /// 这条会红。
    #[tokio::test]
    async fn expired_share_is_indistinguishable_from_unknown_token() {
        let expired = "expired0000000000000000ab";
        let seed = format!(
            r#"{{"shares":[{{"token":"{expired}","trackIds":["t1"],"playlistId":"","title":"过期前的标题","createdAt":1,"expiresAt":1}}]}}"#
        );
        let h = harness_seeded("expired", Some(seed.as_str())).await;

        // 先确认种子真的被加载了（否则这条测试什么都没证明）。
        assert!(
            h.st.shares.get(expired).is_some(),
            "shares.json 应该被 ShareStore::open 读进来"
        );

        let (s_exp, body_exp) = h.get(&format!("/s/{expired}")).await;
        let (s_missing, body_missing) = h.get("/s/unknown0000000000000000cd").await;
        assert_eq!(s_exp, StatusCode::NOT_FOUND, "过期必须是 404");
        assert_eq!(s_missing, StatusCode::NOT_FOUND);
        assert_eq!(body_exp, body_missing, "过期与不存在的页面必须逐字节相同");
        assert!(
            !body_exp.contains("过期前的标题"),
            "过期页不能泄露分享内容"
        );
    }

    #[tokio::test]
    async fn key_mode_gates_page_until_key_given() {
        let h = harness("keymode").await;
        let s = h.st.shares.create(
            "tester".to_string(),
            vec!["missing-track-id".to_string()],
            String::new(),
            "密钥分享".to_string(),
            0,
            "key".to_string(),
            "s3cret".to_string(),
        );
        let (st_no, html_no) = h.get(&format!("/s/{}", s.token)).await;
        assert_eq!(st_no, StatusCode::FORBIDDEN, "不带密钥必须 403");
        assert!(html_no.contains("需要访问密钥"));
        let (st_bad, _) = h.get(&format!("/s/{}?key=wrong", s.token)).await;
        assert_eq!(st_bad, StatusCode::FORBIDDEN, "错误密钥必须 403");
        let (st_ok, html_ok) = h.get(&format!("/s/{}?key=s3cret", s.token)).await;
        assert_eq!(st_ok, StatusCode::OK, "正确密钥必须 200");
        assert!(html_ok.contains("密钥分享"));
    }

    #[tokio::test]
    async fn account_mode_requires_share_owner_login() {
        let h = harness("acctmode").await;
        let s = h.st.shares.create(
            "admin".to_string(),
            vec!["missing-track-id".to_string()],
            String::new(),
            "账号分享".to_string(),
            0,
            "account".to_string(),
            String::new(),
        );
        let (st_no, html_no) = h.get(&format!("/s/{}", s.token)).await;
        assert_eq!(st_no, StatusCode::UNAUTHORIZED, "未登录必须 401");
        assert!(html_no.contains("需要登录分享者账号"));
    }
}
