//! 窗口事件：在窗口对象上登记 on 回调，读参数后投给平台线程。

use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::sync::OnceLock;
use std::time::Duration;

use crate::ohos::events::{post_event, HostEvent};
use crate::ohos::js::calls;
use crate::ohos::js::error::JsError;
use crate::ohos::js::event::Listener;
use crate::ohos::js::object::{self, JsObject};
use crate::ohos::js::thread::EnvHandle;
use crate::ohos::js::value::JsValue;
use crate::ohos::types::LifecyclePhase;
use crate::ohos::window_ops;
use crate::ohos::windows::{self, WindowRecord};

/// 关窗确认的等待上限。
const CLOSE_ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// `WindowEventType` 的编号：2 获得焦点、3 失去焦点、7 窗口销毁。
const WINDOW_EVENT_ACTIVE: i32 = 2;
const WINDOW_EVENT_INACTIVE: i32 = 3;
const WINDOW_EVENT_DESTROYED: i32 = 7;

/// `WindowStageEventType` 的编号：1 显示、2 获得焦点。装饰设置由 `window_ready` 在页面
/// 就绪之后做，这里只记日志。
const WINDOW_STAGE_SHOWN: i32 = 1;
const WINDOW_STAGE_ACTIVE: i32 = 2;

fn number_of(value: Option<&JsValue>) -> Option<i32> {
    match value {
        Some(JsValue::Double(number)) => Some(*number as i32),
        Some(JsValue::Int(number)) => Some(*number),
        Some(JsValue::UInt(number)) => Some(*number as i32),
        Some(JsValue::Undefined)
        | Some(JsValue::Null)
        | Some(JsValue::Bool(_))
        | Some(JsValue::String(_))
        | Some(JsValue::Object(_))
        | Some(JsValue::Array(_))
        | None => None,
    }
}

/// 报一次窗口矩形：取 C API 的内容区，位置是窗口矩形加可绘制区的偏移。
fn report_rect(window: &Arc<WindowRecord>) {
    let rect = match window_ops::content_rect(window) {
        Ok(rect) => rect,
        Err(error) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] window {} rect unavailable: {error}",
                window.id
            ));
            return;
        }
    };
    crate::ohos::vk::log(&format!(
        "[gpui_ohos] window {} rect: left={} top={} {}x{}",
        window.id, rect.left, rect.top, rect.width, rect.height
    ));
    post_event(HostEvent::WindowRect {
        window: window.id.clone(),
        left: rect.left,
        top: rect.top,
    });
}

/// 报一次窗口状态。
fn report_status(window: &Arc<WindowRecord>) {
    let status = match window_ops::status(window) {
        Ok(status) => status,
        Err(error) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] window {} status unavailable: {error}",
                window.id
            ));
            return;
        }
    };
    let display_id = match window_ops::properties(window) {
        Ok(props) => i64::from(props.display_id),
        Err(error) => {
            let fallback = default_display_id();
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] window {} properties unavailable ({error}); the status names display {fallback}",
                window.id
            ));
            fallback
        }
    };
    post_event(HostEvent::WindowStatus {
        window: window.id.clone(),
        status,
        display_id,
    });
}

/// 系统默认显示器 id。
fn default_display_id() -> i64 {
    let mut id = 0u64;
    // SAFETY: id 是本地的一块。
    let code = unsafe {
        crate::ohos::ndk::display::OH_NativeDisplayManager_GetDefaultDisplayId(&mut id)
    };
    if code == crate::ohos::ndk::display::DISPLAY_MANAGER_OK {
        id as i64
    } else {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] default display id unavailable: code={code}; the status names display 0"
        ));
        0
    }
}

/// 报一次窗口焦点。
fn report_focus(window: &Arc<WindowRecord>, focused: bool) {
    post_event(HostEvent::WindowFocus {
        window: window.id.clone(),
        focused,
    });
}

/// 系统关窗：先放掉这个窗口的 surface，`surface::release` 会告诉平台 surface 没了，
/// 再摘掉窗口记录：按 id 找窗口的释放路径要靠记录还在。
fn release_surface(window: &Arc<WindowRecord>) {
    match std::ffi::CString::new(window.id.as_str()) {
        Ok(id) => crate::ohos::napi::surface::release(&id),
        Err(_) => crate::ohos::vk::log(&format!(
            "[gpui_ohos] window {} holds a NUL; its surface stays registered",
            window.id
        )),
    }
}

/// 一条关窗提问：窗口 id、要结算的 promise 与它所在的 env。
struct CloseQuestion {
    id: String,
    deferred: usize,
    env: Arc<EnvHandle>,
}

/// 关窗提问的常驻线程：JS 线程不等待平台线程，答复由这条线程接。
fn close_questions() -> Option<&'static Sender<CloseQuestion>> {
    static SENDER: OnceLock<Option<Sender<CloseQuestion>>> = OnceLock::new();
    SENDER
        .get_or_init(|| {
            let (sender, receiver) = std::sync::mpsc::channel::<CloseQuestion>();
            let spawned = std::thread::Builder::new()
                .name("gpui-close-question".to_string())
                .spawn(move || {
                    for question in receiver {
                        let allowed = wait_for_close_answer(&question.id);
                        settle_close(question.env, question.deferred, !allowed);
                    }
                });
            match spawned {
                Ok(_) => Some(sender),
                Err(error) => {
                    crate::ohos::vk::log(&format!(
                        "[gpui_ohos] the close question thread failed: {error}"
                    ));
                    None
                }
            }
        })
        .as_ref()
}

