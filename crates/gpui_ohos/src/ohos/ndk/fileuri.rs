//! 路径与 URI 换算的 NDK 接口（oh_file_uri.h）。

use std::os::raw::{c_char, c_int};

#[link(name = "ohfileuri")]
unsafe extern "C" {
    pub fn OH_FileUri_GetUriFromPath(
        path: *const c_char,
        length: u32,
        result: *mut *mut c_char,
    ) -> c_int;
    pub fn OH_FileUri_GetPathFromUri(
        uri: *const c_char,
        length: u32,
        result: *mut *mut c_char,
    ) -> c_int;
}
