//! 系统选择器：文件、目录与另存为。

use futures::future::BoxFuture;

use crate::ohos::abilities;
use crate::ohos::app;
use crate::ohos::fs;
use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::module;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::value::JsValue;
use crate::ohos::types::{PlatformError, PickedItem};
use crate::ohos::window_ops;
use crate::ohos::windows::WindowRecord;

/// 一次选择最多给多少个文件。
const MAX_SELECT_NUMBER: i32 = 500;

fn picker_class(env: &std::sync::Arc<crate::ohos::js::thread::EnvHandle>) -> Result<JsObject, JsError> {
    let module = module::load(env, "@ohos.file.picker")?;
    match module.get_on_js_thread(calls::PROP_DOCUMENT_VIEW_PICKER)? {
        JsValue::Object(object) => Ok(object),
        other => Err(JsError::new(format!("DocumentViewPicker is {other:?}"))),
    }
}

/// 选择器挂的 context：它必须和窗口属于同一个 ability。
fn context_of(window: &WindowRecord) -> Option<JsObject> {
    abilities::by_id(window.ability_id).map(|record| record.context.clone())
}

/// 在窗口里选文件、目录或两者。
pub fn pick_paths(
    window: &std::sync::Arc<WindowRecord>,
    files: bool,
    directories: bool,
    multiple: bool,
) -> BoxFuture<'static, Result<Vec<PickedItem>, PlatformError>> {
    let window = window.clone();
    Box::pin(async move {
        let Some(context) = context_of(&window) else {
            return Err(PlatformError::Failed {
                code: 0,
                message: format!("pick_paths: no ability for window {}", window.id),
            });
        };
        let mode: i32 = if files && directories {
            2
        } else if directories {
            1
        } else if files {
            0
        } else {
            return Err(PlatformError::Failed {
                code: 0,
                message: "pick_paths asked for neither files nor directories".to_string(),
            });
        };
        let env = context.env().clone();
        let inside = env.clone();
        let picker = env
            .run_and_wait("build picker", {
                let context = context.clone();
                let window = window.clone();
                move || -> Result<JsObject, JsError> {
                    let class = picker_class(&inside)?;
                    let picker = class.new_instance(&[
                        JsValue::Object(context),
                        JsValue::Object(window.window.clone()),
                    ])?;
                    Ok(picker)
                }
            })
            .map_err(|error| error.into_platform("DocumentViewPicker"))?;
        let inside_options = env.clone();
        let options = env
            .run_and_wait("build picker options", move || -> Result<JsObject, JsError> {
                    let options = JsObject::new_object(&inside_options)?;
                    options.set_on_js_thread(calls::PROP_SELECT_MODE, &JsValue::Int(mode))?;
                    options.set_on_js_thread(
                        calls::PROP_MAX_SELECT_NUMBER,
                        &JsValue::Int(if multiple { MAX_SELECT_NUMBER } else { 1 }),
                    )?;
                    Ok(options)
            })
            .map_err(|error| error.into_platform("DocumentSelectOptions"))?;
        let uris = picker
            .call_async::<Vec<String>>(calls::SELECT, vec![JsValue::Object(options)])
            .await
            .map_err(|error| error.into_platform("picker select"))?;
        let mut items = Vec::with_capacity(uris.len());
        for uri in uris {
            let path = app::path_from_uri(&uri)?;
            let is_dir = if mode == 1 {
                true
            } else if mode == 2 {
                match std::fs::metadata(&path) {
                    Ok(metadata) => metadata.is_dir(),
                    Err(error) => {
                        return Err(fs::io_error("looking at", &path, &error));
                    }
                }
            } else {
                false
            };
            fs::remember_root(&uri, &path, is_dir, is_dir);
            if is_dir {
                items.push(PickedItem::Dir { path });
            } else {
                let name = path
                    .rsplit('/')
                    .find(|part| !part.is_empty())
                    .unwrap_or(path.as_str())
                    .to_string();
                items.push(PickedItem::File { path, name });
            }
        }
        Ok(items)
    })
}

