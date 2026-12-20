//! 多平台只读评论抓取与解析（网易云 / QQ 音乐 / 酷我 / 酷狗，best-effort）。
//!
//! 统一入口 [`fetch_comments`] 按源 key 分发（[`comment_platform`]）：
//! - 网易云（`wy`/`netease`）：`/api/v1/resource/comments/R_SO_4_{id}`，合并
//!   `hotComments`（先）与 `comments`（后）并按 `commentId` 去重；
//! - QQ 音乐：mid → songid（`musicu.fcg`），新评论 `fcg_global_comment_h5.fcg`，
//!   热门评论 `music.globalComment.CommentRead.GetHotCommentList`；
//! - 酷我：`ncomment.kuwo.cn/com.s`（`get_comment` + `get_rec_comment`）；
//! - 酷狗：`m.comment.service.kugou.com` 的 `rank/newest` + `rank/topliked`（带签名）；
//! - 咪咕等没有公开评论接口的源：返回空且不报错。
//!
//! 所有解析函数都是纯函数，便于用 fixture 单测。

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::{Ctx, Result, SourceError};

/// 评论单页上限（服务端接口与前端共用）。
pub const COMMENTS_MAX_LIMIT: usize = 50;
/// 评论默认单页条数。
pub const COMMENTS_DEFAULT_LIMIT: usize = 20;

/// 一条评论（只读展示用；各平台解析后统一成这个结构）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CommentItem {
    pub user: String,
    pub avatar: String,
    pub content: String,
    pub liked: i64,
    pub time: i64,
    /// 评论者用户 id（网易云为 `user.userId`，其它平台为各自 uid；缺省空串）。
    #[serde(default)]
    pub uid: String,
}

// ---------------------------------------------------------------- 通用工具

/// 评论单页条数归一：0 → 默认 20；超过 50 截到 50。
pub fn clamp_comment_limit(limit: usize) -> usize {
    if limit == 0 {
        COMMENTS_DEFAULT_LIMIT
    } else {
        limit.min(COMMENTS_MAX_LIMIT)
    }
}

fn value_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn value_i64(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .unwrap_or_else(|_| s.trim().parse::<f64>().ok().map(|f| f as i64).unwrap_or(0)),
        _ => 0,
    }
}

fn value_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_i64().map(|i| i.max(0) as u64))
            .or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or_else(|_| {
            s.trim()
                .parse::<f64>()
                .ok()
                .filter(|f| *f >= 0.0)
                .map(|f| f as u64)
                .unwrap_or(0)
        }),
        _ => 0,
    }
}

fn first_str(row: &Value, keys: &[&str]) -> String {
    for key in keys {
        let got = value_str(row.get(*key));
        if !got.is_empty() {
            return got;
        }
    }
    String::new()
}

fn first_i64(row: &Value, keys: &[&str]) -> i64 {
    for key in keys {
        if let Some(v) = row.get(*key) {
            let got = value_i64(Some(v));
            if got != 0 {
                return got;
            }
        }
    }
    0
}

fn code_is_zero(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Number(n)) => n.as_i64() == Some(0) || n.as_f64() == Some(0.0),
        Some(Value::String(s)) => s.trim() == "0",
        _ => false,
    }
}

/// `http://` → `https://`（保留 query，头像链接可能带签名参数）。
pub fn https_url(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    match raw.strip_prefix("http://") {
        Some(rest) => format!("https://{rest}"),
        None => raw.to_string(),
    }
}

/// 时间戳统一成毫秒：秒（10 位）→ 毫秒；已经是毫秒的保持不动；非正数 → 0。
pub fn normalize_time_ms(raw: i64) -> i64 {
    if raw <= 0 {
        0
    } else if raw < 1_000_000_000_000 {
        raw.saturating_mul(1000)
    } else {
        raw
    }
}

/// 由总数与本页原始条数判断 `has_more`；总数缺失（0）时退回「本页是否满页」。
pub fn has_more_from_total(total: u64, offset: usize, raw_len: usize, limit: usize) -> bool {
    if total > 0 {
        (offset as u64).saturating_add(raw_len as u64) < total
    } else {
        limit > 0 && raw_len >= limit
    }
}

/// 合并热门（先）与最新（后）评论：按「用户 + 正文」去重，热门优先，按 `limit` 截断。
pub fn merge_comments(hot: &[CommentItem], fresh: &[CommentItem], limit: usize) -> Vec<CommentItem> {
    let mut out: Vec<CommentItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in hot.iter().chain(fresh.iter()) {
        let key = if !item.user.is_empty() || !item.content.is_empty() {
            format!("{}\u{1f}{}", item.user.trim(), item.content.trim())
        } else {
            format!(
                "{}\u{1f}{}\u{1f}{}",
                item.uid, item.time, item.content
            )
        };
        if seen.insert(key) {
            out.push(item.clone());
        }
    }
    if limit > 0 && out.len() > limit {
        out.truncate(limit);
    }
    out
}

// ---------------------------------------------------------------- 统一入口

/// 评论平台（统一入口的分发目标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentPlatform {
    Netease,
    QQ,
    Kuwo,
    Kugou,
    /// 没有公开评论能力的源（咪咕等）：返回空且不报错。
    Unsupported,
}

/// 把源名（`wy`/`netease`/`tx`/`qq`/`kw`/`kuwo`/`kg`/`kugou`/`mg`/`migu`…）归一成评论平台。
pub fn comment_platform(source: &str) -> CommentPlatform {
    let key = crate::normalize_source(source)
        .map(str::to_string)
        .unwrap_or_else(|| source.trim().to_ascii_lowercase());
    match key.as_str() {
        "wy" | "netease" => CommentPlatform::Netease,
        "tx" | "qq" => CommentPlatform::QQ,
        "kw" | "kuwo" => CommentPlatform::Kuwo,
        "kg" | "kugou" => CommentPlatform::Kugou,
        _ => CommentPlatform::Unsupported,
    }
}

