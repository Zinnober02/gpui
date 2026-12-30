//! 应用的环境：沙箱根目录与 git 需要的配置。

use std::os::unix::ffi::OsStrExt as _;

use crate::ohos::napi::log;

/// 记下沙箱根目录，并让子进程看到 git 需要的配置。
pub fn set_root_dir(path: &str) {
    log::info(log::Component::Env, &format!("setRootDir {path}"));
    crate::ohos::set_root_dir(path);
    let root = std::path::Path::new(std::ffi::OsStr::from_bytes(path.as_bytes()));
    if let Err(error) = std::env::set_current_dir(root) {
        log::error(
            log::Component::Env,
            &format!("cannot make {} the working directory: {error}", root.display()),
        );
    }
    // SAFETY: 页面报上根目录时还没有别的线程读环境。
    unsafe { std::env::set_var("PWD", root) };
    set_environment(b"GIT_CONFIG_COUNT", b"1");
    set_environment(b"GIT_CONFIG_KEY_0", b"safe.directory");
    set_environment(b"GIT_CONFIG_VALUE_0", b"*");
    let home = crate::ohos::napi::env::environment(b"HOME");
    log::info(
        log::Component::Env,
        &format!("setRootDir HOME={}", home.as_deref().unwrap_or("(unset)")),
    );
}

fn set_environment(name: &[u8], value: &[u8]) {
    if !crate::ohos::napi::env::set_environment(name, value) {
        log::warn(
            log::Component::Env,
            &format!("cannot set {}", String::from_utf8_lossy(name)),
        );
    }
}
