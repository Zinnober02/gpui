//! 系统状态：显示器表、读屏开关、故障日志与它们的监听。

use std::sync::Arc;
use std::sync::Mutex;

use crate::ohos::appearance;
use crate::ohos::events::{post_event, HostEvent};
use crate::ohos::input_devices;
use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::event::{Listener, create_callback};
use crate::ohos::js::module;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::thread::EnvHandle;
use crate::ohos::js::value::JsValue;
use crate::ohos::ndk::display::{
    DISPLAY_MANAGER_OK, DisplayChangeCallback, NativeDisplayManagerDisplaysInfo,
    OH_NativeDisplayManager_CreateAllDisplays, OH_NativeDisplayManager_DestroyAllDisplays,
    OH_NativeDisplayManager_GetDefaultDisplayId, OH_NativeDisplayManager_GetDisplayPosition,
    OH_NativeDisplayManager_RegisterDisplayAddListener,
    OH_NativeDisplayManager_RegisterDisplayChangeListener,
    OH_NativeDisplayManager_RegisterDisplayRemoveListener,
};
use crate::ohos::power;
use crate::ohos::thermal;
use crate::ohos::types::DisplayInfo;

/// 显示器监听的登记号。
static LISTENERS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// 读屏开关的监听：进程活着的期间一直挂着。
static A11Y_LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

/// 每种故障事件最多留几份，多出来的按名字先后丢弃：用户取的是最近一次。
const KEEP_FAULT_LOGS_PER_KIND: usize = 5;

/// 读一次显示器表。
pub fn displays() -> Vec<DisplayInfo> {
    let mut default_id = 0u64;
    // SAFETY: default_id 是本地的一块。
    let code = unsafe { OH_NativeDisplayManager_GetDefaultDisplayId(&mut default_id) };
    if code != DISPLAY_MANAGER_OK {
        crate::ohos::vk::log(&format!("[gpui_ohos] default display id unavailable: code={code}"));
    }
    // SAFETY: all 由 CreateAllDisplays 填好，成功后由 DestroyAllDisplays 释放。
    let mut all: *mut NativeDisplayManagerDisplaysInfo = std::ptr::null_mut();
    let code = unsafe { OH_NativeDisplayManager_CreateAllDisplays(&mut all) };
    if code != DISPLAY_MANAGER_OK || all.is_null() {
        crate::ohos::vk::log(&format!("[gpui_ohos] display table unavailable: code={code}"));
        return Vec::new();
    }
    let length = unsafe { (*all).displays_length };
    let entries = unsafe { (*all).displays_info };
    if entries.is_null() {
        crate::ohos::vk::log(&format!("[gpui_ohos] display table has no entries (length {length})"));
        unsafe { OH_NativeDisplayManager_DestroyAllDisplays(all) };
        return Vec::new();
    }
    let mut items = Vec::new();
    for index in 0..length as usize {
        // SAFETY: index 在 displays_length 之内。
        let info = unsafe { *entries.add(index) };
        if !info.is_alive {
            continue;
        }
        let mut x = 0i32;
        let mut y = 0i32;
        // SAFETY: x 与 y 是本地的一块。
        let positioned =
            unsafe { OH_NativeDisplayManager_GetDisplayPosition(u64::from(info.id), &mut x, &mut y) };
        if positioned != DISPLAY_MANAGER_OK {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] display {} position unavailable: code={positioned}; using 0,0",
                info.id
            ));
            x = 0;
            y = 0;
        }
        items.push(DisplayInfo {
            id: i64::from(info.id),
            x,
            y,
            width: info.width,
            height: info.height,
            density_pixels: f64::from(info.density_pixels),
            refresh_rate: info.refresh_rate as i32,
            primary: u64::from(info.id) == default_id,
        });
    }
    // SAFETY: all 由上面那条入口填好。
    unsafe { OH_NativeDisplayManager_DestroyAllDisplays(all) };
    items
}

/// 报一次显示器表。
pub fn report_displays() {
    let items = displays();
    if items.is_empty() {
        crate::ohos::vk::log("[gpui_ohos] display table is empty; nothing reported");
        return;
    }
    crate::ohos::vk::log(&format!("[gpui_ohos] displays {}", items.len()));
    post_event(HostEvent::Displays { items });
}

