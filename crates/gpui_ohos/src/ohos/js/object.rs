//! 持有的 JavaScript 对象：引用、属性、方法调用、new 与 Promise 的结算。

use std::ffi::{CString, c_void};
use std::fmt;
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use napi_ohos::sys;

use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::thread::{EnvHandle, handle_of};
use crate::ohos::js::value::{
    FromJs, JsValue, error_from_object, from_raw, named_property, pending_exception, status_failure,
    take_exception, to_raw,
};

/// 一个 JavaScript 对象的引用。只在 JS 线程上解引用；别的线程上的方法自动投过去。
#[derive(Clone)]
pub struct JsObject {
    inner: Arc<JsObjectInner>,
}

struct JsObjectInner {
    env: Arc<EnvHandle>,
    reference: sys::napi_ref,
}

// SAFETY: 引用只在 JS 线程上使用；句柄本身只是一个可跨线程携带的地址。
unsafe impl Send for JsObjectInner {}
unsafe impl Sync for JsObjectInner {}

impl Drop for JsObjectInner {
    fn drop(&mut self) {
        let env = self.env.clone();
        if !env.alive() {
            // 清理钩子已经释放了登记表里的全部引用。
            return;
        }
        let inside = env.clone();
        let reference = self.reference as usize;
        env.invoke("drop object", move || {
            inside.release_reference(reference);
        });
    }
}

impl fmt::Debug for JsObject {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JsObject")
            .field("env", &format!("{:p}", self.inner.env.raw()))
            .finish()
    }
}

/// 一个 JavaScript 函数：`napi_create_function` 造的回调，或从对象上取来的函数属性。
///
/// 与 `JsObject` 分开，调用点才看得出手上拿的是回调还是普通对象；两者都带着引用。
#[derive(Clone)]
pub struct JsFunction {
    object: JsObject,
}

impl JsFunction {
    /// 底下的对象形式，用于作为参数传给 JS 或登记在对象上。
    pub fn object(&self) -> &JsObject {
        &self.object
    }

    /// 底下的值。必须在 JS 线程上调用。
    pub(crate) fn raw_on_js_thread(&self) -> Result<sys::napi_value, JsError> {
        self.object.raw_on_js_thread()
    }
}

impl JsObject {
    /// 给一个 JS 值建一份引用。必须在 JS 线程上调用。
    pub(crate) fn from_raw(
        handle: &Arc<EnvHandle>,
        raw: sys::napi_value,
    ) -> Result<JsObject, JsError> {
        let mut reference: sys::napi_ref = std::ptr::null_mut();
        let status = unsafe { sys::napi_create_reference(handle.raw(), raw, 1, &mut reference) };
        if status != sys::Status::napi_ok || reference.is_null() {
            // 失败时可能有待处理异常，取走它，下一次 NAPI 调用才不会被它带偏。
            let exception = take_exception(handle);
            return Err(JsError::new(format!(
                "the reference could not be created (status {status}): {exception}"
            )));
        }
        handle.note_reference(reference);
        Ok(JsObject {
            inner: Arc::new(JsObjectInner {
                env: handle.clone(),
                reference,
            }),
        })
    }

    /// 造一个新的空对象。必须在 JS 线程上调用。
    pub fn new_object(handle: &Arc<EnvHandle>) -> Result<JsObject, JsError> {
        let mut raw: sys::napi_value = std::ptr::null_mut();
        let status = unsafe { sys::napi_create_object(handle.raw(), &mut raw) };
        if status != sys::Status::napi_ok || raw.is_null() {
            return Err(status_failure(handle, "the engine refused an object", status));
        }
        JsObject::from_raw(handle, raw)
    }

    /// 它所在的环境。
    pub fn env(&self) -> &Arc<EnvHandle> {
        &self.inner.env
    }

