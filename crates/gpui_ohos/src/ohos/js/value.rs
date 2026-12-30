//! 值的构造与读取：Rust 值、JavaScript 值，以及它们之间的转换。

use std::sync::Arc;

use napi_ohos::sys;

use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::thread::EnvHandle;

/// 一次调用里传递的值。只在 JS 线程上变成 napi_value；对象部分带着引用，可以跨线程携带。
#[derive(Clone, Debug)]
pub enum JsValue {
    Undefined,
    Null,
    Bool(bool),
    Int(i32),
    UInt(u32),
    Double(f64),
    String(String),
    Object(JsObject),
    Array(Vec<JsValue>),
}

impl From<&str> for JsValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_string())
    }
}

impl From<String> for JsValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<bool> for JsValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i32> for JsValue {
    fn from(value: i32) -> Self {
        Self::Int(value)
    }
}

impl From<u32> for JsValue {
    fn from(value: u32) -> Self {
        Self::UInt(value)
    }
}

impl From<f64> for JsValue {
    fn from(value: f64) -> Self {
        Self::Double(value)
    }
}

/// 一次 NAPI 调用没有成功。
fn status_error(what: &str, status: sys::napi_status) -> JsError {
    JsError::new(format!("{what} (status {status})"))
}

/// 一次 NAPI 调用没有成功。失败留下了异常就先取走：留着它，下一次调用会带着它返回，引擎
/// 随后终止进程；取走的异常一并写进错误。
pub(crate) fn status_failure(
    handle: &EnvHandle,
    what: &str,
    status: sys::napi_status,
) -> JsError {
    match pending_exception(handle) {
        Some(exception) => JsError::new(format!("{what} (status {status}): {exception}")),
        None => status_error(what, status),
    }
}

/// 取走一次调用留下的异常；没有时给 None。
pub(crate) fn pending_exception(handle: &EnvHandle) -> Option<JsError> {
    let env = handle.raw();
    let mut pending = false;
    let status = unsafe { sys::napi_is_exception_pending(env, &mut pending) };
    if status != sys::Status::napi_ok {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] napi_is_exception_pending failed: status {status}"
        ));
        return None;
    }
    if !pending {
        return None;
    }
    Some(take_exception(handle))
}

/// 把一个 Rust 值造成 JavaScript 值。必须在 JS 线程上调用。
pub(crate) fn to_raw(env: &EnvHandle, value: &JsValue) -> Result<sys::napi_value, JsError> {
    let raw_env = env.raw();
    let mut out: sys::napi_value = std::ptr::null_mut();
    match value {
        JsValue::Undefined => {
            let status = unsafe { sys::napi_get_undefined(raw_env, &mut out) };
            if status != sys::Status::napi_ok {
                return Err(status_failure(env, "the engine refused undefined", status));
            }
        }
        JsValue::Null => {
            let status = unsafe { sys::napi_get_null(raw_env, &mut out) };
            if status != sys::Status::napi_ok {
                return Err(status_failure(env, "the engine refused null", status));
            }
        }
        JsValue::Bool(flag) => {
            let status = unsafe { sys::napi_get_boolean(raw_env, *flag, &mut out) };
            if status != sys::Status::napi_ok {
                return Err(status_failure(env, "the engine refused a boolean", status));
            }
        }
        JsValue::Int(number) => {
            let status = unsafe { sys::napi_create_int32(raw_env, *number, &mut out) };
            if status != sys::Status::napi_ok {
                return Err(status_failure(env, "the engine refused a number", status));
            }
        }
        JsValue::UInt(number) => {
            let status = unsafe { sys::napi_create_uint32(raw_env, *number, &mut out) };
            if status != sys::Status::napi_ok {
                return Err(status_failure(env, "the engine refused a number", status));
            }
        }
        JsValue::Double(number) => {
            let status = unsafe { sys::napi_create_double(raw_env, *number, &mut out) };
            if status != sys::Status::napi_ok {
                return Err(status_failure(env, "the engine refused a number", status));
            }
        }
        JsValue::String(text) => {
            let status = unsafe {
                sys::napi_create_string_utf8(
                    raw_env,
                    text.as_ptr().cast(),
                    text.len() as isize,
                    &mut out,
                )
            };
            if status != sys::Status::napi_ok {
                return Err(status_failure(env, "the engine refused a string", status));
            }
        }
        JsValue::Object(object) => {
            if object.env().raw() != raw_env {
                return Err(JsError::new(
                    "the value belongs to another JS environment",
                ));
            }
            out = object.raw_on_js_thread()?;
        }
        JsValue::Array(items) => {
            let status =
                unsafe { sys::napi_create_array_with_length(raw_env, items.len(), &mut out) };
            if status != sys::Status::napi_ok {
                return Err(status_failure(env, "the engine refused an array", status));
            }
            for (index, item) in items.iter().enumerate() {
                let raw = to_raw(env, item)?;
                let status = unsafe { sys::napi_set_element(raw_env, out, index as u32, raw) };
                if status != sys::Status::napi_ok {
                    return Err(status_failure(env, "the engine refused an array element", status));
                }
            }
        }
    }
    Ok(out)
}

