//! Clipboard access through the OHOS pasteboard/UDMF NDK.
//!
//! Writing needs no permission; reading requires ohos.permission.READ_PASTEBOARD
//! (an ACL permission). 申请授权与授权回来之后的重放由平台层管，这一层只读写。

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::OnceLock;

use crate::{ClipboardEntry, ClipboardItem, ClipboardString, Image, ImageFormat};

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

const RTLD_NOW: c_int = 2;

const PIXEL_FORMAT_RGBA_8888: c_int = 3;
const PIXEL_FORMAT_BGRA_8888: c_int = 4;

type PbCreate = unsafe extern "C" fn() -> *mut c_void;
type PbDestroy = unsafe extern "C" fn(*mut c_void);
type PbGetData = unsafe extern "C" fn(*mut c_void, *mut c_int) -> *mut c_void;
type PbSetData = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type DataCreate = unsafe extern "C" fn() -> *mut c_void;
type DataDestroy = unsafe extern "C" fn(*mut c_void);
type DataAddRecord = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type DataGetRecords = unsafe extern "C" fn(*mut c_void, *mut u32) -> *mut *mut c_void;
type RecordCreate = unsafe extern "C" fn() -> *mut c_void;
type RecordDestroy = unsafe extern "C" fn(*mut c_void);
type RecordAddPlainText = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type RecordAddHtml = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type RecordAddPixelMap = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type RecordGetPlainText = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type RecordGetHtml = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type RecordGetPixelMap = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type UdsPlainCreate = unsafe extern "C" fn() -> *mut c_void;
type UdsPlainDestroy = unsafe extern "C" fn(*mut c_void);
type UdsPlainSetContent = unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
type UdsPlainGetContent = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type UdsHtmlCreate = unsafe extern "C" fn() -> *mut c_void;
type UdsHtmlDestroy = unsafe extern "C" fn(*mut c_void);
type UdsHtmlSetContent = unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
type UdsHtmlGetContent = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type UdsPixelMapCreate = unsafe extern "C" fn() -> *mut c_void;
type UdsPixelMapDestroy = unsafe extern "C" fn(*mut c_void);
type UdsPixelMapSetPixelMap = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type UdsPixelMapGetPixelMap = unsafe extern "C" fn(*mut c_void, *mut c_void);
type PixelmapCreate = unsafe extern "C" fn(*mut u8, usize, *mut c_void, *mut *mut c_void) -> c_int;
type PixelmapReadPixels = unsafe extern "C" fn(*mut c_void, *mut u8, *mut usize) -> c_int;
type PixelmapGetImageInfo = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type PixelmapDestroy = unsafe extern "C" fn(*mut *mut c_void) -> c_int;
type OptionsCreate = unsafe extern "C" fn(*mut *mut c_void) -> c_int;
type OptionsRelease = unsafe extern "C" fn(*mut c_void) -> c_int;
type OptionsSetWidth = unsafe extern "C" fn(*mut c_void, u32) -> c_int;
type OptionsSetHeight = unsafe extern "C" fn(*mut c_void, u32) -> c_int;
type OptionsSetPixelFormat = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type OptionsSetSrcPixelFormat = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type OptionsSetEditable = unsafe extern "C" fn(*mut c_void, bool) -> c_int;
type ImageInfoCreate = unsafe extern "C" fn(*mut *mut c_void) -> c_int;
type ImageInfoRelease = unsafe extern "C" fn(*mut c_void) -> c_int;
type ImageInfoGetWidth = unsafe extern "C" fn(*mut c_void, *mut u32) -> c_int;
type ImageInfoGetHeight = unsafe extern "C" fn(*mut c_void, *mut u32) -> c_int;
type ImageInfoGetRowStride = unsafe extern "C" fn(*mut c_void, *mut u32) -> c_int;
type ImageInfoGetPixelFormat = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;

