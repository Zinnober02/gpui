//! 显示管理的 NDK 接口（oh_display_manager.h）。

use std::os::raw::{c_char, c_int};

pub const DISPLAY_MANAGER_OK: i32 = 0;
pub const OH_DISPLAY_NAME_LENGTH: usize = 32;

/// NativeDisplayManager_DisplayInfo。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NativeDisplayManagerDisplayInfo {
    pub id: u32,
    pub name: [c_char; OH_DISPLAY_NAME_LENGTH + 1],
    pub is_alive: bool,
    pub width: i32,
    pub height: i32,
    pub physical_width: i32,
    pub physical_height: i32,
    pub refresh_rate: u32,
    pub available_width: u32,
    pub available_height: u32,
    pub density_dpi: f32,
    pub density_pixels: f32,
    pub scaled_density: f32,
    pub x_dpi: f32,
    pub y_dpi: f32,
    pub rotation: i32,
    pub state: i32,
    pub orientation: i32,
    pub hdr_format: *mut std::ffi::c_void,
    pub color_space: *mut std::ffi::c_void,
}

/// NativeDisplayManager_DisplaysInfo。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NativeDisplayManagerDisplaysInfo {
    pub displays_length: u32,
    pub displays_info: *mut NativeDisplayManagerDisplayInfo,
}

/// 显示变化的回调。
pub type DisplayChangeCallback = Option<unsafe extern "C" fn(display_id: u64)>;

#[link(name = "native_display_manager")]
unsafe extern "C" {
    pub fn OH_NativeDisplayManager_GetDefaultDisplayId(display_id: *mut u64) -> c_int;
    pub fn OH_NativeDisplayManager_GetDisplayPosition(
        display_id: u64,
        x: *mut i32,
        y: *mut i32,
    ) -> c_int;
    pub fn OH_NativeDisplayManager_CreateAllDisplays(
        all_displays: *mut *mut NativeDisplayManagerDisplaysInfo,
    ) -> c_int;
    pub fn OH_NativeDisplayManager_DestroyAllDisplays(
        all_displays: *mut NativeDisplayManagerDisplaysInfo,
    );
    pub fn OH_NativeDisplayManager_RegisterDisplayChangeListener(
        callback: DisplayChangeCallback,
        listener_index: *mut u32,
    ) -> c_int;
    pub fn OH_NativeDisplayManager_RegisterDisplayAddListener(
        callback: DisplayChangeCallback,
        listener_index: *mut u32,
    ) -> c_int;
    pub fn OH_NativeDisplayManager_RegisterDisplayRemoveListener(
        callback: DisplayChangeCallback,
        listener_index: *mut u32,
    ) -> c_int;
}
