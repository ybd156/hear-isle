use leptos::prelude::*;

use crate::api::{self, SettingsResp};
use crate::state::Store;

pub async fn load() -> Result<SettingsResp, String> {
    api::settings().await
}

/// 只提交白名单字段，避免把只读字段回写触发服务端校验失败
pub fn save(s: Store, patch: serde_json::Value) {
    leptos::task::spawn_local(async move {
        match api::update_settings(patch).await {
            Ok(_) => {
                s.toast("已保存");
                if let Ok(r) = load().await {
                    s.settings.set(r.settings);
                }
            }
            Err(e) => s.toast(e),
        }
    });
}