struct ClipboardFns {
    pb_create: PbCreate,
    pb_destroy: PbDestroy,
    pb_get_data: PbGetData,
    pb_set_data: PbSetData,
    data_create: DataCreate,
    data_destroy: DataDestroy,
    data_add_record: DataAddRecord,
    data_get_records: DataGetRecords,
    record_create: RecordCreate,
    record_destroy: RecordDestroy,
    record_add_plain_text: RecordAddPlainText,
    record_add_html: RecordAddHtml,
    record_add_pixel_map: RecordAddPixelMap,
    record_get_plain_text: RecordGetPlainText,
    record_get_html: RecordGetHtml,
    record_get_pixel_map: RecordGetPixelMap,
    uds_plain_create: UdsPlainCreate,
    uds_plain_destroy: UdsPlainDestroy,
    uds_plain_set_content: UdsPlainSetContent,
    uds_plain_get_content: UdsPlainGetContent,
    uds_html_create: UdsHtmlCreate,
    uds_html_destroy: UdsHtmlDestroy,
    uds_html_set_content: UdsHtmlSetContent,
    uds_html_get_content: UdsHtmlGetContent,
    uds_pixel_map_create: UdsPixelMapCreate,
    uds_pixel_map_destroy: UdsPixelMapDestroy,
    uds_pixel_map_set_pixel_map: UdsPixelMapSetPixelMap,
    uds_pixel_map_get_pixel_map: UdsPixelMapGetPixelMap,
    pixelmap_create: PixelmapCreate,
    pixelmap_read_pixels: PixelmapReadPixels,
    pixelmap_get_image_info: PixelmapGetImageInfo,
    pixelmap_destroy: PixelmapDestroy,
    options_create: OptionsCreate,
    options_release: OptionsRelease,
    options_set_width: OptionsSetWidth,
    options_set_height: OptionsSetHeight,
    options_set_pixel_format: OptionsSetPixelFormat,
    options_set_src_pixel_format: OptionsSetSrcPixelFormat,
    options_set_editable: OptionsSetEditable,
    image_info_create: ImageInfoCreate,
    image_info_release: ImageInfoRelease,
    image_info_get_width: ImageInfoGetWidth,
    image_info_get_height: ImageInfoGetHeight,
    image_info_get_row_stride: ImageInfoGetRowStride,
    image_info_get_pixel_format: ImageInfoGetPixelFormat,
}

static FNS: OnceLock<Option<ClipboardFns>> = OnceLock::new();

fn symbol(handle: *mut c_void, name: &str) -> *mut c_void {
    let Ok(cname) = CString::new(name) else {
        return null_mut();
    };
    // SAFETY: handle 是 dlopen 得到的有效句柄，cname 是 NUL 结尾的名字。
    unsafe { dlsym(handle, cname.as_ptr()) }
}

