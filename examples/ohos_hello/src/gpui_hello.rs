//! 官方最小示例（https://gpui.rs/docs/#write-main）跑在 OHOS 上。
// 非 OHOS 目标编不出 gpui_ohos 的导出，workspace 检查把这个 crate 编成空库。
#![cfg(target_env = "ohos")]

use std::ffi::{CStr, c_char, c_void};

use gpui::*;
use gpui_ohos::LogFn;

struct HelloWorld {
    text: SharedString,
}

impl Render for HelloWorld {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .bg(rgb(0x2e2e2e))
            .size_full()
            .justify_center()
            .items_center()
            .text_xl()
            .text_color(rgb(0xffffff))
            .child(format!("Hello, {}!", &self.text))
    }
}

fn run_app() {
    // 鸿蒙的 run loop 由平台线程驱动，run_embedded 返回之后应用还要活着：句柄交给平台保存。
    let app = gpui_platform::application();
    let handle = app.run_embedded(|cx: &mut App| {
        cx.open_window(WindowOptions::default(), |_, cx| {
            cx.new(|_| HelloWorld {
                text: "World".into(),
            })
        })
        .detach_and_log_err(cx);
    });
    gpui_ohos::retain_application(handle);
}

unsafe extern "C" fn app_main(
    id: *const c_char,
    window: *mut c_void,
    width: u32,
    height: u32,
    density: f32,
    log: LogFn,
) -> i32 {
    // SAFETY: 平台交来一个 NUL 结尾的窗口 id：gpui_ohos 的 run_app_main 用 CString 把指针传过来。
    let id = unsafe { CStr::from_ptr(id) }.to_string_lossy().into_owned();
    gpui_ohos::run_app_on_surface(&id, window, width, height, density, log, run_app)
}

extern "C" fn register() {
    gpui_ohos::napi::install(c"gpui_hello", app_main);
}

#[used]
#[unsafe(link_section = ".init_array")]
static REGISTER: extern "C" fn() = register;