    /// 底下的 JS 值。必须在 JS 线程上调用。
    pub(crate) fn raw_on_js_thread(&self) -> Result<sys::napi_value, JsError> {
        let mut raw: sys::napi_value = std::ptr::null_mut();
        let status = unsafe {
            sys::napi_get_reference_value(self.inner.env.raw(), self.inner.reference, &mut raw)
        };
        if status != sys::Status::napi_ok || raw.is_null() {
            return Err(status_failure(&self.inner.env, "the reference holds no value", status));
        }
        Ok(raw)
    }

    /// 读一个属性。
    pub fn get(&self, name: &str) -> Result<JsValue, JsError> {
        self.inner.env.require_alive("get property")?;
        let object = self.clone();
        let name = name.to_string();
        self.inner
            .env
            .run_and_wait("get property", move || object.get_on_js_thread(&name))
    }

    /// 读一个属性，交回底下的值；调用方已在 JS 线程上时用它。
    pub fn get_on_js_thread(&self, name: &str) -> Result<JsValue, JsError> {
        let raw = self.raw_on_js_thread()?;
        match named_property(&self.inner.env, raw, name)? {
            Some(value) => from_raw(&self.inner.env, value),
            None => Ok(JsValue::Undefined),
        }
    }

    /// 一个对象的全部自有属性名。必须在 JS 线程上调用。
    pub fn keys_on_js_thread(&self) -> Result<Vec<String>, JsError> {
        let raw = self.raw_on_js_thread()?;
        let object = napi_ohos::bindgen_prelude::Object::from_raw(self.inner.env.raw(), raw);
        napi_ohos::bindgen_prelude::Object::keys(&object).map_err(|error| {
            match pending_exception(&self.inner.env) {
                Some(exception) => {
                    JsError::new(format!("property names unreadable: {error}; {exception}"))
                }
                None => JsError::new(format!("property names unreadable: {error}")),
            }
        })
    }

    /// 写一个属性；调用方已在 JS 线程上时用它。
    pub fn set_on_js_thread(&self, name: &str, value: &JsValue) -> Result<(), JsError> {
        let env = &self.inner.env;
        let raw = self.raw_on_js_thread()?;
        let key = CString::new(name).map_err(|_| JsError::new("property name holds a NUL"))?;
        let converted = to_raw(env, value)?;
        let status = unsafe {
            sys::napi_set_named_property(env.raw(), raw, key.as_ptr(), converted)
        };
        if status != sys::Status::napi_ok {
            return Err(status_failure(env, "the property could not be set", status));
        }
        Ok(())
    }

    /// 调一个方法并等结果。
    pub fn call(&self, name: &str, args: &[JsValue]) -> Result<JsValue, JsError> {
        self.inner.env.require_alive("call method")?;
        let object = self.clone();
        let name = name.to_string();
        let args = args.to_vec();
        self.inner.env.run_and_wait("call method", move || {
            let raw = object.call_raw(&name, &args)?;
            from_raw(&object.inner.env, raw)
        })
    }

    /// 调一个方法，不等待；失败与 Promise 拒绝都记日志。
    pub fn call_void(&self, name: &str, args: Vec<JsValue>) {
        let object = self.clone();
        let name = name.to_string();
        let what = name.clone();
        self.inner.env.invoke(&what, move || {
            if let Err(error) = object.call_void_on_js_thread(&name, &args) {
                crate::ohos::vk::log(&format!("[gpui_ohos] {name} failed: {error}"));
            }
        });
    }

    fn call_void_on_js_thread(&self, name: &str, args: &[JsValue]) -> Result<(), JsError> {
        let raw = self.call_raw(name, args)?;
        if is_promise(self.inner.env.raw(), raw) {
            let promise = JsObject::from_raw(&self.inner.env, raw)?;
            attach_rejection_log(&self.inner.env, &promise, name);
        }
        Ok(())
    }

    /// 调一个方法并等结果，调用方已在 JS 线程上时用它。
    pub fn call_on_js_thread(&self, name: &str, args: &[JsValue]) -> Result<JsValue, JsError> {
        let raw = self.call_raw(name, args)?;
        from_raw(&self.inner.env, raw)
    }

