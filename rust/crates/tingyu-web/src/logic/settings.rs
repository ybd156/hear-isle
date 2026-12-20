use leptos::prelude::*;

use crate::api::{self, SettingsResp};
use crate::state::Store;

pub async fn load() -> Result<SettingsResp, String> {
    api::settings().await
}

/// 只提交白名单字段，避免把只读字段回写触发服务端校验失败
pub fn save(s: Store, patch: serde_json::Value) {
    save_keyed(s, "", patch);
}

/// 带字段键的保存（t144）。
///
/// 失败时做两件事：①`toast_err` 把**服务端原话**（`api::exec` 已经从
/// `{"message":"同时下载数只能是 1–8"}` 里取出来了）原样弹出来，不吞；
/// ②把「键 → 原话」写进 `Store::settings_err`，让对应字段自己显示
/// `aria-invalid` 和同一句话，用户不用去追一个已经消失的 toast。
///
/// 成功时清空该错误并弹「已保存」——克制的一行确认，不弹详情。
pub fn save_keyed(s: Store, key: &str, patch: serde_json::Value) {
    save_keyed_msg(s, key, patch, "已保存");
}

/// 同 [`save_keyed`]，但成功 toast 可自定义（例如即时生效的设置提示
/// 「已保存，即时生效」）。
pub fn save_keyed_msg(s: Store, key: &str, patch: serde_json::Value, ok_msg: &'static str) {
    let key = key.to_string();
    leptos::task::spawn_local(async move {
        match api::update_settings(patch).await {
            Ok(_) => {
                s.settings_err.set(None);
                s.toast(ok_msg);
                if let Ok(r) = load().await {
                    s.settings.set(r.settings);
                }
                // 设置可能改变曲库统计口径（如 chartsInLibrary 关闭榜单曲目入库）：
                // 递增全局代次，让侧栏计数与当前页列表重新拉取。
                s.reload.update(|n| *n += 1);
            }
            Err(e) => {
                if !key.is_empty() {
                    s.settings_err.set(Some((key, e.clone())));
                }
                crate::state::toast_err(&e);
            }
        }
    });
}
