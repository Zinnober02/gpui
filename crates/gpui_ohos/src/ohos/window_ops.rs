//! 窗口方法：一个方法一个函数，有 C API 的走 C API，其余在 JS 线程直调。

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use super::window::WindowBackground;
use crate::Rgba;
use crate::ohos::js::batch::JsCallBatch;
use crate::ohos::js::calls;
use crate::ohos::js::module;
use crate::ohos::js::value::JsValue;
use crate::ohos::ndk::{input, window as window_ndk};
use crate::ohos::types::{
    BackgroundKind, CursorStyle, DecorMode, PlatformError, WindowProperties, WindowRect, WindowStatus,
};
use crate::ohos::windows::WindowRecord;

/// 透明那一档的背景色。
const CLEAR_COLOR: &str = "#00000000";

/// 应用主题给出的不透明档背景色；主题还没到时为 None，窗口保持系统默认色。
static THEME_BACKGROUND: Mutex<Option<Rgba>> = Mutex::new(None);

/// 透明背景的实测结论：0 未探，1 可用，2 不可用。
static TRANSPARENCY: AtomicU8 = AtomicU8::new(0);

fn check(code: i32, what: &str) -> Result<(), PlatformError> {
    if code == window_ndk::WINDOW_MANAGER_OK {
        Ok(())
    } else {
        let error = PlatformError::from_platform_code(what, code, "");
        crate::ohos::vk::log(&format!("[gpui_ohos] {what} failed: {error}"));
        Err(error)
    }
}

/// 窗口的 C API 编号。
fn number(window: &Arc<WindowRecord>) -> Result<i32, PlatformError> {
    window.window_number()
}

/// 读窗口属性：编号、窗口矩形、可绘制区与显示器号。
pub fn properties(window: &Arc<WindowRecord>) -> Result<WindowProperties, PlatformError> {
    let id = number(window)?;
    let mut raw = window_ndk::WindowManagerWindowProperties::default();
    // SAFETY: raw 是本地的一块，id 来自窗口表。
    let code = unsafe { window_ndk::OH_WindowManager_GetWindowProperties(id, &mut raw) };
    if code != window_ndk::WINDOW_MANAGER_OK {
        let error = PlatformError::from_platform_code("getWindowProperties", code, "");
        crate::ohos::vk::log(&format!("[gpui_ohos] getWindowProperties failed: {error}"));
        return Err(error);
    }
    let rect = WindowRect {
        left: raw.window_rect.pos_x,
        top: raw.window_rect.pos_y,
        width: raw.window_rect.width,
        height: raw.window_rect.height,
    };
    let drawable_rect = WindowRect {
        left: raw.drawable_rect.pos_x,
        top: raw.drawable_rect.pos_y,
        width: raw.drawable_rect.width,
        height: raw.drawable_rect.height,
    };
    Ok(WindowProperties {
        id: raw.id as i32,
        rect,
        drawable_rect,
        display_id: raw.display_id,
        is_layout_full_screen: raw.is_layout_full_screen,
    })
}

/// 窗口内容区（可绘制区）在屏幕上的位置与尺寸，设备像素：位置是窗口矩形加可绘制区的
/// 偏移。
pub fn content_rect(window: &Arc<WindowRecord>) -> Result<WindowRect, PlatformError> {
    let props = properties(window)?;
    if props.drawable_rect.width == 0 || props.drawable_rect.height == 0 {
        return Err(PlatformError::BadPayload {
            field: "drawableRect".to_string(),
            reason: format!(
                "the drawable rect is {}x{}",
                props.drawable_rect.width, props.drawable_rect.height
            ),
        });
    }
    Ok(WindowRect {
        left: props.rect.left + props.drawable_rect.left,
        top: props.rect.top + props.drawable_rect.top,
        width: props.drawable_rect.width,
        height: props.drawable_rect.height,
    })
}

/// 选择器挂在哪个窗口上：有焦点的窗口优先，没有时取入口实例的主窗。
pub fn focused_window() -> Option<Arc<WindowRecord>> {
    for window in crate::ohos::windows::all() {
        if window.is_closed() || window.is_sub_window {
            continue;
        }
        match is_focused(&window) {
            Ok(true) => return Some(window),
            Ok(false) => {}
            Err(error) => crate::ohos::vk::log(&format!(
                "[gpui_ohos] focus query for {} failed: {error}",
                window.id
            )),
        }
    }
    let ability = crate::ohos::abilities::entry().or_else(crate::ohos::abilities::first)?;
    let id = ability
        .window_id
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()?;
    let window = crate::ohos::windows::get(&id)?;
    if window.is_closed() || window.is_sub_window {
        return None;
    }
    Some(window)
}

