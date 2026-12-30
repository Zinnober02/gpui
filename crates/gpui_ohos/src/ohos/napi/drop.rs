//! 文件拖进窗口：从节点的拖入事件里取 UDMF 的文件 URI，换算成路径、登记授权，
//! 再把拖入事件交给平台。

use std::ffi::CStr;

use super::arkui;
use super::log;
use super::ndk;
use super::surface::{self, SurfaceContext};

/// 拖拽数据里每条文件 URI，以及它是不是目录。
///
/// SAFETY: `event` 是 ArkUI 交来的拖拽事件，调用期间有效。
unsafe fn file_uris(event: *mut ndk::ArkUI_DragEvent) -> Vec<(String, bool)> {
    let data = unsafe { ndk::OH_UdmfData_Create() };
    if data.is_null() {
        log::warn(log::Component::Input, "drag: no unified data object");
        return Vec::new();
    }
    let read = unsafe { ndk::OH_ArkUI_DragEvent_GetUdmfData(event, data) };
    if read != 0 {
        log::warn(
            log::Component::Input,
            &format!("drag: OH_ArkUI_DragEvent_GetUdmfData returned {read}"),
        );
        unsafe { ndk::OH_UdmfData_Destroy(data) };
        return Vec::new();
    }
    let mut files = Vec::new();
    let mut count: u32 = 0;
    let records = unsafe { ndk::OH_UdmfData_GetRecords(data, &mut count) };
    if records.is_null() {
        log::warn(log::Component::Input, "drag: the data has no records");
        unsafe { ndk::OH_UdmfData_Destroy(data) };
        return files;
    }
    for index in 0..count as usize {
        // SAFETY: index 在 records 的 count 个之内。
        let record = unsafe { *records.add(index) };
        if record.is_null() {
            continue;
        }
        let uri = unsafe { ndk::OH_UdsFileUri_Create() };
        if uri.is_null() {
            log::warn(log::Component::Input, "drag: no file uri object");
            continue;
        }
        let got = unsafe { ndk::OH_UdmfRecord_GetFileUri(record, uri) };
        if got == 0 {
            let text = unsafe { ndk::OH_UdsFileUri_GetFileUri(uri) };
            if !text.is_null() {
                // SAFETY: 非空时是 NUL 结尾的字符串，归 uri 持有，读在释放之前。
                let address = unsafe { CStr::from_ptr(text) }
                    .to_string_lossy()
                    .into_owned();
                let kind = unsafe { ndk::OH_UdsFileUri_GetFileType(uri) };
                let is_dir = if kind.is_null() {
                    false
                } else {
                    // SAFETY: 同上，类型字符串归 uri 持有。
                    let kind_text = unsafe { CStr::from_ptr(kind) }.to_string_lossy();
                    kind_text == "general.folder" || kind_text == "general.directory"
                };
                files.push((address, is_dir));
            }
        }
        unsafe { ndk::OH_UdsFileUri_Destroy(uri) };
    }
    unsafe { ndk::OH_UdmfData_Destroy(data) };
    files
}

/// 一条拖入事件。返回是否需要请求一帧。
pub fn handle(raw: *mut ndk::ArkUI_NodeEvent, context: *mut SurfaceContext) -> bool {
    let event = arkui::node_event_drag(raw);
    if event.is_null() {
        log::warn(
            log::Component::Input,
            "drop: the node event carries no drag event",
        );
        return false;
    }
    let mut x = arkui::drag_touch_x(event);
    let mut y = arkui::drag_touch_y(event);
    surface::to_node_local_from_px(context, &mut x, &mut y);
    // SAFETY: event 来自本次节点事件，调用期间有效。
    let files = unsafe { file_uris(event) };
    let Some(id) = surface::with(context, |state| state.id.clone()) else {
        return false;
    };
    let file_count = files.len();
    log::info(
        log::Component::Input,
        &format!(
            "drop id={} files={} at {x:.1},{y:.1}",
            id.to_string_lossy(),
            file_count
        ),
    );
    crate::ohos::drag_drop::handle_dropped_files(
        &id.to_string_lossy(),
        &files,
        f64::from(x),
        f64::from(y),
    );
    true
}
