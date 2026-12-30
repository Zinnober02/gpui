//! 后端在本库里的入口：把 ArkTS 侧送来的 C 字符串折成 Rust 的字符串再转给平台。

use std::ffi::{CStr, c_char, c_void};

use crate::ohos::napi::{log, probe};

fn text(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: 调用点给的是本进程里一个 NUL 结尾的 C 字符串。
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

/// Rust 侧那一行日志的出口。
pub extern "C" fn rust_log(message: *const c_char) {
    if message.is_null() {
        return;
    }
    // SAFETY: 消息是调用方给出的、NUL 结尾的 C 字符串。
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    if text.starts_with("[input]") || text.starts_with("[frame]") {
        probe::append_line(&text);
        if !probe::hilog_enabled() {
            return;
        }
    }
    log::info(log::Component::Backend, &text);
}

/// 第一个 surface 的首帧：跑应用主入口。
pub fn app_main(
    id: *const c_char,
    window: *mut c_void,
    width: u32,
    height: u32,
    density: f32,
) -> i32 {
    crate::ohos::run_app_main(&text(id), window, width, height, density)
}

/// 又一个窗口的 surface 出现了。
pub fn surface_created(
    id: *const c_char,
    window: *mut c_void,
    width: u32,
    height: u32,
    density: f32,
) {
    crate::ohos::surface_created(&text(id), window, width, height, density);
}

/// 一个 surface 的尺寸变了：投到平台线程应用，回调所在的 ArkUI 线程不做平台工作。
pub fn surface_resized(id: *const c_char, width: u32, height: u32) {
    let id = text(id);
    crate::ohos::post(move |platform| platform.surface_resized(&id, width, height));
}

/// 一个 surface 要销毁了。
pub fn surface_destroyed(id: *const c_char) {
    crate::ohos::surface_destroyed(&text(id));
}

pub fn key_event(id: *const c_char, action: i32, code: i32, unicode: i32, capslock: bool) {
    crate::ohos::key_event(&text(id), action, code, unicode, capslock);
}

pub fn key_pre_ime(
    id: *const c_char,
    action: i32,
    code: i32,
    unicode: i32,
    capslock: bool,
) -> i32 {
    i32::from(crate::ohos::key_pre_ime(
        &text(id),
        action,
        code,
        unicode,
        capslock,
    ))
}

pub fn pointer_down(id: *const c_char, x: f32, y: f32, button: u32) {
    crate::ohos::pointer_down(&text(id), x, y, button);
}

pub fn long_press(id: *const c_char, x: f32, y: f32) {
    crate::ohos::long_press(&text(id), x, y);
}

pub fn pointer_up(id: *const c_char, x: f32, y: f32, button: u32) {
    crate::ohos::pointer_up(&text(id), x, y, button);
}

pub fn pointer_move(id: *const c_char, x: f32, y: f32) {
    crate::ohos::pointer_move(&text(id), x, y);
}

pub fn pointer_move_at(id: *const c_char, x: f32, y: f32, device_ns: i64, arrival_ns: i64) {
    crate::ohos::pointer_move_at(&text(id), x, y, device_ns, arrival_ns);
}

pub fn scroll(id: *const c_char, x: f32, y: f32, delta_x: f32, delta_y: f32, phase: i32) {
    crate::ohos::scroll(&text(id), x, y, delta_x, delta_y, phase);
}

pub fn tick() {
    crate::ohos::tick();
}