/// 设窗口标题：页面就绪之前记下来，就绪之后由 `dress` 补上。
pub fn set_title(window: &Arc<WindowRecord>, title: &str) {
    if !window.page_attached() {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] window {} has no content yet; the title waits for the page",
            window.id
        ));
        window.request_title(title.to_string());
        return;
    }
    window
        .window
        .call_void(calls::SET_WINDOW_TITLE, vec![JsValue::String(title.to_string())]);
}

/// 装饰栏是否由系统绘制：页面就绪之前记下来，就绪之后由 `dress` 补上。
pub fn set_decor(window: &Arc<WindowRecord>, mode: DecorMode) {
    if !window.page_attached() {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] window {} has no content yet; the decor waits for the page",
            window.id
        ));
        window.request_decor(mode);
        return;
    }
    window.window.call_void(
        calls::SET_WINDOW_DECOR_VISIBLE,
        vec![JsValue::Bool(mode == DecorMode::Server)],
    );
}

/// 最小化。
pub fn minimize(window: &Arc<WindowRecord>) {
    window.window.call_void(calls::MINIMIZE, Vec::new());
}

/// 窗口内容区尺寸，vp。新的尺寸由 surface 报回之后才进 bounds。
pub fn resize(window: &Arc<WindowRecord>, width: f32, height: f32) {
    window.window.call_void(
        calls::RESIZE,
        vec![
            JsValue::Double(f64::from(width)),
            JsValue::Double(f64::from(height)),
        ],
    );
}

/// 最大化与还原的开关。
pub fn zoom(window: &Arc<WindowRecord>) {
    let current = status(window).unwrap_or(WindowStatus::Undefined);
    if matches!(current, WindowStatus::Maximize | WindowStatus::FullScreen) {
        window.window.call_void(calls::RECOVER, Vec::new());
    } else {
        window.window.call_void(calls::MAXIMIZE, Vec::new());
    }
}

/// 全屏切换：布局全屏与最大化合成一批。
pub fn set_fullscreen(window: &Arc<WindowRecord>, enabled: bool) {
    let batch = JsCallBatch::new(window.window.env().clone());
    let target = window.clone();
    batch.submit(move || {
        target.window.call_void(
            calls::SET_WINDOW_LAYOUT_FULL_SCREEN,
            vec![JsValue::Bool(enabled)],
        );
    });
    let target = window.clone();
    batch.submit(move || {
        if enabled {
            target.window.call_void(calls::MAXIMIZE, Vec::new());
        } else {
            target.window.call_void(calls::RECOVER, Vec::new());
        }
    });
}

/// 开始拖动窗口。
pub fn start_move(window: &Arc<WindowRecord>) {
    window.window.call_void(calls::START_MOVING, Vec::new());
}

/// 屏幕常亮。
pub fn set_keep_screen_on(window: &Arc<WindowRecord>, on: bool) -> Result<(), PlatformError> {
    let id = number(window)?;
    // SAFETY: id 来自窗口表。
    let code = unsafe { window_ndk::OH_WindowManager_SetWindowKeepScreenOn(id, on) };
    check(code, "setWindowKeepScreenOn")
}

/// 焦点能力。
pub fn set_focusable(window: &Arc<WindowRecord>, focusable: bool) -> Result<(), PlatformError> {
    let id = number(window)?;
    // SAFETY: id 来自窗口表。
    let code = unsafe { window_ndk::OH_WindowManager_SetWindowFocusable(id, focusable) };
    check(code, "setWindowFocusable")
}

/// 把窗口抬到最上层。
pub fn show_window(window: &Arc<WindowRecord>) -> Result<(), PlatformError> {
    let id = number(window)?;
    // SAFETY: id 来自窗口表。
    let code = unsafe { window_ndk::OH_WindowManager_ShowWindow(id) };
    check(code, "showWindow")
}

