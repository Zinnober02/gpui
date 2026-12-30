//! 导出表：模板只调用这 11 个入口。

use std::collections::HashMap;
use std::ffi::CString;
use std::sync::Arc;

use napi_derive_ohos::napi;
use napi_ohos::Env;
use napi_ohos::JsValue as _;
use napi_ohos::bindgen_prelude::Object;

use crate::ohos::abilities;
use crate::ohos::app;
use crate::ohos::events::{post_event, HostEvent};
use crate::ohos::fs;
use crate::ohos::js::calls;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::runtime;
use crate::ohos::js::thread::{self, EnvHandle};
use crate::ohos::js::value::JsValue;
use crate::ohos::napi::{app_env, log, surface};
use crate::ohos::napi::ndk::OH_NativeDisplayManager_GetDefaultDisplayDensityPixels;
use crate::ohos::system_events;
use crate::ohos::types::LifecyclePhase;
use crate::ohos::window_events;
use crate::ohos::window_ops;
use crate::ohos::windows::{self, WindowRecord};

fn handle_of(env: &Env) -> Option<Arc<EnvHandle>> {
    thread::handle_of(env.raw())
}

fn wrap(handle: &Arc<EnvHandle>, object: &Object) -> Option<JsObject> {
    match JsObject::from_raw(handle, object.raw()) {
        Ok(object) => Some(object),
        Err(error) => {
            log::error(log::Component::Glue, &format!("object unreadable: {error}"));
            None
        }
    }
}

fn read_want_parameters(want: &JsObject) -> HashMap<String, String> {
    let mut parameters = HashMap::new();
    let value = match want.get_on_js_thread(calls::PROP_PARAMETERS) {
        Ok(value) => value,
        Err(error) => {
            log::warn(
                log::Component::Glue,
                &format!("want.parameters unreadable: {error}"),
            );
            return parameters;
        }
    };
    let object = match value {
        JsValue::Object(object) => object,
        JsValue::Undefined | JsValue::Null => return parameters,
        other => {
            log::warn(log::Component::Glue, &format!("want.parameters is {other:?}"));
            return parameters;
        }
    };
    let keys = match object.keys_on_js_thread() {
        Ok(keys) => keys,
        Err(error) => {
            log::warn(
                log::Component::Glue,
                &format!("want.parameters keys unreadable: {error}"),
            );
            return parameters;
        }
    };
    for key in keys {
        match object.get_on_js_thread(&key) {
            Ok(JsValue::String(text)) => {
                parameters.insert(key, text);
            }
            Ok(JsValue::Double(number)) => {
                parameters.insert(key, format!("{number}"));
            }
            Ok(JsValue::Int(number)) => {
                parameters.insert(key, format!("{number}"));
            }
            Ok(JsValue::UInt(number)) => {
                parameters.insert(key, format!("{number}"));
            }
            Ok(JsValue::Bool(flag)) => {
                parameters.insert(key, flag.to_string());
            }
            Ok(other) => {
                log::warn(
                    log::Component::Glue,
                    &format!("want parameter {key} is {other:?}; it is skipped"),
                );
            }
            Err(error) => {
                log::warn(
                    log::Component::Glue,
                    &format!("want parameter {key} unreadable: {error}"),
                );
            }
        }
    }
    parameters
}

/// 交来的 want 里的通知点击与打开路径。
fn note_want(want: &JsObject, parameters: &HashMap<String, String>) {
    if let Some(tag) = parameters.get("gpuiNotificationTag") {
        let action_id = parameters.get("gpuiNotificationAction").cloned();
        log::info(
            log::Component::Glue,
            &format!("notification {tag} clicked, action {action_id:?}"),
        );
        post_event(HostEvent::NotificationResponse {
            tag: tag.clone(),
            action_id,
        });
    }
    let uri = match want.get_on_js_thread(calls::PROP_URI) {
        Ok(JsValue::String(uri)) if !uri.is_empty() => uri,
        Ok(JsValue::String(_)) | Ok(JsValue::Undefined) | Ok(JsValue::Null) => return,
        Ok(other) => {
            log::warn(
                log::Component::Glue,
                &format!("want.uri is {other:?}; no path is opened"),
            );
            return;
        }
        Err(error) => {
            log::warn(
                log::Component::Glue,
                &format!("want.uri unreadable: {error}"),
            );
            return;
        }
    };
    match app::path_from_uri(&uri) {
        Ok(path) => {
            post_event(HostEvent::OpenPath { path });
        }
        Err(error) => {
            log::warn(
                log::Component::Glue,
                &format!("cannot turn {uri} into a path: {error}"),
            );
        }
    }
}

