//! 文件系统与授权：std::fs 做操作，OH_FileShare 管授权，OH_FileUri 换 URI，
//! preferences 的同步接口保存授权表。异步入口把阻塞的工作交给 gpui 的后台线程池。

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::os::fd::IntoRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, OnceLock};

use futures::future::BoxFuture;

use crate::ohos::app;
use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::module;
use crate::ohos::js::object::JsObject;
use crate::ohos::js::value::JsValue;
use crate::ohos::ndk::fileshare::{
    FileSharePolicyErrorResult, FileSharePolicyInfo, OH_FileShare_ActivatePermission,
    OH_FileShare_PersistPermission, OH_FileShare_ReleasePolicyErrorResult,
    OPERATION_MODE_CREATE, OPERATION_MODE_DELETE, OPERATION_MODE_READ, OPERATION_MODE_RENAME,
    OPERATION_MODE_WRITE,
};
use crate::ohos::types::{FileMetadata, OpenMode, PlatformError};

/// 偏好的存储名。
const PREF_STORE: &str = "gpui_ohos_prefs";
/// 授权表的键。
const PREF_GRANTS: &str = "grant_roots";
/// 恢复目录的 URI：授权表里没有可恢复的根时，从这个键收进授权表。
const PREF_LAST_FOLDER: &str = "last_folder";

/// 读写两个模式。
const READ_WRITE_MODE: u32 = OPERATION_MODE_READ | OPERATION_MODE_WRITE;
/// 目录根要的完整模式。
const DIRECTORY_MODE: u32 = READ_WRITE_MODE
    | OPERATION_MODE_CREATE
    | OPERATION_MODE_DELETE
    | OPERATION_MODE_RENAME;

/// 授权表里的一条根。
#[derive(Clone, Debug)]
struct GrantRoot {
    path: String,
    uri: String,
    mode: u32,
    restore: bool,
}

struct Grants {
    loaded: bool,
    roots: Vec<GrantRoot>,
    activated: HashSet<String>,
    refused: HashMap<String, String>,
}

static GRANTS: OnceLock<Mutex<Grants>> = OnceLock::new();

fn grants() -> MutexGuard<'static, Grants> {
    GRANTS
        .get_or_init(|| {
            Mutex::new(Grants {
                loaded: false,
                roots: Vec::new(),
                activated: HashSet::new(),
                refused: HashMap::new(),
            })
        })
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn context_object() -> Option<JsObject> {
    app::current_context()
}

fn preferences(context: &JsObject) -> Result<JsObject, PlatformError> {
    let context = context.clone();
    let env = context.env().clone();
    let inside = env.clone();
    env.run_and_wait("preferences", move || -> Result<JsObject, JsError> {
        let module = module::load(&inside, "@ohos.data.preferences")?;
        let options = JsObject::new_object(&inside)?;
        options.set_on_js_thread(calls::PROP_NAME, &JsValue::String(PREF_STORE.to_string()))?;
        match module.call_on_js_thread(
            calls::GET_PREFERENCES_SYNC,
            &[JsValue::Object(context), JsValue::Object(options)],
        )? {
            JsValue::Object(object) => Ok(object),
            other => Err(JsError::new(format!(
                "getPreferencesSync returned {other:?}"
            ))),
        }
    })
    .map_err(|error| error.into_platform("getPreferencesSync"))
}

fn preference_get(context: &JsObject, key: &str, default: JsValue) -> Option<JsValue> {
    let preferences = match preferences(context) {
        Ok(preferences) => preferences,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] preferences unavailable: {error}"));
            return None;
        }
    };
    match preferences.call(calls::GET_SYNC, &[JsValue::String(key.to_string()), default]) {
        Ok(value) => Some(value),
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] preference {key} could not be read: {error}"));
            None
        }
    }
}