unsafe extern "C" fn on_display_changed(display_id: u64) {
    crate::ohos::vk::log(&format!(
        "[gpui_ohos] display {display_id} changed; rereading the table"
    ));
    report_displays();
}

/// 开始监听显示器表的变化。
pub fn watch_displays() {
    let mut listeners = LISTENERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !listeners.is_empty() {
        return;
    }
    let callback: DisplayChangeCallback = Some(on_display_changed);
    let mut index = 0u32;
    // SAFETY: index 是本地的一块。
    let code = unsafe { OH_NativeDisplayManager_RegisterDisplayChangeListener(callback, &mut index) };
    if code == DISPLAY_MANAGER_OK {
        listeners.push(index);
    } else {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] display change listener unavailable: code={code}"
        ));
    }
    let mut index = 0u32;
    // SAFETY: index 是本地的一块。
    let code = unsafe { OH_NativeDisplayManager_RegisterDisplayAddListener(callback, &mut index) };
    if code == DISPLAY_MANAGER_OK {
        listeners.push(index);
    } else {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] display add listener unavailable: code={code}"
        ));
    }
    let mut index = 0u32;
    // SAFETY: index 是本地的一块。
    let code = unsafe { OH_NativeDisplayManager_RegisterDisplayRemoveListener(callback, &mut index) };
    if code == DISPLAY_MANAGER_OK {
        listeners.push(index);
    } else {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] display remove listener unavailable: code={code}"
        ));
    }
}

/// 读屏开关的当前状态。
pub fn a11y_report(env: &Arc<EnvHandle>) {
    let module = match module::load(env, "@ohos.accessibility") {
        Ok(module) => module,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] accessibility unavailable: {error}"));
            return;
        }
    };
    match module.call(calls::IS_OPEN_ACCESSIBILITY_SYNC, &[]) {
        Ok(JsValue::Bool(enabled)) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] accessibility open: {enabled}"));
            post_event(HostEvent::A11yState { enabled });
        }
        Ok(other) => crate::ohos::vk::log(&format!(
            "[gpui_ohos] isOpenAccessibilitySync returned {other:?}"
        )),
        Err(error) => crate::ohos::vk::log(&format!("[gpui_ohos] accessibility state failed: {error}")),
    }
}

/// 监听读屏开关。
pub fn watch_a11y(env: &Arc<EnvHandle>) {
    let module = match module::load(env, "@ohos.accessibility") {
        Ok(module) => module,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] accessibility unavailable: {error}"));
            return;
        }
    };
    let listener = module.on(calls::EVENT_SCREEN_READER_STATE_CHANGE, |args| {
        let Some(JsValue::Bool(enabled)) = args.first() else {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] accessibility state change without a flag: {args:?}"
            ));
            return;
        };
        crate::ohos::vk::log(&format!("[gpui_ohos] accessibility open: {enabled}"));
        post_event(HostEvent::A11yState { enabled: *enabled });
    });
    match listener {
        Ok(listener) => {
            *A11Y_LISTENER
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(listener);
        }
        Err(error) => crate::ohos::vk::log(&format!(
            "[gpui_ohos] accessibility watcher unavailable: {error}"
        )),
    }
}

/// 故障日志的一组事件：事件名、沙箱里的日志路径与「日志目录已满」的标记。
struct FaultLogGroup {
    name: String,
    sources: Vec<String>,
    over_limit: bool,
}