/// 模板第一次调：装工厂表与应用上下文。
#[napi(js_name = "setupApplication")]
pub fn setup_application(env: Env, app_context: Object, kit_factories: Object) {
    let handle = match handle_of(&env) {
        Some(handle) => handle,
        None => match thread::install_env(env.raw()) {
            Ok(handle) => handle,
            Err(error) => {
                log::error(log::Component::Init, &format!("setupApplication: {error}"));
                return;
            }
        },
    };
    let Some(app_context) = wrap(&handle, &app_context) else {
        return;
    };
    let Some(kit_factories) = wrap(&handle, &kit_factories) else {
        return;
    };
    runtime::set_application_context(&handle, app_context);
    runtime::set_kit_factories(&handle, kit_factories);
    log::info(log::Component::Init, "setup application");
}

/// ability 创建。
#[napi(js_name = "handleAbilityOnCreate")]
pub fn handle_ability_on_create(env: Env, ability: Object, context: Object, want: Object) {
    let Some(handle) = handle_of(&env) else {
        log::error(log::Component::Glue, "handleAbilityOnCreate: no env handle");
        return;
    };
    let Some(ability_obj) = wrap(&handle, &ability) else {
        return;
    };
    let Some(context_obj) = wrap(&handle, &context) else {
        return;
    };
    let Some(want_obj) = wrap(&handle, &want) else {
        return;
    };
    let entry = abilities::entry().is_none();
    let record = abilities::create(ability_obj.clone(), context_obj.clone(), entry);
    match u32::try_from(record.id) {
        Ok(id) => {
            if let Err(error) =
                ability_obj.set_on_js_thread(calls::PROP_GPUI_ABILITY_ID, &JsValue::UInt(id))
            {
                log::warn(
                    log::Component::Glue,
                    &format!("ability id could not be written: {error}"),
                );
            }
        }
        Err(_) => log::error(
            log::Component::Glue,
            &format!("ability id {} does not fit in u32", record.id),
        ),
    }
    let parameters = read_want_parameters(&want_obj);
    let window_id = parameters.get(calls::PROP_GPUI_WINDOW_ID).cloned();
    *record
        .window_id
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = window_id.clone();
    app::note_want_parameters(record.id, parameters.clone());
    match context_obj.get_on_js_thread(calls::PROP_FILES_DIR) {
        Ok(JsValue::String(files_dir)) => app_env::set_root_dir(&files_dir),
        Ok(other) => log::warn(
            log::Component::Glue,
            &format!("context.filesDir is {other:?}; the root directory stays unset"),
        ),
        Err(error) => log::warn(
            log::Component::Glue,
            &format!("context.filesDir unreadable: {error}"),
        ),
    }
    note_want(&want_obj, &parameters);
    if entry {
        system_events::start(&handle);
        fs::activate_stored_grants();
    }
    log::info(
        log::Component::Glue,
        &format!(
            "ability created (id={}, entry={entry}, window={window_id:?})",
            record.id
        ),
    );
}

/// ability 销毁。
#[napi(js_name = "handleAbilityOnDestroy")]
pub fn handle_ability_on_destroy(env: Env, ability: Object) {
    let Some(handle) = handle_of(&env) else {
        return;
    };
    let Some(ability_obj) = wrap(&handle, &ability) else {
        return;
    };
    let Some(record) = abilities::by_object(&ability_obj) else {
        log::warn(log::Component::Glue, "handleAbilityOnDestroy: unknown ability");
        return;
    };
    for window in windows::for_ability(record.id) {
        release_window(&window);
    }
    record
        .stage
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    app::forget_want_parameters(record.id);
    abilities::remove(record.id);
    if record.entry {
        window_events::post_lifecycle(LifecyclePhase::Destroy);
    }
    log::info(
        log::Component::Glue,
        &format!("ability destroyed (id={})", record.id),
    );
}

