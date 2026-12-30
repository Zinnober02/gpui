//! 电源模式与休眠：@ohos.power 与 OH_CommonEvent。

use std::ffi::CString;
use std::sync::{Arc, OnceLock};

use crate::ohos::events::{post_event, HostEvent};
use crate::ohos::js::calls;
use crate::ohos::js::module;
use crate::ohos::js::thread::EnvHandle;
use crate::ohos::js::value::JsValue;
use crate::ohos::ndk::commonevent::{
    CommonEventRcvData, OH_CommonEvent_CreateSubscribeInfo, OH_CommonEvent_CreateSubscriber,
    OH_CommonEvent_DestroySubscribeInfo,
    OH_CommonEvent_DestroySubscriber, OH_CommonEvent_GetEventFromRcvData, OH_CommonEvent_Subscribe,
    COMMON_EVENT_ENTER_HIBERNATE, COMMON_EVENT_POWER_SAVE_MODE_CHANGED,
};
use crate::ohos::types::PowerMode;

static SUBSCRIBER: OnceLock<MutexSlot> = OnceLock::new();
static ENV: OnceLock<Arc<EnvHandle>> = OnceLock::new();

struct MutexSlot(std::sync::Mutex<usize>);

/// 当前电源模式。
pub fn current(env: &Arc<EnvHandle>) -> Option<PowerMode> {
    let module = match module::load(env, "@ohos.power") {
        Ok(module) => module,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] power mode: {error}"));
            return None;
        }
    };
    match module.call(calls::GET_POWER_MODE, &[]) {
        Ok(JsValue::Double(number)) => PowerMode::from_platform(number as i32),
        Ok(JsValue::Int(number)) => PowerMode::from_platform(number),
        Ok(JsValue::UInt(number)) => PowerMode::from_platform(number as i32),
        Ok(other) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] getPowerMode returned {other:?}"));
            None
        }
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] getPowerMode failed: {error}"));
            None
        }
    }
}

/// 报一次电源模式。
pub fn report(env: &Arc<EnvHandle>) {
    match current(env) {
        Some(mode) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] power mode {}", mode.as_str()));
            post_event(HostEvent::PowerMode { mode });
        }
        None => crate::ohos::vk::log("[gpui_ohos] power mode unavailable"),
    }
}

unsafe extern "C" fn on_common_event(data: *const CommonEventRcvData) {
    if data.is_null() {
        return;
    }
    // SAFETY: 事件名归 rcvData 持有，调用期间有效。
    let name = unsafe { OH_CommonEvent_GetEventFromRcvData(data) };
    if name.is_null() {
        return;
    }
    // SAFETY: 非空时是 NUL 结尾的字符串。
    let name = unsafe { std::ffi::CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    if name == COMMON_EVENT_POWER_SAVE_MODE_CHANGED {
        if let Some(env) = ENV.get() {
            report(env);
        }
        return;
    }
    if name == COMMON_EVENT_ENTER_HIBERNATE {
        crate::ohos::vk::log("[gpui_ohos] system sleep");
        post_event(HostEvent::SystemSleep);
        return;
    }
    crate::ohos::vk::log(&format!("[gpui_ohos] common event {name} has no handler"));
}

/// 订阅省电模式与休眠。
pub fn watch(env: &Arc<EnvHandle>) {
    if ENV.set(env.clone()).is_err() {
        crate::ohos::vk::log("[gpui_ohos] the common event callback keeps the first env");
    }
    let slot = SUBSCRIBER.get_or_init(|| MutexSlot(std::sync::Mutex::new(0)));
    let mut guard = slot
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if *guard != 0 {
        return;
    }
    let Ok(power) = CString::new(COMMON_EVENT_POWER_SAVE_MODE_CHANGED) else {
        return;
    };
    let Ok(hibernate) = CString::new(COMMON_EVENT_ENTER_HIBERNATE) else {
        return;
    };
    let events = [power.as_ptr(), hibernate.as_ptr()];
    // SAFETY: events 是本地数组，调用期间有效。
    let info = unsafe { OH_CommonEvent_CreateSubscribeInfo(events.as_ptr(), 2) };
    if info.is_null() {
        crate::ohos::vk::log("[gpui_ohos] no common event subscribe info");
        return;
    }
    // SAFETY: info 非空，回调是进程里的一个函数。
    let subscriber = unsafe { OH_CommonEvent_CreateSubscriber(info, Some(on_common_event)) };
    if subscriber.is_null() {
        crate::ohos::vk::log("[gpui_ohos] no common event subscriber");
        unsafe { OH_CommonEvent_DestroySubscribeInfo(info) };
        return;
    }
    // SAFETY: subscriber 非空。
    let code = unsafe { OH_CommonEvent_Subscribe(subscriber) };
    unsafe { OH_CommonEvent_DestroySubscribeInfo(info) };
    if code != 0 {
        crate::ohos::vk::log(&format!("[gpui_ohos] common event subscribe failed: {code}"));
        // SAFETY: subscriber 非空且订阅没成立，这里销毁它。
        unsafe { OH_CommonEvent_DestroySubscriber(subscriber) };
        return;
    }
    *guard = subscriber as usize;
    crate::ohos::vk::log("[gpui_ohos] power and sleep events subscribed");
}
