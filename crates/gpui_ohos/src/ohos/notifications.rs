//! 系统通知：发布、取消与点击参数。

use std::sync::atomic::{AtomicI32, Ordering};

use futures::future::BoxFuture;

use crate::ohos::app;
use crate::ohos::fs;
use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::module;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::thread::EnvHandle;
use crate::ohos::js::value::JsValue;
use crate::ohos::types::{NotificationAction, PlatformError};

/// 点击通知时 WantAgent 带过去的参数名。
pub const NOTIFICATION_ID_PARAMETER: &str = "gpuiNotificationId";
pub const NOTIFICATION_TAG_PARAMETER: &str = "gpuiNotificationTag";
pub const NOTIFICATION_ACTION_PARAMETER: &str = "gpuiNotificationAction";

/// 平台 label 的字节上限。
const LABEL_LIMIT_BYTES: usize = 202;

/// 平台一条通知最多显示的按钮数。
const MAX_ACTIONS: usize = 2;

/// 通知开关关闭与用户拒绝授权的码。
const NOTIFICATION_DISABLED: u32 = 1600004;
/// 没有权限的码。
const NOTIFICATION_NO_PERMISSION: u32 = 1600014;
/// 应用被禁止发通知的码。
const NOTIFICATION_NOT_ALLOWED: u32 = 1600020;
/// 这条通知不存在的码。
const NOTIFICATION_NOT_EXISTS: u32 = 1600007;

/// 用户拒绝过通知授权。
const PREF_NOTIFICATION_REFUSED: &str = "notification_refused";

static NEXT_REQUEST_CODE: AtomicI32 = AtomicI32::new(1);

/// 通知 id：tag 的 FNV-1a 哈希取非负 31 位。
pub fn notification_id_of(tag: &str) -> u32 {
    let mut hash: u32 = 2166136261;
    for byte in tag.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16777619);
    }
    hash & 0x7fffffff
}

fn notification_error(what: &str, error: JsError) -> PlatformError {
    match error.code {
        Some(code)
            if code == NOTIFICATION_DISABLED
                || code == NOTIFICATION_NO_PERMISSION
                || code == NOTIFICATION_NOT_ALLOWED =>
        {
            PlatformError::NotPermitted(format!("{what}: {} ({code})", error.message))
        }
        Some(code) => PlatformError::Failed {
            code: code as i32,
            message: format!("{what}: {} ({code})", error.message),
        },
        None => PlatformError::Failed {
            code: 0,
            message: format!("{what}: {}", error.message),
        },
    }
}

/// 为一次点击建一个 WantAgent。
fn click_agent(
    env: &std::sync::Arc<EnvHandle>,
    context: &JsObject,
    parameters: Vec<(String, JsValue)>,
) -> BoxFuture<'static, Result<JsValue, JsError>> {
    let env = env.clone();
    let inside = env.clone();
    let context = context.clone();
    let prepared = env.run_and_wait("build want agent", move || -> Result<(JsObject, JsObject), JsError> {
        let ability = match context.get_on_js_thread(calls::PROP_ABILITY_INFO)? {
            JsValue::Object(object) => object,
            other => return Err(JsError::new(format!("abilityInfo is {other:?}"))),
        };
        let want = JsObject::new_object(&inside)?;
        want.set_on_js_thread(
            calls::PROP_BUNDLE_NAME,
            &ability.get_on_js_thread(calls::PROP_BUNDLE_NAME)?,
        )?;
        want.set_on_js_thread(
            calls::PROP_ABILITY_NAME,
            &ability.get_on_js_thread(calls::PROP_NAME)?,
        )?;
        let parameters_object = JsObject::new_object(&inside)?;
        for (key, value) in parameters {
            parameters_object.set_on_js_thread(&key, &value)?;
        }
        want.set_on_js_thread(calls::PROP_PARAMETERS, &JsValue::Object(parameters_object))?;
        let info = JsObject::new_object(&inside)?;
        info.set_on_js_thread(calls::PROP_WANTS, &JsValue::Array(vec![JsValue::Object(want)]))?;
        info.set_on_js_thread(calls::PROP_ACTION_TYPE, &JsValue::Int(1))?;
        info.set_on_js_thread(
            calls::PROP_REQUEST_CODE,
            &JsValue::Int(NEXT_REQUEST_CODE.fetch_add(1, Ordering::Relaxed)),
        )?;
        info.set_on_js_thread(
            calls::PROP_ACTION_FLAGS,
            &JsValue::Array(vec![JsValue::Int(2)]),
        )?;
        let want_agent = module::load(&inside, "@ohos.app.ability.wantAgent")?;
        Ok((want_agent, info))
    });
    match prepared {
        Ok((want_agent, info)) => {
            let future = want_agent.call_async::<JsValue>(calls::GET_WANT_AGENT, vec![JsValue::Object(info)]);
            Box::pin(async move { future.await })
        }
        Err(error) => Box::pin(async move { Err(error) }),
    }
}

