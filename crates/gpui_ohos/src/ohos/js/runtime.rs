//! 每个 env 的运行时：@kit 工厂表、应用上下文与模块缓存。

use std::sync::Arc;

use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::module;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::thread::EnvHandle;
use crate::ohos::js::value::JsValue;

/// 装工厂表：模板在 setupApplication 里交来。
pub fn set_kit_factories(env: &Arc<EnvHandle>, factories: JsObject) {
    *env
        .kit_factories
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(factories);
}

/// 装应用上下文。
pub fn set_application_context(env: &Arc<EnvHandle>, context: JsObject) {
    *env
        .application_context
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(context);
}

/// 造一个空的 LocalStorage。必须在 JS 线程上调用。
pub fn new_local_storage(env: &Arc<EnvHandle>) -> Result<JsObject, JsError> {
    let namespace = module::load(env, crate::ohos::js::kits::KIT_ARKUI)?;
    let class = match namespace.get(calls::PROP_LOCAL_STORAGE)? {
        JsValue::Object(object) => object,
        other => {
            return Err(JsError::new(format!(
                "@kit.ArkUI has no LocalStorage: {other:?}"
            )));
        }
    };
    class.new_instance(&[])
}

/// 应用上下文；还没交来时给错误，调用方据此记日志或上报。
pub fn application_context(env: &Arc<EnvHandle>) -> Result<JsObject, JsError> {
    env.application_context
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .ok_or_else(|| JsError::new("the application context has not been handed over"))
}
