//! 应用能力直调：startAbility、terminateSelf、killAllProcesses、openLink、rawfile 与 want 构造。

use std::collections::HashMap;
use std::ffi::CString;
use std::sync::{Mutex, OnceLock};

use futures::future::BoxFuture;

use crate::ohos::abilities;
use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::module;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::value::JsValue;
use crate::ohos::ndk::fileuri::{OH_FileUri_GetPathFromUri, OH_FileUri_GetUriFromPath};
use crate::ohos::ndk::rawfile;
use crate::ohos::types::{PlatformError, Want, WantParameter};
use crate::ohos::windows::WindowRecord;

/// 文件管理器定位文件的链接。
const REVEAL_LINK: &str = "filemanager://openDirectory";

/// 启动参数里开启帧率基准的键：出现就按固定帧数强制重绘。
const BENCHMARK_PARAMETER: &str = "gpuiBenchmark";

/// 基准模式强制重绘的帧数。
const BENCHMARK_FRAMES_ON_REQUEST: u32 = 720;

/// want.parameters 的副本，按 ability 实例分开：每个键一个字符串。
static WANT_PARAMETERS: OnceLock<Mutex<HashMap<u64, HashMap<String, String>>>> = OnceLock::new();

fn parameters() -> &'static Mutex<HashMap<u64, HashMap<String, String>>> {
    WANT_PARAMETERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 记下一个 ability 实例收到的 want 参数（只留字符串值），整份替换它之前的那一份。
pub fn note_want_parameters(ability_id: u64, pairs: HashMap<String, String>) {
    let benchmark = pairs.contains_key(BENCHMARK_PARAMETER);
    parameters()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(ability_id, pairs);
    if benchmark {
        crate::ohos::window::BENCHMARK_FRAMES
            .store(BENCHMARK_FRAMES_ON_REQUEST, std::sync::atomic::Ordering::Relaxed);
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] benchmark on: {BENCHMARK_FRAMES_ON_REQUEST} forced frames"
        ));
    }
}

/// 忘掉一个 ability 实例的 want 参数：实例销毁之后这份副本没有用处。
pub fn forget_want_parameters(ability_id: u64) {
    parameters()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&ability_id);
}

/// 读一个 want 参数：入口实例的那份优先，没有入口实例时取第一个实例。
pub fn want_parameter(name: &str) -> Option<String> {
    let ability = abilities::entry().or_else(abilities::first)?;
    parameters()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&ability.id)?
        .get(name)
        .cloned()
}

/// 当前的 ability context：入口实例优先。
pub fn current_context() -> Option<JsObject> {
    abilities::entry()
        .or_else(abilities::first)
        .map(|record| record.context.clone())
}

/// 一个路径的 URI。
pub fn file_uri(path: &str) -> Result<String, PlatformError> {
    let text = CString::new(path).map_err(|_| PlatformError::BadPayload {
        field: "path".to_string(),
        reason: "路径里有 NUL".to_string(),
    })?;
    let mut out: *mut std::os::raw::c_char = std::ptr::null_mut();
    // SAFETY: text 活到调用结束；out 归调用方释放。
    let code = unsafe { OH_FileUri_GetUriFromPath(text.as_ptr(), path.len() as u32, &mut out) };
    if code != 0 || out.is_null() {
        return Err(PlatformError::from_platform_code("getUriFromPath", code, path));
    }
    // SAFETY: 非空时是一段由 C 分配器给出的 NUL 结尾字符串。
    let owned = unsafe { std::ffi::CStr::from_ptr(out) }
        .to_string_lossy()
        .into_owned();
    // SAFETY: 同一个分配器的 free。
    unsafe { libc::free(out.cast()) };
    Ok(owned)
}

/// 一个 URI 指向的路径。
pub fn path_from_uri(uri: &str) -> Result<String, PlatformError> {
    let text = CString::new(uri).map_err(|_| PlatformError::BadPayload {
        field: "uri".to_string(),
        reason: "URI 里有 NUL".to_string(),
    })?;
    let mut out: *mut std::os::raw::c_char = std::ptr::null_mut();
    // SAFETY: text 活到调用结束；out 归调用方释放。
    let code = unsafe { OH_FileUri_GetPathFromUri(text.as_ptr(), uri.len() as u32, &mut out) };
    if code != 0 || out.is_null() {
        return Err(PlatformError::from_platform_code(
            "getPathFromUri",
            code,
            uri,
        ));
    }
    // SAFETY: 非空时是一段由 C 分配器给出的 NUL 结尾字符串。
    let owned = unsafe { std::ffi::CStr::from_ptr(out) }
        .to_string_lossy()
        .into_owned();
    // SAFETY: 同一个分配器的 free。
    unsafe { libc::free(out.cast()) };
    Ok(owned)
}

