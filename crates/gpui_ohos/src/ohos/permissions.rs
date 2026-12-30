//! 权限申请：授权框挂在有焦点的窗口所属的 ability 上，期间把它的子窗降到最低，结束后恢复。

use std::ffi::CString;
use std::sync::Arc;

use futures::future::BoxFuture;

use crate::ohos::abilities;
use crate::ohos::js::batch::JsCallBatch;
use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::module;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::value::JsValue;
use crate::ohos::types::PlatformError;
use crate::ohos::window_ops;
use crate::ohos::windows::{self, WindowRecord};

/// 子窗在授权框期间降到的最低层级。
const LOWERED_Z_LEVEL: i32 = -10000;

#[link(name = "ability_access_control")]
unsafe extern "C" {
    fn OH_AT_CheckSelfPermission(permission: *const std::os::raw::c_char) -> bool;
}

/// 权限框挂在哪个 ability 的窗口上：优先当前有焦点的窗口所属的 ability，没有就用入口 ability。
fn dialog_ability() -> Option<Arc<abilities::AbilityRecord>> {
    for window in windows::all() {
        if window.is_closed() {
            continue;
        }
        match window_ops::is_focused(&window) {
            Ok(true) => {
                if let Some(record) = abilities::by_id(window.ability_id) {
                    return Some(record);
                }
            }
            Ok(false) => {}
            Err(error) => crate::ohos::vk::log(&format!(
                "[gpui_ohos] focus query for {} failed: {error}",
                window.id
            )),
        }
    }
    abilities::entry().or_else(abilities::first)
}

/// 检查一项权限是否已经授予：问系统的访问控制接口。
pub fn check_granted(permission: &str) -> bool {
    let text = match CString::new(permission) {
        Ok(text) => text,
        Err(_) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] permission {permission:?} holds a NUL; it is read as not granted"
            ));
            return false;
        }
    };
    // SAFETY: text 是 NUL 结尾的字符串，调用期间有效。
    unsafe { OH_AT_CheckSelfPermission(text.as_ptr()) }
}

/// 一次权限申请的结论。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionAnswer {
    Granted,
    PrivacyPending,
    Refused,
    StillNotGranted,
}