fn preference_put(context: &JsObject, key: &str, value: JsValue) {
    let preferences = match preferences(context) {
        Ok(preferences) => preferences,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] preferences unavailable: {error}"));
            return;
        }
    };
    if let Err(error) = preferences.call(
        calls::PUT_SYNC,
        &[JsValue::String(key.to_string()), value],
    ) {
        crate::ohos::vk::log(&format!("[gpui_ohos] preference {key} not written: {error}"));
        return;
    }
    if let Err(error) = preferences.call(calls::FLUSH_SYNC, &[]) {
        crate::ohos::vk::log(&format!("[gpui_ohos] preference {key} not flushed: {error}"));
    }
}

/// 读一个布尔偏好。
pub fn preference_get_bool(key: &str) -> bool {
    let Some(context) = context_object() else {
        return false;
    };
    matches!(
        preference_get(&context, key, JsValue::Bool(false)),
        Some(JsValue::Bool(true))
    )
}

/// 写一个布尔偏好。
pub fn preference_put_bool(key: &str, value: bool) {
    let Some(context) = context_object() else {
        return;
    };
    preference_put(&context, key, JsValue::Bool(value));
}

fn preference_get_string(context: &JsObject, key: &str) -> String {
    match preference_get(context, key, JsValue::String(String::new())) {
        Some(JsValue::String(text)) => text,
        Some(other) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] preference {key} is {other:?}; it is read as empty"
            ));
            String::new()
        }
        None => {
            crate::ohos::vk::log(&format!("[gpui_ohos] preference {key} could not be read"));
            String::new()
        }
    }
}

fn normalised(path: &str) -> String {
    let mut value = path.to_string();
    while value.len() > 1 && value.ends_with('/') {
        value.pop();
    }
    value
}

/// 授权表的形状：`{"roots":[{"path","uri","mode","restore"}]}`，缺 path 或 uri 的行跳过。
fn parse_roots(text: &str) -> Vec<GrantRoot> {
    let document = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(document) => document,
        Err(error) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] the grant table could not be read: {error}"
            ));
            return Vec::new();
        }
    };
    let Some(rows) = document.get("roots").and_then(|value| value.as_array()) else {
        crate::ohos::vk::log("[gpui_ohos] the grant table has no roots array");
        return Vec::new();
    };
    let mut roots = Vec::new();
    for row in rows {
        let path = row.get("path").and_then(|value| value.as_str()).unwrap_or("");
        let uri = row.get("uri").and_then(|value| value.as_str()).unwrap_or("");
        if path.is_empty() || uri.is_empty() {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] a grant row without a path or a uri is skipped: {row}"
            ));
            continue;
        }
        let mode = match row.get("mode").and_then(|value| value.as_u64()) {
            Some(mode) => mode as u32,
            None => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] a grant row without a mode is skipped: {row}"
                ));
                continue;
            }
        };
        let restore = row
            .get("restore")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        roots.push(GrantRoot {
            path: normalised(path),
            uri: uri.to_string(),
            mode,
            restore,
        });
    }
    roots
}

fn load_grants(context: &JsObject) {
    let mut state = grants();
    if state.loaded {
        return;
    }
    let text = preference_get_string(context, PREF_GRANTS);
    let roots = if text.is_empty() {
        Vec::new()
    } else {
        parse_roots(&text)
    };
    state.roots = roots;
    state.loaded = true;
    let count = state.roots.len();
    drop(state);
    crate::ohos::vk::log(&format!("[gpui_ohos] grant table loaded: {count} roots"));
    adopt_last_folder(context);
}

fn write_grants(context: &JsObject) {
    let state = grants();
    let rows: Vec<serde_json::Value> = state
        .roots
        .iter()
        .map(|root| {
            serde_json::json!({
                "path": root.path,
                "uri": root.uri,
                "mode": root.mode,
                "restore": root.restore,
            })
        })
        .collect();
    drop(state);
    let document = serde_json::json!({ "roots": rows });
    preference_put(context, PREF_GRANTS, JsValue::String(document.to_string()));
}