/// 问平台能不能关这个窗口。
fn wait_for_close_answer(id: &str) -> bool {
    let (sender, receiver) = std::sync::mpsc::channel();
    let id = id.to_string();
    crate::ohos::post(move |platform| {
        let allowed = platform.should_close_window(&id);
        if sender.send(allowed).is_err() {
            crate::ohos::vk::log("[gpui_ohos] the close answer had no waiter");
        }
    });
    match receiver.recv_timeout(CLOSE_ANSWER_TIMEOUT) {
        Ok(allowed) => allowed,
        Err(error) => {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] close question went unanswered ({error}); refusing the close"
            ));
            false
        }
    }
}

/// 结算一条关窗提问：`cancel` 为真表示拒绝关闭。
fn settle_close(env: Arc<EnvHandle>, deferred: usize, cancel: bool) {
    let inside = env.clone();
    env.invoke("resolve close", move || {
        if let Err(error) = object::resolve_deferred(&inside, deferred, &JsValue::Bool(cancel)) {
            crate::ohos::vk::log(&format!("[gpui_ohos] close answer not delivered: {error}"));
        }
    });
}

/// 关窗前问平台能不能关：返回一个由 Rust 建的 Promise，平台回答时 resolve。
fn ask_close(window: &Arc<WindowRecord>) -> Option<JsValue> {
    let env = window.window.env().clone();
    let (deferred, promise) = match object::create_promise(&env) {
        Ok(pair) => pair,
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] close question: {error}"));
            return None;
        }
    };
    let question = CloseQuestion {
        id: window.id.clone(),
        deferred,
        env: env.clone(),
    };
    match close_questions() {
        Some(sender) => {
            if let Err(error) = sender.send(question) {
                // 提问线程已经不在了：这个 Promise 立刻放行，窗口还能关掉。
                crate::ohos::vk::log(&format!(
                    "[gpui_ohos] the close question was not queued: {error}"
                ));
                settle_close(error.0.env, error.0.deferred, false);
            }
        }
        None => {
            // 提问线程没起来：同样立刻放行。
            crate::ohos::vk::log("[gpui_ohos] no close question thread; the close is allowed");
            settle_close(env.clone(), deferred, false);
        }
    }
    match JsObject::from_raw(&env, promise) {
        Ok(object) => Some(JsValue::Object(object)),
        Err(error) => {
            crate::ohos::vk::log(&format!("[gpui_ohos] close promise: {error}"));
            None
        }
    }
}

/// 给一个窗口登记事件。
pub fn watch_window(window: &Arc<WindowRecord>) -> Result<(), JsError> {
    let mut listeners = Vec::new();

    let target = window.clone();
    listeners.push(window.window.on(calls::EVENT_WINDOW_SIZE_CHANGE, move |_args| {
        report_rect(&target);
        report_status(&target);
    })?);

    let target = window.clone();
    listeners.push(window.window.on(calls::EVENT_WINDOW_RECT_CHANGE, move |_args| {
        report_rect(&target);
    })?);

    let target = window.clone();
    listeners.push(window.window.on(calls::EVENT_WINDOW_STATUS_CHANGE, move |_args| {
        report_status(&target);
    })?);

    let target = window.clone();
    listeners.push(window.window.on(calls::EVENT_DISPLAY_ID_CHANGE, move |_args| {
        report_status(&target);
    })?);

    let target = window.clone();
    listeners.push(window.window.on(calls::EVENT_WINDOW_EVENT, move |args| {
        let Some(event) = number_of(args.first()) else {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] window {} event without a type: {args:?}",
                target.id
            ));
            return;
        };
        match event {
            WINDOW_EVENT_ACTIVE => report_focus(&target, true),
            WINDOW_EVENT_INACTIVE => report_focus(&target, false),
            WINDOW_EVENT_DESTROYED => {
                crate::ohos::vk::log(&format!("[gpui_ohos] window {} destroyed", target.id));
                release_surface(&target);
                windows::release(&target);
            }
            other => crate::ohos::vk::log(&format!(
                "[gpui_ohos] window {} event {other} has no handler",
                target.id
            )),
        }
    })?);

    let target = window.clone();
    listeners.push(window.window.on_returning(calls::EVENT_WINDOW_WILL_CLOSE, move |_args| {
        ask_close(&target)
    })?);

    window
        .listeners
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .extend(listeners);
    Ok(())
}

/// 给一个 stage 登记事件：显示与激活各记一行。
pub fn watch_stage(stage: &JsObject, window: &Arc<WindowRecord>) -> Result<Listener, JsError> {
    let target = window.clone();
    stage.on(calls::EVENT_WINDOW_STAGE_EVENT, move |args| {
        let Some(event) = number_of(args.first()) else {
            crate::ohos::vk::log(&format!(
                "[gpui_ohos] window {} stage event without a type: {args:?}",
                target.id
            ));
            return;
        };
        match event {
            WINDOW_STAGE_SHOWN => crate::ohos::vk::log(&format!(
                "[gpui_ohos] window {} stage shown",
                target.id
            )),
            WINDOW_STAGE_ACTIVE => crate::ohos::vk::log(&format!(
                "[gpui_ohos] window {} stage active",
                target.id
            )),
            other => crate::ohos::vk::log(&format!(
                "[gpui_ohos] window {} stage event {other} has no handler",
                target.id
            )),
        }
    })
}

/// 窗口刚建好时的初始状态：矩形、状态与焦点各报一次。
pub fn report_initial(window: &Arc<WindowRecord>) {
    report_rect(window);
    report_status(window);
    match window_ops::is_focused(window) {
        Ok(focused) => report_focus(window, focused),
        Err(error) => crate::ohos::vk::log(&format!(
            "[gpui_ohos] initial focus query failed: {error}"
        )),
    }
}

/// 入口实例的前后台与销毁。
pub fn post_lifecycle(phase: LifecyclePhase) {
    post_event(HostEvent::Lifecycle { phase });
}
