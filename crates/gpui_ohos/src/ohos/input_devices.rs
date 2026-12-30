//! 输入设备：启动时探一次有没有鼠标，变化时投一条键盘布局事件。

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

use crate::ohos::events::{post_event, HostEvent};
use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::event::Listener;
use crate::ohos::js::module;
use crate::ohos::js::value::JsValue;

/// 有没有鼠标：0 未知，1 有，2 没有。
static HAS_MOUSE: AtomicU8 = AtomicU8::new(0);

/// 输入设备变化的监听：进程活着的期间一直挂着。
static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

/// 启动探针：读一次设备表，记下有没有鼠标。
///
/// 设备表的读取要等一个 Promise，而探针在 JS 线程上被调用：等的那条线程不能是 JS 线程本身，
/// 否则回调永远排不上，主线程就卡在等待里。
pub fn probe(env: &std::sync::Arc<crate::ohos::js::thread::EnvHandle>) {
    let env = env.clone();
    let spawned = std::thread::Builder::new()
        .name("gpui-input-devices".to_string())
        .spawn(move || {
            let device = match module::load(&env, "@ohos.multimodalInput.inputDevice") {
                Ok(device) => device,
                Err(error) => {
                    crate::ohos::vk::log(&format!("[gpui_ohos] input device module unavailable: {error}"));
                    return;
                }
            };
            let ids = match futures::executor::block_on(
                device.call_async::<Vec<u32>>(calls::GET_DEVICE_LIST, Vec::new()),
            ) {
                Ok(ids) => ids,
                Err(error) => {
                    crate::ohos::vk::log(&format!("[gpui_ohos] input device list failed: {error}"));
                    return;
                }
            };
            let mut mouse = false;
            for id in ids {
                let info = match device.call(calls::GET_DEVICE_INFO_SYNC, &[JsValue::UInt(id)]) {
                    Ok(JsValue::Object(info)) => info,
                    Ok(other) => {
                        crate::ohos::vk::log(&format!(
                            "[gpui_ohos] input device {id} info is {other:?}"
                        ));
                        continue;
                    }
                    Err(error) => {
                        crate::ohos::vk::log(&format!(
                            "[gpui_ohos] input device {id} info failed: {error}"
                        ));
                        continue;
                    }
                };
                let name = match info.get(calls::PROP_NAME) {
                    Ok(JsValue::String(name)) => name,
                    Ok(other) => {
                        crate::ohos::vk::log(&format!(
                            "[gpui_ohos] input device {id} name is {other:?}"
                        ));
                        String::new()
                    }
                    Err(error) => {
                        crate::ohos::vk::log(&format!(
                            "[gpui_ohos] input device {id} name failed: {error}"
                        ));
                        String::new()
                    }
                };
                let sources = match info.get(calls::PROP_SOURCES) {
                    Ok(JsValue::Array(items)) => items,
                    Ok(other) => {
                        crate::ohos::vk::log(&format!(
                            "[gpui_ohos] input device {id} sources is {other:?}"
                        ));
                        Vec::new()
                    }
                    Err(error) => {
                        crate::ohos::vk::log(&format!(
                            "[gpui_ohos] input device {id} sources failed: {error}"
                        ));
                        Vec::new()
                    }
                };
                let mut has = false;
                for source in &sources {
                    if matches!(source, JsValue::String(text) if text == "mouse") {
                        has = true;
                    }
                }
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] input device {id} {name} mouse={has}"
                ));
                if has {
                    mouse = true;
                }
            }
            HAS_MOUSE.store(if mouse { 1 } else { 2 }, Ordering::Release);
            crate::ohos::vk::log(&format!("[gpui_ohos] mouse present: {mouse}"));
        });
    if let Err(error) = spawned {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] input device probe thread failed: {error}"
        ));
    }
}

/// 探针结论：还没探完时为 None。
pub fn has_mouse() -> Option<bool> {
    match HAS_MOUSE.load(Ordering::Acquire) {
        0 => None,
        1 => Some(true),
        2 => Some(false),
        other => {
            crate::ohos::vk::log(&format!("[gpui_ohos] mouse state {other} is not a state"));
            None
        }
    }
}

/// 输入设备变化：投一条键盘布局变化事件。
pub fn watch(env: &std::sync::Arc<crate::ohos::js::thread::EnvHandle>) -> Result<(), JsError> {
    let device = module::load(env, "@ohos.multimodalInput.inputDevice")?;
    let listener = device.on(calls::EVENT_CHANGE, move |_args| {
        crate::ohos::vk::log("[gpui_ohos] input device changed");
        post_event(HostEvent::KeyboardLayoutChanged);
    })?;
    *LISTENER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(listener);
    Ok(())
}
