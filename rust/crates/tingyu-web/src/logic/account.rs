use leptos::prelude::*;

use crate::api::{self, Me};
use crate::state::{Auth, Store, TOKEN_KEY};
use crate::util::{clear_user_storage, ls_del, ls_set, reload_to, ss_del, LOGIN_TARGET_KEY};

#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub struct LoginResp {
    pub token: String,
    pub user: String,
    pub admin: bool,
    #[serde(rename = "weakPw")]
    pub weak_pw: bool,
}

pub fn login(s: Store, user: String, pw: String) {
    let user = user.trim().to_string();
    s.login_err.set(None);
    if user.is_empty() || pw.is_empty() {
        let msg = "请输入用户名和密码".to_string();
        s.login_err.set(Some(msg.clone()));
        s.toast(msg);
        return;
    }
    leptos::task::spawn_local(async move {
        let body = serde_json::json!({ "username": user, "pw": pw }).to_string();
        match api::post_json::<LoginResp>("/api/auth/login", &body).await {
            Ok(r) => {
                api::set_token(&r.token);
                ls_set(TOKEN_KEY, &r.token);
                // 深链回跳：先取走登录前记住的原始路由（取出即删），再清用户缓存。
                let back = crate::util::take_login_target();
                // 换账号登录：清掉上一个人留下的队列/历史/搜索词等用户级缓存。
                clear_user_storage();
                // 同时清空内存里的播放上下文：页面重载触发 visibilitychange 时
                // persist::save 看到空队列只会删键，不会把旧账号的队列写回去。
                crate::persist::clear();
                s.queue.set(Vec::new());
                s.qindex.set(-1);
                s.playing.set(false);
                s.loading.set(false);
                crate::player::discard_prefetch();
                if let Some(a) = crate::player::audio() {
                    a.pause().ok();
                }
                s.user.set(Some(if r.user.is_empty() {
                    user.clone()
                } else {
                    r.user
                }));
                s.admin.set(r.admin);
                s.auth.set(Auth::LoggedIn);
                s.toast(if r.weak_pw {
                    "登录成功，建议尽快改密码"
                } else {
                    "欢迎回来"
                });
                // 整页重载：所有模块级 thread_local 缓存（歌单详情/榜单/在线搜索/
                // 播放器预取等）随页面上下文一起归零，避免跨账号残留。
                reload_to(back.as_deref().unwrap_or("#/home"));
            }
            Err(e) => {
                s.login_err.set(Some(e.clone()));
                s.toast(e);
            }
        }
    });
}

pub fn logout(s: Store) {
    leptos::task::spawn_local(async move {
        let _ = api::logout().await;
        api::clear_token();
        ls_del(TOKEN_KEY);
        // 清掉本账号相关的本地缓存与一次性会话键，再整页重载回登录页。
        clear_user_storage();
        ss_del(LOGIN_TARGET_KEY);
        crate::persist::clear();
        s.user.set(None);
        s.admin.set(false);
        s.auth.set(Auth::LoggedOut);
        s.queue.set(Vec::new());
        s.qindex.set(-1);
        s.playing.set(false);
        s.loading.set(false);
        crate::player::discard_prefetch();
        if let Some(a) = crate::player::audio() {
            a.pause().ok();
        }
        reload_to("#/login");
    });
}

pub async fn me() -> Result<Me, String> {
    api::me().await
}

pub fn change_pw(s: Store, old: String, new: String) {
    leptos::task::spawn_local(async move {
        match api::change_password(&old, &new).await {
            Ok(_) => s.toast("密码已更新"),
            Err(e) => s.toast(e),
        }
    });
}