/// 授权表里没有可恢复的根时，把记下的恢复目录 URI 收进授权表，然后清掉那个键。
fn adopt_last_folder(context: &JsObject) {
    let uri = preference_get_string(context, PREF_LAST_FOLDER);
    if uri.is_empty() {
        return;
    }
    let has_restore = grants().roots.iter().any(|root| root.restore);
    if !has_restore {
        let path = match app::path_from_uri(&uri) {
            Ok(path) => normalised(&path),
            Err(error) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] the recorded folder {uri} does not lead to a path: {error}; the key stays"
                ));
                return;
            }
        };
        let mode = match persist_grant(&uri, true) {
            Ok(mode) => mode,
            Err(error) => {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] the recorded folder {uri} could not be persisted: {error}; the key stays"
                ));
                return;
            }
        };
        let mut state = grants();
        state.roots.retain(|root| root.path != path);
        state.roots.push(GrantRoot {
            path: path.clone(),
            uri: uri.clone(),
            mode,
            restore: true,
        });
        drop(state);
        write_grants(context);
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] the recorded folder {path} is now a grant root (mode={mode})"
        ));
    }
    let preferences = match preferences(context) {
        Ok(preferences) => preferences,
        Err(error) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] the recorded folder key stays: preferences unavailable: {error}"
            ));
            return;
        }
    };
    if let Err(error) = preferences.call(
        calls::DELETE_SYNC,
        &[JsValue::String(PREF_LAST_FOLDER.to_string())],
    ) {
        crate::ohos::vk::log(&format!("[gpui_ohos] the recorded folder key stays: {error}"));
    }
}

fn policy_call(
    what: &str,
    uri: &str,
    mode: u32,
    persist: bool,
) -> Result<(), PlatformError> {
    let text = CString::new(uri).map_err(|_| PlatformError::BadPayload {
        field: "uri".to_string(),
        reason: "URI 里有 NUL".to_string(),
    })?;
    let mut info = FileSharePolicyInfo {
        uri: text.as_ptr() as *mut std::os::raw::c_char,
        length: uri.len() as u32,
        operation_mode: mode,
    };
    let mut errors: *mut FileSharePolicyErrorResult = std::ptr::null_mut();
    let mut count: u32 = 0;
    // SAFETY: info 指向本地的一块，两个输出格都是本地的。
    let code = unsafe {
        if persist {
            OH_FileShare_PersistPermission(&mut info, 1, &mut errors, &mut count)
        } else {
            OH_FileShare_ActivatePermission(&mut info, 1, &mut errors, &mut count)
        }
    };
    if !errors.is_null() {
        // SAFETY: 非空时是上面那条入口交回来的一份错误数组。
        unsafe { OH_FileShare_ReleasePolicyErrorResult(errors, count) };
    }
    if code == 0 {
        Ok(())
    } else {
        Err(PlatformError::from_platform_code(what, code, uri))
    }
}

fn persist_grant(uri: &str, is_directory: bool) -> Result<u32, PlatformError> {
    if !is_directory {
        policy_call("persistPermission", uri, READ_WRITE_MODE, true)?;
        return Ok(READ_WRITE_MODE);
    }
    match policy_call("persistPermission", uri, DIRECTORY_MODE, true) {
        Ok(()) => Ok(DIRECTORY_MODE),
        Err(error) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] directory {uri} did not get the full mode ({error}); asking for read and write only"
            ));
            policy_call("persistPermission", uri, READ_WRITE_MODE, true)?;
            Ok(READ_WRITE_MODE)
        }
    }
}