/// 申请一项权限：已授予直接答 Granted；否则拉起授权框，用户拒绝过就改拉权限设置弹窗。
pub fn ask_permission(permission: &str) -> BoxFuture<'static, Result<PermissionAnswer, PlatformError>> {
    let permission = permission.to_string();
    Box::pin(async move {
        if check_granted(&permission) {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] permission {permission} already granted; no request"
            ));
            return Ok(PermissionAnswer::Granted);
        }
        let Some(ability) = dialog_ability() else {
            return Err(PlatformError::Failed {
                code: 0,
                message: "ask_permission: no ability context".to_string(),
            });
        };
        let context = ability.context.clone();
        let ability_id = ability.id;
        let env = context.env().clone();
        let manager = module::load(&env, "@ohos.abilityAccessCtrl")
            .and_then(|access| match access.call(calls::CREATE_AT_MANAGER, &[])? {
                JsValue::Object(manager) => Ok(manager),
                other => Err(JsError::new(format!("createAtManager returned {other:?}"))),
            })
            .map_err(|error| error.into_platform("createAtManager"))?;
        let manager_for_request = manager.clone();
        let context_for_request = context.clone();
        let permission_for_request = permission.clone();
        let result = with_dialog(ability_id, Box::pin(async move {
            manager_for_request
                .call_async::<JsValue>(
                    calls::REQUEST_PERMISSIONS_FROM_USER,
                    vec![
                        JsValue::Object(context_for_request),
                        JsValue::Array(vec![JsValue::String(permission_for_request)]),
                    ],
                )
                .await
        }))
        .await
        .map_err(|error| error.into_platform("requestPermissionsFromUser"))?;
        let result = match result {
            JsValue::Object(object) => object,
            other => {
                return Err(PlatformError::BadPayload {
                    field: "requestPermissionsFromUser".to_string(),
                    reason: format!("returned {other:?}"),
                });
            }
        };
        let granted = first_number(&result, calls::PROP_AUTH_RESULTS) == Some(0);
        let dialog_shown = matches!(
            result.get(calls::PROP_DIALOG_SHOWN_RESULTS),
            Ok(JsValue::Array(items)) if matches!(items.first(), Some(JsValue::Bool(true)))
        );
        let privacy_pending = first_number(&result, calls::PROP_ERROR_REASONS) == Some(4);
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] permission {permission} granted={granted} dialog_shown={dialog_shown} privacy_pending={privacy_pending}"
        ));
        if privacy_pending {
            return Ok(PermissionAnswer::PrivacyPending);
        }
        if granted {
            return Ok(PermissionAnswer::Granted);
        }
        if dialog_shown {
            return Ok(PermissionAnswer::Refused);
        }
        let manager_for_setting = manager.clone();
        let context_for_setting = context.clone();
        let permission_for_setting = permission.clone();
        let statuses = with_dialog(ability_id, Box::pin(async move {
            manager_for_setting
                .call_async::<Vec<u32>>(
                    calls::REQUEST_PERMISSION_ON_SETTING,
                    vec![
                        JsValue::Object(context_for_setting),
                        JsValue::Array(vec![JsValue::String(permission_for_setting)]),
                    ],
                )
                .await
        }))
        .await
        .map_err(|error| error.into_platform("requestPermissionOnSetting"))?;
        Ok(if statuses.first() == Some(&0) {
            PermissionAnswer::Granted
        } else {
            PermissionAnswer::StillNotGranted
        })
    })
}

fn first_number(object: &JsObject, field: &str) -> Option<i32> {
    let value = match object.get(field) {
        Ok(value) => value,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] permission result field {field}: {error}"));
            return None;
        }
    };
    let items = match value {
        JsValue::Array(items) => items,
        other => {
            crate::ohos::vk::log(&format!("[gpui_ohos] permission result field {field} is {other:?}"));
            return None;
        }
    };
    match items.first() {
        Some(JsValue::Double(number)) => Some(*number as i32),
        Some(JsValue::Int(number)) => Some(*number),
        Some(JsValue::UInt(number)) => Some(*number as i32),
        Some(other) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] permission result field {field} starts with {other:?}"
            ));
            None
        }
        None => {
            crate::ohos::vk::log(&format!("[gpui_ohos] permission result field {field} is empty"));
            None
        }
    }
}

/// 授权框期间的窗口层级：这个 ability 的子窗降到最低，它的窗口抬到顶部，结束后恢复。
pub async fn with_dialog<T>(ability_id: u64, work: BoxFuture<'static, T>) -> T {
    // guard 一直持有到 work 结束：等待被取消时它也会把层级放回去。
    let _lowered = lower_sub_windows(ability_id);
    if let Some(main) = raise_window(ability_id) {
        if let Err(error) = window_ops::show_window(&main) {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] raising the window of ability {ability_id} failed: {error}"
            ));
        }
    }
    work.await
}

/// 抬到最上层的那扇窗口：这个 ability 的聚焦主窗优先，没有时取它记下的主窗。
fn raise_window(ability_id: u64) -> Option<Arc<WindowRecord>> {
    let mut first = None;
    for window in windows::for_ability(ability_id) {
        if window.is_closed() || window.is_sub_window {
            continue;
        }
        match window_ops::is_focused(&window) {
            Ok(true) => return Some(window),
            Ok(false) => {}
            Err(error) => crate::ohos::vk::log(&format!(
                "[gpui_ohos] focus query for {} failed: {error}",
                window.id
            )),
        }
        if first.is_none() {
            first = Some(window);
        }
    }
    if let Some(record) = abilities::by_id(ability_id) {
        let id = record
            .window_id
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(id) = id {
            if let Some(window) = windows::get(&id) {
                if !window.is_closed() && !window.is_sub_window {
                    return Some(window);
                }
            }
        }
    }
    first
}

