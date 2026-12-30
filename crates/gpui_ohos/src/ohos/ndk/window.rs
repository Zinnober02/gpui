//! 窗口管理的 NDK 接口（oh_window.h）。

use std::os::raw::{c_char, c_int};

pub const WINDOW_MANAGER_OK: i32 = 0;

/// WindowManager_Rect。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WindowManagerRect {
    pub pos_x: i32,
    pub pos_y: i32,
    pub width: u32,
    pub height: u32,
}

/// WindowManager_WindowProperties。
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WindowManagerWindowProperties {
    pub window_rect: WindowManagerRect,
    pub drawable_rect: WindowManagerRect,
    pub window_type: i32,
    pub is_full_screen: bool,
    pub is_layout_full_screen: bool,
    pub focusable: bool,
    pub touchable: bool,
    pub brightness: f32,
    pub is_keep_screen_on: bool,
    pub is_privacy_mode: bool,
    pub is_transparent: bool,
    pub id: u32,
    pub display_id: u32,
}

/// WindowManager_AvoidArea：避让区查询的输出，按设计 8.2 保留，需要时直接调 C API。
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WindowManagerAvoidArea {
    pub top_rect: WindowManagerRect,
    pub left_rect: WindowManagerRect,
    pub right_rect: WindowManagerRect,
    pub bottom_rect: WindowManagerRect,
}

/// 窗口避让区的种类：配合 `OH_WindowManager_GetWindowAvoidArea`，按设计 8.2 保留。
#[allow(dead_code)]
pub const WINDOW_MANAGER_AVOID_AREA_TYPE_SYSTEM: i32 = 0;
#[allow(dead_code)]
pub const WINDOW_MANAGER_AVOID_AREA_TYPE_CUTOUT: i32 = 1;
#[allow(dead_code)]
pub const WINDOW_MANAGER_AVOID_AREA_TYPE_SYSTEM_GESTURE: i32 = 2;
#[allow(dead_code)]
pub const WINDOW_MANAGER_AVOID_AREA_TYPE_KEYBOARD: i32 = 3;
#[allow(dead_code)]
pub const WINDOW_MANAGER_AVOID_AREA_TYPE_NAVIGATION_INDICATOR: i32 = 4;

#[link(name = "native_window_manager")]
unsafe extern "C" {
    /// 以下三个 C API 当前没有调用点，按设计 8.2 保留，需要时直接调用。
    #[allow(dead_code)]
    pub fn OH_WindowManager_IsWindowShown(window_id: c_int, is_show: *mut bool) -> c_int;
    pub fn OH_WindowManager_ShowWindow(window_id: c_int) -> c_int;
    #[allow(dead_code)]
    pub fn OH_WindowManager_SetWindowTouchable(window_id: c_int, is_touchable: bool) -> c_int;
    pub fn OH_WindowManager_SetWindowFocusable(window_id: c_int, is_focusable: bool) -> c_int;
    pub fn OH_WindowManager_SetWindowBackgroundColor(
        window_id: c_int,
        color: *const c_char,
    ) -> c_int;
    pub fn OH_WindowManager_SetWindowKeepScreenOn(
        window_id: c_int,
        is_keep_screen_on: bool,
    ) -> c_int;
    pub fn OH_WindowManager_GetWindowProperties(
        window_id: c_int,
        properties: *mut WindowManagerWindowProperties,
    ) -> c_int;
    #[allow(dead_code)]
    pub fn OH_WindowManager_GetWindowAvoidArea(
        window_id: c_int,
        area_type: c_int,
        avoid_area: *mut WindowManagerAvoidArea,
    ) -> c_int;
}