/// 以授权模式让用户选一个目录：选中的目录持久化授权并写进授权表，返回它的路径；取消返回 None。
pub fn pick_grant_directory(
    start_dir: Option<&str>,
) -> BoxFuture<'static, Result<Option<String>, PlatformError>> {
    let start_dir = start_dir.map(|dir| dir.to_string());
    Box::pin(async move {
        let Some(window) = window_ops::focused_window() else {
            return Err(PlatformError::Failed {
                code: 0,
                message: "pick_grant_directory: no window".to_string(),
            });
        };
        let Some(context) = context_of(&window) else {
            return Err(PlatformError::Failed {
                code: 0,
                message: format!("pick_grant_directory: no ability for window {}", window.id),
            });
        };
        let env = context.env().clone();
        let inside = env.clone();
        let picker = env
            .run_and_wait("build picker", {
                let context = context.clone();
                let window = window.clone();
                move || -> Result<JsObject, JsError> {
                    let class = picker_class(&inside)?;
                    class.new_instance(&[
                        JsValue::Object(context),
                        JsValue::Object(window.window.clone()),
                    ])
                }
            })
            .map_err(|error| error.into_platform("DocumentViewPicker"))?;
        let start_uri = match &start_dir {
            Some(dir) => Some(app::file_uri(&format!("{}/", dir.trim_end_matches('/')))?),
            None => None,
        };
        let inside_options = env.clone();
        let options = env
            .run_and_wait("build picker options", move || -> Result<JsObject, JsError> {
                let options = JsObject::new_object(&inside_options)?;
                options.set_on_js_thread(calls::PROP_SELECT_MODE, &JsValue::Int(1))?;
                options.set_on_js_thread(calls::PROP_MAX_SELECT_NUMBER, &JsValue::Int(1))?;
                options.set_on_js_thread(calls::PROP_AUTH_MODE, &JsValue::Bool(true))?;
                if let Some(uri) = &start_uri {
                    options.set_on_js_thread(
                        calls::PROP_DEFAULT_FILE_PATH_URI,
                        &JsValue::String(uri.clone()),
                    )?;
                }
                Ok(options)
            })
            .map_err(|error| error.into_platform("DocumentSelectOptions"))?;
        let uris = picker
            .call_async::<Vec<String>>(calls::SELECT, vec![JsValue::Object(options)])
            .await
            .map_err(|error| error.into_platform("picker select"))?;
        let Some(uri) = uris.into_iter().next() else {
            return Ok(None);
        };
        let path = app::path_from_uri(&uri)?;
        fs::remember_root(&uri, &path, true, false);
        Ok(Some(path))
    })
}

/// 在窗口里问一个要新建的路径。
pub fn pick_new_path(
    window: &std::sync::Arc<WindowRecord>,
    suggested_name: &str,
) -> BoxFuture<'static, Result<Option<String>, PlatformError>> {
    let window = window.clone();
    let suggested_name = suggested_name.to_string();
    Box::pin(async move {
        let Some(context) = context_of(&window) else {
            return Err(PlatformError::Failed {
                code: 0,
                message: format!("pick_new_path: no ability for window {}", window.id),
            });
        };
        let env = context.env().clone();
        let inside = env.clone();
        let (picker, options) = env
            .run_and_wait("build save dialog", {
                let context = context.clone();
                let window = window.clone();
                let suggested_name = suggested_name.clone();
                move || -> Result<(JsObject, JsObject), JsError> {
                    let class = picker_class(&inside)?;
                    let picker = class.new_instance(&[
                        JsValue::Object(context),
                        JsValue::Object(window.window.clone()),
                    ])?;
                    let options = JsObject::new_object(&inside)?;
                    if !suggested_name.is_empty() {
                        options.set_on_js_thread(
                            calls::PROP_NEW_FILE_NAMES,
                            &JsValue::Array(vec![JsValue::String(suggested_name)]),
                        )?;
                    }
                    Ok((picker, options))
                }
            })
            .map_err(|error| error.into_platform("DocumentSaveOptions"))?;
        let uris = picker
            .call_async::<Vec<String>>(calls::SAVE, vec![JsValue::Object(options)])
            .await
            .map_err(|error| error.into_platform("picker save"))?;
        let Some(uri) = uris.into_iter().next() else {
            return Ok(None);
        };
        let path = app::path_from_uri(&uri)?;
        fs::remember_root(&uri, &path, false, false);
        Ok(Some(path))
    })
}