/// 从 onReceive 的 groups 参数里取出各组事件。
fn fault_log_groups(groups: &JsValue) -> Vec<FaultLogGroup> {
    let JsValue::Array(groups) = groups else {
        crate::ohos::vk::log(&format!("[gpui_ohos] fault log groups is {groups:?}"));
        return Vec::new();
    };
    let mut out = Vec::new();
    for group in groups {
        let JsValue::Object(group) = group else {
            crate::ohos::vk::log(&format!("[gpui_ohos] a fault log group is {group:?}"));
            continue;
        };
        let name = match group.get(calls::PROP_NAME) {
            Ok(JsValue::String(name)) => name,
            Ok(other) => {
                crate::ohos::vk::log(&format!("[gpui_ohos] a fault log group name is {other:?}"));
                continue;
            }
            Err(error) => {
                crate::ohos::vk::log(&format!("[gpui_ohos] a fault log group name: {error}"));
                continue;
            }
        };
        let infos = match group.get(calls::PROP_APP_EVENT_INFOS) {
            Ok(JsValue::Array(infos)) => infos,
            Ok(other) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] the fault log infos of {name} are {other:?}"
                ));
                continue;
            }
            Err(error) => {
                crate::ohos::vk::log(&format!("[gpui_ohos] the fault log infos of {name}: {error}"));
                continue;
            }
        };
        for info in infos {
            let JsValue::Object(info) = info else {
                crate::ohos::vk::log(&format!("[gpui_ohos] a fault log info is {info:?}"));
                continue;
            };
            let params = match info.get(calls::PROP_PARAMS) {
                Ok(JsValue::Object(params)) => params,
                Ok(other) => {
                    crate::ohos::vk::log(&format!("[gpui_ohos] a fault log params is {other:?}"));
                    continue;
                }
                Err(error) => {
                    crate::ohos::vk::log(&format!("[gpui_ohos] a fault log params: {error}"));
                    continue;
                }
            };
            let mut sources = Vec::new();
            match params.get(calls::PROP_EXTERNAL_LOG) {
                Ok(JsValue::Array(items)) => {
                    for item in &items {
                        match item {
                            JsValue::String(text) => sources.push(text.clone()),
                            other => crate::ohos::vk::log(&format!(
                                "[gpui_ohos] a fault log path is {other:?}"
                            )),
                        }
                    }
                }
                Ok(other) => crate::ohos::vk::log(&format!(
                    "[gpui_ohos] the fault log paths of {name} are {other:?}"
                )),
                Err(error) => crate::ohos::vk::log(&format!(
                    "[gpui_ohos] the fault log paths of {name}: {error}"
                )),
            }
            let over_limit =
                matches!(params.get(calls::PROP_LOG_OVER_LIMIT), Ok(JsValue::Bool(true)));
            out.push(FaultLogGroup {
                name: name.clone(),
                sources,
                over_limit,
            });
        }
    }
    out
}

/// 把沙箱里的故障日志复制进日志目录，复制完删掉沙箱里那份：那个目录有容量上限。
fn keep_fault_logs(groups: Vec<FaultLogGroup>) {
    let Some(root) = crate::ohos::root_dir() else {
        crate::ohos::vk::log("[gpui_ohos] no root directory; the fault logs stay in the sandbox");
        return;
    };
    let dir = format!("{root}/logs");
    if let Err(error) = std::fs::create_dir_all(&dir) {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] the log directory {dir} could not be made: {error}"
        ));
        return;
    }
    for group in groups {
        if group.over_limit {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] the fault log directory reported an overflow for {}; its logs are copied anyway",
                group.name
            ));
        }
        for source in &group.sources {
            let Some(name) = source.rsplit('/').find(|part| !part.is_empty()) else {
                crate::ohos::vk::log(&format!("[gpui_ohos] fault log {source} has no file name"));
                continue;
            };
            let target = format!("{dir}/{}-{name}", group.name);
            match std::fs::copy(source, &target) {
                Ok(bytes) => {
                    crate::ohos::vk::log(&format!(
                        "[gpui_ohos] fault log for {} kept as {target} ({bytes} bytes)",
                        group.name
                    ));
                    if let Err(error) = std::fs::remove_file(source) {
                        crate::ohos::vk::log(&format!(
                            "[gpui_ohos] the sandbox copy {source} stays: {error}"
                        ));
                    }
                }
                Err(error) => crate::ohos::vk::log(&format!(
                    "[gpui_ohos] fault log {source} could not be copied: {error}"
                )),
            }
        }
        trim_fault_logs(&dir, &group.name);
    }
}

/// 每种事件只留最近几份。
fn trim_fault_logs(dir: &str, kind: &str) {
    let prefix = format!("{kind}-");
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] the log directory {dir} is unreadable: {error}"
            ));
            return;
        }
    };
    let mut names: Vec<String> = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(&prefix) {
                    names.push(name);
                }
            }
            Err(error) => crate::ohos::vk::log(&format!(
                "[gpui_ohos] an entry of {dir} is unreadable: {error}"
            )),
        }
    }
    names.sort();
    let remove = names.len().saturating_sub(KEEP_FAULT_LOGS_PER_KIND);
    for name in names.into_iter().take(remove) {
        if let Err(error) = std::fs::remove_file(format!("{dir}/{name}")) {
            crate::ohos::vk::log(&format!("[gpui_ohos] {name} could not be removed: {error}"));
        }
    }
}

