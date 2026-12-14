//! 各端点分组。设计原则：
//!
//! - 每个方法一个 `async fn`，签名统一 `(&Ctx) -> Response`，**自己负责**把错误
//!   写成协议内错误（HTTP 200 + `<error>`），不再向上抛 `Result`；
//! - 只有真正需要 await 的（stream / getLyrics）才真的 await，其余照样 `async`
//!   只为让分发表的 arm 形状一致；
//! - 数据一律走 `domain/*`，不直接碰 `store` 的读写（唯一例外是只读的 `albums()`
//!   / `artists()` 全量遍历，那是为了和旧版 `buildIndex` 保持同一份输入）。

use axum::http::HeaderMap;
use axum::response::Response;

use super::auth::Auth;
use super::model::Envelope;
use super::model::ToXml;
use super::params::Params;
use super::respond;
use crate::state::AppState;

pub mod annotations;
pub mod browse;
pub mod lists;
pub mod media;
pub mod playlists;
pub mod search;
pub mod system;

/// 一次请求的上下文。生命周期绑定在请求解析出来的 `Params` 上，避免拷贝。
pub struct Ctx<'a> {
    pub st: &'a AppState,
    pub auth: Auth,
    pub p: &'a Params,
    pub json: bool,
    /// 原始请求头（Range / If-Range / Authorization / Cookie 都从这里拿）。
    pub headers: &'a HeaderMap,
    /// 是否为 HEAD 请求（stream 只回头不回体）。
    pub head: bool,
}

impl Ctx<'_> {
    pub fn user(&self) -> &str {
        &self.auth.user
    }

    pub fn admin(&self) -> bool {
        self.auth.admin
    }

    /// 成功信封，闭包里填载荷。
    pub fn ok_with(&self, fill: impl FnOnce(&mut Envelope)) -> Response {
        let mut env = Envelope::ok();
        fill(&mut env);
        respond::ok(env, self.json)
    }

    pub fn fail(&self, code: i32, message: &str) -> Response {
        respond::fail(code, message, self.json)
    }

    /// 取必需参数；缺了直接给 10。
    pub fn required(&self, key: &str) -> Result<String, Response> {
        let v = self.p.trimmed(key);
        if v.is_empty() {
            return Err(self.fail(
                respond::code::MISSING_PARAM,
                &format!("缺少 {key}"),
            ));
        }
        Ok(v)
    }
}

/// 把一个信封直接当 XML 片段拼进容器用（当前没用，留着给后续 FNOS 层复用）。
#[allow(dead_code)]
pub fn xml_ptr(env: &Envelope) -> String {
    let mut x = super::xml::Xml::new();
    env.to_xml(&mut x);
    x.into_string()
}