/// 当前的不透明档背景色；主题还没到时为 None。
pub(crate) fn theme_background() -> Option<Rgba> {
    *THEME_BACKGROUND
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 窗口接口的颜色写法：`#AARRGGBB`。
fn window_color(color: Rgba) -> String {
    let [alpha, red, green, blue] =
        [color.a, color.r, color.g, color.b].map(|channel| (channel * 255.0).round() as u8);
    format!("#{alpha:02X}{red:02X}{green:02X}{blue:02X}")
}

/// 设不透明档的背景色：应用主题确定之后调用，对已经就绪的窗口立即应用。
pub fn set_theme_background(color: Rgba) {
    let previous = THEME_BACKGROUND
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .replace(color);
    if previous == Some(color) {
        return;
    }
    crate::ohos::vk::log(&format!(
        "[gpui_ohos] window background colour {}",
        window_color(color)
    ));
    for window in crate::ohos::windows::all() {
        if window.is_closed() || !window.page_attached() {
            continue;
        }
        let requested = WindowBackground {
            kind: window.background(),
            color: Some(color),
        };
        let effective = apply_kind(&window, available_kind(&window, requested));
        let id = window.id.clone();
        crate::ohos::post(move |platform| platform.set_window_background(&id, effective));
    }
}

/// 背景色（C API）与容器色（JS）一起设：两个都试，一个失败不影响另一个。
///
/// 不透明档用应用主题的背景色；主题还没到时两个都不设置，窗口保持系统默认色。
fn apply_background(window: &Arc<WindowRecord>, background: WindowBackground) -> bool {
    let color = match background.kind {
        BackgroundKind::Transparent => CLEAR_COLOR.to_string(),
        BackgroundKind::Opaque | BackgroundKind::Blurred => match background.color {
            Some(color) => window_color(color),
            None => return true,
        },
    };
    let mut applied = true;
    match number(window) {
        Ok(id) => match std::ffi::CString::new(color.as_str()) {
            Ok(c_color) => {
                // SAFETY: c_color 活到调用结束。
                let code =
                    unsafe { window_ndk::OH_WindowManager_SetWindowBackgroundColor(id, c_color.as_ptr()) };
                if code != window_ndk::WINDOW_MANAGER_OK {
                    crate::ohos::vk::log(&format!(
                        "[gpui_ohos] setWindowBackgroundColor failed: code={code}"
                    ));
                    applied = false;
                }
            }
            Err(error) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] background colour {color} is not usable: {error}"
                ));
                applied = false;
            }
        },
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] background: {error}"));
            applied = false;
        }
    }
    match window.window.call(
        calls::SET_WINDOW_CONTAINER_COLOR,
        &[JsValue::String(color.clone()), JsValue::String(color)],
    ) {
        Ok(_) => {}
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] setWindowContainerColor failed: {error}"));
            applied = false;
        }
    }
    applied
}

/// 探一次透明能不能真的生效，探完立刻设回不透明。
pub fn probe_transparency(window: &Arc<WindowRecord>) {
    if TRANSPARENCY.load(Ordering::Acquire) != 0 {
        return;
    }
    let applied = apply_background(
        window,
        WindowBackground {
            kind: BackgroundKind::Transparent,
            color: None,
        },
    );
    let opaque = WindowBackground {
        kind: BackgroundKind::Opaque,
        color: theme_background(),
    };
    if !apply_background(window, opaque) {
        crate::ohos::vk::log(
            "[gpui_ohos] the opaque background could not be put back after the transparency probe",
        );
    }
    TRANSPARENCY.store(if applied { 1 } else { 2 }, Ordering::Release);
    crate::ohos::vk::log(&format!(
        "[gpui_ohos] transparency {} on this machine",
        if applied { "works" } else { "is unavailable" }
    ));
}

/// 透明背景是否实测可用。
pub fn transparency_supported() -> bool {
    TRANSPARENCY.load(Ordering::Acquire) == 1
}

/// 透明背景的实测是否已经跑过。
fn transparency_probed() -> bool {
    TRANSPARENCY.load(Ordering::Acquire) != 0
}

/// 请求档位里能记下的那一档：这个平台没有模糊，按不透明记。
fn requested_kind(wanted: WindowBackground) -> WindowBackground {
    match wanted.kind {
        BackgroundKind::Blurred => {
            crate::ohos::vk::log(
                "[gpui_ohos] blurred background is not available on this platform; the window stays opaque",
            );
            WindowBackground {
                kind: BackgroundKind::Opaque,
                color: wanted.color,
            }
        }
        BackgroundKind::Opaque | BackgroundKind::Transparent => wanted,
    }
}

/// 按透明实测结论决定能应用的那一档。
fn available_kind(window: &Arc<WindowRecord>, requested: WindowBackground) -> WindowBackground {
    match requested.kind {
        BackgroundKind::Transparent if !transparency_supported() => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] transparent background is not available; window {} stays opaque",
                window.id
            ));
            WindowBackground {
                kind: BackgroundKind::Opaque,
                color: requested.color,
            }
        }
        BackgroundKind::Opaque | BackgroundKind::Transparent | BackgroundKind::Blurred => {
            requested
        }
    }
}

/// 应用一档背景，交回实际生效的那一档：容器色没设上时窗口仍是不透明，清屏色跟着它。
fn apply_kind(window: &Arc<WindowRecord>, background: WindowBackground) -> WindowBackground {
    if apply_background(window, background) {
        background
    } else {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] the background for {} did not take effect",
            window.id
        ));
        WindowBackground {
            kind: BackgroundKind::Opaque,
            color: background.color,
        }
    }
}

