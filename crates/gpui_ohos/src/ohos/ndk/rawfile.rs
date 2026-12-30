//! rawfile 的 NDK 接口（rawfile/raw_file.h 与 rawfile/raw_file_manager.h）。

use std::os::raw::{c_char, c_int, c_long, c_void};

/// NativeResourceManager：JavaScript ResourceManager 的 native 封装。
#[repr(C)]
pub struct NativeResourceManager {
    _unused: [u8; 0],
}

/// RawFile：一个已经打开的 rawfile。
#[repr(C)]
pub struct RawFile {
    _unused: [u8; 0],
}

#[link(name = "rawfile.z")]
unsafe extern "C" {
    pub fn OH_ResourceManager_InitNativeResourceManager(
        env: *mut c_void,
        js_resource_manager: *mut c_void,
    ) -> *mut NativeResourceManager;
    pub fn OH_ResourceManager_ReleaseNativeResourceManager(resource_manager: *mut NativeResourceManager);
    pub fn OH_ResourceManager_OpenRawFile(
        resource_manager: *const NativeResourceManager,
        file_name: *const c_char,
    ) -> *mut RawFile;
    pub fn OH_ResourceManager_GetRawFileSize(raw_file: *mut RawFile) -> c_long;
    pub fn OH_ResourceManager_ReadRawFile(
        raw_file: *const RawFile,
        buffer: *mut c_void,
        length: usize,
    ) -> c_int;
    pub fn OH_ResourceManager_CloseRawFile(raw_file: *mut RawFile);
}