/// 记录一个根：picker 选中一项、保存对话框给出结果、拖入一个文件时调用。
pub fn remember_root(uri: &str, path: &str, is_directory: bool, is_restore_folder: bool) {
    let mode = match persist_grant(uri, is_directory) {
        Ok(mode) => mode,
        Err(error) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] the grant for {uri} was not persisted: {error}"
            ));
            return;
        }
    };
    let Some(context) = context_object() else {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] the grant for {uri} is persisted but there is no ability context; the grant table is not written"
        ));
        return;
    };
    load_grants(&context);
    {
        let mut state = grants();
        let path = normalised(path);
        state.roots.retain(|root| root.path != path);
        if is_restore_folder {
            for root in state.roots.iter_mut() {
                root.restore = false;
            }
        }
        state.refused.remove(&path);
        state.roots.push(GrantRoot {
            path: path.clone(),
            uri: uri.to_string(),
            mode,
            restore: is_restore_folder,
        });
    }
    write_grants(&context);
    crate::ohos::vk::log(&format!(
        "[gpui_ohos] grant recorded for {} (mode={mode})",
        normalised(path)
    ));
}

/// 把一条已经持久化的目录授权收进授权表并当场激活。
pub fn adopt_grant(uri: &str) -> Result<String, PlatformError> {
    let path = crate::ohos::app::path_from_uri(uri)?;
    remember_root(uri, &path, true, false);
    ensure_grant_for(&path)?;
    Ok(path)
}

fn activate_root(root: &GrantRoot) {
    match policy_call("activatePermission", &root.uri, root.mode, false) {
        Ok(()) => {
            let mut state = grants();
            state.activated.insert(root.path.clone());
            state.refused.remove(&root.path);
            drop(state);
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] grant activated for {} (mode={})",
                root.path, root.mode
            ));
        }
        Err(error) => {
            let reason = error.to_string();
            let mut state = grants();
            state.activated.remove(&root.path);
            state.refused.insert(root.path.clone(), reason.clone());
            drop(state);
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] grant for {} could not be activated (mode={}): {reason}",
                root.uri, root.mode
            ));
        }
    }
}

/// 启动时逐条激活持久化的授权，激活不了的上次目录不再交出去。
pub fn activate_stored_grants() {
    let Some(context) = context_object() else {
        return;
    };
    load_grants(&context);
    let roots = grants().roots.clone();
    for root in &roots {
        activate_root(root);
    }
    let mut demoted = false;
    {
        let mut state = grants();
        let activated = state.activated.clone();
        for root in state.roots.iter_mut() {
            if root.restore && !activated.contains(&root.path) {
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] the last folder {} is not offered to the backend any more",
                    root.path
                ));
                root.restore = false;
                demoted = true;
            }
        }
    }
    if demoted {
        write_grants(&context);
    }
}

fn root_of<'a>(roots: &'a [GrantRoot], target: &str) -> Option<&'a GrantRoot> {
    let mut found: Option<&GrantRoot> = None;
    for root in roots {
        let inside = target == root.path || target.starts_with(&format!("{}/", root.path));
        if !inside {
            continue;
        }
        if found.is_none_or(|current| root.path.len() > current.path.len()) {
            found = Some(root);
        }
    }
    found
}

/// 受理文件系统请求之前调用：目标在某条根之下、而这条根本会话还没激活过，就激活它。
pub fn ensure_grant_for(target: &str) -> Result<(), PlatformError> {
    let Some(context) = context_object() else {
        return Ok(());
    };
    load_grants(&context);
    let root = {
        let state = grants();
        root_of(&state.roots, target).cloned()
    };
    let Some(root) = root else {
        return Ok(());
    };
    {
        let state = grants();
        if state.activated.contains(&root.path) {
            return Ok(());
        }
        if let Some(reason) = state.refused.get(&root.path) {
            return Err(PlatformError::NotPermitted(format!(
                "{target} is under {}, whose grant could not be activated: {reason}",
                root.path
            )));
        }
    }
    activate_root(&root);
    let state = grants();
    if state.activated.contains(&root.path) {
        Ok(())
    } else {
        let reason = state
            .refused
            .get(&root.path)
            .cloned()
            .unwrap_or_else(|| "no reason given by the platform".to_string());
        Err(PlatformError::NotPermitted(format!(
            "{target} is under {}, whose grant could not be activated: {reason}",
            root.path
        )))
    }
}