/// 一个 want 的 JS 对象。必须在 JS 线程上调用。
fn want_object(env: &std::sync::Arc<crate::ohos::js::thread::EnvHandle>, want: &Want) -> Result<JsObject, JsError> {
    let object = JsObject::new_object(env)?;
    if !want.bundle_name.is_empty() {
        object.set_on_js_thread(calls::PROP_BUNDLE_NAME, &JsValue::String(want.bundle_name.clone()))?;
    }
    if !want.ability_name.is_empty() {
        object.set_on_js_thread(calls::PROP_ABILITY_NAME, &JsValue::String(want.ability_name.clone()))?;
    }
    if !want.action.is_empty() {
        object.set_on_js_thread(calls::PROP_ACTION, &JsValue::String(want.action.clone()))?;
    }
    if !want.uri.is_empty() {
        object.set_on_js_thread(calls::PROP_URI, &JsValue::String(want.uri.clone()))?;
    }
    if want.flags != 0 {
        object.set_on_js_thread(calls::PROP_FLAGS, &JsValue::UInt(want.flags))?;
    }
    if !want.parameters.is_empty() {
        let parameters = JsObject::new_object(env)?;
        for (key, value) in &want.parameters {
            let js_value = match value {
                WantParameter::String(text) => JsValue::String(text.clone()),
                WantParameter::Number(number) => JsValue::Int(*number),
            };
            parameters.set_on_js_thread(key, &js_value)?;
        }
        object.set_on_js_thread(calls::PROP_PARAMETERS, &JsValue::Object(parameters))?;
    }
    Ok(object)
}

/// 调 context.startAbility(want, options)。
pub fn start_ability(
    context: &JsObject,
    want: Want,
    options: Option<JsObject>,
) -> BoxFuture<'static, Result<(), PlatformError>> {
    let context = context.clone();
    let env = context.env().clone();
    let inside = env.clone();
    let prepared = env.run_and_wait("build want", move || {
        let want = want_object(&inside, &want)?;
        let mut args = vec![JsValue::Object(want)];
        if let Some(options) = options {
            args.push(JsValue::Object(options));
        }
        Ok::<_, JsError>(args)
    });
    let args = match prepared {
        Ok(args) => args,
        Err(error) => {
            let error = error.into_platform("startAbility");
            return Box::pin(async move { Err(error) });
        }
    };
    let future = context.call_async::<()>(calls::START_ABILITY, args);
    Box::pin(async move { future.await.map_err(|error| error.into_platform("startAbility")) })
}

/// 打开一个网址。
pub fn open_url(url: &str) -> BoxFuture<'static, Result<(), PlatformError>> {
    let Some(context) = current_context() else {
        return Box::pin(async {
            Err(PlatformError::Failed {
                code: 0,
                message: "open_url: no ability context".to_string(),
            })
        });
    };
    let want = Want {
        action: "ohos.want.action.viewData".to_string(),
        uri: url.to_string(),
        ..Want::default()
    };
    start_ability(&context, want, None)
}

/// 用系统默认程序打开一个路径。
pub fn open_with(path: &std::path::Path) -> BoxFuture<'static, Result<(), PlatformError>> {
    let path_text = path.to_string_lossy().into_owned();
    let Some(context) = current_context() else {
        return Box::pin(async {
            Err(PlatformError::Failed {
                code: 0,
                message: "open_with: no ability context".to_string(),
            })
        });
    };
    let flags = match want_constant_flags(&context.env()) {
        Ok(flags) => flags,
        Err(error) => return Box::pin(async move { Err(error) }),
    };
    let uri = match file_uri(&path_text) {
        Ok(uri) => uri,
        Err(error) => return Box::pin(async move { Err(error) }),
    };
    let want = Want {
        action: "ohos.want.action.viewData".to_string(),
        uri,
        flags,
        ..Want::default()
    };
    start_ability(&context, want, None)
}

