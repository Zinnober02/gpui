//! 拖放：拖出交给系统，拖入把 URI 换成路径、登记授权再投给平台。

use crate::ohos::app;
use crate::ohos::events::{post_event, HostEvent};
use crate::ohos::fs;
use crate::ohos::types::{DragEntry, PlatformError};
use crate::ohos::windows::WindowRecord;

/// 发起一次拖出：投到 JS 线程，拖拽对象在那里建。
pub fn start_drag(
    window: &std::sync::Arc<WindowRecord>,
    entries: &[DragEntry],
) -> Result<(), PlatformError> {
    let entries = entries.to_vec();
    let id = window.id.clone();
    let env = window.window.env().clone();
    env.run_and_wait("start drag", move || {
        crate::ohos::napi::drag::start(&id, &entries)
    })
    .map_err(|reason| PlatformError::Failed {
        code: 0,
        message: format!("start_drag: {reason}"),
    })
}

/// 一条拖入：每个 URI 登记授权并换算路径，然后投一条 FileDrop 事件。
pub fn handle_dropped_files(window: &str, files: &[(String, bool)], x: f64, y: f64) {
    let mut entries = Vec::new();
    for (uri, is_dir) in files {
        match app::path_from_uri(uri) {
            Ok(path) => {
                fs::remember_root(uri, &path, *is_dir, false);
                entries.push(DragEntry { path, is_dir: *is_dir });
            }
            Err(error) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] file drop: {uri} is not a path: {error}"
                ));
            }
        }
    }
    if entries.is_empty() {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] file drop for {window} had no usable path; not reported"
        ));
        return;
    }
    crate::ohos::vk::log(&format!(
        "[gpui_ohos] file drop for {window}: {} entry(s) at {x},{y}",
        entries.len()
    ));
    post_event(HostEvent::FileDrop {
        window: window.to_string(),
        entries,
        x,
        y,
    });
}

/// 一次拖出结束：投给发起它的窗口。
pub fn post_drag_ended(window: &str) {
    post_event(HostEvent::DragEnded {
        window: window.to_string(),
    });
}