fn load() -> Option<ClipboardFns> {
    // SAFETY: 三个库名都是静态的 NUL 结尾字符串。
    let pasteboard = unsafe { dlopen(c"libpasteboard.so".as_ptr(), RTLD_NOW) };
    let udmf = unsafe { dlopen(c"libudmf.so".as_ptr(), RTLD_NOW) };
    let pixelmap = unsafe { dlopen(c"libpixelmap.so".as_ptr(), RTLD_NOW) };
    if pasteboard.is_null() || udmf.is_null() || pixelmap.is_null() {
        super::vk::log("[gpui_ohos] 剪贴板函数表：pasteboard、udmf、pixelmap 三者之一打不开");
        return None;
    }
    macro_rules! sym {
        ($handle:expr, $name:literal, $ty:ty) => {{
            let p = symbol($handle, $name);
            if p.is_null() {
                super::vk::log(&format!("[gpui_ohos] 剪贴板函数表缺少符号 {}", $name));
                return None;
            }
            // SAFETY: 符号来自对应的系统库，类型按头文件声明。
            unsafe { std::mem::transmute::<*mut c_void, $ty>(p) }
        }};
    }
    Some(ClipboardFns {
        pb_create: sym!(pasteboard, "OH_Pasteboard_Create", PbCreate),
        pb_destroy: sym!(pasteboard, "OH_Pasteboard_Destroy", PbDestroy),
        pb_get_data: sym!(pasteboard, "OH_Pasteboard_GetData", PbGetData),
        pb_set_data: sym!(pasteboard, "OH_Pasteboard_SetData", PbSetData),
        data_create: sym!(udmf, "OH_UdmfData_Create", DataCreate),
        data_destroy: sym!(udmf, "OH_UdmfData_Destroy", DataDestroy),
        data_add_record: sym!(udmf, "OH_UdmfData_AddRecord", DataAddRecord),
        data_get_records: sym!(udmf, "OH_UdmfData_GetRecords", DataGetRecords),
        record_create: sym!(udmf, "OH_UdmfRecord_Create", RecordCreate),
        record_destroy: sym!(udmf, "OH_UdmfRecord_Destroy", RecordDestroy),
        record_add_plain_text: sym!(udmf, "OH_UdmfRecord_AddPlainText", RecordAddPlainText),
        record_add_html: sym!(udmf, "OH_UdmfRecord_AddHtml", RecordAddHtml),
        record_add_pixel_map: sym!(udmf, "OH_UdmfRecord_AddPixelMap", RecordAddPixelMap),
        record_get_plain_text: sym!(udmf, "OH_UdmfRecord_GetPlainText", RecordGetPlainText),
        record_get_html: sym!(udmf, "OH_UdmfRecord_GetHtml", RecordGetHtml),
        record_get_pixel_map: sym!(udmf, "OH_UdmfRecord_GetPixelMap", RecordGetPixelMap),
        uds_plain_create: sym!(udmf, "OH_UdsPlainText_Create", UdsPlainCreate),
        uds_plain_destroy: sym!(udmf, "OH_UdsPlainText_Destroy", UdsPlainDestroy),
        uds_plain_set_content: sym!(udmf, "OH_UdsPlainText_SetContent", UdsPlainSetContent),
        uds_plain_get_content: sym!(udmf, "OH_UdsPlainText_GetContent", UdsPlainGetContent),
        uds_html_create: sym!(udmf, "OH_UdsHtml_Create", UdsHtmlCreate),
        uds_html_destroy: sym!(udmf, "OH_UdsHtml_Destroy", UdsHtmlDestroy),
        uds_html_set_content: sym!(udmf, "OH_UdsHtml_SetContent", UdsHtmlSetContent),
        uds_html_get_content: sym!(udmf, "OH_UdsHtml_GetContent", UdsHtmlGetContent),
        uds_pixel_map_create: sym!(udmf, "OH_UdsPixelMap_Create", UdsPixelMapCreate),
        uds_pixel_map_destroy: sym!(udmf, "OH_UdsPixelMap_Destroy", UdsPixelMapDestroy),
        uds_pixel_map_set_pixel_map: sym!(
            udmf,
            "OH_UdsPixelMap_SetPixelMap",
            UdsPixelMapSetPixelMap
        ),
        uds_pixel_map_get_pixel_map: sym!(
            udmf,
            "OH_UdsPixelMap_GetPixelMap",
            UdsPixelMapGetPixelMap
        ),
        pixelmap_create: sym!(pixelmap, "OH_PixelmapNative_CreatePixelmap", PixelmapCreate),
        pixelmap_read_pixels: sym!(pixelmap, "OH_PixelmapNative_ReadPixels", PixelmapReadPixels),
        pixelmap_get_image_info: sym!(
            pixelmap,
            "OH_PixelmapNative_GetImageInfo",
            PixelmapGetImageInfo
        ),
        pixelmap_destroy: sym!(pixelmap, "OH_PixelmapNative_Destroy", PixelmapDestroy),
        options_create: sym!(
            pixelmap,
            "OH_PixelmapInitializationOptions_Create",
            OptionsCreate
        ),
        options_release: sym!(
            pixelmap,
            "OH_PixelmapInitializationOptions_Release",
            OptionsRelease
        ),
        options_set_width: sym!(
            pixelmap,
            "OH_PixelmapInitializationOptions_SetWidth",
            OptionsSetWidth
        ),
        options_set_height: sym!(
            pixelmap,
            "OH_PixelmapInitializationOptions_SetHeight",
            OptionsSetHeight
        ),
        options_set_pixel_format: sym!(
            pixelmap,
            "OH_PixelmapInitializationOptions_SetPixelFormat",
            OptionsSetPixelFormat
        ),
        options_set_src_pixel_format: sym!(
            pixelmap,
            "OH_PixelmapInitializationOptions_SetSrcPixelFormat",
            OptionsSetSrcPixelFormat
        ),
        options_set_editable: sym!(
            pixelmap,
            "OH_PixelmapInitializationOptions_SetEditable",
            OptionsSetEditable
        ),
        image_info_create: sym!(pixelmap, "OH_PixelmapImageInfo_Create", ImageInfoCreate),
        image_info_release: sym!(pixelmap, "OH_PixelmapImageInfo_Release", ImageInfoRelease),
        image_info_get_width: sym!(pixelmap, "OH_PixelmapImageInfo_GetWidth", ImageInfoGetWidth),
        image_info_get_height: sym!(
            pixelmap,
            "OH_PixelmapImageInfo_GetHeight",
            ImageInfoGetHeight
        ),
        image_info_get_row_stride: sym!(
            pixelmap,
            "OH_PixelmapImageInfo_GetRowStride",
            ImageInfoGetRowStride
        ),
        image_info_get_pixel_format: sym!(
            pixelmap,
            "OH_PixelmapImageInfo_GetPixelFormat",
            ImageInfoGetPixelFormat
        ),
    })
}

