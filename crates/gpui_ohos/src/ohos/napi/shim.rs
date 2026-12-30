//! 把同目录的 liburing_shim.so 写进 LD_PRELOAD。
//!
//! 应用的 seccomp 策略拒绝 io_uring_setup，libuv 建事件循环时却无条件探测它，于是应用里
//! 任何 node 脚本都会在那一刻被 SIGSYS 杀掉。LD_PRELOAD 只影响之后 exec 的子进程。

use std::ffi::{CStr, CString, OsStr};
use std::os::raw::c_void;
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;

use super::env;
use super::log;

/// 同一目录下的拦截层名字。
const SHIM_NAME: &[u8] = b"liburing_shim.so";

/// 本库自己的路径。dladdr 收一个地址，这里给它一个本库里的函数。
fn own_path() -> Option<Vec<u8>> {
    let mut info = libc::Dl_info {
        dli_fname: core::ptr::null(),
        dli_fbase: core::ptr::null_mut(),
        dli_sname: core::ptr::null(),
        dli_saddr: core::ptr::null_mut(),
    };
    let address = install as *const () as *const c_void;
    // SAFETY: 地址在本库的代码段里，info 是按 NDK 的布局给出的结构。
    let found = unsafe { libc::dladdr(address, &mut info) };
    if found == 0 || info.dli_fname.is_null() {
        log::line(
            log::Component::Shim,
            log::Level::Error,
            "dladdr reported no path for this library",
        );
        return None;
    }
    // SAFETY: dladdr 成功时 filename 指向一个 NUL 结尾的路径，且活到进程结束。
    let path = unsafe { CStr::from_ptr(info.dli_fname) };
    Some(path.to_bytes().to_vec())
}

/// 去掉文件名那一段，留下目录（含结尾的斜杠）。没有斜杠说明这个路径没有目录。
fn directory_of(path: &[u8]) -> Option<&[u8]> {
    let slash = path.iter().rposition(|byte| *byte == b'/')?;
    Some(&path[..=slash])
}

/// 本库所在的目录：随包的程序与同目录的拦截层都在这一层。
pub fn library_dir() -> Option<PathBuf> {
    let own = own_path()?;
    let Some(directory) = directory_of(&own) else {
        log::line(
            log::Component::Shim,
            log::Level::Error,
            &format!("{} has no directory", String::from_utf8_lossy(&own)),
        );
        return None;
    };
    // directory_of 把结尾的斜杠也留在里面，PATH 的项不带它。
    let directory = directory
        .strip_suffix(b"/")
        .filter(|rest| !rest.is_empty())?;
    Some(PathBuf::from(OsStr::from_bytes(directory)))
}

/// 已有 LD_PRELOAD 时用冒号合并，空值当作没有。
fn set_preload(path: &[u8]) -> bool {
    let existing = env::environment(b"LD_PRELOAD").unwrap_or_default();
    let mut merged = path.to_vec();
    if !existing.is_empty() {
        merged.push(b':');
        merged.extend_from_slice(existing.as_bytes());
    }
    env::set_environment(b"LD_PRELOAD", &merged)
}

/// 库加载时就跑：shim 缺失只记一行日志，应用照旧能起来。
pub fn install() {
    let Some(directory) = library_dir() else {
        return;
    };
    let shim = directory.join(OsStr::from_bytes(SHIM_NAME));
    let shim_bytes = shim.as_os_str().as_bytes();
    let Ok(shim_c) = CString::new(shim_bytes) else {
        return;
    };
    // SAFETY: shim_c 是本进程里刚建好的 C 字符串。
    if unsafe { libc::access(shim_c.as_ptr(), libc::R_OK) } != 0 {
        log::line(
            log::Component::Shim,
            log::Level::Error,
            &format!(
                "{} is missing, node children keep the sandbox default errno",
                shim.display()
            ),
        );
        return;
    }
    if set_preload(shim_bytes) {
        log::line(
            log::Component::Shim,
            log::Level::Info,
            &format!("children preload {}", shim.display()),
        );
    }
}
