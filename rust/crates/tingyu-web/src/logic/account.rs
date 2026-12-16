use leptos::prelude::*;

use crate::api::{self, Me};
use crate::state::{Auth, Store, TOKEN_KEY};
use crate::util::{ls_del, ls_set, navigate};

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
                // 深链回跳：登录前记住的原始路由优先；没有才落首页。
                let back = crate::util::take_login_target();
                navigate(back.as_deref().unwrap_or("#/home"));
                if let Ok(f) = crate::logic::library::favorites().await {
                    s.favs.set(f.into_iter().map(|t| t.id).collect());
                }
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
        s.user.set(None);
        s.admin.set(false);
        s.auth.set(Auth::LoggedOut);
        navigate("#/login");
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