    /// 调一个方法，交回底下的值。必须在 JS 线程上调用。
    pub(crate) fn call_raw(
        &self,
        name: &str,
        args: &[JsValue],
    ) -> Result<sys::napi_value, JsError> {
        let env = &self.inner.env;
        let mut argv = Vec::with_capacity(args.len());
        for arg in args {
            argv.push(to_raw(env, arg)?);
        }
        let result = self.invoke_on_js_thread(name, &argv)?;
        let mut pending = false;
        let checked = unsafe { sys::napi_is_exception_pending(env.raw(), &mut pending) };
        if checked != sys::Status::napi_ok {
            return Err(status_failure(env, &format!("call {name}"), checked));
        }
        if pending {
            return Err(take_exception(env));
        }
        Ok(result)
    }

    /// 取一个函数属性。必须在 JS 线程上调用。
    pub fn function_on_js_thread(&self, name: &str) -> Result<JsFunction, JsError> {
        let env = &self.inner.env;
        let raw = self.raw_on_js_thread()?;
        let function = match named_property(env, raw, name)? {
            Some(value) => value,
            None => {
                return Err(JsError::new(format!("the property {name} does not exist")));
            }
        };
        let mut kind: sys::napi_valuetype = 0;
        let status = unsafe { sys::napi_typeof(env.raw(), function, &mut kind) };
        if status != sys::Status::napi_ok {
            return Err(status_failure(env, "the property type could not be read", status));
        }
        if kind != sys::ValueType::napi_function {
            return Err(JsError::new(format!("the property {name} is not callable")));
        }
        Ok(JsFunction {
            object: JsObject::from_raw(env, function)?,
        })
    }

    /// 以这个对象为 this 调它的一个函数属性。必须在 JS 线程上调用。
    fn invoke_on_js_thread(
        &self,
        name: &str,
        args: &[sys::napi_value],
    ) -> Result<sys::napi_value, JsError> {
        let env = &self.inner.env;
        let receiver = self.raw_on_js_thread()?;
        let function = self.function_on_js_thread(name)?;
        let mut result: sys::napi_value = std::ptr::null_mut();
        let status = unsafe {
            sys::napi_call_function(
                env.raw(),
                receiver,
                function.raw_on_js_thread()?,
                args.len(),
                args.as_ptr(),
                &mut result,
            )
        };
        if status != sys::Status::napi_ok {
            return Err(status_failure(env, &format!("call {name}"), status));
        }
        Ok(result)
    }

    /// 调一个方法并等 Promise 的结果。
    pub fn call_async<T>(
        &self,
        name: &str,
        args: Vec<JsValue>,
    ) -> BoxFuture<'static, Result<T, JsError>>
    where
        T: FromJs + Send + 'static,
    {
        if let Err(error) = self.inner.env.require_alive(name) {
            return Box::pin(async move { Err(error) });
        }
        let object = self.clone();
        let name = name.to_string();
        let what = name.clone();
        self.inner.env.run_and_wait(&what, move || {
            let raw = match object.call_raw(&name, &args) {
                Ok(raw) => raw,
                Err(error) => {
                    return Box::pin(async move { Err(error) })
                        as BoxFuture<'static, Result<T, JsError>>;
                }
            };
            if is_promise(object.inner.env.raw(), raw) {
                let promise = match JsObject::from_raw(&object.inner.env, raw) {
                    Ok(promise) => promise,
                    Err(error) => {
                        return Box::pin(async move { Err(error) })
                            as BoxFuture<'static, Result<T, JsError>>;
                    }
                };
                attach_promise::<T>(&object.inner.env, &promise)
            } else {
                let converted = from_raw(&object.inner.env, raw).and_then(T::from_js);
                Box::pin(async move { converted })
            }
        })
    }