/// 把一个 JavaScript 值读成 Rust 值。必须在 JS 线程上调用。
pub(crate) fn from_raw(handle: &Arc<EnvHandle>, raw: sys::napi_value) -> Result<JsValue, JsError> {
    let env = handle.raw();
    let mut kind: sys::napi_valuetype = 0;
    let status = unsafe { sys::napi_typeof(env, raw, &mut kind) };
    if status != sys::Status::napi_ok {
        return Err(status_failure(handle, "the value type could not be read", status));
    }
    match kind {
        sys::ValueType::napi_undefined => Ok(JsValue::Undefined),
        sys::ValueType::napi_null => Ok(JsValue::Null),
        sys::ValueType::napi_boolean => {
            let mut flag = false;
            let status = unsafe { sys::napi_get_value_bool(env, raw, &mut flag) };
            if status != sys::Status::napi_ok {
                return Err(status_failure(handle, "the boolean could not be read", status));
            }
            Ok(JsValue::Bool(flag))
        }
        sys::ValueType::napi_number => {
            let mut number = 0.0;
            let status = unsafe { sys::napi_get_value_double(env, raw, &mut number) };
            if status != sys::Status::napi_ok {
                return Err(status_failure(handle, "the number could not be read", status));
            }
            Ok(JsValue::Double(number))
        }
        sys::ValueType::napi_string => Ok(JsValue::String(read_string(handle, raw)?)),
        sys::ValueType::napi_object | sys::ValueType::napi_function => {
            let mut is_array = false;
            let status = unsafe { sys::napi_is_array(env, raw, &mut is_array) };
            if status != sys::Status::napi_ok {
                return Err(status_failure(
                    handle,
                    "the value could not be checked for an array",
                    status,
                ));
            }
            if is_array {
                let mut length = 0u32;
                let status = unsafe { sys::napi_get_array_length(env, raw, &mut length) };
                if status != sys::Status::napi_ok {
                    return Err(status_failure(
                        handle,
                        "the array length could not be read",
                        status,
                    ));
                }
                let mut items = Vec::with_capacity(length as usize);
                for index in 0..length {
                    let mut item: sys::napi_value = std::ptr::null_mut();
                    let status = unsafe { sys::napi_get_element(env, raw, index, &mut item) };
                    if status != sys::Status::napi_ok {
                        return Err(status_failure(
                            handle,
                            "an array element could not be read",
                            status,
                        ));
                    }
                    items.push(from_raw(handle, item)?);
                }
                return Ok(JsValue::Array(items));
            }
            Ok(JsValue::Object(JsObject::from_raw(handle, raw)?))
        }
        other => Err(JsError::new(format!(
            "a value of type {other} has no Rust form"
        ))),
    }
}