/// 这条路径在本会话有没有一条已激活的授权根罩着它。
fn is_under_activated_grant(target: &str) -> bool {
    let state = grants();
    match root_of(&state.roots, target) {
        Some(root) => state.activated.contains(&root.path),
        None => false,
    }
}

/// 上次选中的项目目录。
pub fn restore_folder() -> Result<Option<String>, PlatformError> {
    let Some(context) = context_object() else {
        return Ok(None);
    };
    load_grants(&context);
    let state = grants();
    for root in &state.roots {
        if !root.restore {
            continue;
        }
        if let Some(reason) = state.refused.get(&root.path) {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] the last folder {} is skipped, its grant does not activate: {reason}",
                root.path
            ));
            continue;
        }
        return Ok(Some(root.path.clone()));
    }
    Ok(None)
}

/// io 错误换成平台失败。
pub fn io_error(operation: &str, subject: &str, error: &std::io::Error) -> PlatformError {
    let message = format!("{operation} {subject}: {error}");
    match error.kind() {
        std::io::ErrorKind::NotFound => PlatformError::NotFound(message),
        std::io::ErrorKind::PermissionDenied => PlatformError::NotPermitted(message),
        std::io::ErrorKind::AlreadyExists => PlatformError::AlreadyExists(message),
        _ => PlatformError::Failed {
            code: error.raw_os_error().unwrap_or(0),
            message,
        },
    }
}

/// 平台失败换成 io 错误。
fn platform_to_io(operation: &str, subject: &str, error: PlatformError) -> std::io::Error {
    let (kind, message) = match &error {
        PlatformError::NotFound(detail) => (std::io::ErrorKind::NotFound, detail.clone()),
        PlatformError::NotPermitted(detail) => {
            (std::io::ErrorKind::PermissionDenied, detail.clone())
        }
        PlatformError::AlreadyExists(detail) => (std::io::ErrorKind::AlreadyExists, detail.clone()),
        other => (std::io::ErrorKind::Other, other.to_string()),
    };
    std::io::Error::new(kind, format!("{operation} {subject}: {message}"))
}

/// 一次 io 失败带上下文，分类保持原样。
fn io_of(operation: &str, subject: &str, error: &std::io::Error) -> std::io::Error {
    std::io::Error::new(error.kind(), format!("{operation} {subject}: {error}"))
}

/// 列一个目录：条目是 (名字, 是不是目录, 路径)。
pub fn list_dir(path: &str) -> std::io::Result<Vec<(String, bool, String)>> {
    ensure_grant_for(path).map_err(|error| platform_to_io("listing", path, error))?;
    let entries = std::fs::read_dir(path).map_err(|error| io_of("listing", path, &error))?;
    let mut out = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(std::io::Error::other(format!(
                    "listing {path}: {error}"
                )));
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = format!("{path}/{name}");
        let is_dir = match std::fs::metadata(&child) {
            Ok(metadata) => metadata.is_dir(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(std::io::Error::other(format!(
                    "listing {path}: {child}: {error}"
                )));
            }
        };
        out.push((name, is_dir, child));
    }
    Ok(out)
}

/// 按意图打开一个文件，交回描述符。
pub fn open_file(path: &str, mode: OpenMode) -> std::io::Result<i32> {
    ensure_grant_for(path).map_err(|error| platform_to_io("opening", path, error))?;
    if let Ok(metadata) = std::fs::metadata(path) {
        if metadata.is_dir() && mode != OpenMode::CreateNew {
            return Err(std::io::Error::other(format!(
                "opening {path} in {} mode: it is a directory, not a file",
                mode.as_str()
            )));
        }
    }
    let mut options = std::fs::OpenOptions::new();
    match mode {
        OpenMode::Read => {
            options.read(true);
        }
        OpenMode::Write => {
            options.read(true).write(true).create(true).truncate(true);
        }
        OpenMode::Create => {
            options.read(true).write(true).create(true);
        }
        OpenMode::CreateNew => {
            options.read(true).write(true).create_new(true);
        }
    }
    let file = options
        .open(path)
        .map_err(|error| io_of(&format!("opening in {} mode", mode.as_str()), path, &error))?;
    Ok(file.into_raw_fd())
}