    /// 用这个对象当构造器造一个实例。
    pub fn new_instance(&self, args: &[JsValue]) -> Result<JsObject, JsError> {
        self.inner.env.require_alive("new instance")?;
        let object = self.clone();
        let args = args.to_vec();
        self.inner.env.run_and_wait("new instance", move || {
            let env = &object.inner.env;
            let constructor = object.raw_on_js_thread()?;
            let mut argv = Vec::with_capacity(args.len());
            for arg in &args {
                argv.push(to_raw(env, arg)?);
            }
            let mut instance: sys::napi_value = std::ptr::null_mut();
            let status = unsafe {
                sys::napi_new_instance(
                    env.raw(),
                    constructor,
                    argv.len(),
                    argv.as_ptr(),
                    &mut instance,
                )
            };
            if status != sys::Status::napi_ok {
                return Err(status_failure(env, "new instance", status));
            }
            JsObject::from_raw(env, instance)
        })
    }

    /// 这个对象是不是同一个 JS 值。必须在 JS 线程上调用。
    pub fn strict_equals(&self, other: &JsObject) -> Result<bool, JsError> {
        let env = &self.inner.env;
        if other.inner.env.raw() != env.raw() {
            return Err(JsError::new(
                "the two values belong to different JS environments",
            ));
        }
        let left = self.raw_on_js_thread()?;
        let right = other.raw_on_js_thread()?;
        let mut equal = false;
        let status = unsafe { sys::napi_strict_equals(env.raw(), left, right, &mut equal) };
        if status != sys::Status::napi_ok {
            return Err(status_failure(env, "the values could not be compared", status));
        }
        Ok(equal)
    }
}

/// 造一对 promise 与它的结算端：结算端是一个不透明地址，只在 JS 线程上使用。
pub(crate) fn create_promise(env: &Arc<EnvHandle>) -> Result<(usize, sys::napi_value), JsError> {
    let mut deferred: sys::napi_deferred = std::ptr::null_mut();
    let mut promise: sys::napi_value = std::ptr::null_mut();
    let status = unsafe { sys::napi_create_promise(env.raw(), &mut deferred, &mut promise) };
    if status != sys::Status::napi_ok || deferred.is_null() || promise.is_null() {
        return Err(status_failure(env, "the engine refused a promise", status));
    }
    Ok((deferred as usize, promise))
}

/// 结算一个 promise。必须在 JS 线程上调用。
pub(crate) fn resolve_deferred(
    env: &Arc<EnvHandle>,
    deferred: usize,
    value: &JsValue,
) -> Result<(), JsError> {
    let raw = to_raw(env, value)?;
    let status = unsafe {
        sys::napi_resolve_deferred(env.raw(), deferred as sys::napi_deferred, raw)
    };
    if status != sys::Status::napi_ok {
        return Err(status_failure(env, "the promise could not be settled", status));
    }
    Ok(())
}

/// 一个值是不是 Promise。
pub(crate) fn is_promise(env: sys::napi_env, raw: sys::napi_value) -> bool {
    let mut promise = false;
    let status = unsafe { sys::napi_is_promise(env, raw, &mut promise) };
    status == sys::Status::napi_ok && promise
}