/// 运行中又收到一个 want。
#[napi(js_name = "handleAbilityOnNewWant")]
pub fn handle_ability_on_new_want(env: Env, ability: Object, want: Object) {
    let Some(handle) = handle_of(&env) else {
        return;
    };
    let Some(ability_obj) = wrap(&handle, &ability) else {
        return;
    };
    let Some(want_obj) = wrap(&handle, &want) else {
        return;
    };
    let Some(record) = abilities::by_object(&ability_obj) else {
        return;
    };
    let parameters = read_want_parameters(&want_obj);
    app::note_want_parameters(record.id, parameters.clone());
    note_want(&want_obj, &parameters);
    if record.entry {
        window_events::post_lifecycle(LifecyclePhase::Reopen);
    }
    log::info(
        log::Component::Glue,
        &format!("new want for ability {}", record.id),
    );
}

/// windowStage 创建：取主窗、登记事件、装页面。
#[napi(js_name = "handleAbilityOnWindowStageCreate")]
pub fn handle_ability_on_window_stage_create(env: Env, ability: Object, window_stage: Object) {
    let Some(handle) = handle_of(&env) else {
        return;
    };
    let Some(ability_obj) = wrap(&handle, &ability) else {
        return;
    };
    let Some(stage_obj) = wrap(&handle, &window_stage) else {
        return;
    };
    let Some(record) = abilities::by_object(&ability_obj) else {
        log::warn(
            log::Component::Glue,
            "handleAbilityOnWindowStageCreate: unknown ability",
        );
        return;
    };
    *record
        .stage
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(stage_obj.clone());
    let window_id = {
        let mut slot = record
            .window_id
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match slot.clone() {
            Some(id) => id,
            None => {
                if record.entry {
                    let id = windows::next_id();
                    *slot = Some(id.clone());
                    id
                } else {
                    log::info(
                        log::Component::Glue,
                        "an extra ability instance has no window of its own; ending it",
                    );
                    record.context.call_void(calls::TERMINATE_SELF, Vec::new());
                    return;
                }
            }
        }
    };
    let window_obj = match stage_obj.call_on_js_thread(calls::GET_MAIN_WINDOW_SYNC, &[]) {
        Ok(JsValue::Object(object)) => object,
        Ok(other) => {
            log::error(
                log::Component::Glue,
                &format!("getMainWindowSync returned {other:?}"),
            );
            return;
        }
        Err(error) => {
            log::error(
                log::Component::Glue,
                &format!("getMainWindowSync failed: {error}"),
            );
            return;
        }
    };
    let number = match window_ops::js_window_properties(&window_obj) {
        Ok(number) => number,
        Err(error) => {
            log::error(
                log::Component::Glue,
                &format!("window properties unreadable: {error}"),
            );
            return;
        }
    };
    let window = windows::register(WindowRecord::new(
        window_id.clone(),
        record.id,
        window_obj.clone(),
        number,
        false,
    ));
    if let Err(error) = window_events::watch_window(&window) {
        log::warn(
            log::Component::Glue,
            &format!("window events not registered: {error}"),
        );
    }
    match window_events::watch_stage(&stage_obj, &window) {
        Ok(listener) => window
            .listeners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(listener),
        Err(error) => log::warn(
            log::Component::Glue,
            &format!("stage events not registered: {error}"),
        ),
    }
    let storage = match runtime::new_local_storage(&handle) {
        Ok(storage) => storage,
        Err(error) => {
            log::error(
                log::Component::Glue,
                &format!("LocalStorage failed: {error}"),
            );
            return;
        }
    };
    if let Err(error) = storage.call_on_js_thread(
        calls::SET_OR_CREATE,
        &[
            JsValue::String(calls::PROP_GPUI_WINDOW_ID.to_string()),
            JsValue::String(window_id.clone()),
        ],
    ) {
        log::error(
            log::Component::Glue,
            &format!("LocalStorage write failed: {error}"),
        );
    }
    stage_obj.call_void(
        calls::LOAD_CONTENT,
        vec![
            JsValue::String("pages/WindowPage".to_string()),
            JsValue::Object(storage),
        ],
    );
    log::info(
        log::Component::Glue,
        &format!(
            "window stage created for ability {} (window {window_id}, number {number})",
            record.id
        ),
    );
}

/// windowStage 销毁：释放这个实例的窗口。
#[napi(js_name = "handleAbilityOnWindowStageDestroy")]
pub fn handle_ability_on_window_stage_destroy(env: Env, ability: Object) {
    let Some(handle) = handle_of(&env) else {
        return;
    };
    let Some(ability_obj) = wrap(&handle, &ability) else {
        return;
    };
    let Some(record) = abilities::by_object(&ability_obj) else {
        return;
    };
    for window in windows::for_ability(record.id) {
        release_window(&window);
    }
    record
        .stage
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    log::info(
        log::Component::Glue,
        &format!("window stage destroyed for ability {}", record.id),
    );
}