/// 设窗口背景：记下请求档位，页面就绪且透明实测跑过之后立即应用，交回实际生效的那一档。
pub fn set_background(window: &Arc<WindowRecord>, wanted: WindowBackground) -> WindowBackground {
    let requested = requested_kind(wanted);
    window.request_background(requested.kind);
    if !window.page_attached() {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] window {} has no content yet; the background waits for the page",
            window.id
        ));
        return WindowBackground {
            kind: BackgroundKind::Opaque,
            color: requested.color,
        };
    }
    if requested.kind == BackgroundKind::Transparent && !transparency_probed() {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] window {} waits for the transparency probe; the background stays opaque",
            window.id
        ));
        return WindowBackground {
            kind: BackgroundKind::Opaque,
            color: requested.color,
        };
    }
    apply_kind(window, available_kind(window, requested))
}

/// `WindowStatusType` 的编号：0 未定义、1 全屏、2 最大化、3 最小化、4 悬浮、5 分屏。
const WINDOW_STATUS_UNDEFINED: i32 = 0;
const WINDOW_STATUS_FULL_SCREEN: i32 = 1;
const WINDOW_STATUS_MAXIMIZE: i32 = 2;
const WINDOW_STATUS_MINIMIZE: i32 = 3;
const WINDOW_STATUS_FLOATING: i32 = 4;
const WINDOW_STATUS_SPLIT_SCREEN: i32 = 5;

/// 窗口状态。
pub fn status(window: &Arc<WindowRecord>) -> Result<WindowStatus, PlatformError> {
    if let Ok(props) = properties(window) {
        if props.is_layout_full_screen {
            return Ok(WindowStatus::FullScreen);
        }
    }
    let value = window
        .window
        .call(calls::GET_WINDOW_STATUS, &[])
        .map_err(|error| error.into_platform("getWindowStatus"))?;
    let number = match value {
        JsValue::Double(number) => number as i32,
        JsValue::Int(number) => number,
        JsValue::UInt(number) => number as i32,
        other => {
            return Err(PlatformError::BadPayload {
                field: "status".to_string(),
                reason: format!("getWindowStatus returned {other:?}"),
            });
        }
    };
    Ok(match number {
        WINDOW_STATUS_UNDEFINED => WindowStatus::Undefined,
        WINDOW_STATUS_FULL_SCREEN => WindowStatus::FullScreen,
        WINDOW_STATUS_MAXIMIZE => WindowStatus::Maximize,
        WINDOW_STATUS_MINIMIZE => WindowStatus::Minimize,
        WINDOW_STATUS_FLOATING => WindowStatus::Floating,
        WINDOW_STATUS_SPLIT_SCREEN => WindowStatus::SplitScreen,
        other => {
            return Err(PlatformError::BadPayload {
                field: "status".to_string(),
                reason: format!("getWindowStatus returned {other}"),
            });
        }
    })
}

/// 窗口是不是焦点窗口。
pub fn is_focused(window: &Arc<WindowRecord>) -> Result<bool, PlatformError> {
    match window
        .window
        .call(calls::IS_FOCUSED, &[])
        .map_err(|error| error.into_platform("isFocused"))?
    {
        JsValue::Bool(flag) => Ok(flag),
        other => Err(PlatformError::BadPayload {
            field: "isFocused".to_string(),
            reason: format!("isFocused returned {other:?}"),
        }),
    }
}

/// 销毁一个子窗。
pub fn destroy(window: &Arc<WindowRecord>) {
    window.window.call_void(calls::DESTROY_WINDOW, Vec::new());
}

/// 关掉一个窗口：主窗结束它的 ability 实例，子窗直接销毁。
pub fn close(window: &Arc<WindowRecord>) {
    if window.is_sub_window {
        destroy(window);
    } else {
        crate::ohos::app::terminate_self(window);
    }
}

/// 指针样式。
pub fn set_cursor(window: &Arc<WindowRecord>, style: CursorStyle) {
    let Ok(id) = number(window) else {
        return;
    };
    // SAFETY: id 来自窗口表。
    let code = unsafe { input::OH_Input_SetPointerStyle(id, style.platform_value()) };
    if code != input::INPUT_SUCCESS {
        crate::ohos::vk::log(&format!("[gpui_ohos] setPointerStyle failed: code={code}"));
    }
}

