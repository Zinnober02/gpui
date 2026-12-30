//! 模块加载：`@kit.*` 从模板交来的工厂表取，其余用 `napi_load_module`。

use std::ffi::CString;
use std::sync::Arc;

use napi_ohos::sys;

use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::kits;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::thread::EnvHandle;
use crate::ohos::js::value::{JsValue, take_exception};

/// 加载一个模块对象；同一个环境里按名字缓存。缓存命中同样先确认线程。
pub fn load(env: &Arc<EnvHandle>, name: &str) -> Result<JsObject, JsError> {
    env.require_alive("load module")?;
    let inside = env.clone();
    let name = name.to_string();
    env.run_and_wait(&format!("load module {name}"), move || {
        load_cached(&inside, &name)
    })
}

fn load_cached(env: &Arc<EnvHandle>, name: &str) -> Result<JsObject, JsError> {
    if let Some(cached) = env
        .modules
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(name)
        .cloned()
    {
        return Ok(cached);
    }
    let module = if kits::KITS.contains(&name) {
        load_from_factory(env, name)?
    } else {
        load_ohos(env, name)?
    };
    env.modules
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(name.to_string(), module.clone());
    Ok(module)
}

fn load_ohos(env: &Arc<EnvHandle>, name: &str) -> Result<JsObject, JsError> {
    let raw_env = env.raw();
    let key = CString::new(name).map_err(|_| JsError::new("module name holds a NUL"))?;
    let mut module: sys::napi_value = std::ptr::null_mut();
    let status = unsafe { sys::napi_load_module(raw_env, key.as_ptr(), &mut module) };
    if status != sys::Status::napi_ok || module.is_null() {
        // 加载失败留下的异常写进错误与日志：真正的原因在那里，换成别的说法就查不到了。
        let exception = take_exception(env);
        let error = JsError {
            name: exception.name,
            message: format!(
                "module {name} could not be loaded (status {status}): {}",
                exception.message
            ),
            code: exception.code,
        };
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] napi_load_module({name}) failed: {error}"
        ));
        return Err(error);
    }
    JsObject::from_raw(env, module)
}

/// 从工厂表取：键是 @kit 的名字，值是返回模块对象的函数。
fn load_from_factory(env: &Arc<EnvHandle>, name: &str) -> Result<JsObject, JsError> {
    let factories = env
        .kit_factories
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let Some(factories) = factories else {
        return Err(JsError::new(format!(
            "no factory table, so {name} cannot be loaded"
        )));
    };
    let factory = match factories.get(name)? {
        JsValue::Object(object) => object,
        JsValue::Undefined | JsValue::Null => {
            return Err(JsError::new(format!(
                "the factory table has no entry for {name}"
            )));
        }
        other => {
            return Err(JsError::new(format!(
                "the factory table entry for {name} is {other:?}"
            )));
        }
    };
    // Function.prototype.call 的 thisArg：工厂是箭头函数，用不到 this。
    let module = factory.call(calls::CALL, &[JsValue::Undefined])?;
    match module {
        JsValue::Object(object) => Ok(object),
        other => Err(JsError::new(format!(
            "the factory for {name} returned {other:?}"
        ))),
    }
}