/// 关掉一个描述符。
pub fn close_file(fd: i32) -> std::io::Result<()> {
    // SAFETY: fd 是 open_file 交出的那个描述符，只关这一次。
    if unsafe { libc::close(fd) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

const SEEK_SET: i32 = 0;

/// 读一个描述符的全部内容。
pub fn read_fd_bytes(fd: i32) -> std::io::Result<Vec<u8>> {
    let position = unsafe { libc::lseek(fd, 0, SEEK_SET) };
    if position < 0 {
        let error = std::io::Error::last_os_error();
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] seeking fd {fd} to the start failed: {error}"
        ));
        return Err(error);
    }
    let mut out = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let count = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if count < 0 {
            let error = std::io::Error::last_os_error();
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] read_fd {fd} failed after {} bytes (position {position}): {error}",
                out.len()
            ));
            return Err(error);
        }
        if count == 0 {
            break;
        }
        out.extend_from_slice(&buffer[..count as usize]);
    }
    crate::ohos::vk::log(&format!(
        "[gpui_ohos] read_fd {fd} read {} bytes (position {position})",
        out.len()
    ));
    Ok(out)
}

/// 写回一个描述符的全部内容。
pub fn write_fd_bytes(fd: i32, bytes: &[u8]) -> std::io::Result<()> {
    if unsafe { libc::ftruncate(fd, 0) } != 0 {
        let error = std::io::Error::last_os_error();
        crate::ohos::vk::log(&format!("[gpui_ohos] truncating fd {fd} failed: {error}"));
        return Err(error);
    }
    if unsafe { libc::lseek(fd, 0, SEEK_SET) } < 0 {
        let error = std::io::Error::last_os_error();
        crate::ohos::vk::log(&format!("[gpui_ohos] seeking fd {fd} failed: {error}"));
        return Err(error);
    }
    let mut written = 0usize;
    while written < bytes.len() {
        let count = unsafe {
            libc::write(
                fd,
                bytes[written..].as_ptr().cast(),
                bytes.len() - written,
            )
        };
        if count <= 0 {
            return Err(std::io::Error::last_os_error());
        }
        written += count as usize;
    }
    Ok(())
}

/// 建目录，父目录一并建出来。
pub fn create_dir(path: &str) -> std::io::Result<()> {
    ensure_grant_for(path).map_err(|error| platform_to_io("creating", path, error))?;
    if Path::new(path).exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("creating {path}: it already exists"),
        ));
    }
    std::fs::create_dir_all(path).map_err(|error| io_of("creating", path, &error))
}

/// 删一条路径。
pub fn remove(
    path: &str,
    is_dir: bool,
    recursive: bool,
    ignore_if_not_exists: bool,
) -> std::io::Result<()> {
    ensure_grant_for(path).map_err(|error| platform_to_io("removing", path, error))?;
    let result = if is_dir && recursive {
        std::fs::remove_dir_all(path)
    } else if is_dir {
        std::fs::remove_dir(path)
    } else {
        std::fs::remove_file(path)
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) if ignore_if_not_exists && error.kind() == std::io::ErrorKind::NotFound => {
            crate::ohos::vk::log(&format!("[gpui_ohos] {path} was already gone"));
            Ok(())
        }
        Err(error) => Err(io_of("removing", path, &error)),
    }
}

/// 改名。
pub fn rename(
    from: &str,
    to: &str,
    overwrite: bool,
    ignore_if_exists: bool,
    create_parents: bool,
) -> std::io::Result<()> {
    ensure_grant_for(from).map_err(|error| platform_to_io("renaming", from, error))?;
    ensure_grant_for(to).map_err(|error| platform_to_io("renaming", to, error))?;
    if create_parents {
        if let Some(parent) = Path::new(to).parent() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                return Err(io_of("creating", &parent.to_string_lossy(), &error));
            }
        }
    }
    if !overwrite && Path::new(to).exists() {
        if ignore_if_exists {
            return Ok(());
        }
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("renaming {from} to {to}: the target already exists"),
        ));
    }
    std::fs::rename(from, to).map_err(|error| io_of("renaming", &format!("{from} to {to}"), &error))
}