/// 隐藏指针：用一张 1×1 的透明自定义光标。恢复由调用方换回要的样式。
pub fn hide_cursor(window: &Arc<WindowRecord>) {
    let Ok(id) = number(window) else {
        return;
    };
    let pixels = [0u8; 4];
    let mut options = std::ptr::null_mut();
    // SAFETY: 这一串对象都在本函数里建立并归还。
    unsafe {
        if crate::ohos::napi::ndk::OH_PixelmapInitializationOptions_Create(&mut options)
            != crate::ohos::napi::ndk::IMAGE_SUCCESS
        {
            crate::ohos::vk::log(
                "[gpui_ohos] the transparent cursor pixelmap options could not be created",
            );
            return;
        } else {
            let configured = crate::ohos::napi::ndk::OH_PixelmapInitializationOptions_SetWidth(options, 1)
                | crate::ohos::napi::ndk::OH_PixelmapInitializationOptions_SetHeight(options, 1)
                | crate::ohos::napi::ndk::OH_PixelmapInitializationOptions_SetSrcPixelFormat(
                    options,
                    crate::ohos::napi::ndk::PIXEL_FORMAT_RGBA_8888,
                )
                | crate::ohos::napi::ndk::OH_PixelmapInitializationOptions_SetAlphaType(
                    options,
                    crate::ohos::napi::ndk::PIXELMAP_ALPHA_TYPE_PREMULTIPLIED,
                );
            if configured != crate::ohos::napi::ndk::IMAGE_SUCCESS {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] the transparent cursor pixelmap options could not be set: code={configured}"
                ));
                crate::ohos::napi::ndk::OH_PixelmapInitializationOptions_Release(options);
                return;
            } else {
                let mut pixelmap: *mut crate::ohos::napi::ndk::OH_PixelmapNative = std::ptr::null_mut();
                let built = crate::ohos::napi::ndk::OH_PixelmapNative_CreatePixelmap(
                    pixels.as_ptr() as *mut u8,
                    pixels.len(),
                    options,
                    &mut pixelmap,
                );
                crate::ohos::napi::ndk::OH_PixelmapInitializationOptions_Release(options);
                if built != crate::ohos::napi::ndk::IMAGE_SUCCESS || pixelmap.is_null() {
                    if !pixelmap.is_null() {
                        crate::ohos::napi::ndk::OH_PixelmapNative_Release(pixelmap);
                    }
                    crate::ohos::vk::log(&format!(
                        "[gpui_ohos] the transparent cursor pixelmap could not be built: code={built}"
                    ));
                    return;
                } else {
                    let cursor = input::OH_Input_CustomCursor_Create(pixelmap.cast(), 0, 0);
                    let config = input::OH_Input_CursorConfig_Create(false);
                    if cursor.is_null() || config.is_null() {
                        crate::ohos::vk::log(&format!(
                            "[gpui_ohos] the custom cursor could not be created (cursor={}, config={})",
                            if cursor.is_null() { "null" } else { "created" },
                            if config.is_null() { "null" } else { "created" },
                        ));
                    } else {
                        let code = input::OH_Input_SetCustomCursor(id, cursor, config);
                        if code != input::INPUT_SUCCESS {
                            crate::ohos::vk::log(&format!(
                                "[gpui_ohos] setCustomCursor failed: code={code}"
                            ));
                        }
                    }
                    if !cursor.is_null() {
                        let mut cursor = cursor;
                        input::OH_Input_CustomCursor_Destroy(&mut cursor);
                    }
                    if !config.is_null() {
                        let mut config = config;
                        input::OH_Input_CursorConfig_Destroy(&mut config);
                    }
                    crate::ohos::napi::ndk::OH_PixelmapNative_Release(pixelmap);
                }
            }
        }
    }
}

/// @kit.ArkUI 的 focusControl 对象：模块按 env 缓存，这里从窗口自己的 env 取。
fn focus_control(env: &Arc<crate::ohos::js::thread::EnvHandle>) -> Result<crate::ohos::js::object::JsObject, crate::ohos::js::error::JsError> {
    let inside = env.clone();
    env.run_and_wait("focusControl", move || {
        let kit = module::load(&inside, crate::ohos::js::kits::KIT_ARKUI)?;
        match kit.get_on_js_thread(calls::PROP_FOCUS_CONTROL)? {
            JsValue::Object(object) => Ok(object),
            other => Err(crate::ohos::js::error::JsError::new(format!(
                "@kit.ArkUI has no focusControl: {other:?}"
            ))),
        }
    })
}

/// 让某个组件拿到焦点。
pub fn request_focus(window: &Arc<WindowRecord>, component: &str) -> Result<(), PlatformError> {
    let env = window.window.env().clone();
    let focus_control = focus_control(&env).map_err(|error| error.into_platform("focusControl"))?;
    focus_control
        .call(calls::REQUEST_FOCUS, &[JsValue::String(component.to_string())])
        .map(|_| ())
        .map_err(|error| error.into_platform("requestFocus"))
}