/// 降到最低的子窗，drop 时按原层级放回去。
struct LoweredWindows {
    windows: Vec<(Arc<WindowRecord>, i32)>,
}

impl Drop for LoweredWindows {
    fn drop(&mut self) {
        let Some(first) = self.windows.first().map(|(window, _)| window.clone()) else {
            return;
        };
        let batch = JsCallBatch::new(first.window.env().clone());
        for (window, level) in self.windows.drain(..) {
            batch.submit(move || window_ops::set_z_level(&window, level));
        }
    }
}

/// 把这个 ability 的子窗降到最低，记下它们原来的层级。
fn lower_sub_windows(ability_id: u64) -> LoweredWindows {
    let mut lowered = Vec::new();
    for window in windows::for_ability(ability_id) {
        if !window.is_sub_window || window.is_closed() {
            continue;
        }
        if window.is_modal() {
            // 模态子窗不支持调层级，它会留在授权框上面。
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] the modal sub window {} cannot be lowered; it stays above the dialog",
                window.id
            ));
            continue;
        }
        match window_ops::get_z_level(&window) {
            Ok(level) => lowered.push((window, level)),
            Err(error) => crate::ohos::vk::log(&format!(
                "[gpui_ohos] the z level of {} is unknown: {error}",
                window.id
            )),
        }
    }
    if let Some((first, _)) = lowered.first() {
        let batch = JsCallBatch::new(first.window.env().clone());
        for (window, _) in &lowered {
            let target = window.clone();
            batch.submit(move || window_ops::set_z_level(&target, LOWERED_Z_LEVEL));
        }
    }
    LoweredWindows { windows: lowered }
}

/// 麦克风权限申请的结论。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicrophonePermission {
    /// 用户允许。
    Granted,
    /// 用户拒绝。
    Denied,
    /// 申请没能发起：没有 ability context、JS 调用失败或授权框拉不起来。
    Unavailable,
}

/// 拉起麦克风授权框，结论交回。
pub fn request_microphone(on_answer: impl FnOnce(MicrophonePermission) + Send + 'static) -> bool {
    raise("ohos.permission.MICROPHONE", move |answer| {
        on_answer(match answer {
            Ok(PermissionAnswer::Granted) => MicrophonePermission::Granted,
            Ok(other) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] microphone permission not granted: {other:?}"
                ));
                MicrophonePermission::Denied
            }
            Err(error) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] microphone permission request failed: {error}"
                ));
                MicrophonePermission::Unavailable
            }
        });
    })
}

/// 拉起剪贴板授权框，结论交回。
pub fn request_clipboard(on_answer: impl FnOnce(bool) + Send + 'static) -> bool {
    raise("ohos.permission.READ_PASTEBOARD", move |answer| {
        on_answer(match answer {
            Ok(PermissionAnswer::Granted) => true,
            Ok(other) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] clipboard permission not granted: {other:?}"
                ));
                false
            }
            Err(error) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] clipboard permission request failed: {error}"
                ));
                false
            }
        });
    })
}

/// 在一条自己的线程上申请权限：JS 线程不等待授权框，结论由回调交出。
fn raise(
    permission: &str,
    on_answer: impl FnOnce(Result<PermissionAnswer, PlatformError>) + Send + 'static,
) -> bool {
    crate::ohos::vk::log(&format!("[gpui_ohos] permission {permission} request raised"));
    let permission = permission.to_string();
    let spawned = std::thread::Builder::new()
        .name("gpui-permission-request".to_string())
        .spawn(move || {
            on_answer(futures::executor::block_on(ask_permission(&permission)));
        });
    match spawned {
        Ok(_) => true,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] permission thread failed: {error}"));
            false
        }
    }
}