/// 统一评论入口：按源分发到各平台实现，返回 `(items, has_more)`。
///
/// - 网易云 / QQ 音乐 / 酷我 / 酷狗：走各自原生评论接口（best-effort）；
/// - 咪咕等没有公开评论能力的源：返回空且不报错；
/// - `limit` 默认 20、上限 50，`offset` 负数按 0（各平台实现内部归一）。
pub async fn fetch_comments(
    ctx: &Ctx,
    source: &str,
    id: &str,
    limit: usize,
    offset: usize,
) -> Result<(Vec<CommentItem>, bool)> {
    match comment_platform(source) {
        CommentPlatform::Netease => fetch_netease_comments(ctx, id, limit, offset).await,
        CommentPlatform::QQ => fetch_qq_comments(ctx, id, limit, offset).await,
        CommentPlatform::Kuwo => fetch_kuwo_comments(ctx, id, limit, offset).await,
        CommentPlatform::Kugou => fetch_kugou_comments(ctx, id, limit, offset).await,
        CommentPlatform::Unsupported => Ok((Vec::new(), false)),
    }
}

// ---------------------------------------------------------------- 网易云

pub const NETEASE_COMMENTS_API: &str = "https://music.163.com/api/v1/resource/comments/R_SO_4_";

/// 解析单条网易云评论；缺字段给默认值，正文为空的条目丢弃。
pub fn parse_netease_comment_item(row: &Value) -> Option<CommentItem> {
    let content = row
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if content.is_empty() {
        return None;
    }
    let user = row.get("user");
    let nickname = user
        .and_then(|u| u.get("nickname"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let avatar = user
        .and_then(|u| u.get("avatarUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(crate::charts::https_cover)
        .unwrap_or_default();
    let liked = row.get("likedCount").and_then(Value::as_i64).unwrap_or(0);
    let time = row.get("time").and_then(Value::as_i64).unwrap_or(0);
    let uid = match user.and_then(|u| u.get("userId")) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    Some(CommentItem {
        user: nickname,
        avatar,
        content,
        liked,
        time,
        uid,
    })
}

/// 纯解析：合并 `hotComments`（先）与 `comments`（后）并按 `commentId` 去重，按 `limit` 截断。
///
/// 返回 `(items, has_more)`：
/// - `has_more` 优先取响应里的 `more` 布尔值；
/// - 缺 `more` 时退回 `total > offset + 本页 comments 原始条数`；
/// - 两者都没有则为 `false`。
///
/// 响应非对象、`code` 存在且不是 200、字段缺失或类型不对都按空结果容错。
pub fn parse_netease_comments(data: &Value, limit: usize, offset: usize) -> (Vec<CommentItem>, bool) {
    if !data.is_object() {
        return (Vec::new(), false);
    }
    if let Some(code) = data.get("code").and_then(Value::as_i64) {
        if code != 200 {
            return (Vec::new(), false);
        }
    }
    let mut out: Vec<CommentItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut raw_page_len: usize = 0;
    for key in ["hotComments", "comments"] {
        let Some(list) = data.get(key).and_then(Value::as_array) else {
            continue;
        };
        if key == "comments" {
            raw_page_len = list.len();
        }
        for row in list {
            let Some(item) = parse_netease_comment_item(row) else {
                continue;
            };
            let dedupe_key = row
                .get("commentId")
                .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("{}\u{1f}{}\u{1f}{}", item.user, item.time, item.content));
            if seen.insert(dedupe_key) {
                out.push(item);
            }
        }
    }
    let has_more = match data.get("more").and_then(Value::as_bool) {
        Some(m) => m,
        None => data
            .get("total")
            .and_then(Value::as_u64)
            .map(|total| (offset as u64).saturating_add(raw_page_len as u64) < total)
            .unwrap_or(false),
    };
    if limit > 0 && out.len() > limit {
        out.truncate(limit);
    }
    (out, has_more)
}

/// 用指定 HTTP client 抓网易云评论（`Netease` 源适配器传入自己的 client）。
///
/// `limit` 夹到 `1..=COMMENTS_MAX_LIMIT`，`offset` 过大按 `usize::MAX / 2` 截断。
pub async fn fetch_netease_comments_with_client(
    client: &reqwest::Client,
    ctx: &Ctx,
    sid: &str,
    limit: usize,
    offset: usize,
) -> Result<(Vec<CommentItem>, bool)> {
    let sid = sid.trim();
    if sid.is_empty() {
        return Err(SourceError::api(400, "缺少网易云歌曲 id"));
    }
    let limit = clamp_comment_limit(limit);
    let offset = offset.min(usize::MAX / 2);
    let url = format!("{NETEASE_COMMENTS_API}{sid}");
    let cookie = ctx.cfg.netease_cookie.clone();
    let resp = client
        .get(&url)
        .query(&[
            ("offset", offset.to_string()),
            ("limit", limit.to_string()),
        ])
        .headers(crate::netease::base_headers(&cookie))
        .timeout(crate::source_timeout(ctx))
        .send()
        .await
        .map_err(|e| SourceError::api(502, format!("网易云评论请求失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(SourceError::api(
            502,
            format!("网易云评论接口返回 HTTP {}", resp.status().as_u16()),
        ));
    }
    let data: Value = resp
        .json()
        .await
        .map_err(|e| SourceError::api(502, format!("网易云评论响应解析失败：{e}")))?;
    Ok(parse_netease_comments(&data, limit, offset))
}

/// 按网易云歌曲 id 抓评论（热门在前、最新在后，去重）。
pub async fn fetch_netease_comments(
    ctx: &Ctx,
    sid: &str,
    limit: usize,
    offset: usize,
) -> Result<(Vec<CommentItem>, bool)> {
    fetch_netease_comments_with_client(&ctx.http, ctx, sid, limit, offset).await
}

// ---------------------------------------------------------------- QQ 音乐

pub const QQ_SONG_INFO_API: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg";
pub const QQ_COMMENT_API: &str = "https://c.y.qq.com/base/fcgi-bin/fcg_global_comment_h5.fcg";
const QQ_COMMENT_UA: &str = "Mozilla/5.0 (compatible; MSIE 9.0; Windows NT 6.1; WOW64; Trident/5.0)";
const QQ_HOT_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/113.0.0.0 Safari/537.36 Edg/113.0.0.0";

/// QQ 昵称清洗：去掉源站附带的前导 `@` / 不可见控制字符（只去一个）。
fn qq_nick(raw: &str) -> String {
    let raw = raw.trim();
    let mut chars = raw.chars();
    match chars.next() {
        Some(c)
            if c == '@'
                || c.is_control()
                || matches!(
                    c,
                    '\u{feff}' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{200e}' | '\u{200f}' | '\u{2060}'
                ) =>
        {
            chars.as_str().trim().to_string()
        }
        _ => raw.to_string(),
    }
}

/// 去掉 QQ 正文里的 `[em]eNNN[/em]` 表情占位（没有内置表情表，直接略去）。
fn strip_qq_em_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("[em]") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        match after.find("[/em]") {
            Some(end) => {
                let inner = &after[..end];
                let is_token = inner.starts_with('e')
                    && inner.len() > 1
                    && inner[1..].chars().all(|c| c.is_ascii_digit());
                if is_token {
                    rest = &after[end + 5..];
                } else {
                    out.push_str("[em]");
                    rest = after;
                }
            }
            None => {
                out.push_str("[em]");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn qq_text(raw: &str) -> String {
    let text = raw.replace("\\n", "\n");
    strip_qq_em_tokens(&text).trim().to_string()
}

/// 解析 QQ 新评论列表（`comment.commentlist` 数组）。
pub fn parse_qq_new_comments(rows: &[Value]) -> Vec<CommentItem> {
    let mut out = Vec::new();
    for row in rows {
        if !row.is_object() {
            continue;
        }
        let content = qq_text(&first_str(row, &["rootcommentcontent"]));
        if content.is_empty() {
            continue;
        }
        let user = qq_nick(&first_str(row, &["rootcommentnick"]));
        let avatar = https_url(&first_str(row, &["avatarurl", "rootcommentavatar"]));
        let uid = first_str(
            row,
            &["encrypt_rootcommentuin", "rootcommentuin", "encrypt_uin"],
        );
        let liked = first_i64(row, &["praisenum", "praise_num"]);
        let time = normalize_time_ms(first_i64(row, &["time", "createTime"]));
        out.push(CommentItem {
            user,
            avatar,
            content,
            liked,
            time,
            uid,
        });
    }
    out
}

/// 解析 QQ 热门评论列表（`req.data.CommentList.Comments` 数组）。
pub fn parse_qq_hot_comments(rows: &[Value]) -> Vec<CommentItem> {
    let mut out = Vec::new();
    for row in rows {
        if !row.is_object() {
            continue;
        }
        let content = qq_text(&first_str(row, &["Content", "content"]));
        if content.is_empty() {
            continue;
        }
        let user = qq_nick(&first_str(row, &["Nick", "nick"]));
        let avatar = https_url(&first_str(row, &["Avatar", "avatar"]));
        let uid = first_str(row, &["EncryptUin", "encryptUin", "Uin", "uin"]);
        let liked = first_i64(row, &["PraiseNum", "praiseNum", "LikedCount"]);
        let time = normalize_time_ms(first_i64(row, &["PubTime", "pubTime", "time"]));
        out.push(CommentItem {
            user,
            avatar,
            content,
            liked,
            time,
            uid,
        });
    }
    out
}

/// 解析 QQ 评论接口响应（`hot=false` 为新评论 `comment.commentlist`，`hot=true` 为热门）。
///
/// 返回 `(items, total, raw_len)`；`code` 非 0、`req.code` 非 0 或非对象时返回 `None`。
pub fn parse_qq_page(data: &Value, hot: bool) -> Option<(Vec<CommentItem>, u64, usize)> {
    if !data.is_object() || !code_is_zero(data.get("code")) {
        return None;
    }
    if hot {
        if !code_is_zero(data.pointer("/req/code")) {
            return None;
        }
        let list = data.pointer("/req/data/CommentList");
        let rows = list
            .and_then(|l| l.get("Comments"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let total = list
            .and_then(|l| l.get("Total"))
            .map(|v| value_u64(Some(v)))
            .unwrap_or(0);
        let raw_len = rows.len();
        Some((parse_qq_hot_comments(&rows), total, raw_len))
    } else {
        let comment = data.get("comment")?;
        let rows = comment
            .get("commentlist")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let total = comment
            .get("commenttotal")
            .map(|v| value_u64(Some(v)))
            .unwrap_or(0);
        let raw_len = rows.len();
        Some((parse_qq_new_comments(&rows), total, raw_len))
    }
}

async fn qq_song_id(ctx: &Ctx, songmid: &str) -> Result<String> {
    let body = json!({
        "comm": { "ct": "19", "cv": "1859", "uin": "0" },
        "req": {
            "module": "music.pf_song_detail_svr",
            "method": "get_song_detail_yqq",
            "param": { "song_type": 0, "song_mid": songmid }
        }
    });
    let resp = ctx
        .http
        .post(QQ_SONG_INFO_API)
        .header(reqwest::header::USER_AGENT, QQ_COMMENT_UA)
        .json(&body)
        .timeout(crate::source_timeout(ctx))
        .send()
        .await
        .map_err(|e| SourceError::api(502, format!("QQ 音乐歌曲信息请求失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(SourceError::api(
            502,
            format!("QQ 音乐歌曲信息接口返回 HTTP {}", resp.status().as_u16()),
        ));
    }
    let data: Value = resp
        .json()
        .await
        .map_err(|e| SourceError::api(502, format!("QQ 音乐歌曲信息响应解析失败：{e}")))?;
    if !code_is_zero(data.get("code")) || !code_is_zero(data.pointer("/req/code")) {
        return Err(SourceError::api(502, "QQ 音乐歌曲信息接口返回异常"));
    }
    let id = value_str(data.pointer("/req/data/track_info/id"));
    if id.is_empty() || id == "0" {
        return Err(SourceError::api(404, "QQ 音乐歌曲不存在或无法获取评论"));
    }
    Ok(id)
}

async fn qq_new_page(
    ctx: &Ctx,
    song_id: &str,
    limit: usize,
    page_index: usize,
) -> Result<(Vec<CommentItem>, u64, usize)> {
    let form = [
        ("uin", "0".to_string()),
        ("format", "json".to_string()),
        ("cid", "205360772".to_string()),
        ("reqtype", "2".to_string()),
        ("biztype", "1".to_string()),
        ("topid", song_id.to_string()),
        ("cmd", "8".to_string()),
        ("needmusiccrit", "1".to_string()),
        ("pagenum", page_index.to_string()),
        ("pagesize", limit.to_string()),
    ];
    let resp = ctx
        .http
        .post(QQ_COMMENT_API)
        .header(reqwest::header::USER_AGENT, QQ_COMMENT_UA)
        .header(reqwest::header::REFERER, "https://y.qq.com/")
        .form(&form)
        .timeout(crate::source_timeout(ctx))
        .send()
        .await
        .map_err(|e| SourceError::api(502, format!("QQ 音乐评论请求失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(SourceError::api(
            502,
            format!("QQ 音乐评论接口返回 HTTP {}", resp.status().as_u16()),
        ));
    }
    let data: Value = resp
        .json()
        .await
        .map_err(|e| SourceError::api(502, format!("QQ 音乐评论响应解析失败：{e}")))?;
    parse_qq_page(&data, false).ok_or_else(|| SourceError::api(502, "QQ 音乐评论接口返回异常"))
}

async fn qq_hot_page(
    ctx: &Ctx,
    song_id: &str,
    limit: usize,
    page_index: usize,
) -> Result<(Vec<CommentItem>, u64, usize)> {
    let body = json!({
        "comm": {
            "cv": 4747474,
            "ct": 24,
            "format": "json",
            "inCharset": "utf-8",
            "outCharset": "utf-8",
            "notice": 0,
            "platform": "yqq.json",
            "needNewCode": 1,
            "uin": 0
        },
        "req": {
            "module": "music.globalComment.CommentRead",
            "method": "GetHotCommentList",
            "param": {
                "BizType": 1,
                "BizId": song_id,
                "LastCommentSeqNo": "",
                "PageSize": limit,
                "PageNum": page_index,
                "HotType": 1,
                "WithAirborne": 0,
                "PicEnable": 1
            }
        }
    });
    let resp = ctx
        .http
        .post(QQ_SONG_INFO_API)
        .header(reqwest::header::USER_AGENT, QQ_HOT_UA)
        .header(reqwest::header::REFERER, "https://y.qq.com/")
        .header(reqwest::header::ORIGIN, "https://y.qq.com")
        .json(&body)
        .timeout(crate::source_timeout(ctx))
        .send()
        .await
        .map_err(|e| SourceError::api(502, format!("QQ 音乐热门评论请求失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(SourceError::api(
            502,
            format!("QQ 音乐热门评论接口返回 HTTP {}", resp.status().as_u16()),
        ));
    }
    let data: Value = resp
        .json()
        .await
        .map_err(|e| SourceError::api(502, format!("QQ 音乐热门评论响应解析失败：{e}")))?;
    parse_qq_page(&data, true).ok_or_else(|| SourceError::api(502, "QQ 音乐热门评论接口返回异常"))
}

/// 按 QQ 音乐歌曲 mid 抓评论：首页合并热门 + 最新并去重；热门抓取失败静默忽略。
pub async fn fetch_qq_comments(
    ctx: &Ctx,
    songmid: &str,
    limit: usize,
    offset: usize,
) -> Result<(Vec<CommentItem>, bool)> {
    let mid = songmid.trim();
    if mid.is_empty() {
        return Err(SourceError::api(400, "缺少 QQ 音乐歌曲 mid"));
    }
    let limit = clamp_comment_limit(limit);
    let offset = offset.min(usize::MAX / 2);
    let page = offset / limit + 1;
    let page_index = page - 1;
    let song_id = qq_song_id(ctx, mid).await?;
    let hot = if offset == 0 {
        qq_hot_page(ctx, &song_id, limit, 0)
            .await
            .map(|(items, _, _)| items)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let (fresh, total, raw_len) = qq_new_page(ctx, &song_id, limit, page_index).await?;
    let merged = merge_comments(&hot, &fresh, limit);
    let has_more = has_more_from_total(total, offset, raw_len, limit);
    Ok((merged, has_more))
}

// ---------------------------------------------------------------- 酷我

pub const KUWO_COMMENT_API: &str = "https://ncomment.kuwo.cn/com.s";
const KUWO_COMMENT_UA: &str = "Dalvik/2.1.0 (Linux; U; Android 9;)";

/// 解析酷我评论数组（`comments` 或 `hot_comments`）。
pub fn parse_kuwo_comments(rows: &[Value]) -> Vec<CommentItem> {
    let mut out = Vec::new();
    for row in rows {
        if !row.is_object() {
            continue;
        }
        let content = first_str(row, &["msg", "content"]);
        if content.is_empty() {
            continue;
        }
        let user = first_str(row, &["u_name", "userName", "nickname", "uname"]);
        let avatar = https_url(&first_str(row, &["u_pic", "avatar", "userPic"]));
        let uid = first_str(row, &["u_id", "uid", "userId"]);
        let liked = first_i64(row, &["like_num", "likeNum", "likedCount", "like"]);
        let time = normalize_time_ms(first_i64(row, &["time", "ctime", "createTime"]));
        out.push(CommentItem {
            user,
            avatar,
            content,
            liked,
            time,
            uid,
        });
    }
    out
}

/// 解析酷我评论接口响应：`code` 非 `"200"` 或非对象返回 `None`。
pub fn parse_kuwo_page(data: &Value, hot: bool) -> Option<(Vec<CommentItem>, u64, usize)> {
    if !data.is_object() {
        return None;
    }
    let code = value_str(data.get("code"));
    if code != "200" {
        return None;
    }
    let (rows_key, total_key) = if hot {
        ("hot_comments", "hot_comments_counts")
    } else {
        ("comments", "comments_counts")
    };
    let rows = data
        .get(rows_key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total = data
        .get(total_key)
        .map(|v| value_u64(Some(v)))
        .unwrap_or(0);
    let raw_len = rows.len();
    Some((parse_kuwo_comments(&rows), total, raw_len))
}

async fn kuwo_page(
    ctx: &Ctx,
    rid: &str,
    kind: &str,
    start: usize,
    limit: usize,
) -> Result<(Vec<CommentItem>, u64, usize)> {
    let resp = ctx
        .http
        .get(KUWO_COMMENT_API)
        .query(&[
            ("f", "web".to_string()),
            ("type", kind.to_string()),
            ("aapiver", "1".to_string()),
            ("prod", "kwplayer_ar_10.5.2.0".to_string()),
            ("digest", "15".to_string()),
            ("sid", rid.to_string()),
            ("start", start.to_string()),
            ("msgflag", "1".to_string()),
            ("count", limit.to_string()),
            ("newver", "3".to_string()),
            ("uid", "0".to_string()),
        ])
        .header(reqwest::header::USER_AGENT, KUWO_COMMENT_UA)
        .timeout(crate::source_timeout(ctx))
        .send()
        .await
        .map_err(|e| SourceError::api(502, format!("酷我评论请求失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(SourceError::api(
            502,
            format!("酷我评论接口返回 HTTP {}", resp.status().as_u16()),
        ));
    }
    let data: Value = resp
        .json()
        .await
        .map_err(|e| SourceError::api(502, format!("酷我评论响应解析失败：{e}")))?;
    let hot = kind == "get_rec_comment";
    parse_kuwo_page(&data, hot).ok_or_else(|| SourceError::api(502, "酷我评论接口返回异常"))
}

/// 按酷我歌曲 rid 抓评论：首页合并热门 + 最新并去重；热门抓取失败静默忽略。
pub async fn fetch_kuwo_comments(
    ctx: &Ctx,
    rid: &str,
    limit: usize,
    offset: usize,
) -> Result<(Vec<CommentItem>, bool)> {
    let rid = rid.trim();
    if rid.is_empty() {
        return Err(SourceError::api(400, "缺少酷我歌曲 id"));
    }
    let limit = clamp_comment_limit(limit);
    let offset = offset.min(usize::MAX / 2);
    let hot = if offset == 0 {
        kuwo_page(ctx, rid, "get_rec_comment", 0, limit)
            .await
            .map(|(items, _, _)| items)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let (fresh, total, raw_len) = kuwo_page(ctx, rid, "get_comment", offset, limit).await?;
    let merged = merge_comments(&hot, &fresh, limit);
    let has_more = has_more_from_total(total, offset, raw_len, limit);
    Ok((merged, has_more))
}

// ---------------------------------------------------------------- 酷狗

pub const KUGOU_COMMENT_HOST: &str = "http://m.comment.service.kugou.com";
const KUGOU_COMMENT_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/107.0.0.0 Safari/537.36 Edg/107.0.1418.24";
const KUGOU_SIGN_KEY: &str = "OIlwieks28dk2k092lksi2UIkp";

/// 酷狗评论接口签名：`md5(KEY + 按 key 排序后的 "k=v" 直接拼接 + KEY)`。
pub fn kugou_signature(params: &str) -> String {
    let mut parts: Vec<&str> = params.split('&').collect();
    parts.sort_unstable();
    crate::kugou::md5_hex(format!("{KUGOU_SIGN_KEY}{}{KUGOU_SIGN_KEY}", parts.join("")).as_bytes())
}

fn decode_basic_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn kugou_text(row: &Value) -> String {
    let mut text = first_str(row, &["content"]).replace("\\n", "\n");
    if let Some(atlist) = row.get("atlist").and_then(Value::as_array) {
        for at in atlist {
            let id = first_str(at, &["id"]);
            let name = first_str(at, &["name"]);
            if !id.is_empty() {
                text = text.replace(&format!("[at={id}]"), &format!("@{name} "));
            }
        }
    }
    let text = text.replace("[/at]", "");
    decode_basic_entities(&text).trim().to_string()
}

/// 解析酷狗评论数组（`list`）。带 `pcontent` 的行是回复，用被回复者信息作为展示主体。
pub fn parse_kugou_comments(rows: &[Value]) -> Vec<CommentItem> {
    let mut out = Vec::new();
    for row in rows {
        if !row.is_object() {
            continue;
        }
        let pcontent = first_str(row, &["pcontent"]);
        if !pcontent.is_empty() {
            out.push(CommentItem {
                user: first_str(row, &["puser", "puser_name"]),
                avatar: String::new(),
                content: decode_basic_entities(&pcontent.replace("\\n", "\n"))
                    .trim()
                    .to_string(),
                liked: 0,
                time: 0,
                uid: first_str(row, &["puser_id"]),
            });
            continue;
        }
        let content = kugou_text(row);
        if content.is_empty() {
            continue;
        }
        let liked = row
            .get("like")
            .map(|l| first_i64(l, &["likenum", "like_num", "num"]))
            .unwrap_or(0)
            .max(first_i64(row, &["like_num", "likenum", "likedCount"]));
        let time = normalize_time_ms(first_i64(row, &["addtime", "time", "ctime"]));
        out.push(CommentItem {
            user: first_str(row, &["user_name", "nickname", "username"]),
            avatar: https_url(&first_str(row, &["user_pic", "avatar"])),
            content,
            liked,
            time,
            uid: first_str(row, &["user_id", "uid"]),
        });
    }
    out
}

/// 解析酷狗评论接口响应：`err_code` 非 0 或非对象返回 `None`。
pub fn parse_kugou_page(data: &Value) -> Option<(Vec<CommentItem>, u64, usize)> {
    if !data.is_object() || !code_is_zero(data.get("err_code")) {
        return None;
    }
    let rows = data
        .get("list")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total = data.get("count").map(|v| value_u64(Some(v))).unwrap_or(0);
    let raw_len = rows.len();
    Some((parse_kugou_comments(&rows), total, raw_len))
}

async fn kugou_page(
    ctx: &Ctx,
    hash: &str,
    kind: &str,
    page: usize,
    limit: usize,
) -> Result<(Vec<CommentItem>, u64, usize)> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let params = format!(
        "dfid=0&mid=16249512204336365674023395779019&clienttime={timestamp}&uuid=0&extdata={hash}&appid=1005&code=fc4be23b4e972707f36b8a828a93ba8a&schash={hash}&clientver=11409&p={page}&clienttoken=&pagesize={limit}&ver=10&kugouid=0"
    );
    let signature = kugou_signature(&params);
    let url = format!("{KUGOU_COMMENT_HOST}/r/v1/rank/{kind}?{params}&signature={signature}");
    let resp = ctx
        .http
        .get(&url)
        .header(reqwest::header::USER_AGENT, KUGOU_COMMENT_UA)
        .timeout(crate::source_timeout(ctx))
        .send()
        .await
        .map_err(|e| SourceError::api(502, format!("酷狗评论请求失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(SourceError::api(
            502,
            format!("酷狗评论接口返回 HTTP {}", resp.status().as_u16()),
        ));
    }
    let data: Value = resp
        .json()
        .await
        .map_err(|e| SourceError::api(502, format!("酷狗评论响应解析失败：{e}")))?;
    parse_kugou_page(&data).ok_or_else(|| SourceError::api(502, "酷狗评论接口返回异常"))
}

/// 按酷狗歌曲 hash 抓评论：首页合并热门 + 最新并去重；热门抓取失败静默忽略。
pub async fn fetch_kugou_comments(
    ctx: &Ctx,
    hash: &str,
    limit: usize,
    offset: usize,
) -> Result<(Vec<CommentItem>, bool)> {
    let hash = hash.trim();
    if hash.is_empty() {
        return Err(SourceError::api(400, "缺少酷狗歌曲 hash"));
    }
    let limit = clamp_comment_limit(limit);
    let offset = offset.min(usize::MAX / 2);
    let page = offset / limit + 1;
    let hot = if offset == 0 {
        kugou_page(ctx, hash, "topliked", 1, limit)
            .await
            .map(|(items, _, _)| items)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let (fresh, total, raw_len) = kugou_page(ctx, hash, "newest", page, limit).await?;
    let merged = merge_comments(&hot, &fresh, limit);
    let has_more = has_more_from_total(total, offset, raw_len, limit);
    Ok((merged, has_more))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(user: &str, content: &str, uid: &str) -> CommentItem {
        CommentItem {
            user: user.to_string(),
            avatar: String::new(),
            content: content.to_string(),
            liked: 0,
            time: 0,
            uid: uid.to_string(),
        }
    }

    // ---------------- QQ 音乐

    #[test]
    fn qq_new_comments_fixture_parses_fields() {
        let rows = vec![
            json!({
                "rootcommentid": "100",
                "commentid": "100",
                "rootcommentcontent": "好听\\n单曲循环[em]e400846[/em]",
                "rootcommentnick": "@小明",
                "avatarurl": "http://q.qlogo.cn/head/1.jpg",
                "encrypt_rootcommentuin": "enc_abc",
                "praisenum": 12,
                "time": "1700000000"
            }),
            json!({
                "rootcommentid": "101",
                "commentid": "101",
                "rootcommentcontent": "   ",
                "rootcommentnick": "空评论",
                "time": "1700000000"
            }),
            json!({
                "rootcommentid": "102",
                "commentid": "102",
                "rootcommentcontent": "普通昵称不被截断",
                "rootcommentnick": "阿花",
                "avatarurl": "https://q.qlogo.cn/head/2.jpg",
                "encrypt_rootcommentuin": "enc_def",
                "praisenum": "3",
                "time": 1700000001
            }),
        ];
        let got = parse_qq_new_comments(&rows);
        assert_eq!(got.len(), 2, "空正文要丢弃");
        assert_eq!(got[0].user, "小明");
        assert_eq!(got[0].content, "好听\n单曲循环");
        assert_eq!(got[0].avatar, "https://q.qlogo.cn/head/1.jpg");
        assert_eq!(got[0].uid, "enc_abc");
        assert_eq!(got[0].liked, 12);
        assert_eq!(got[0].time, 1_700_000_000_000);
        assert_eq!(got[1].user, "阿花");
        assert_eq!(got[1].liked, 3);
        assert_eq!(got[1].time, 1_700_000_001_000);
    }

    #[test]
    fn qq_hot_comments_fixture_parses_fields() {
        let data = json!({
            "code": 0,
            "req": {
                "code": 0,
                "data": {
                    "CommentList": {
                        "Total": 2,
                        "Comments": [{
                            "SeqNo": "s1",
                            "CmId": "c1",
                            "Content": "热评[em]e401236[/em]",
                            "Nick": "小红",
                            "Avatar": "http://thirdqq.qlogo.cn/a.jpg",
                            "EncryptUin": "enc_hot",
                            "PraiseNum": 99,
                            "PubTime": "1700000100"
                        }]
                    }
                }
            }
        });
        let (items, total, raw_len) = parse_qq_page(&data, true).expect("热门响应应可解析");
        assert_eq!(total, 2);
        assert_eq!(raw_len, 1);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].content, "热评");
        assert_eq!(items[0].user, "小红");
        assert_eq!(items[0].avatar, "https://thirdqq.qlogo.cn/a.jpg");
        assert_eq!(items[0].uid, "enc_hot");
        assert_eq!(items[0].liked, 99);
        assert_eq!(items[0].time, 1_700_000_100_000);
    }

    #[test]
    fn qq_page_rejects_non_zero_code() {
        assert!(parse_qq_page(&json!({ "code": 1, "comment": {} }), false).is_none());
        assert!(parse_qq_page(&json!({ "code": 0, "req": { "code": 1 } }), true).is_none());
        assert!(parse_qq_page(&Value::Null, false).is_none());
        let ok = json!({
            "code": 0,
            "comment": {
                "commenttotal": "25",
                "commentlist": [
                    { "rootcommentcontent": "a", "rootcommentnick": "u", "time": "1700000000" }
                ]
            }
        });
        let (items, total, raw_len) = parse_qq_page(&ok, false).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(total, 25);
        assert_eq!(raw_len, 1);
    }

    // ---------------- 酷我

    #[test]
    fn kuwo_comments_fixture_parses_fields() {
        let data = json!({
            "code": "200",
            "comments_counts": "31",
            "comments": [
                {
                    "id": "1",
                    "msg": "酷我评论",
                    "time": "1700000000",
                    "u_name": "酷我用户",
                    "u_pic": "http://img.kuwo.cn/u.jpg",
                    "u_id": "9527",
                    "like_num": "8"
                },
                { "id": "2", "msg": "", "u_name": "空" }
            ]
        });
        let (items, total, raw_len) = parse_kuwo_page(&data, false).unwrap();
        assert_eq!(total, 31);
        assert_eq!(raw_len, 2);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].content, "酷我评论");
        assert_eq!(items[0].user, "酷我用户");
        assert_eq!(items[0].avatar, "https://img.kuwo.cn/u.jpg");
        assert_eq!(items[0].uid, "9527");
        assert_eq!(items[0].liked, 8);
        assert_eq!(items[0].time, 1_700_000_000_000);
        assert!(parse_kuwo_page(&json!({ "code": "500" }), false).is_none());
        assert!(parse_kuwo_page(&Value::Null, false).is_none());
    }

    #[test]
    fn kuwo_hot_fixture_reads_hot_keys() {
        let data = json!({
            "code": 200,
            "hot_comments_counts": 5,
            "hot_comments": [
                { "msg": "热门", "u_name": "甲", "u_id": "1", "like_num": 66, "time": "1700000200" }
            ]
        });
        let (items, total, raw_len) = parse_kuwo_page(&data, true).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].content, "热门");
        assert_eq!(items[0].liked, 66);
        assert_eq!(total, 5);
        assert_eq!(raw_len, 1);
    }

    // ---------------- 酷狗

    #[test]
    fn kugou_comments_fixture_parses_fields_and_at() {
        let data = json!({
            "err_code": 0,
            "count": 40,
            "list": [
                {
                    "id": "c1",
                    "content": "回复[at=42]朋友[/at] &amp; 好听",
                    "atlist": [{ "id": "42", "name": "朋友" }],
                    "user_name": "酷狗甲",
                    "user_pic": "http://imge.kugou.com/u.jpg",
                    "user_id": "1001",
                    "like": { "likenum": 7 },
                    "addtime": 1700000000000i64
                },
                {
                    "id": "c2",
                    "pcontent": "被回复的评论",
                    "puser": "酷狗乙",
                    "puser_id": "1002"
                },
                { "id": "c3", "content": "", "user_name": "空" }
            ]
        });
        let (items, total, raw_len) = parse_kugou_page(&data).unwrap();
        assert_eq!(total, 40);
        assert_eq!(raw_len, 3);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].content, "回复@朋友 朋友 & 好听");
        assert_eq!(items[0].user, "酷狗甲");
        assert_eq!(items[0].avatar, "https://imge.kugou.com/u.jpg");
        assert_eq!(items[0].uid, "1001");
        assert_eq!(items[0].liked, 7);
        assert_eq!(items[0].time, 1_700_000_000_000);
        assert_eq!(items[1].user, "酷狗乙");
        assert_eq!(items[1].uid, "1002");
        assert_eq!(items[1].content, "被回复的评论");
        assert!(parse_kugou_page(&json!({ "err_code": 1, "list": [] })).is_none());
    }

    #[test]
    fn kugou_signature_sorts_params_and_matches_md5() {
        let a = kugou_signature("b=2&a=1");
        let b = kugou_signature("a=1&b=2");
        assert_eq!(a, b, "参数顺序不应影响签名");
        let expect = crate::kugou::md5_hex(
            format!("{KUGOU_SIGN_KEY}a=1b=2{KUGOU_SIGN_KEY}").as_bytes(),
        );
        assert_eq!(a, expect);
    }

    // ---------------- 网易云（自 netease.rs 迁移）

    #[test]
    fn netease_parse_comments_merges_hot_first_and_dedupes() {
        let data = json!({
            "code": 200,
            "more": true,
            "total": 100,
            "hotComments": [
                {
                    "commentId": 101,
                    "user": {"nickname": "热门甲", "avatarUrl": "http://p1.music.126.net/a.jpg", "userId": 10001},
                    "content": "热门评论",
                    "likedCount": 999,
                    "time": 1700000000000i64
                }
            ],
            "comments": [
                {
                    "commentId": 101,
                    "user": {"nickname": "热门甲", "avatarUrl": "http://p1.music.126.net/a.jpg", "userId": 10001},
                    "content": "热门评论",
                    "likedCount": 999,
                    "time": 1700000000000i64
                },
                {
                    "commentId": 102,
                    "user": {"nickname": "最新乙", "avatarUrl": "https://p2.music.126.net/b.jpg", "userId": "10002"},
                    "content": "最新评论",
                    "likedCount": 7,
                    "time": 1700000001000i64
                }
            ]
        });
        let (items, has_more) = parse_netease_comments(&data, 20, 0);
        assert!(has_more);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].user, "热门甲");
        assert_eq!(items[0].content, "热门评论");
        assert_eq!(items[0].avatar, "https://p1.music.126.net/a.jpg");
        assert_eq!(items[0].liked, 999);
        assert_eq!(items[0].time, 1700000000000);
        assert_eq!(items[0].uid, "10001");
        assert_eq!(items[1].user, "最新乙");
        assert_eq!(items[1].avatar, "https://p2.music.126.net/b.jpg");
        assert_eq!(items[1].liked, 7);
        assert_eq!(items[1].uid, "10002");
    }

    #[test]
    fn netease_parse_comments_truncates_to_limit() {
        let rows: Vec<Value> = (0..5)
            .map(|i| {
                json!({
                    "commentId": i,
                    "user": {"nickname": format!("u{i}")},
                    "content": format!("c{i}"),
                    "likedCount": i,
                    "time": i,
                })
            })
            .collect();
        let data = json!({"code": 200, "comments": rows, "more": true});
        let (items, has_more) = parse_netease_comments(&data, 3, 0);
        assert_eq!(items.len(), 3);
        assert_eq!(items[2].content, "c2");
        assert!(has_more);
    }

    #[test]
    fn netease_parse_comments_tolerates_empty_and_missing_fields() {
        // 非对象 / null / 空对象
        assert_eq!(parse_netease_comments(&Value::Null, 20, 0), (Vec::new(), false));
        assert_eq!(parse_netease_comments(&json!([]), 20, 0), (Vec::new(), false));
        assert_eq!(parse_netease_comments(&json!({}), 20, 0), (Vec::new(), false));
        // code 非 200
        let bad = json!({"code": -460, "comments": [{"content": "x"}]});
        assert_eq!(parse_netease_comments(&bad, 20, 0), (Vec::new(), false));
        // 缺字段 / 类型错误 / 空正文
        let data = json!({
            "code": 200,
            "hotComments": "not-an-array",
            "comments": [
                null,
                42,
                {"content": "   "},
                {"user": {"nickname": "只有昵称"}, "content": "正文A"},
                {"user": {"nickname": null, "avatarUrl": 123}, "content": "正文B", "likedCount": "oops", "time": null}
            ]
        });
        let (items, has_more) = parse_netease_comments(&data, 20, 0);
        assert!(!has_more);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].user, "只有昵称");
        assert_eq!(items[0].avatar, "");
        assert_eq!(items[0].content, "正文A");
        assert_eq!(items[0].liked, 0);
        assert_eq!(items[0].time, 0);
        assert_eq!(items[0].uid, "");
        assert_eq!(items[1].user, "");
        assert_eq!(items[1].avatar, "");
        assert_eq!(items[1].content, "正文B");
        assert_eq!(items[1].liked, 0);
    }

    #[test]
    fn netease_parse_comments_has_more_rules() {
        // 显式 more 优先
        let d = json!({"code": 200, "comments": [{"content": "a"}], "more": true, "total": 1});
        assert!(parse_netease_comments(&d, 20, 0).1);
        let d = json!({"code": 200, "comments": [{"content": "a"}], "more": false, "total": 999});
        assert!(!parse_netease_comments(&d, 20, 0).1);
        // 无 more 时按 total 与 offset + 本页条数判断
        let d = json!({"code": 200, "comments": [{"content": "a"}, {"content": "b"}], "total": 10});
        assert!(parse_netease_comments(&d, 20, 0).1);
        assert!(parse_netease_comments(&d, 20, 7).1);
        assert!(!parse_netease_comments(&d, 20, 8).1);
        assert!(!parse_netease_comments(&d, 20, 10).1);
        // total 缺失 → false
        let d = json!({"code": 200, "comments": [{"content": "a"}]});
        assert!(!parse_netease_comments(&d, 20, 0).1);
    }

    // ---------------- 统一入口分发

    #[test]
    fn comment_platform_maps_aliases_and_unsupported_sources() {
        for raw in ["wy", "WY", "netease", "163", "网易云"] {
            assert_eq!(comment_platform(raw), CommentPlatform::Netease, "{raw}");
        }
        for raw in ["tx", "TX", "qq", "qqmusic"] {
            assert_eq!(comment_platform(raw), CommentPlatform::QQ, "{raw}");
        }
        for raw in ["kw", "kuwo", "KuwoMusicClient"] {
            assert_eq!(comment_platform(raw), CommentPlatform::Kuwo, "{raw}");
        }
        for raw in ["kg", "kugou", "KugouMusicClient"] {
            assert_eq!(comment_platform(raw), CommentPlatform::Kugou, "{raw}");
        }
        for raw in ["mg", "migu", "MiguMusicClient", "local", "unknown", ""] {
            assert_eq!(comment_platform(raw), CommentPlatform::Unsupported, "{raw}");
        }
    }

    #[tokio::test]
    async fn fetch_comments_unsupported_source_returns_empty_without_network() {
        let ctx = Ctx::new(crate::Config::default()).expect("ctx");
        let (items, has_more) = fetch_comments(&ctx, "migu", "123", 20, 0)
            .await
            .expect("无评论能力的源应返回空而不是报错");
        assert!(items.is_empty());
        assert!(!has_more);
    }

    // ---------------- 合并与分页

    #[test]
    fn merge_comments_hot_first_dedupes_and_truncates() {
        let hot = vec![item("甲", "同一句", "1"), item("乙", "热评", "2")];
        let fresh = vec![item("甲", "同一句", "1"), item("丙", "新评", "3")];
        let merged = merge_comments(&hot, &fresh, 10);
        let contents: Vec<&str> = merged.iter().map(|c| c.content.as_str()).collect();
        assert_eq!(contents, vec!["同一句", "热评", "新评"]);
        let limited = merge_comments(&hot, &fresh, 2);
        assert_eq!(limited.len(), 2);
        assert_eq!(limited[1].content, "热评");
    }

    #[test]
    fn has_more_uses_total_then_falls_back_to_full_page() {
        assert!(has_more_from_total(100, 0, 20, 20));
        assert!(!has_more_from_total(20, 0, 20, 20));
        assert!(has_more_from_total(45, 20, 20, 20));
        assert!(!has_more_from_total(45, 40, 5, 20));
        assert!(has_more_from_total(0, 0, 20, 20));
        assert!(!has_more_from_total(0, 0, 3, 20));
    }

    #[test]
    fn normalize_time_and_limit_helpers() {
        assert_eq!(normalize_time_ms(1_700_000_000), 1_700_000_000_000);
        assert_eq!(normalize_time_ms(1_700_000_000_000), 1_700_000_000_000);
        assert_eq!(normalize_time_ms(0), 0);
        assert_eq!(normalize_time_ms(-5), 0);
        assert_eq!(clamp_comment_limit(0), 20);
        assert_eq!(clamp_comment_limit(999), 50);
        assert_eq!(clamp_comment_limit(15), 15);
    }

    #[test]
    fn qq_nick_and_em_token_helpers() {
        assert_eq!(qq_nick("@张三"), "张三");
        assert_eq!(qq_nick("\u{200b}李四"), "李四");
        assert_eq!(qq_nick("王五"), "王五");
        assert_eq!(strip_qq_em_tokens("a[em]e400846[/em]b[em]x[/em]"), "ab[em]x[/em]");
    }
}
