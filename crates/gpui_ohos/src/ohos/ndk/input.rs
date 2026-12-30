//! 输入的 NDK 接口：指针样式与自定义光标（oh_input_manager.h）。

use std::os::raw::{c_int, c_void};

pub const INPUT_SUCCESS: i32 = 0;

/// Input_CustomCursor 与 Input_CursorConfig 的不透明句柄。
#[repr(C)]
pub struct InputCustomCursor {
    _unused: [u8; 0],
}

#[repr(C)]
pub struct InputCursorConfig {
    _unused: [u8; 0],
}

#[link(name = "ohinput")]
unsafe extern "C" {
    pub fn OH_Input_SetPointerStyle(window_id: c_int, pointer_style: c_int) -> c_int;
    pub fn OH_Input_SetCustomCursor(
        window_id: c_int,
        custom_cursor: *mut InputCustomCursor,
        cursor_config: *mut InputCursorConfig,
    ) -> c_int;
    pub fn OH_Input_CustomCursor_Create(
        pixel_map: *mut c_void,
        anchor_x: c_int,
        anchor_y: c_int,
    ) -> *mut InputCustomCursor;
    pub fn OH_Input_CustomCursor_Destroy(custom_cursor: *mut *mut InputCustomCursor);
    pub fn OH_Input_CursorConfig_Create(follow_system: bool) -> *mut InputCursorConfig;
    pub fn OH_Input_CursorConfig_Destroy(cursor_config: *mut *mut InputCursorConfig);
}