/// 子窗的层级。
pub fn set_z_level(window: &Arc<WindowRecord>, level: i32) {
    window
        .window
        .call_void(calls::SET_SUB_WINDOW_Z_LEVEL, vec![JsValue::Int(level)]);
}

/// 子窗当前的层级。
pub fn get_z_level(window: &Arc<WindowRecord>) -> Result<i32, PlatformError> {
    match window
        .window
        .call(calls::GET_SUB_WINDOW_Z_LEVEL, &[])
        .map_err(|error| error.into_platform("getSubWindowZLevel"))?
    {
        JsValue::Double(number) => Ok(number as i32),
        JsValue::Int(number) => Ok(number),
        JsValue::UInt(number) => Ok(number as i32),
        other => Err(PlatformError::BadPayload {
            field: "zLevel".to_string(),
            reason: format!("getSubWindowZLevel returned {other:?}"),
        }),
    }
}

/// 建窗后的装饰设置：焦点能力与背景走 C API，其余一组 JS 调用合成一批。
///
/// 窗口内容就绪之前不能做：那时对这些方法调 JS 会抛异常（WMSDecor 报 uicontent is
/// null），异常留成 pending 之后进程终止。
pub fn dress(window: &Arc<WindowRecord>) {
    if !window.page_attached() {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] window {} has no content yet; the decorations wait for the page",
            window.id
        ));
        return;
    }
    if let Err(error) = set_focusable(window, true) {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] setWindowFocusable failed for {}: {error}",
            window.id
        ));
    }
    let batch = JsCallBatch::new(window.window.env().clone());
    for step in [
        (calls::SET_WINDOW_DECOR_VISIBLE, vec![JsValue::Bool(false)]),
        (
            calls::SET_WINDOW_TITLE_BUTTON_VISIBLE,
            vec![JsValue::Bool(false), JsValue::Bool(false), JsValue::Bool(false)],
        ),
        (calls::SET_WINDOW_TITLE_MOVE_ENABLED, vec![JsValue::Bool(true)]),
        (
            calls::SET_TITLE_AND_DOCK_HOVER_SHOWN,
            vec![JsValue::Bool(false), JsValue::Bool(false)],
        ),
        (calls::SET_WINDOW_LAYOUT_FULL_SCREEN, vec![JsValue::Bool(false)]),
    ] {
        let target = window.clone();
        let (name, args) = step;
        batch.submit(move || {
            target.window.call_void(name, args);
        });
    }
    if let Some(title) = window.take_title() {
        let target = window.clone();
        batch.submit(move || {
            target
                .window
                .call_void(calls::SET_WINDOW_TITLE, vec![JsValue::String(title)]);
        });
    }
    if let Some(mode) = window.take_decor() {
        let target = window.clone();
        batch.submit(move || {
            target.window.call_void(
                calls::SET_WINDOW_DECOR_VISIBLE,
                vec![JsValue::Bool(mode == DecorMode::Server)],
            );
        });
    }
    let target = window.clone();
    batch.submit(move || {
        let requested = WindowBackground {
            kind: target.background(),
            color: theme_background(),
        };
        let effective = apply_kind(&target, available_kind(&target, requested));
        let id = target.id.clone();
        crate::ohos::post(move |platform| platform.set_window_background(&id, effective));
    });
}

/// 从 JS 的 getWindowProperties 取窗口号：窗口号的第一步只能从这里拿。
pub fn js_window_properties(
    window_obj: &crate::ohos::js::object::JsObject,
) -> Result<i32, PlatformError> {
    let value = window_obj
        .call(calls::GET_WINDOW_PROPERTIES, &[])
        .map_err(|error| error.into_platform("getWindowProperties"))?;
    let object = match value {
        JsValue::Object(object) => object,
        other => {
            return Err(PlatformError::BadPayload {
                field: "getWindowProperties".to_string(),
                reason: format!("returned {other:?}"),
            });
        }
    };
    match object
        .get(calls::PROP_ID)
        .map_err(|error| error.into_platform("getWindowProperties"))?
    {
        JsValue::Double(number) => Ok(number as i32),
        JsValue::Int(number) => Ok(number),
        JsValue::UInt(number) => Ok(number as i32),
        other => Err(PlatformError::BadPayload {
            field: "id".to_string(),
            reason: format!("getWindowProperties returned {other:?}"),
        }),
    }
}

