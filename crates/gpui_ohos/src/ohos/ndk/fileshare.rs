//! 文件授权的 NDK 接口（oh_file_share.h）。

use std::os::raw::{c_char, c_int};

pub const OPERATION_MODE_READ: u32 = 1;
pub const OPERATION_MODE_WRITE: u32 = 2;
pub const OPERATION_MODE_CREATE: u32 = 4;
pub const OPERATION_MODE_DELETE: u32 = 8;
pub const OPERATION_MODE_RENAME: u32 = 16;

/// FileShare_PolicyInfo。
#[repr(C)]
pub struct FileSharePolicyInfo {
    pub uri: *mut c_char,
    pub length: u32,
    pub operation_mode: u32,
}

/// FileShare_PolicyErrorResult。
#[repr(C)]
pub struct FileSharePolicyErrorResult {
    pub uri: *mut c_char,
    pub code: c_int,
    pub message: *mut c_char,
}

#[link(name = "ohfileshare")]
unsafe extern "C" {
    pub fn OH_FileShare_PersistPermission(
        policies: *const FileSharePolicyInfo,
        policy_num: u32,
        result: *mut *mut FileSharePolicyErrorResult,
        result_num: *mut u32,
    ) -> c_int;
    pub fn OH_FileShare_ActivatePermission(
        policies: *const FileSharePolicyInfo,
        policy_num: u32,
        result: *mut *mut FileSharePolicyErrorResult,
        result_num: *mut u32,
    ) -> c_int;
    pub fn OH_FileShare_CheckPersistentPermission(
        policies: *const FileSharePolicyInfo,
        policy_num: u32,
        result: *mut *mut FileSharePolicyErrorResult,
        result_num: *mut u32,
    ) -> c_int;
    pub fn OH_FileShare_ReleasePolicyErrorResult(
        error_result: *mut FileSharePolicyErrorResult,
        result_num: u32,
    );
}