fn fns() -> Option<&'static ClipboardFns> {
    FNS.get_or_init(load).as_ref()
}

#[link(name = "ability_access_control")]
unsafe extern "C" {
    fn OH_AT_CheckSelfPermission(permission: *const c_char) -> bool;
}

const READ_PASTEBOARD_PERMISSION: &CStr = c"ohos.permission.READ_PASTEBOARD";

pub(crate) fn read_permission_granted() -> bool {
    // SAFETY: the permission string is static and the function only reads it.
    unsafe { OH_AT_CheckSelfPermission(READ_PASTEBOARD_PERMISSION.as_ptr()) }
}

/// 把字符串内容读出来；内容指针归 UDS 对象持有，调用方在释放之前读完。
unsafe fn text_of(content: *const c_char) -> Option<String> {
    if content.is_null() {
        return None;
    }
    // SAFETY: 非空时是 NUL 结尾的字符串，归调用方传进来的 UDS 持有。
    unsafe { CStr::from_ptr(content) }
        .to_str()
        .ok()
        .map(str::to_string)
}

/// 从系统剪贴板读出文本、HTML 与图片。
pub fn read_item() -> Option<ClipboardItem> {
    if !read_permission_granted() {
        return None;
    }
    let f = fns()?;
    // SAFETY: 函数表里的符号都已取到，指针只在本次调用期间使用。
    unsafe { read_with(f) }
}

unsafe fn read_with(f: &ClipboardFns) -> Option<ClipboardItem> {
    // SAFETY: pb_create 返回对象由本函数释放。
    let pasteboard = unsafe { (f.pb_create)() };
    if pasteboard.is_null() {
        super::vk::log("[gpui_ohos] 剪贴板读取：OH_Pasteboard_Create 失败");
        return None;
    }
    let mut status: c_int = 0;
    // SAFETY: pasteboard 有效，status 是输出参数。
    let data = unsafe { (f.pb_get_data)(pasteboard, &mut status) };
    if data.is_null() {
        super::vk::log(&format!(
            "[gpui_ohos] pasteboard read failed status={status} (ACL?)"
        ));
        // SAFETY: pasteboard 由本函数创建。
        unsafe { (f.pb_destroy)(pasteboard) };
        return None;
    }
    // SAFETY: data 归本函数释放，解析只读它。
    let item = unsafe { read_data(f, data) };
    // SAFETY: data 由 pb_get_data 交出，由本函数销毁；pasteboard 同理。
    unsafe {
        (f.data_destroy)(data);
        (f.pb_destroy)(pasteboard);
    }
    item
}

unsafe fn read_data(f: &ClipboardFns, data: *mut c_void) -> Option<ClipboardItem> {
    let mut count: u32 = 0;
    // SAFETY: data 有效，count 是输出参数；记录数组归 data 持有，不单独释放。
    let records = unsafe { (f.data_get_records)(data, &mut count) };
    if records.is_null() {
        super::vk::log("[gpui_ohos] 剪贴板读取：OH_UdmfData_GetRecords 没有记录");
        return None;
    }
    let mut text = String::new();
    let mut html: Option<String> = None;
    let mut images: Vec<ClipboardEntry> = Vec::new();
    for index in 0..count as usize {
        // SAFETY: index 在 count 个记录之内。
        let record = unsafe { *records.add(index) };
        if record.is_null() {
            continue;
        }
        // SAFETY: 每种 UDS 对象都在本段创建与销毁。
        unsafe {
            let plain = (f.uds_plain_create)();
            if !plain.is_null() {
                if (f.record_get_plain_text)(record, plain) == 0 {
                    if let Some(value) = text_of((f.uds_plain_get_content)(plain)) {
                        text.push_str(&value);
                    }
                }
                (f.uds_plain_destroy)(plain);
            }
            let html_uds = (f.uds_html_create)();
            if !html_uds.is_null() {
                if (f.record_get_html)(record, html_uds) == 0 && html.is_none() {
                    if let Some(value) = text_of((f.uds_html_get_content)(html_uds)) {
                        if !value.is_empty() {
                            html = Some(value);
                        }
                    }
                }
                (f.uds_html_destroy)(html_uds);
            }
            let pixel_map_uds = (f.uds_pixel_map_create)();
            if !pixel_map_uds.is_null() {
                if (f.record_get_pixel_map)(record, pixel_map_uds) == 0 {
                    if let Some(image) = read_image(f, pixel_map_uds) {
                        images.push(ClipboardEntry::Image(image));
                    }
                }
                (f.uds_pixel_map_destroy)(pixel_map_uds);
            }
        }
    }
    let mut entries: Vec<ClipboardEntry> = Vec::new();
    if !text.is_empty() {
        entries.push(ClipboardEntry::String(ClipboardString {
            text,
            metadata: html,
        }));
    }
    entries.extend(images);
    if entries.is_empty() {
        return None;
    }
    Some(ClipboardItem { entries })
}