/// wantConstant 里的两个授权标志，模块只加载一次，取到的值记在进程里。
fn want_constant_flags(env: &std::sync::Arc<crate::ohos::js::thread::EnvHandle>) -> Result<u32, PlatformError> {
    static FLAGS: OnceLock<u32> = OnceLock::new();
    if let Some(flags) = FLAGS.get() {
        return Ok(*flags);
    }
    let flags = module::load(env, "@ohos.app.ability.wantConstant")
        .and_then(|module| match module.get(calls::PROP_FLAGS)? {
            JsValue::Object(object) => Ok(object),
            other => Err(JsError::new(format!("wantConstant has no Flags: {other:?}"))),
        })
        .map_err(|error| error.into_platform("wantConstant"))?;
    let read = |name: &str| -> Result<u32, PlatformError> {
        match flags
            .get(name)
            .map_err(|error| error.into_platform("wantConstant"))?
        {
            JsValue::Double(number) => Ok(number as u32),
            JsValue::Int(number) => Ok(number as u32),
            JsValue::UInt(number) => Ok(number),
            other => Err(PlatformError::BadPayload {
                field: name.to_string(),
                reason: format!("wantConstant flag is {other:?}"),
            }),
        }
    };
    let flags = read(calls::FLAG_AUTH_READ_URI_PERMISSION)?
        | read(calls::FLAG_AUTH_WRITE_URI_PERMISSION)?;
    // 另一个线程可能先记下了同一个值，取先到的那份。
    Ok(*FLAGS.get_or_init(|| flags))
}

/// 在文件管理器里定位一个路径。
pub fn reveal_path(path: &std::path::Path) -> BoxFuture<'static, Result<(), PlatformError>> {
    let path_text = path.to_string_lossy().into_owned();
    let Some(context) = current_context() else {
        return Box::pin(async {
            Err(PlatformError::Failed {
                code: 0,
                message: "reveal_path: no ability context".to_string(),
            })
        });
    };
    let uri = match file_uri(&path_text) {
        Ok(uri) => uri,
        Err(error) => return Box::pin(async move { Err(error) }),
    };
    let env = context.env().clone();
    let inside = env.clone();
    let options = match env.run_and_wait("build link options", move || {
        let parameters = JsObject::new_object(&inside)?;
        parameters.set_on_js_thread(calls::PROP_FILE_URI, &JsValue::String(uri.clone()))?;
        let options = JsObject::new_object(&inside)?;
        options.set_on_js_thread(calls::PROP_PARAMETERS, &JsValue::Object(parameters))?;
        Ok::<_, JsError>(options)
    }) {
        Ok(options) => options,
        Err(error) => return Box::pin(async move { Err(error.into_platform("openLink")) }),
    };
    let future = context.call_async::<()>(
        calls::OPEN_LINK,
        vec![
            JsValue::String(REVEAL_LINK.to_string()),
            JsValue::Object(options),
        ],
    );
    Box::pin(async move { future.await.map_err(|error| error.into_platform("openLink")) })
}

/// 结束这个 ability 实例。
pub fn terminate_self(window: &std::sync::Arc<WindowRecord>) {
    let Some(ability) = abilities::by_id(window.ability_id) else {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] terminateSelf: no ability for window {}",
            window.id
        ));
        return;
    };
    ability.context.call_void(calls::TERMINATE_SELF, Vec::new());
}

/// 结束整个应用的进程。
pub fn kill_all_processes() {
    let Some(context) = current_context() else {
        crate::ohos::vk::log("[gpui_ohos] killAllProcesses: no ability context");
        return;
    };
    let env = context.env().clone();
    let application = env.run_and_wait("application context", move || {
        context.call_on_js_thread(calls::GET_APPLICATION_CONTEXT, &[])
    });
    match application {
        Ok(JsValue::Object(application)) => {
            application.call_void(calls::KILL_ALL_PROCESSES, Vec::new());
        }
        Ok(other) => crate::ohos::vk::log(&format!(
            "[gpui_ohos] killAllProcesses: getApplicationContext returned {other:?}"
        )),
        Err(error) => crate::ohos::vk::log(&format!("[gpui_ohos] killAllProcesses: {error}")),
    }
}