/// 读一条路径的元数据。
pub fn stat(path: &str, follow: bool) -> std::io::Result<FileMetadata> {
    ensure_grant_for(path).map_err(|error| platform_to_io("stating", path, error))?;
    let metadata = if follow {
        std::fs::metadata(path)
    } else {
        std::fs::symlink_metadata(path)
    }
    .map_err(|error| io_of("stating", path, &error))?;
    Ok(FileMetadata {
        len: metadata.len() as i64,
        mtime_ms: metadata.mtime() * 1000 + metadata.mtime_nsec() / 1_000_000,
        inode: metadata.ino().to_string(),
        is_dir: metadata.is_dir(),
        is_symlink: metadata.file_type().is_symlink(),
        is_writable: (metadata.mode() & 0o200) != 0 || is_under_activated_grant(path),
        is_executable: (metadata.mode() & 0o111) != 0,
    })
}

// ---- 给文件系统桥的异步入口 ----

/// 把一段阻塞的文件系统工作交给 gpui 的后台线程池，调用方 await 它的结果。
fn in_background<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> BoxFuture<'static, std::io::Result<T>> {
    let Some(executor) = crate::ohos::platform::background_executor() else {
        return Box::pin(async {
            Err(std::io::Error::other(
                "the background executor is not running; the filesystem work has nowhere to run",
            ))
        });
    };
    Box::pin(executor.spawn(async move { work() }))
}

/// 列一个选中的目录。
pub fn list_picked_dir_async(path: String) -> BoxFuture<'static, std::io::Result<Vec<(String, bool, String)>>> {
    in_background(move || list_dir(&path))
}

/// 按意图打开一个选中的文件。
pub fn open_picked_file_async(path: String, mode: OpenMode) -> BoxFuture<'static, std::io::Result<i32>> {
    in_background(move || open_file(&path, mode))
}

/// 关掉一个描述符。
pub fn close_picked_file_async(fd: i32) -> BoxFuture<'static, std::io::Result<()>> {
    in_background(move || close_file(fd))
}

/// 读一个描述符的全部内容。
pub fn read_picked_file_bytes_async(fd: i32) -> BoxFuture<'static, std::io::Result<Vec<u8>>> {
    in_background(move || read_fd_bytes(fd))
}

/// 写回一个描述符的全部内容。
pub fn write_picked_file_bytes_async(fd: i32, data: Vec<u8>) -> BoxFuture<'static, std::io::Result<()>> {
    in_background(move || write_fd_bytes(fd, &data))
}

/// 建目录。
pub fn create_picked_dir_async(path: String) -> BoxFuture<'static, std::io::Result<()>> {
    in_background(move || create_dir(&path))
}

/// 删一条路径。
pub fn remove_picked_path_async(
    path: String,
    is_dir: bool,
    recursive: bool,
    ignore_if_not_exists: bool,
) -> BoxFuture<'static, std::io::Result<()>> {
    in_background(move || remove(&path, is_dir, recursive, ignore_if_not_exists))
}

/// 改名。
pub fn rename_picked_path_async(
    from: String,
    to: String,
    overwrite: bool,
    ignore_if_exists: bool,
    create_parents: bool,
) -> BoxFuture<'static, std::io::Result<()>> {
    in_background(move || rename(&from, &to, overwrite, ignore_if_exists, create_parents))
}

/// 读一条路径的元数据。
pub fn stat_picked_path_async(path: String, follow: bool) -> BoxFuture<'static, std::io::Result<FileMetadata>> {
    in_background(move || stat(&path, follow))
}