/// 把剪贴板条目的每一项写进一条 UDMF 记录。
pub fn write_item(item: &ClipboardItem) -> bool {
    let Some(f) = fns() else {
        return false;
    };
    // SAFETY: 函数表里的符号都已取到，指针只在本次调用期间使用。
    unsafe { write_with(f, item) }
}

unsafe fn write_with(f: &ClipboardFns, item: &ClipboardItem) -> bool {
    // SAFETY: 三个对象都由本函数创建与销毁。
    let pasteboard = unsafe { (f.pb_create)() };
    // SAFETY: 同上。
    let data = unsafe { (f.data_create)() };
    // SAFETY: 同上。
    let record = unsafe { (f.record_create)() };
    if pasteboard.is_null() || data.is_null() || record.is_null() {
        super::vk::log("[gpui_ohos] 剪贴板写入：创建 pasteboard、data 或 record 失败");
        // SAFETY: 只释放非空对象。
        unsafe {
            if !record.is_null() {
                (f.record_destroy)(record);
            }
            if !data.is_null() {
                (f.data_destroy)(data);
            }
            if !pasteboard.is_null() {
                (f.pb_destroy)(pasteboard);
            }
        }
        return false;
    }
    let mut ok = true;
    for entry in item.entries() {
        // SAFETY: record 由本函数创建，entry 的生命周期覆盖本次调用。
        let added = unsafe { add_entry(f, record, entry) };
        if !added {
            ok = false;
            break;
        }
    }
    if ok {
        // SAFETY: data、record 有效；OH_Pasteboard_SetData 是最后一步。
        unsafe {
            ok = (f.data_add_record)(data, record) == 0 && (f.pb_set_data)(pasteboard, data) == 0;
        }
        if !ok {
            super::vk::log("[gpui_ohos] 剪贴板写入：添加记录或交给系统剪贴板失败");
        }
    }
    // SAFETY: 三个对象都由本函数创建，数据已交给系统或失败丢弃。
    unsafe {
        (f.record_destroy)(record);
        (f.data_destroy)(data);
        (f.pb_destroy)(pasteboard);
    }
    ok
}

unsafe fn add_entry(f: &ClipboardFns, record: *mut c_void, entry: &ClipboardEntry) -> bool {
    match entry {
        ClipboardEntry::String(string) => unsafe { add_string(f, record, string) },
        ClipboardEntry::Image(image) => unsafe { add_image(f, record, image) },
        ClipboardEntry::ExternalPaths(paths) => {
            let joined = paths
                .paths()
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect::<Vec<String>>()
                .join("\n");
            // SAFETY: record 有效，joined 在本次调用期间有效。
            unsafe { add_plain_text(f, record, &joined) }
        }
    }
}

unsafe fn add_string(f: &ClipboardFns, record: *mut c_void, string: &ClipboardString) -> bool {
    // SAFETY: record 有效，text 在本次调用期间有效。
    let added = unsafe { add_plain_text(f, record, &string.text) };
    if !added {
        return false;
    }
    let Some(metadata) = string.metadata.as_ref() else {
        return true;
    };
    // SAFETY: record 有效，metadata 在本次调用期间有效。
    unsafe { add_html(f, record, metadata) }
}