fn release_window(window: &Arc<WindowRecord>) {
    windows::release(window);
    release_surface(&window.id);
}

/// 按窗口 id 释放 surface：窗口记录已经从窗口表摘掉时也照常释放。
fn release_surface(window_id: &str) {
    match CString::new(window_id) {
        Ok(name) => surface::release(&name),
        Err(_) => log::error(
            log::Component::Glue,
            &format!(
                "window id {} holds a NUL; its surface stays registered",
                window_id
            ),
        ),
    }
}

/// 进入前台。
#[napi(js_name = "handleAbilityOnForeground")]
pub fn handle_ability_on_foreground(env: Env, ability: Object) {
    let Some(handle) = handle_of(&env) else {
        return;
    };
    let Some(ability_obj) = wrap(&handle, &ability) else {
        return;
    };
    if abilities::by_object(&ability_obj).is_some_and(|record| record.entry) {
        window_events::post_lifecycle(LifecyclePhase::Foreground);
    }
}

/// 进入后台。
#[napi(js_name = "handleAbilityOnBackground")]
pub fn handle_ability_on_background(env: Env, ability: Object) {
    let Some(handle) = handle_of(&env) else {
        return;
    };
    let Some(ability_obj) = wrap(&handle, &ability) else {
        return;
    };
    if let Some(record) = abilities::by_object(&ability_obj).filter(|record| record.entry) {
        log::info(
            log::Component::Glue,
            &format!("ability {} went to the background", record.id),
        );
        window_events::post_lifecycle(LifecyclePhase::Background);
    }
}

/// 内存告急。
#[napi(js_name = "handleMemoryLevel")]
pub fn handle_memory_level(_env: Env, level: u32) {
    log::info(log::Component::Glue, &format!("memory level {level}"));
    post_event(HostEvent::MemoryWarning);
}

/// 页面把 NodeContent 交来了：建 XComponent 节点并挂上。
#[napi(js_name = "attachWindowPage")]
pub fn attach_window_page(env: Env, window_id: String, node_content: Object) {
    let Some(window) = windows::get(&window_id) else {
        log::warn(
            log::Component::Glue,
            &format!("attachWindowPage: no window {window_id}"),
        );
        return;
    };
    if window.is_closed() {
        log::warn(
            log::Component::Glue,
            &format!("attachWindowPage: window {window_id} is already closed"),
        );
        return;
    }
    let Some(density) = default_density() else {
        return;
    };
    let Ok(name) = CString::new(window_id.as_str()) else {
        log::error(log::Component::Glue, "attachWindowPage: window id holds a NUL");
        return;
    };
    match surface::create(env.raw(), node_content.raw().cast(), &name, density) {
        Ok(()) => {
            window.mark_page_attached();
            log::info(
                log::Component::Glue,
                &format!("window page attached (window {window_id}, density {density})"),
            );
        }
        Err(error) => log::error(
            log::Component::Glue,
            &format!("attachWindowPage: no surface for window {window_id}: {error}"),
        ),
    }
}

/// 页面离开了：释放这个窗口的 surface。
#[napi(js_name = "detachWindowPage")]
pub fn detach_window_page(_env: Env, window_id: String) {
    match windows::get(&window_id) {
        Some(window) => release_window(&window),
        // 窗口记录可能已经被 WINDOW_DESTROYED 摘掉；surface 按窗口 id 释放。
        None => release_surface(&window_id),
    }
    log::info(
        log::Component::Glue,
        &format!("window page detached (window {window_id})"),
    );
}

/// 显示密度（px/vp）。取不到时给 None：没有密度就没有正确的逻辑像素比例，调用方不建 surface。
fn default_density() -> Option<f32> {
    let mut density = 0.0f32;
    // SAFETY: density 是本地的一块。
    let code = unsafe { OH_NativeDisplayManager_GetDefaultDisplayDensityPixels(&mut density) };
    if code == 0 && density > 0.0 {
        return Some(density);
    }
    log::error(
        log::Component::Glue,
        &format!(
            "display density unavailable: code={code} density={density}; the surface is not created"
        ),
    );
    None
}