/// 造一个 JS 函数：`payload` 归函数所有，由 `finalizer` 在回收时释放；建不出来时在这里收回。
pub(crate) fn create_function<T: Send + 'static>(
    env: &Arc<EnvHandle>,
    name: &str,
    callback: sys::napi_callback,
    payload: Box<T>,
    finalizer: unsafe extern "C" fn(sys::napi_env, *mut c_void, *mut c_void),
) -> Result<JsFunction, JsError> {
    let raw_env = env.raw();
    let key = CString::new(name).map_err(|_| JsError::new("function name holds a NUL"))?;
    let data = Box::into_raw(payload) as *mut c_void;
    let mut function: sys::napi_value = std::ptr::null_mut();
    let status = unsafe {
        sys::napi_create_function(
            raw_env,
            key.as_ptr(),
            name.len() as isize,
            callback,
            data,
            &mut function,
        )
    };
    if status != sys::Status::napi_ok {
        // 函数没建成，finalizer 也不会挂上：载荷在这里收回。
        drop(unsafe { Box::from_raw(data as *mut T) });
        return Err(status_failure(env, "the function could not be created", status));
    }
    let status = unsafe {
        sys::napi_add_finalizer(
            raw_env,
            function,
            data,
            Some(finalizer),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if status != sys::Status::napi_ok {
        // 回调没挂上，这个函数对象不会被任何 JS 引用持有：载荷跟着这次失败一起收回。
        drop(unsafe { Box::from_raw(data as *mut T) });
        return Err(status_failure(env, "the finalizer could not be registered", status));
    }
    Ok(JsFunction {
        object: JsObject::from_raw(env, function)?,
    })
}

/// 取回调的参数与数据。
pub(crate) unsafe fn callback_arguments(
    env: sys::napi_env,
    info: sys::napi_callback_info,
    slots: usize,
) -> Option<(Vec<sys::napi_value>, *mut c_void)> {
    let mut argc = slots;
    let mut argv = vec![std::ptr::null_mut(); slots];
    let mut data: *mut c_void = std::ptr::null_mut();
    let status = unsafe {
        sys::napi_get_cb_info(
            env,
            info,
            &mut argc,
            argv.as_mut_ptr(),
            std::ptr::null_mut(),
            &mut data,
        )
    };
    if status != sys::Status::napi_ok {
        if let Some(handle) = handle_of(env) {
            let failure = status_failure(
                &handle,
                "the callback arguments could not be read",
                status,
            );
            crate::ohos::vk::log(&format!("[gpui_ohos] {failure}"));
        }
        return None;
    }
    argv.truncate(argc.min(slots));
    Some((argv, data))
}

/// 一个 Promise 的结算通道：then 与 catch 共用一个发送端，先到者结算。
pub(crate) struct Settle<T: Send + 'static> {
    sender: Mutex<Option<futures::channel::oneshot::Sender<Result<T, JsError>>>>,
}

fn settle_with<T: Send + 'static>(shared: &Settle<T>, outcome: Result<T, JsError>) {
    let taken = shared
        .sender
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(sender) = taken {
        if sender.send(outcome).is_err() {
            crate::ohos::vk::log("[gpui_ohos] a promise answer arrived with nobody waiting");
        }
    }
}

unsafe extern "C" fn on_fulfilled<T: FromJs + Send + 'static>(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let Some((argv, data)) = (unsafe { callback_arguments(env, info, 1) }) else {
        return std::ptr::null_mut();
    };
    if data.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: data 是 attach_promise 交出的 Box<Arc<Settle<T>>>，在 finalizer 之前一直有效。
    let shared = unsafe { &*(data as *const Arc<Settle<T>>) };
    let outcome = match handle_of(env) {
        Some(handle) => match argv.first() {
            Some(raw) => from_raw(&handle, *raw).and_then(T::from_js),
            None => T::from_js(JsValue::Undefined),
        },
        None => Err(JsError::new("the promise resolved in an env that is gone")),
    };
    settle_with(shared, outcome);
    std::ptr::null_mut()
}

unsafe extern "C" fn on_rejected<T: FromJs + Send + 'static>(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let Some((argv, data)) = (unsafe { callback_arguments(env, info, 1) }) else {
        return std::ptr::null_mut();
    };
    if data.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: 同 on_fulfilled。
    let shared = unsafe { &*(data as *const Arc<Settle<T>>) };
    let error = match handle_of(env) {
        Some(handle) => match argv.first() {
            Some(raw) => error_from_object(&handle, *raw),
            None => JsError::new("the promise rejected without a reason"),
        },
        None => JsError::new("the promise rejected in an env that is gone"),
    };
    settle_with(shared, Err(error));
    std::ptr::null_mut()
}

unsafe extern "C" fn drop_settle<T: Send + 'static>(
    _env: sys::napi_env,
    data: *mut c_void,
    _hint: *mut c_void,
) {
    if data.is_null() {
        return;
    }
    // SAFETY: data 是 attach_promise 交出的 Box<Arc<Settle<T>>>。
    drop(unsafe { Box::from_raw(data as *mut Arc<Settle<T>>) });
}

