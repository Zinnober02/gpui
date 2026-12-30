//! 热等级：@ohos.thermal 的 getLevel 与 registerThermalLevelCallback。

use std::sync::Arc;

use crate::ohos::events::{post_event, HostEvent};
use crate::ohos::js::calls;
use crate::ohos::js::event::create_callback;
use crate::ohos::js::module;
use crate::ohos::js::thread::EnvHandle;
use crate::ohos::js::value::JsValue;
use crate::ohos::types::ThermalLevel;

fn level_of(value: &JsValue) -> Option<ThermalLevel> {
    let number = match value {
        JsValue::Double(number) => *number as i32,
        JsValue::Int(number) => *number,
        JsValue::UInt(number) => *number as i32,
        _ => return None,
    };
    ThermalLevel::from_platform(number)
}

/// 报一次热等级。
pub fn report(env: &Arc<EnvHandle>) {
    let module = match module::load(env, "@ohos.thermal") {
        Ok(module) => module,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] thermal unavailable: {error}"));
            return;
        }
    };
    match module.call(calls::GET_THERMAL_LEVEL, &[]) {
        Ok(value) => {
            if let Some(level) = level_of(&value) {
                crate::ohos::vk::log(&format!("[gpui_ohos] thermal {}", level.as_str()));
                post_event(HostEvent::Thermal { level });
            }
        }
        Err(error) => crate::ohos::vk::log(&format!("[gpui_ohos] thermal level failed: {error}")),
    }
}

/// 订阅热等级变化。
pub fn watch(env: &Arc<EnvHandle>) {
    let module = match module::load(env, "@ohos.thermal") {
        Ok(module) => module,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] thermal unavailable: {error}"));
            return;
        }
    };
    let callback = match create_callback(env, |args| {
        if let Some(level) = args.first().and_then(level_of) {
            crate::ohos::vk::log(&format!("[gpui_ohos] thermal {}", level.as_str()));
            post_event(HostEvent::Thermal { level });
        }
        None
    }) {
        Ok(callback) => callback,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] thermal callback: {error}"));
            return;
        }
    };
    if let Err(error) = module.call(
        calls::REGISTER_THERMAL_LEVEL_CALLBACK,
        &[JsValue::Object(callback)],
    ) {
        crate::ohos::vk::log(&format!("[gpui_ohos] thermal watcher unavailable: {error}"));
    }
    report(env);
}