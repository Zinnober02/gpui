//! 系统预览：@kit.PreviewKit 的 filePreview。

use std::sync::atomic::{AtomicU8, Ordering};

use futures::future::BoxFuture;

use crate::ohos::abilities;
use crate::ohos::app;
use crate::ohos::js::calls;
use crate::ohos::js::kits;
use crate::ohos::js::module;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::value::JsValue;
use crate::ohos::types::PlatformError;
use crate::ohos::window_ops;
use crate::ohos::windows::WindowRecord;

/// 预览能力是否可用：0 未查，1 可用，2 不可用。
static AVAILABLE: AtomicU8 = AtomicU8::new(0);

/// 预览模块是否在工厂表里。
pub fn available() -> bool {
    let cached = AVAILABLE.load(Ordering::Acquire);
    if cached != 0 {
        return cached == 1;
    }
    let Some(context) = app::current_context() else {
        crate::ohos::vk::log("[gpui_ohos] preview availability: no ability context");
        return false;
    };
    let env = context.env().clone();
    let inside = env.clone();
    let found = env.run_and_wait("probe preview", move || {
        match module::load(&inside, kits::KIT_PREVIEW) {
            Ok(_) => true,
            Err(error) => {
                crate::ohos::vk::log(&format!("[gpui_ohos] preview unavailable: {error}"));
                false
            }
        }
    });
    AVAILABLE.store(if found { 1 } else { 2 }, Ordering::Release);
    found
}

/// 用系统预览打开一个文件。
pub fn preview_file(
    window: &std::sync::Arc<WindowRecord>,
    path: &std::path::Path,
) -> BoxFuture<'static, Result<(), PlatformError>> {
    let window = window.clone();
    let path_text = path.to_string_lossy().into_owned();
    Box::pin(async move {
        let Some(ability) = abilities::by_id(window.ability_id) else {
            return Err(PlatformError::Failed {
                code: 0,
                message: "preview_file: no ability for this window".to_string(),
            });
        };
        let context = ability.context.clone();
        let uri = app::file_uri(&path_text)?;
        let rect = window_ops::content_rect(&window)?;
        let env = window.window.env().clone();
        let inside = env.clone();
        let (preview, info, display) = env
            .run_and_wait("build preview", move || -> Result<(JsObject, JsObject, JsObject), crate::ohos::js::error::JsError> {
                let preview = module::load(&inside, kits::KIT_PREVIEW)?;
                let title = path_text
                    .rsplit('/')
                    .find(|part| !part.is_empty())
                    .unwrap_or(path_text.as_str())
                    .to_string();
                let info = JsObject::new_object(&inside)?;
                info.set_on_js_thread(calls::PROP_TITLE, &JsValue::String(title))?;
                info.set_on_js_thread(calls::PROP_URI, &JsValue::String(uri.clone()))?;
                // 空的 mimeType 让 Preview Kit 按文件后缀判断类型。
                info.set_on_js_thread(calls::PROP_MIME_TYPE, &JsValue::String(String::new()))?;
                let display = JsObject::new_object(&inside)?;
                display.set_on_js_thread(calls::PROP_X, &JsValue::Int(rect.left))?;
                display.set_on_js_thread(calls::PROP_Y, &JsValue::Int(rect.top))?;
                display.set_on_js_thread(calls::PROP_WIDTH, &JsValue::Int(rect.width as i32))?;
                display.set_on_js_thread(calls::PROP_HEIGHT, &JsValue::Int(rect.height as i32))?;
                Ok((preview, info, display))
            })
            .map_err(|error| error.into_platform("preview"))?;
        preview
            .call_async::<()>(
                calls::OPEN_PREVIEW,
                vec![
                    JsValue::Object(context),
                    JsValue::Object(info),
                    JsValue::Object(display),
                ],
            )
            .await
            .map_err(|error| error.into_platform("openPreview"))
    })
}