/// 给一个 Promise 挂 then 与 catch，结果经 oneshot 送回。
pub(crate) fn attach_promise<T: FromJs + Send + 'static>(
    env: &Arc<EnvHandle>,
    promise: &JsObject,
) -> BoxFuture<'static, Result<T, JsError>> {
    let (sender, receiver) = futures::channel::oneshot::channel();
    let shared = Arc::new(Settle {
        sender: Mutex::new(Some(sender)),
    });
    let ok_function = match create_function(
        env,
        "gpuiPromiseFulfilled",
        Some(on_fulfilled::<T>),
        Box::new(shared.clone()),
        drop_settle::<T>,
    ) {
        Ok(function) => function,
        Err(error) => return Box::pin(async move { Err(error) }),
    };
    let err_function = match create_function(
        env,
        "gpuiPromiseRejected",
        Some(on_rejected::<T>),
        Box::new(shared),
        drop_settle::<T>,
    ) {
        Ok(function) => function,
        Err(error) => return Box::pin(async move { Err(error) }),
    };
    let mut args = match (ok_function.raw_on_js_thread(), err_function.raw_on_js_thread()) {
        (Ok(ok), Ok(err)) => [ok, err],
        (Err(error), _) | (_, Err(error)) => return Box::pin(async move { Err(error) }),
    };
    if let Err(error) = call_then(promise, &mut args) {
        return Box::pin(async move { Err(error) });
    }
    Box::pin(async move {
        match receiver.await {
            Ok(outcome) => outcome,
            Err(error) => Err(JsError::new(format!(
                "the promise answer was lost: {error}"
            ))),
        }
    })
}

fn call_then(
    promise: &JsObject,
    callbacks: &mut [sys::napi_value; 2],
) -> Result<(), JsError> {
    promise.invoke_on_js_thread(calls::THEN, callbacks)?;
    Ok(())
}

/// 一条只要失败日志的调用留下的记录。
struct FailureLog {
    what: String,
}

unsafe extern "C" fn on_logged_rejection(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let Some((argv, data)) = (unsafe { callback_arguments(env, info, 1) }) else {
        return std::ptr::null_mut();
    };
    if data.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: data 是 attach_rejection_log 交出的 Box<FailureLog>。
    let record = unsafe { &*(data as *const FailureLog) };
    if let Some(handle) = handle_of(env) {
        let error = match argv.first() {
            Some(raw) => error_from_object(&handle, *raw),
            None => JsError::new("the promise rejected without a reason"),
        };
        crate::ohos::vk::log(&format!("[gpui_ohos] {} failed: {error}", record.what));
    }
    std::ptr::null_mut()
}

unsafe extern "C" fn drop_failure_log(
    _env: sys::napi_env,
    data: *mut c_void,
    _hint: *mut c_void,
) {
    if data.is_null() {
        return;
    }
    // SAFETY: data 是 attach_rejection_log 交出的 Box<FailureLog>。
    drop(unsafe { Box::from_raw(data as *mut FailureLog) });
}

/// 只给一个 Promise 挂 catch：失败按方法名记日志。
pub(crate) fn attach_rejection_log(env: &Arc<EnvHandle>, promise: &JsObject, what: &str) {
    let function = match create_function(
        env,
        "gpuiPromiseCatch",
        Some(on_logged_rejection),
        Box::new(FailureLog {
            what: what.to_string(),
        }),
        drop_failure_log,
    ) {
        Ok(function) => function,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] {what}: no catch callback: {error}"));
            return;
        }
    };
    let raw = match function.raw_on_js_thread() {
        Ok(raw) => raw,
        Err(error) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] {what}: the catch callback is unreadable: {error}"
            ));
            return;
        }
    };
    if let Err(error) = promise.invoke_on_js_thread(calls::CATCH, &[raw]) {
        crate::ohos::vk::log(&format!("[gpui_ohos] {what}: {error}"));
    }
}