/// 建一个窗口：普通窗起一个新实例，其余在主实例的 stage 上建子窗。
pub fn create_window(
    id: String,
    kind: crate::ohos::types::WindowKind,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> futures::future::BoxFuture<'static, Result<(), PlatformError>> {
    use crate::ohos::abilities;
    use crate::ohos::js::error::JsError;
    use crate::ohos::js::object::JsObject;
    use crate::ohos::types::{Want, WantParameter};
    Box::pin(async move {
        let Some(entry) = abilities::entry().or_else(abilities::first) else {
            return Err(PlatformError::Failed {
                code: 0,
                message: "create_window: no ability instance".to_string(),
            });
        };
        let context = entry.context.clone();
        if kind == crate::ohos::types::WindowKind::Normal {
            let env = context.env().clone();
            let ability_info = env
                .run_and_wait("read ability info", {
                    let context = context.clone();
                    move || -> Result<(String, String), JsError> {
                        let info = match context.get_on_js_thread(calls::PROP_ABILITY_INFO)? {
                            JsValue::Object(object) => object,
                            other => return Err(JsError::new(format!("abilityInfo is {other:?}"))),
                        };
                        let bundle = match info.get_on_js_thread(calls::PROP_BUNDLE_NAME)? {
                            JsValue::String(text) => text,
                            other => return Err(JsError::new(format!("bundleName is {other:?}"))),
                        };
                        let name = match info.get_on_js_thread(calls::PROP_NAME)? {
                            JsValue::String(text) => text,
                            other => return Err(JsError::new(format!("ability name is {other:?}"))),
                        };
                        Ok((bundle, name))
                    }
                })
                .map_err(|error| error.into_platform("create_window"))?;
            let want = Want {
                bundle_name: ability_info.0,
                ability_name: ability_info.1,
                parameters: vec![(calls::PROP_GPUI_WINDOW_ID.to_string(), WantParameter::String(id.clone()))],
                ..Want::default()
            };
            let inside = env.clone();
            let options = env
                .run_and_wait("build start options", move || -> Result<JsObject, JsError> {
                    // 应用自己 startAbility 的窗口直接以内容出现：不播放启动动效，也不显示启动页。
                    let create_params = JsObject::new_object(&inside)?;
                    create_params.set_on_js_thread(calls::PROP_NEED_ANIMATION, &JsValue::Bool(false))?;
                    let options = JsObject::new_object(&inside)?;
                    options.set_on_js_thread(calls::PROP_WINDOW_LEFT, &JsValue::Int(left))?;
                    options.set_on_js_thread(calls::PROP_WINDOW_TOP, &JsValue::Int(top))?;
                    options.set_on_js_thread(calls::PROP_WINDOW_WIDTH, &JsValue::Int(width))?;
                    options.set_on_js_thread(calls::PROP_WINDOW_HEIGHT, &JsValue::Int(height))?;
                    options.set_on_js_thread(calls::PROP_WITH_ANIMATION, &JsValue::Bool(false))?;
                    options.set_on_js_thread(calls::PROP_HIDE_START_WINDOW, &JsValue::Bool(true))?;
                    options.set_on_js_thread(
                        calls::PROP_WINDOW_CREATE_PARAMS,
                        &JsValue::Object(create_params),
                    )?;
                    Ok(options)
                })
                .map_err(|error| error.into_platform("create_window"))?;
            return crate::ohos::app::start_ability(&context, want, Some(options)).await;
        }
        let Some(stage) = entry
            .stage
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        else {
            return Err(PlatformError::Failed {
                code: 0,
                message: format!("no window stage to put window {id} on"),
            });
        };
        let env = context.env().clone();
        let inside_label = env.clone();
        let label = env.run_and_wait("bundle label", move || -> Result<String, JsError> {
            let bundle = module::load(&inside_label, "@ohos.bundle.bundleManager")?;
            let info = bundle.call_on_js_thread(calls::GET_BUNDLE_INFO_FOR_SELF_SYNC, &[JsValue::UInt(1)])?;
            let info = match info {
                JsValue::Object(object) => object,
                other => return Err(JsError::new(format!("getBundleInfoForSelfSync returned {other:?}"))),
            };
            let app_info = match info.get_on_js_thread(calls::PROP_APP_INFO)? {
                JsValue::Object(object) => object,
                other => return Err(JsError::new(format!("appInfo is {other:?}"))),
            };
            match app_info.get_on_js_thread(calls::PROP_LABEL)? {
                JsValue::String(label) => Ok(label),
                other => Err(JsError::new(format!("the bundle label is {other:?}"))),
            }
        });
        let title = match label {
            Ok(label) => label,
            Err(error) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] the bundle label could not be read ({error}); sub window {id} is titled gpui"
                ));
                "gpui".to_string()
            }
        };
        let inside_options = env.clone();
        let options = env
            .run_and_wait("build sub window options", move || -> Result<JsObject, JsError> {
                    let title = title.clone();
                    let rect = JsObject::new_object(&inside_options)?;
                    rect.set_on_js_thread(calls::PROP_LEFT, &JsValue::Int(left))?;
                    rect.set_on_js_thread(calls::PROP_TOP, &JsValue::Int(top))?;
                    rect.set_on_js_thread(calls::PROP_WIDTH, &JsValue::Int(width))?;
                    rect.set_on_js_thread(calls::PROP_HEIGHT, &JsValue::Int(height))?;
                    let options = JsObject::new_object(&inside_options)?;
                    options.set_on_js_thread(calls::PROP_TITLE, &JsValue::String(title))?;
                    options.set_on_js_thread(calls::PROP_DECOR_ENABLED, &JsValue::Bool(false))?;
                    options.set_on_js_thread(
                        calls::PROP_Z_LEVEL_ABOVE_PARENT_LOOSENED,
                        &JsValue::Bool(true),
                    )?;
                    options.set_on_js_thread(calls::PROP_WINDOW_RECT, &JsValue::Object(rect))?;
                    options.set_on_js_thread(calls::PROP_MAXIMIZE_SUPPORTED, &JsValue::Bool(false))?;
                    options.set_on_js_thread(calls::PROP_OUTLINE_ENABLED, &JsValue::Bool(false))?;
                    options.set_on_js_thread(
                        calls::PROP_IS_MODAL,
                        &JsValue::Bool(kind == crate::ohos::types::WindowKind::Dialog),
                    )?;
                    Ok(options)
            })
            .map_err(|error| error.into_platform("SubWindowOptions"))?;
        let created = stage
            .call_async::<JsValue>(
                calls::CREATE_SUB_WINDOW_WITH_OPTIONS,
                vec![JsValue::String(id.clone()), JsValue::Object(options)],
            )
            .await;
        let sub_window = match created {
            Ok(JsValue::Object(object)) => object,
            Ok(other) => {
                return Err(PlatformError::BadPayload {
                    field: "createSubWindowWithOptions".to_string(),
                    reason: format!("returned {other:?}"),
                });
            }
            Err(error) if matches!(error.code, Some(801) | Some(1300004)) => {
                let fallback = stage
                    .call_async::<JsValue>(
                        calls::CREATE_SUB_WINDOW,
                        vec![JsValue::String(id.clone())],
                    )
                    .await
                    .map_err(|error| error.into_platform("createSubWindow"))?;
                match fallback {
                    JsValue::Object(object) => object,
                    other => {
                        return Err(PlatformError::BadPayload {
                            field: "createSubWindow".to_string(),
                            reason: format!("returned {other:?}"),
                        });
                    }
                }
            }
            Err(error) => return Err(error.into_platform("createSubWindowWithOptions")),
        };
        let number = match js_window_properties(&sub_window) {
            Ok(number) => number,
            Err(error) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] sub window {id} has no window number ({error}); destroying it"
                ));
                sub_window.call_void(calls::DESTROY_WINDOW, Vec::new());
                return Err(error);
            }
        };
        let record = crate::ohos::windows::register(crate::ohos::windows::WindowRecord::new(
            id.clone(),
            entry.id,
            sub_window.clone(),
            number,
            true,
        ));
        if kind == crate::ohos::types::WindowKind::Dialog {
            record.mark_modal();
        }
        let started = async {
            crate::ohos::window_events::watch_window(&record)
                .map_err(|error| error.into_platform("watch sub window"))?;
            let storage = crate::ohos::js::runtime::new_local_storage(&env)
                .map_err(|error| error.into_platform("LocalStorage"))?;
            storage
                .call(
                    calls::SET_OR_CREATE,
                    &[
                        JsValue::String(calls::PROP_GPUI_WINDOW_ID.to_string()),
                        JsValue::String(id.clone()),
                    ],
                )
                .map_err(|error| error.into_platform("LocalStorage"))?;
            sub_window
                .call_async::<()>(
                    calls::LOAD_CONTENT,
                    vec![
                        JsValue::String("pages/WindowPage".to_string()),
                        JsValue::Object(storage),
                    ],
                )
                .await
                .map_err(|error| error.into_platform("loadContent"))?;
            sub_window
                .call_async::<()>(calls::SHOW_WINDOW, Vec::new())
                .await
                .map_err(|error| error.into_platform("showWindow"))?;
            Ok::<(), PlatformError>(())
        }
        .await;
        if let Err(error) = started {
            // 建窗半途失败：子窗、监听与窗口表里的记录都是这次留下的，一起收掉。
            destroy(&record);
            crate::ohos::windows::release(&record);
            return Err(error);
        }
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] sub window {id} is up (window number {number})"
        ));
        Ok(())
    })
}