/// 读一个字符串值。
pub(crate) fn read_string(handle: &EnvHandle, raw: sys::napi_value) -> Result<String, JsError> {
    let env = handle.raw();
    let mut length = 0usize;
    let status = unsafe {
        sys::napi_get_value_string_utf8(env, raw, std::ptr::null_mut(), 0, &mut length)
    };
    if status != sys::Status::napi_ok {
        return Err(status_failure(handle, "the string length could not be read", status));
    }
    let mut buffer = vec![0u8; length + 1];
    let mut copied = 0usize;
    let status = unsafe {
        sys::napi_get_value_string_utf8(
            env,
            raw,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut copied,
        )
    };
    if status != sys::Status::napi_ok {
        return Err(status_failure(handle, "the string could not be read", status));
    }
    buffer.truncate(copied);
    String::from_utf8(buffer)
        .map_err(|error| JsError::new(format!("the string is not UTF-8: {error}")))
}

/// 读一个对象的命名属性；属性不存在时给 None。
pub(crate) fn named_property(
    handle: &EnvHandle,
    object: sys::napi_value,
    name: &str,
) -> Result<Option<sys::napi_value>, JsError> {
    let env = handle.raw();
    let key = std::ffi::CString::new(name).map_err(|_| JsError::new("property name holds a NUL"))?;
    let mut has = false;
    let status = unsafe { sys::napi_has_named_property(env, object, key.as_ptr(), &mut has) };
    if status != sys::Status::napi_ok {
        return Err(status_failure(handle, "the property could not be looked up", status));
    }
    if !has {
        return Ok(None);
    }
    let mut out: sys::napi_value = std::ptr::null_mut();
    let status = unsafe { sys::napi_get_named_property(env, object, key.as_ptr(), &mut out) };
    if status != sys::Status::napi_ok {
        return Err(status_failure(handle, "the property could not be read", status));
    }
    Ok(Some(out))
}

/// 读错误对象的一个字符串字段；读不到时记一行并按缺省继续，错误本身的细节不该因为一个
/// 字段读不出来就丢掉。
fn error_field(handle: &EnvHandle, raw: sys::napi_value, field: &str) -> Option<String> {
    match named_property(handle, raw, field) {
        Ok(Some(value)) => match read_string(handle, value) {
            Ok(text) => Some(text),
            Err(error) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] error field {field} unreadable: {error}"
                ));
                None
            }
        },
        Ok(None) => None,
        Err(error) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] error field {field} unreadable: {error}"
            ));
            None
        }
    }
}

/// 读错误对象的 `code`：只有能装进 u32 的数才算错误码。
fn error_code(handle: &EnvHandle, raw: sys::napi_value) -> Option<u32> {
    let value = match named_property(handle, raw, calls::PROP_CODE) {
        Ok(Some(value)) => value,
        Ok(None) => return None,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] error code unreadable: {error}"));
            return None;
        }
    };
    let mut number = 0.0;
    let status = unsafe { sys::napi_get_value_double(handle.raw(), value, &mut number) };
    if status != sys::Status::napi_ok {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] error code is not a number: {}",
            status_failure(handle, "the error code could not be read", status)
        ));
        return None;
    }
    if number >= 0.0 && number <= f64::from(u32::MAX) {
        Some(number as u32)
    } else {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] error code {number} does not fit in u32"
        ));
        None
    }
}

/// 从一个错误对象读出 name、message 与 code。
pub(crate) fn error_from_object(handle: &EnvHandle, raw: sys::napi_value) -> JsError {
    JsError {
        name: error_field(handle, raw, calls::PROP_NAME).unwrap_or_else(|| "Error".to_string()),
        message: error_field(handle, raw, calls::PROP_MESSAGE).unwrap_or_default(),
        code: error_code(handle, raw),
    }
}

/// 把一次调用留下的异常取成 JsError。
pub(crate) fn take_exception(handle: &EnvHandle) -> JsError {
    let env = handle.raw();
    let mut pending = false;
    let status = unsafe { sys::napi_is_exception_pending(env, &mut pending) };
    if status != sys::Status::napi_ok || !pending {
        return JsError::new("the call failed without leaving an exception");
    }
    let mut raw: sys::napi_value = std::ptr::null_mut();
    let status = unsafe { sys::napi_get_and_clear_last_exception(env, &mut raw) };
    if status != sys::Status::napi_ok || raw.is_null() {
        return JsError::new("the exception could not be read");
    }
    error_from_object(handle, raw)
}

