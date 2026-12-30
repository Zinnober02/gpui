//! 明暗与文本缩放：明暗读 resourceManager 的当前配置，文本缩放读 @ohos.uiAppearance 的
//! getFontScale，变化由 onSystemConfigurationUpdated 的两个回调报上来。

use std::sync::Arc;

use crate::ohos::events::{post_event, HostEvent};
use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::event::create_callback;
use crate::ohos::js::module;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::runtime;
use crate::ohos::js::thread::EnvHandle;
use crate::ohos::js::value::JsValue;
use crate::ohos::types::Appearance;

/// 颜色模式的平台编号换成档位：0 深、1 浅；读不到或认不出的编号答 System，调用方保持
/// 当前档位。
pub fn appearance_of(color_mode: Option<i32>) -> Appearance {
    match color_mode {
        Some(0) => Appearance::Dark,
        Some(1) => Appearance::Light,
        Some(other) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] color mode {other} is not a mode this platform knows; keeping the current appearance"
            ));
            Appearance::System
        }
        None => Appearance::System,
    }
}

fn number_of(value: &JsValue) -> Option<i32> {
    match value {
        JsValue::Double(number) => Some(*number as i32),
        JsValue::Int(number) => Some(*number),
        JsValue::UInt(number) => Some(*number as i32),
        _ => None,
    }
}

/// 从 resourceManager 的当前配置里读一个值。
fn read_configuration<T: Send + 'static>(
    env: &Arc<EnvHandle>,
    what: &str,
    read: impl FnOnce(&JsObject) -> Result<T, JsError> + Send + 'static,
) -> Result<T, JsError> {
    let context = runtime::application_context(env)?;
    let env = env.clone();
    env.run_and_wait(what, move || {
        let resource = match context.get_on_js_thread(calls::PROP_RESOURCE_MANAGER)? {
            JsValue::Object(object) => object,
            other => return Err(JsError::new(format!("resourceManager is {other:?}"))),
        };
        let configuration = match resource.call_on_js_thread(calls::GET_CONFIGURATION_SYNC, &[])? {
            JsValue::Object(object) => object,
            other => return Err(JsError::new(format!("getConfigurationSync is {other:?}"))),
        };
        read(&configuration)
    })
}

/// 系统的明暗档位。
pub fn current(env: &Arc<EnvHandle>) -> Appearance {
    let read = read_configuration(env, "read appearance", |configuration| {
        let color_mode = configuration.get_on_js_thread(calls::PROP_COLOR_MODE_RESOURCE)?;
        Ok(appearance_of(number_of(&color_mode)))
    });
    match read {
        Ok(appearance) => appearance,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] appearance: {error}"));
            Appearance::System
        }
    }
}

/// 报一次明暗。
pub fn report(env: &Arc<EnvHandle>) {
    let appearance = current(env);
    crate::ohos::vk::log(&format!("[gpui_ohos] appearance {appearance:?}"));
    post_event(HostEvent::Appearance { appearance });
}

/// 文本缩放的当前值：系统设置里的字体缩放比例。
pub fn text_scale(env: &Arc<EnvHandle>) -> Option<f64> {
    let env = env.clone();
    let inside = env.clone();
    let read = env.run_and_wait("read text scale", move || -> Result<f64, JsError> {
        let appearance = module::load(&inside, "@ohos.uiAppearance")?;
        match appearance.call_on_js_thread(calls::GET_FONT_SCALE, &[])? {
            JsValue::Double(number) => Ok(number),
            JsValue::Int(number) => Ok(f64::from(number)),
            JsValue::UInt(number) => Ok(f64::from(number)),
            other => Err(JsError::new(format!("getFontScale returned {other:?}"))),
        }
    });
    match read {
        Ok(value) => Some(value),
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] text scale: {error}"));
            None
        }
    }
}

/// 开始监听系统配置变化。
pub fn watch(env: &Arc<EnvHandle>) -> Result<(), JsError> {
    let context = runtime::application_context(env)?;
    let environment = env.clone();
    let color_callback = create_callback(env, move |args| {
        let mode = args.first().and_then(number_of);
        crate::ohos::vk::log(&format!("[gpui_ohos] color mode updated: {mode:?}"));
        report(&environment);
        None
    })?;
    let font_callback = create_callback(env, move |args| {
        let Some(factor) = args.first() else {
            crate::ohos::vk::log("[gpui_ohos] text scale callback without a value");
            return None;
        };
        let factor = match factor {
            JsValue::Double(number) => *number,
            JsValue::Int(number) => f64::from(*number),
            JsValue::UInt(number) => f64::from(*number),
            other => {
                crate::ohos::vk::log(&format!("[gpui_ohos] text scale callback got {other:?}"));
                return None;
            }
        };
        crate::ohos::vk::log(&format!("[gpui_ohos] text scale {factor}"));
        post_event(HostEvent::TextScale { factor });
        None
    })?;
    let callback = JsObject::new_object(env)?;
    callback.set_on_js_thread(calls::ON_COLOR_MODE_UPDATED, &JsValue::Object(color_callback))?;
    callback.set_on_js_thread(
        calls::ON_FONT_SIZE_SCALE_UPDATED,
        &JsValue::Object(font_callback),
    )?;
    context.call_on_js_thread(
        calls::ON_SYSTEM_CONFIGURATION_UPDATED,
        &[JsValue::Object(callback)],
    )?;
    crate::ohos::vk::log("[gpui_ohos] system configuration watcher started");
    Ok(())
}