unsafe fn add_plain_text(f: &ClipboardFns, record: *mut c_void, text: &str) -> bool {
    let Ok(content) = CString::new(text) else {
        super::vk::log("[gpui_ohos] 剪贴板写入：文本里有 NUL 字符");
        return false;
    };
    // SAFETY: uds 由本函数创建与销毁。
    let uds = unsafe { (f.uds_plain_create)() };
    if uds.is_null() {
        super::vk::log("[gpui_ohos] 剪贴板写入：OH_UdsPlainText_Create 失败");
        return false;
    }
    // SAFETY: uds、record 有效，content 是 NUL 结尾字符串。
    let ok = unsafe {
        (f.uds_plain_set_content)(uds, content.as_ptr()) == 0
            && (f.record_add_plain_text)(record, uds) == 0
    };
    // SAFETY: uds 由本函数创建。
    unsafe { (f.uds_plain_destroy)(uds) };
    if !ok {
        super::vk::log("[gpui_ohos] 剪贴板写入：设置或添加纯文本失败");
    }
    ok
}

unsafe fn add_html(f: &ClipboardFns, record: *mut c_void, html: &str) -> bool {
    let Ok(content) = CString::new(html) else {
        super::vk::log("[gpui_ohos] 剪贴板写入：HTML 里有 NUL 字符");
        return false;
    };
    // SAFETY: uds 由本函数创建与销毁。
    let uds = unsafe { (f.uds_html_create)() };
    if uds.is_null() {
        super::vk::log("[gpui_ohos] 剪贴板写入：OH_UdsHtml_Create 失败");
        return false;
    }
    // SAFETY: uds、record 有效，content 是 NUL 结尾字符串。
    let ok = unsafe {
        (f.uds_html_set_content)(uds, content.as_ptr()) == 0
            && (f.record_add_html)(record, uds) == 0
    };
    // SAFETY: uds 由本函数创建。
    unsafe { (f.uds_html_destroy)(uds) };
    if !ok {
        super::vk::log("[gpui_ohos] 剪贴板写入：设置或添加 HTML 失败");
    }
    ok
}

/// 图片类型是开放的字符串，认不出来的类型写不进粘贴板。
fn image_format_of(format: &ImageFormat) -> Option<image::ImageFormat> {
    match format.mime_type() {
        "image/png" => Some(image::ImageFormat::Png),
        "image/jpeg" => Some(image::ImageFormat::Jpeg),
        "image/webp" => Some(image::ImageFormat::WebP),
        "image/gif" => Some(image::ImageFormat::Gif),
        "image/svg+xml" => None,
        "image/bmp" => Some(image::ImageFormat::Bmp),
        "image/tiff" => Some(image::ImageFormat::Tiff),
        "image/ico" => Some(image::ImageFormat::Ico),
        "image/x-portable-anymap" => Some(image::ImageFormat::Pnm),
        other => {
            super::vk::log(&format!("[gpui_ohos] 剪贴板写入：不支持的图片类型 {other}"));
            None
        }
    }
}

unsafe fn configure_options(
    f: &ClipboardFns,
    options: *mut c_void,
    width: u32,
    height: u32,
    pixel_format: c_int,
    src_pixel_format: c_int,
    editable: bool,
) -> bool {
    // SAFETY: options 是 options_create 得到的有效对象。
    unsafe {
        (f.options_set_width)(options, width) == 0
            && (f.options_set_height)(options, height) == 0
            && (f.options_set_pixel_format)(options, pixel_format) == 0
            && (f.options_set_src_pixel_format)(options, src_pixel_format) == 0
            && (f.options_set_editable)(options, editable) == 0
    }
}

