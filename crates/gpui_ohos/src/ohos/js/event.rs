//! 事件：native 造一个 JS 回调，向对象登记 on(name, cb)，清理时 off。

use std::ffi::c_void;
use std::sync::Arc;

use napi_ohos::sys;

use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::object::{JsFunction, JsObject, callback_arguments, create_function};
use crate::ohos::js::thread::{EnvHandle, handle_of};
use crate::ohos::js::value::{JsValue, from_raw};

/// 带返回值的回调：返回值会交给调用它的那一侧（windowWillClose 的 Promise）。
pub type ReturningHandler = Box<dyn Fn(Vec<JsValue>) -> Option<JsValue> + Send + 'static>;

unsafe extern "C" fn on_event_returning(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let Some((argv, data)) = (unsafe { callback_arguments(env, info, 8) }) else {
        return std::ptr::null_mut();
    };
    if data.is_null() {
        return std::ptr::null_mut();
    }
    let Some(handle) = handle_of(env) else {
        return std::ptr::null_mut();
    };
    // SAFETY: data 是 listen 交出的 Box<ReturningHandler>，在 finalizer 之前一直有效。
    let handler = unsafe { &*(data as *const ReturningHandler) };
    let mut values = Vec::with_capacity(argv.len());
    for raw in argv {
        match from_raw(&handle, raw) {
            Ok(value) => values.push(value),
            Err(error) => {
                crate::ohos::vk::log(&format!("[gpui_ohos] event argument unreadable: {error}"));
                return std::ptr::null_mut();
            }
        }
    }
    match handler(values) {
        Some(value) => match crate::ohos::js::value::to_raw(&handle, &value) {
            Ok(raw) => raw,
            Err(error) => {
                crate::ohos::vk::log(&format!("[gpui_ohos] event answer unreadable: {error}"));
                std::ptr::null_mut()
            }
        },
        None => std::ptr::null_mut(),
    }
}

unsafe extern "C" fn drop_returning_handler(
    _env: sys::napi_env,
    data: *mut c_void,
    _hint: *mut c_void,
) {
    if data.is_null() {
        return;
    }
    // SAFETY: data 是 listen 交出的 Box<ReturningHandler>。
    drop(unsafe { Box::from_raw(data as *mut ReturningHandler) });
}

/// 一次事件登记。释放时向对象调 off。
pub struct Listener {
    object: JsObject,
    event: String,
    callback: JsFunction,
}

impl Drop for Listener {
    fn drop(&mut self) {
        let env = self.object.env().clone();
        if !env.alive() {
            return;
        }
        let object = self.object.clone();
        let event = self.event.clone();
        let label = self.event.clone();
        let callback = self.callback.clone();
        // 已经在 JS 线程上就地摘掉：JS 线程不等待别的线程，而 off 同步返回，没有要等的结果。
        if env.on_js_thread() {
            if let Err(error) = object.off_on_js_thread(&event, &callback) {
                crate::ohos::vk::log(&format!("[gpui_ohos] off {label} failed: {error}"));
            }
            return;
        }
        let outcome = env.run_and_wait("unregister event", move || {
            object.off_on_js_thread(&event, &callback)
        });
        if let Err(error) = outcome {
            crate::ohos::vk::log(&format!("[gpui_ohos] off {label} failed: {error}"));
        }
    }
}

/// 造一个带返回值的 JS 回调对象：回调体在 JS 线程上执行。
pub fn create_callback(
    env: &Arc<EnvHandle>,
    handler: impl Fn(Vec<JsValue>) -> Option<JsValue> + Send + 'static,
) -> Result<JsObject, JsError> {
    env.require_alive("create callback")?;
    let inside = env.clone();
    env.run_and_wait("create callback", move || {
        let function = create_function(
            &inside,
            "gpuiCallback",
            Some(on_event_returning),
            Box::new(Box::new(handler) as ReturningHandler),
            drop_returning_handler,
        )?;
        Ok(function.object().clone())
    })
}

impl JsObject {
    /// 向这个对象登记一个事件：native 造回调，调 on(event, cb)。
    pub fn on(
        &self,
        event: &str,
        handler: impl Fn(Vec<JsValue>) + Send + 'static,
    ) -> Result<Listener, JsError> {
        let returning: ReturningHandler = Box::new(move |values| {
            handler(values);
            None
        });
        self.listen(event, returning)
    }

    /// 登记一个带返回值的事件回调：返回值原样交回给调用它的那一侧。
    pub fn on_returning(
        &self,
        event: &str,
        handler: impl Fn(Vec<JsValue>) -> Option<JsValue> + Send + 'static,
    ) -> Result<Listener, JsError> {
        self.listen(event, Box::new(handler))
    }

    /// 造回调并向对象登记 on(event, cb)：两种登记只差回调的返回值。
    fn listen(&self, event: &str, handler: ReturningHandler) -> Result<Listener, JsError> {
        self.env().require_alive("register event")?;
        let object = self.clone();
        let event = event.to_string();
        let env = self.env().clone();
        let inside = env.clone();
        env.run_and_wait("register event", move || {
            let callback = create_function(
                &inside,
                "gpuiEventCallback",
                Some(on_event_returning),
                Box::new(handler),
                drop_returning_handler,
            )?;
            object.call_raw(
                calls::ON,
                &[
                    JsValue::String(event.clone()),
                    JsValue::Object(callback.object().clone()),
                ],
            )?;
            Ok(Listener {
                object,
                event,
                callback,
            })
        })
    }

    /// 调 off(event, cb)。必须在 JS 线程上调用。
    pub fn off_on_js_thread(&self, event: &str, callback: &JsFunction) -> Result<(), JsError> {
        self.call_raw(
            calls::OFF,
            &[
                JsValue::String(event.to_string()),
                JsValue::Object(callback.object().clone()),
            ],
        )
        .map(|_| ())
    }
}