/// 事件过滤器：崩溃与冻屏两类。
fn fault_log_filter(env: &Arc<EnvHandle>, module: &JsObject) -> Result<JsObject, JsError> {
    let domain = match module.get_on_js_thread(calls::PROP_DOMAIN)? {
        JsValue::Object(object) => object,
        other => return Err(JsError::new(format!("hiAppEvent.domain is {other:?}"))),
    };
    let events = match module.get_on_js_thread(calls::PROP_EVENT)? {
        JsValue::Object(object) => object,
        other => return Err(JsError::new(format!("hiAppEvent.event is {other:?}"))),
    };
    let filter = JsObject::new_object(env)?;
    filter.set_on_js_thread(calls::PROP_DOMAIN, &domain.get_on_js_thread(calls::PROP_OS)?)?;
    filter.set_on_js_thread(
        calls::PROP_NAMES,
        &JsValue::Array(vec![
            events.get_on_js_thread(calls::PROP_APP_CRASH)?,
            events.get_on_js_thread(calls::PROP_APP_FREEZE)?,
        ]),
    )?;
    Ok(filter)
}

/// 订阅崩溃与冻屏事件：事件参数里的 external_log 给出沙箱内的故障日志路径。
fn watch_fault_logs(env: &Arc<EnvHandle>) {
    let module = match module::load(env, "@ohos.hiviewdfx.hiAppEvent") {
        Ok(module) => module,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] fault log watcher unavailable: {error}"));
            return;
        }
    };
    let built = env.run_and_wait("build fault log watcher", {
        let env = env.clone();
        let module = module.clone();
        move || -> Result<JsObject, JsError> {
            let filter = fault_log_filter(&env, &module)?;
            let callback = create_callback(&env, |args| {
                let Some(groups) = args.get(1) else {
                    crate::ohos::vk::log("[gpui_ohos] fault log callback without groups");
                    return None;
                };
                let groups = fault_log_groups(groups);
                if groups.is_empty() {
                    return None;
                }
                // 复制是文件操作，交给后台执行器：JS 线程不碰文件系统。
                let Some(executor) = crate::ohos::platform::background_executor() else {
                    crate::ohos::vk::log(
                        "[gpui_ohos] the background executor is not running; the fault logs stay in the sandbox",
                    );
                    return None;
                };
                executor.spawn(async move { keep_fault_logs(groups) }).detach();
                None
            })?;
            let watcher = JsObject::new_object(&env)?;
            watcher.set_on_js_thread(
                calls::PROP_NAME,
                &JsValue::String("gpuiFaultLogs".to_string()),
            )?;
            watcher.set_on_js_thread(
                calls::PROP_APP_EVENT_FILTERS,
                &JsValue::Array(vec![JsValue::Object(filter)]),
            )?;
            watcher.set_on_js_thread(calls::PROP_ON_RECEIVE, &JsValue::Object(callback))?;
            Ok(watcher)
        }
    });
    match built {
        Ok(watcher) => module.call_void(calls::ADD_WATCHER, vec![JsValue::Object(watcher)]),
        Err(error) => crate::ohos::vk::log(&format!(
            "[gpui_ohos] fault log watcher not built: {error}"
        )),
    }
}

/// 启动全部设备级监听。
pub fn start(env: &Arc<EnvHandle>) {
    appearance::report(env);
    if let Err(error) = appearance::watch(env) {
        crate::ohos::vk::log(&format!("[gpui_ohos] appearance watcher unavailable: {error}"));
    }
    match appearance::text_scale(env) {
        Some(factor) => post_event(HostEvent::TextScale { factor }),
        None => crate::ohos::vk::log("[gpui_ohos] text scale unavailable; using 1.0"),
    }
    power::report(env);
    power::watch(env);
    thermal::watch(env);
    input_devices::probe(env);
    if let Err(error) = input_devices::watch(env) {
        crate::ohos::vk::log(&format!("[gpui_ohos] input device watcher unavailable: {error}"));
    }
    report_displays();
    watch_displays();
    a11y_report(env);
    watch_a11y(env);
    watch_fault_logs(env);
}