/// 一个 NativeResourceManager 句柄：离开作用域时释放。
struct ResourceManager(*mut rawfile::NativeResourceManager);

impl Drop for ResourceManager {
    fn drop(&mut self) {
        // SAFETY: 句柄由 InitNativeResourceManager 交出，只在这里释放一次。
        unsafe { rawfile::OH_ResourceManager_ReleaseNativeResourceManager(self.0) };
    }
}

/// 一个打开的 rawfile：离开作用域时关闭。
struct RawFileHandle(*mut rawfile::RawFile);

impl Drop for RawFileHandle {
    fn drop(&mut self) {
        // SAFETY: 句柄由 OpenRawFile 交出，只在这里关闭一次。
        unsafe { rawfile::OH_ResourceManager_CloseRawFile(self.0) };
    }
}

/// 读一个 rawfile 的全部内容：`name` 是 rawfile 目录里的相对路径。任意线程可调。
pub fn rawfile_bytes(name: &str) -> std::io::Result<Vec<u8>> {
    let Some(context) = current_context() else {
        return Err(std::io::Error::other(format!(
            "reading rawfile {name}: no ability context"
        )));
    };
    let env = context.env().clone();
    let name = name.to_string();
    env.run_and_wait("read rawfile", move || read_rawfile(&context, &name))
}

/// 在 JS 线程上读一个 rawfile 的全部内容。
fn read_rawfile(context: &JsObject, name: &str) -> std::io::Result<Vec<u8>> {
    let resource = match context.get_on_js_thread(calls::PROP_RESOURCE_MANAGER) {
        Ok(JsValue::Object(object)) => object,
        Ok(other) => {
            return Err(std::io::Error::other(format!(
                "reading rawfile {name}: resourceManager is {other:?}"
            )));
        }
        Err(error) => {
            return Err(std::io::Error::other(format!(
                "reading rawfile {name}: resourceManager: {error}"
            )));
        }
    };
    let value = resource.raw_on_js_thread().map_err(|error| {
        std::io::Error::other(format!(
            "reading rawfile {name}: the resourceManager value: {error}"
        ))
    })?;
    let env = context.env().clone();
    // SAFETY: env 与 value 都在 JS 线程上有效，manager 用完由这个对象释放。
    let manager = ResourceManager(unsafe {
        rawfile::OH_ResourceManager_InitNativeResourceManager(env.raw().cast(), value.cast())
    });
    if manager.0.is_null() {
        return Err(std::io::Error::other(format!(
            "reading rawfile {name}: OH_ResourceManager_InitNativeResourceManager returned null"
        )));
    }
    let file_name = CString::new(name).map_err(|_| {
        std::io::Error::other(format!("reading rawfile {name}: the name holds a NUL"))
    })?;
    // SAFETY: manager 非空，file_name 是 NUL 结尾的字符串。
    let file = RawFileHandle(unsafe {
        rawfile::OH_ResourceManager_OpenRawFile(manager.0, file_name.as_ptr())
    });
    if file.0.is_null() {
        return Err(std::io::Error::other(format!(
            "reading rawfile {name}: OH_ResourceManager_OpenRawFile returned null"
        )));
    }
    // SAFETY: file 非空。
    let size = unsafe { rawfile::OH_ResourceManager_GetRawFileSize(file.0) };
    if size < 0 {
        return Err(std::io::Error::other(format!(
            "reading rawfile {name}: OH_ResourceManager_GetRawFileSize returned {size}"
        )));
    }
    let mut bytes = vec![0u8; size as usize];
    let mut read = 0usize;
    while read < bytes.len() {
        let left = bytes.len() - read;
        // SAFETY: file 非空，缓冲区剩下的这一段可写。
        let count = unsafe {
            rawfile::OH_ResourceManager_ReadRawFile(file.0, bytes[read..].as_mut_ptr().cast(), left)
        };
        if count <= 0 {
            return Err(std::io::Error::other(format!(
                "reading rawfile {name}: OH_ResourceManager_ReadRawFile returned {count} after {read} of {size} bytes"
            )));
        }
        let count = count as usize;
        if count > left {
            return Err(std::io::Error::other(format!(
                "reading rawfile {name}: OH_ResourceManager_ReadRawFile reported {count} bytes for the {left} left"
            )));
        }
        read += count;
    }
    Ok(bytes)
}
