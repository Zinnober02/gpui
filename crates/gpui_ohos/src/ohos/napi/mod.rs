//! libcdylib.so 的 NAPI 层：模块登记、导出表与平台入口。

pub mod app_env;
pub mod arkui;
pub mod backend;
pub mod drag;
pub mod drop;
#[allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]
pub mod drawing;
pub mod env;
pub mod exports;
pub mod fatal;
pub mod frame;
pub mod input_router;
pub mod log;
#[allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]
pub mod ndk;
pub mod probe;
pub mod shim;
pub mod surface;

use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;

/// 应用的主入口：第一个 surface 的首帧调用它。
pub type AppMain = unsafe extern "C" fn(
    id: *const c_char,
    window: *mut c_void,
    width: u32,
    height: u32,
    density: f32,
    log: crate::ohos::LogFn,
) -> i32;

static APP_MAIN: OnceLock<AppMain> = OnceLock::new();

/// 登记应用主入口。
pub fn set_app_main(app_main: AppMain) {
    if APP_MAIN.set(app_main).is_err() {
        log::warn(log::Component::Init, "the app main was set twice");
    }
}

/// 第一个 surface 的首帧：调应用主入口。
pub fn run_app_main(id: &str, window: *mut c_void, width: u32, height: u32, density: f32) -> i32 {
    let Some(app_main) = APP_MAIN.get() else {
        fatal::stop(
            fatal::Where::Init,
            "no application main was installed",
        );
    };
    let Ok(name) = std::ffi::CString::new(id) else {
        fatal::stop(fatal::Where::Init, "the surface id holds a NUL");
    };
    // SAFETY: name 活到调用结束；window 是这个 surface 交来的 native window。
    unsafe { app_main(name.as_ptr(), window, width, height, density, backend::rust_log) }
}

/// 库加载时登记 NAPI 模块，装上 LD_PRELOAD shim，记下应用主入口。
pub fn install(name: &'static CStr, app_main: AppMain) {
    shim::install();
    set_app_main(app_main);
    register_module(name);
    log::info(log::Component::Init, "module exported");
}

fn register_module(name: &'static CStr) {
    let module = Box::leak(Box::new(napi_ohos::sys::napi_module {
        nm_version: 1,
        nm_flags: 0,
        nm_filename: std::ptr::null(),
        nm_register_func: Some(napi_ohos::bindgen_prelude::napi_register_module_v1),
        nm_modname: name.as_ptr(),
        nm_priv: std::ptr::null_mut(),
        reserved: [std::ptr::null_mut(); 4],
    }));
    // SAFETY: 模块描述活到进程结束，引擎只读它。
    unsafe { napi_ohos::sys::napi_module_register(module) };
}
