//! 进程环境的读取与写入。

use std::ffi::CString;

/// 一个环境变量的值；没有时给 None。
pub fn environment(name: &[u8]) -> Option<String> {
    let Ok(key) = CString::new(name) else {
        return None;
    };
    // SAFETY: key 是本进程里刚建好的 C 字符串。
    let value = unsafe { libc::getenv(key.as_ptr()) };
    if value.is_null() {
        return None;
    }
    // SAFETY: 非空时指向进程环境里那一格的 C 字符串。
    Some(
        unsafe { std::ffi::CStr::from_ptr(value) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// 写一个环境变量，覆盖已有的那个。
pub fn set_environment(name: &[u8], value: &[u8]) -> bool {
    let (Ok(key), Ok(text)) = (CString::new(name), CString::new(value)) else {
        return false;
    };
    // SAFETY: 两个名字都是本进程里刚建好的 C 字符串。
    unsafe { libc::setenv(key.as_ptr(), text.as_ptr(), 1) == 0 }
}