unsafe fn add_image(f: &ClipboardFns, record: *mut c_void, image: &Image) -> bool {
    let Some(format) = image_format_of(&image.format) else {
        super::vk::log("[gpui_ohos] 剪贴板写入：SVG 图片不能写成像素图");
        return false;
    };
    let Ok(decoded) = image::load_from_memory_with_format(image.bytes(), format) else {
        super::vk::log("[gpui_ohos] 剪贴板写入：图片解码失败");
        return false;
    };
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    let pixels = rgba.into_raw();
    // SAFETY: options 由本函数创建与释放。
    let mut options: *mut c_void = null_mut();
    if unsafe { (f.options_create)(&mut options) } != 0 || options.is_null() {
        super::vk::log("[gpui_ohos] 剪贴板写入：OH_PixelmapInitializationOptions_Create 失败");
        return false;
    }
    // SAFETY: options 有效。
    let configured = unsafe {
        configure_options(
            f,
            options,
            width,
            height,
            PIXEL_FORMAT_RGBA_8888,
            PIXEL_FORMAT_RGBA_8888,
            false,
        )
    };
    if !configured {
        super::vk::log("[gpui_ohos] 剪贴板写入：像素图初始化参数被拒绝");
        // SAFETY: options 由本函数创建。
        unsafe { (f.options_release)(options) };
        return false;
    }
    // SAFETY: pixels 覆盖整个 RGBA 缓冲区，生命周期覆盖 CreatedPixelmap 调用。
    let mut pixelmap: *mut c_void = null_mut();
    let made = unsafe {
        (f.pixelmap_create)(
            pixels.as_ptr() as *mut u8,
            pixels.len(),
            options,
            &mut pixelmap,
        )
    };
    // SAFETY: options 由本函数创建。
    unsafe { (f.options_release)(options) };
    if made != 0 || pixelmap.is_null() {
        super::vk::log(&format!(
            "[gpui_ohos] 剪贴板写入：OH_PixelmapNative_CreatePixelmap 失败 code={made}"
        ));
        return false;
    }
    // SAFETY: uds 由本函数创建与销毁。
    let uds = unsafe { (f.uds_pixel_map_create)() };
    if uds.is_null() {
        super::vk::log("[gpui_ohos] 剪贴板写入：OH_UdsPixelMap_Create 失败");
        // SAFETY: pixelmap 由本函数创建。
        unsafe { (f.pixelmap_destroy)(&mut pixelmap) };
        return false;
    }
    // SAFETY: uds、pixelmap、record 都有效。
    let ok = unsafe {
        (f.uds_pixel_map_set_pixel_map)(uds, pixelmap) == 0
            && (f.record_add_pixel_map)(record, uds) == 0
    };
    // SAFETY: uds、pixelmap 由本函数创建；record 持有 UDS 内容的引用。
    unsafe {
        (f.uds_pixel_map_destroy)(uds);
        (f.pixelmap_destroy)(&mut pixelmap);
    }
    if !ok {
        super::vk::log("[gpui_ohos] 剪贴板写入：设置或添加像素图失败");
    }
    ok
}

unsafe fn read_image(f: &ClipboardFns, uds: *mut c_void) -> Option<Image> {
    // SAFETY: options 由本函数创建与释放。
    let mut options: *mut c_void = null_mut();
    if unsafe { (f.options_create)(&mut options) } != 0 || options.is_null() {
        super::vk::log("[gpui_ohos] 剪贴板读取：OH_PixelmapInitializationOptions_Create 失败");
        return None;
    }
    // SAFETY: options 有效。GetPixelMap 把像素图内容写进调用方交出的 OH_PixelmapNative 对象，
    // 所以先造一个 1×1 的对象当载体，它的内容随后被覆盖。
    let configured = unsafe {
        configure_options(
            f,
            options,
            1,
            1,
            PIXEL_FORMAT_RGBA_8888,
            PIXEL_FORMAT_RGBA_8888,
            true,
        )
    };
    if !configured {
        super::vk::log("[gpui_ohos] 剪贴板读取：载体像素图初始化参数被拒绝");
        // SAFETY: options 由本函数创建。
        unsafe { (f.options_release)(options) };
        return None;
    }
    let carrier = [0u8; 4];
    let mut pixelmap: *mut c_void = null_mut();
    // SAFETY: carrier 覆盖 1×1 的 RGBA 缓冲区，options 有效，pixelmap 是输出参数。
    let made = unsafe {
        (f.pixelmap_create)(
            carrier.as_ptr() as *mut u8,
            carrier.len(),
            options,
            &mut pixelmap,
        )
    };
    // SAFETY: options 由本函数创建。
    unsafe { (f.options_release)(options) };
    if made != 0 || pixelmap.is_null() {
        super::vk::log(&format!(
            "[gpui_ohos] 剪贴板读取：载体像素图 OH_PixelmapNative_CreatePixelmap 失败 code={made}"
        ));
        return None;
    }
    // SAFETY: uds 有效，pixelmap 是一个 OH_PixelmapNative 对象，GetPixelMap 把内容写进它。
    unsafe { (f.uds_pixel_map_get_pixel_map)(uds, pixelmap) };
    // SAFETY: info 由本函数创建与释放。
    let mut info: *mut c_void = null_mut();
    if unsafe { (f.image_info_create)(&mut info) } != 0 || info.is_null() {
        super::vk::log("[gpui_ohos] 剪贴板读取：OH_PixelmapImageInfo_Create 失败");
        // SAFETY: pixelmap 由本函数创建。
        unsafe { (f.pixelmap_destroy)(&mut pixelmap) };
        return None;
    }
    // SAFETY: info 由本函数创建。
    let info_read = unsafe { (f.pixelmap_get_image_info)(pixelmap, info) };
    if info_read != 0 {
        super::vk::log(&format!(
            "[gpui_ohos] 剪贴板读取：OH_PixelmapNative_GetImageInfo 失败 code={info_read}"
        ));
        // SAFETY: info、pixelmap 由本函数创建。
        unsafe {
            (f.image_info_release)(info);
            (f.pixelmap_destroy)(&mut pixelmap);
        }
        return None;
    }
    // SAFETY: info 有效，四个字段是输出参数。
    let result = unsafe { read_pixelmap_data(f, pixelmap, info) };
    // SAFETY: info、pixelmap 由本函数创建。
    unsafe {
        (f.image_info_release)(info);
        (f.pixelmap_destroy)(&mut pixelmap);
    }
    result
}