/// JavaScript 值换成 Rust 类型。
pub trait FromJs: Sized + Send + 'static {
    fn from_js(value: JsValue) -> Result<Self, JsError>;
}

impl FromJs for JsValue {
    fn from_js(value: JsValue) -> Result<Self, JsError> {
        Ok(value)
    }
}

impl FromJs for () {
    fn from_js(_value: JsValue) -> Result<Self, JsError> {
        Ok(())
    }
}

impl FromJs for String {
    fn from_js(value: JsValue) -> Result<Self, JsError> {
        match value {
            JsValue::String(text) => Ok(text),
            other => Err(JsError::new(format!("expected a string, got {other:?}"))),
        }
    }
}

impl FromJs for bool {
    fn from_js(value: JsValue) -> Result<Self, JsError> {
        match value {
            JsValue::Bool(flag) => Ok(flag),
            other => Err(JsError::new(format!("expected a boolean, got {other:?}"))),
        }
    }
}

impl FromJs for i32 {
    fn from_js(value: JsValue) -> Result<Self, JsError> {
        match value {
            JsValue::Int(number) => Ok(number),
            JsValue::UInt(number) => i32::try_from(number)
                .map_err(|_| JsError::new(format!("the number {number} does not fit in i32"))),
            JsValue::Double(number) => {
                let whole = number.fract() == 0.0;
                let in_range = number >= f64::from(i32::MIN) && number <= f64::from(i32::MAX);
                if !whole || !in_range {
                    return Err(JsError::new(format!(
                        "the number {number} does not fit in i32"
                    )));
                }
                Ok(number as i32)
            }
            other => Err(JsError::new(format!("expected a number, got {other:?}"))),
        }
    }
}

impl FromJs for u32 {
    fn from_js(value: JsValue) -> Result<Self, JsError> {
        match value {
            JsValue::UInt(number) => Ok(number),
            JsValue::Int(number) => u32::try_from(number)
                .map_err(|_| JsError::new(format!("the number {number} does not fit in u32"))),
            JsValue::Double(number) => {
                let whole = number.fract() == 0.0;
                let in_range = number >= 0.0 && number <= f64::from(u32::MAX);
                if !whole || !in_range {
                    return Err(JsError::new(format!(
                        "the number {number} does not fit in u32"
                    )));
                }
                Ok(number as u32)
            }
            other => Err(JsError::new(format!("expected a number, got {other:?}"))),
        }
    }
}

impl FromJs for f64 {
    fn from_js(value: JsValue) -> Result<Self, JsError> {
        match value {
            JsValue::Double(number) => Ok(number),
            JsValue::Int(number) => Ok(f64::from(number)),
            JsValue::UInt(number) => Ok(f64::from(number)),
            other => Err(JsError::new(format!("expected a number, got {other:?}"))),
        }
    }
}

impl FromJs for JsObject {
    fn from_js(value: JsValue) -> Result<Self, JsError> {
        match value {
            JsValue::Object(object) => Ok(object),
            other => Err(JsError::new(format!("expected an object, got {other:?}"))),
        }
    }
}

impl<T: FromJs> FromJs for Option<T> {
    fn from_js(value: JsValue) -> Result<Self, JsError> {
        match value {
            JsValue::Undefined | JsValue::Null => Ok(None),
            other => Ok(Some(T::from_js(other)?)),
        }
    }
}

impl<T: FromJs> FromJs for Vec<T> {
    fn from_js(value: JsValue) -> Result<Self, JsError> {
        match value {
            JsValue::Array(items) => items.into_iter().map(T::from_js).collect(),
            other => Err(JsError::new(format!("expected an array, got {other:?}"))),
        }
    }
}