/// 发布一条通知。
pub fn show(
    tag: &str,
    title: &str,
    body: &str,
    actions: &[NotificationAction],
) -> BoxFuture<'static, Result<(), PlatformError>> {
    let tag = tag.to_string();
    let title = title.to_string();
    let body = body.to_string();
    let actions = actions.to_vec();
    Box::pin(async move {
        if tag.len() > LABEL_LIMIT_BYTES {
            return Err(PlatformError::Failed {
                code: 0,
                message: format!(
                    "notification tag {tag} is {} bytes; the platform label limit is {LABEL_LIMIT_BYTES} bytes",
                    tag.len()
                ),
            });
        }
        let Some(context) = app::current_context() else {
            return Err(PlatformError::Failed {
                code: 0,
                message: "show_notification: no ability context".to_string(),
            });
        };
        let env = context.env().clone();
        let manager = module::load(&env, "@ohos.notificationManager")
            .map_err(|error| notification_error("loading notificationManager", error))?;
        let mut enabled = manager
            .call_async::<bool>(calls::IS_NOTIFICATION_ENABLED, Vec::new())
            .await
            .map_err(|error| notification_error("checking whether notifications are enabled", error))?;
        if !enabled {
            if fs::preference_get_bool(PREF_NOTIFICATION_REFUSED) {
                manager
                    .call_async::<JsValue>(
                        calls::OPEN_NOTIFICATION_SETTINGS_WITH_RESULT,
                        vec![JsValue::Object(context.clone())],
                    )
                    .await
                    .map_err(|error| notification_error("opening the notification settings", error))?;
            } else {
                match manager
                    .call_async::<()>(calls::REQUEST_ENABLE_NOTIFICATION, vec![JsValue::Object(context.clone())])
                    .await
                {
                    Ok(()) => {}
                    Err(error) if error.code == Some(NOTIFICATION_DISABLED) => {
                        fs::preference_put_bool(PREF_NOTIFICATION_REFUSED, true);
                        return Err(PlatformError::NotPermitted(
                            "notifications are not enabled".to_string(),
                        ));
                    }
                    Err(error) => {
                        return Err(notification_error("requesting notification permission", error));
                    }
                }
            }
            enabled = manager
                .call_async::<bool>(calls::IS_NOTIFICATION_ENABLED, Vec::new())
                .await
                .map_err(|error| notification_error("checking whether notifications are enabled", error))?;
        }
        if !enabled {
            return Err(PlatformError::NotPermitted(
                "notifications are not enabled".to_string(),
            ));
        }
        let id = notification_id_of(&tag);
        let click_want_agent = click_agent(
            &env,
            &context,
            vec![
                (NOTIFICATION_ID_PARAMETER.to_string(), JsValue::UInt(id)),
                (NOTIFICATION_TAG_PARAMETER.to_string(), JsValue::String(tag.clone())),
            ],
        )
        .await
        .map_err(|error| notification_error("creating the want agent for a notification click", error))?;
        let mut buttons = Vec::new();
        for action in actions.iter().take(MAX_ACTIONS) {
            let button_agent = click_agent(
                &env,
                &context,
                vec![
                    (NOTIFICATION_ID_PARAMETER.to_string(), JsValue::UInt(id)),
                    (NOTIFICATION_TAG_PARAMETER.to_string(), JsValue::String(tag.clone())),
                    (NOTIFICATION_ACTION_PARAMETER.to_string(), JsValue::String(action.id.clone())),
                ],
            )
            .await
            .map_err(|error| notification_error("creating a notification button", error))?;
            let inside_button = env.clone();
            let label = action.label.clone();
            let button = env
                .run_and_wait("build notification button", move || -> Result<JsObject, JsError> {
                    let button = JsObject::new_object(&inside_button)?;
                    button.set_on_js_thread(calls::PROP_TITLE, &JsValue::String(label))?;
                    button.set_on_js_thread(calls::PROP_WANT_AGENT, &button_agent)?;
                    Ok(button)
                })
                .map_err(|error| notification_error("building a notification button", error))?;
            buttons.push(JsValue::Object(button));
        }
        if actions.len() > MAX_ACTIONS {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] notification {tag} has {} actions; the platform shows at most {MAX_ACTIONS}",
                actions.len()
            ));
        }
        let inside_request = env.clone();
        let tag_label = tag.clone();
        let request = env
            .run_and_wait("build notification", move || -> Result<JsObject, JsError> {
                let normal = JsObject::new_object(&inside_request)?;
                normal.set_on_js_thread(calls::PROP_TITLE, &JsValue::String(title))?;
                normal.set_on_js_thread(calls::PROP_TEXT, &JsValue::String(body))?;
                let content = JsObject::new_object(&inside_request)?;
                content.set_on_js_thread(
                    calls::PROP_NOTIFICATION_CONTENT_TYPE,
                    &JsValue::Int(0),
                )?;
                content.set_on_js_thread(calls::PROP_NORMAL, &JsValue::Object(normal))?;
                let request = JsObject::new_object(&inside_request)?;
                request.set_on_js_thread(calls::PROP_CONTENT, &JsValue::Object(content))?;
                request.set_on_js_thread(calls::PROP_ID, &JsValue::UInt(id))?;
                request.set_on_js_thread(calls::PROP_LABEL, &JsValue::String(tag_label))?;
                request.set_on_js_thread(calls::PROP_NOTIFICATION_SLOT_TYPE, &JsValue::Int(2))?;
                request.set_on_js_thread(calls::PROP_WANT_AGENT, &click_want_agent)?;
                request.set_on_js_thread(calls::PROP_TAP_DISMISSED, &JsValue::Bool(true))?;
                if !buttons.is_empty() {
                    request.set_on_js_thread(
                        calls::PROP_ACTION_BUTTONS,
                        &JsValue::Array(buttons),
                    )?;
                }
                Ok(request)
            })
            .map_err(|error| notification_error("building the notification request", error))?;
        manager
            .call_async::<()>(calls::PUBLISH, vec![JsValue::Object(request)])
            .await
            .map_err(|error| notification_error(&format!("publishing notification {tag}"), error))?;
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] notification {tag} published as id {id}"
        ));
        Ok(())
    })
}

/// 取消一条通知：已经不在了算成功。
pub fn dismiss(tag: &str) -> BoxFuture<'static, Result<(), PlatformError>> {
    let tag = tag.to_string();
    Box::pin(async move {
        let env = match app::current_context() {
            Some(context) => context.env().clone(),
            None => {
                return Err(PlatformError::Failed {
                    code: 0,
                    message: "dismiss_notification: no ability context".to_string(),
                });
            }
        };
        let manager = module::load(&env, "@ohos.notificationManager")
            .map_err(|error| notification_error("loading notificationManager", error))?;
        let id = notification_id_of(&tag);
        match manager
            .call_async::<()>(
                calls::CANCEL,
                vec![JsValue::UInt(id), JsValue::String(tag.clone())],
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(error) if error.code == Some(NOTIFICATION_NOT_EXISTS) => {
                crate::ohos::vk::log(&format!("[gpui_ohos] notification {tag} is already gone"));
                Ok(())
            }
            Err(error) => Err(notification_error(&format!("cancelling notification {tag}"), error)),
        }
    })
}