unsafe fn read_pixelmap_data(
    f: &ClipboardFns,
    pixelmap: *mut c_void,
    info: *mut c_void,
) -> Option<Image> {
    let mut width: u32 = 0;
    let mut height: u32 = 0;
    let mut row_stride: u32 = 0;
    let mut pixel_format: c_int = 0;
    // SAFETY: info 有效，四个输出参数都是本函数的局部变量。
    let read = unsafe {
        (f.image_info_get_width)(info, &mut width) == 0
            && (f.image_info_get_height)(info, &mut height) == 0
            && (f.image_info_get_row_stride)(info, &mut row_stride) == 0
            && (f.image_info_get_pixel_format)(info, &mut pixel_format) == 0
    };
    if !read || width == 0 || height == 0 {
        super::vk::log("[gpui_ohos] 剪贴板读取：像素图宽高或格式读不到");
        return None;
    }
    if pixel_format != PIXEL_FORMAT_RGBA_8888 && pixel_format != PIXEL_FORMAT_BGRA_8888 {
        super::vk::log(&format!(
            "[gpui_ohos] 剪贴板读取：像素格式 {pixel_format} 不是 RGBA 或 BGRA，跳过"
        ));
        return None;
    }
    let tight_row = width.checked_mul(4)?;
    // ReadPixels 写回的是去掉行尾填充的紧凑数据（image_framework 的 PixelMap::ReadPixels），
    // 但大小门槛按分配量（行跨 × 高度）比较；这里按含填充的分配量开缓冲区，读出来
    // 之后按紧凑行解析。
    let stride = if row_stride == 0 {
        tight_row
    } else {
        row_stride.max(tight_row)
    };
    let length = (stride as usize).checked_mul(height as usize)?;
    let mut buffer = vec![0u8; length];
    let mut buffer_size = length;
    // SAFETY: pixelmap 有效，buffer 有一整个 stride×height 的空间。
    let code = unsafe { (f.pixelmap_read_pixels)(pixelmap, buffer.as_mut_ptr(), &mut buffer_size) };
    if code != 0 {
        super::vk::log(&format!(
            "[gpui_ohos] 剪贴板读取：OH_PixelmapNative_ReadPixels 失败 code={code}"
        ));
        return None;
    }
    let tight_length = (tight_row as usize).checked_mul(height as usize)?;
    let packed = buffer.get(..tight_length)?;
    let mut rgba = Vec::with_capacity(tight_length);
    for pixel in packed.chunks_exact(4) {
        if pixel_format == PIXEL_FORMAT_BGRA_8888 {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        } else {
            rgba.extend_from_slice(pixel);
        }
    }
    let Some(pixels) = image::RgbaImage::from_raw(width, height, rgba) else {
        super::vk::log("[gpui_ohos] 剪贴板读取：RGBA 缓冲区与宽高不符");
        return None;
    };
    let mut bytes: Vec<u8> = Vec::new();
    {
        use image::ImageEncoder as _;
        let encoder = image::codecs::png::PngEncoder::new(&mut bytes);
        let encoded = encoder.write_image(
            pixels.as_raw(),
            width,
            height,
            image::ExtendedColorType::Rgba8,
        );
        if encoded.is_err() {
            super::vk::log("[gpui_ohos] 剪贴板读取：PNG 编码失败");
            return None;
        }
    }
    Some(Image::from_bytes(ImageFormat::PNG, bytes))
}
