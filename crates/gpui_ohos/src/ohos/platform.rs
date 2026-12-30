use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    ffi::c_void,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use futures::channel::oneshot;

use crate::{
    Action, ActivityGuard, AnyWindowHandle, AppLifecyclePhase, ApplicationHandle,
    BackgroundExecutor, ClipboardItem, ClipboardKind, ClipboardReadError, CursorStyle,
    ExternalPaths, FileDropEvent, ForegroundExecutor, Hsla, Keymap, MenuCommandState, MenuItem, Modifiers,
    PathPromptOptions, Pixels, Platform, PlatformDisplay, PlatformInput, PlatformKeyboardLayout,
    PlatformKeyboardMapper, PlatformTextSystem, PlatformWindow, Point, PowerMode,
    PriorityQueueReceiver, RunnableVariant, SystemNotification, SystemNotificationResponse, Task,
    ThermalState, WindowAppearance, WindowBounds, WindowKind, WindowParams,
};

use super::app;
use super::dispatcher::OhosDispatcher;
use super::display::OhosDisplay;
use super::events::HostEvent;
use super::fs;
use super::input_devices;
use super::keyboard::{OhosKeyboardLayout, OhosKeyboardMapper};
use super::notifications;
use super::permissions;
use super::picker;
use super::types::{
    Appearance, CursorStyle as CursorStyleName, LifecyclePhase, NotificationAction,
    PickedItem, PlatformError, ThermalLevel, WindowStatus,
};
use super::window_ops;
use super::windows::{self, WindowRecord};
use super::text_system::OhosTextSystem;
use super::window::{OhosWindow, WindowBackground, WindowShared, benchmark_enabled};

/// State of the XComponent surface backing the GPUI window.
pub(crate) struct SurfaceState {
    /// OHNativeWindow pointer handed to us by OnSurfaceCreated.
    pub window: *mut c_void,
    pub width: u32,
    pub height: u32,
    /// surface 创建载荷里的密度（px/vp），窗口的逻辑像素比例由它换算。
    pub density: f32,
    pub valid: bool,
    /// 启动时先呈现背景帧用的渲染器，由第一个窗口接手。
    pub renderer: Option<super::vk::VkRenderer>,
}

impl Default for SurfaceState {
    fn default() -> Self {
        Self {
            window: std::ptr::null_mut(),
            width: 0,
            height: 0,
            density: 0.0,
            valid: false,
            renderer: None,
        }
    }
}

/// Drop a closed window from the list the application saves as its session: a handle
/// that is never removed means the session only ever grows, and every window the user
/// closed comes back.
fn forget_window(handles: &RefCell<Vec<(AnyWindowHandle, Weak<WindowShared>)>>, id: &str) {
    handles
        .borrow_mut()
        .retain(|(_, shared)| shared.upgrade().map_or(false, |shared| shared.id() != id));
    super::vk::log(&format!(
        "[gpui_ohos] window stack now {} after closing {id}",
        handles.borrow().len()
    ));
}

/// 系统动作的失败在界面上没有出口，只能进日志：每个失败按自己的含义写清楚。
pub(crate) fn system_action_failure(action: &str, subject: &str, error: &PlatformError) -> String {
    let reason = match error {
        PlatformError::NotPermitted(detail) => format!("not permitted: {detail}"),
        PlatformError::Failed { code, message } => format!("failed: {message} (code {code})"),
        PlatformError::NotFound(detail) => format!("not found: {detail}"),
        PlatformError::AlreadyExists(detail) => format!("already exists: {detail}"),
        PlatformError::Unsupported(detail) => format!("unsupported: {detail}"),
        PlatformError::NoWindowNumber => "the window has no platform number".to_string(),
        PlatformError::BadPayload { field, reason } => {
            format!("bad payload field {field}: {reason}")
        }
    };
    format!("[gpui_ohos] {action} {subject} failed: {reason}")
}

/// 取出订阅回调调用，再把槽放回去。
///
/// 回调里可能已经登记了新的一个，放回只补空的槽；调用期间槽是空的，回调里再访问
/// 这个槽不会撞上借用。
fn invoke_callback(callback_slot: &RefCell<Option<Box<dyn FnMut()>>>) {
    let mut callback = callback_slot.borrow_mut().take();
    if let Some(callback) = callback.as_mut() {
        callback();
    }
    let mut slot = callback_slot.borrow_mut();
    if slot.is_none() {
        *slot = callback;
    }
}

/// 通知点击的回调，参数是这次点击的应答。
fn invoke_notification_callback(
    callback_slot: &RefCell<Option<Box<dyn FnMut(SystemNotificationResponse)>>>,
    response: SystemNotificationResponse,
) {
    let mut callback = callback_slot.borrow_mut().take();
    if let Some(callback) = callback.as_mut() {
        callback(response);
    }
    let mut slot = callback_slot.borrow_mut();
    if slot.is_none() {
        *slot = callback;
    }
}

/// 生命周期回调，参数是一个相位。
fn invoke_lifecycle_callback(
    callback_slot: &RefCell<Option<Box<dyn FnMut(AppLifecyclePhase)>>>,
    phase: AppLifecyclePhase,
) {
    let mut callback = callback_slot.borrow_mut().take();
    if let Some(callback) = callback.as_mut() {
        callback(phase);
    }
    let mut slot = callback_slot.borrow_mut();
    if slot.is_none() {
        *slot = callback;
    }
}

/// 调应用的关闭处理。它返回是否已经把应用关掉；false 说明回调那会儿应用正被借用。
fn invoke_quit_callback(callback_slot: &RefCell<Option<Box<dyn FnMut() -> bool>>>) -> bool {
    let mut callback = callback_slot.borrow_mut().take();
    let shut_down = match callback.as_mut() {
        Some(callback) => callback(),
        None => true,
    };
    let mut slot = callback_slot.borrow_mut();
    if slot.is_none() {
        *slot = callback;
    }
    shut_down
}

/// Everything the platform knows about its windows, in one table, so the surface each
/// window owns, the windows themselves and the focused one cannot disagree.
pub(crate) struct WindowRegistry {
    /// The surface whose ArkUI node holds focus, as reported by `node_focus`. Only a
    /// different one needs a focus request; JS 侧每次变化都报，所以这里不会过期。
    node_focused_surface: RefCell<Option<String>>,
    /// 指针最近落在哪个 surface 上，取自指针事件自己带的发送者。
    ///
    /// 光标样式是窗口级属性，目标只能是这个窗口；指针事件逐个带着发送者，所以这里记的
    /// 就是指针最近所在的那个窗口。
    pointer_surface: RefCell<Option<String>>,
    /// GPUI window handles paired with their platform window, in open order.
    handles: RefCell<Vec<(AnyWindowHandle, Weak<WindowShared>)>>,
    /// The windows themselves, in open order.
    windows: Rc<RefCell<Vec<Rc<WindowShared>>>>,
    /// Every XComponent surface, keyed by its XComponent id; index 0 is the
    /// primary surface that launched the application.
    surfaces: Rc<RefCell<Vec<(String, Rc<RefCell<SurfaceState>>)>>>,
}

pub(crate) struct OhosPlatform {
    dispatcher: Arc<OhosDispatcher>,
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    text_system: Arc<dyn PlatformTextSystem>,
    main_receiver: PriorityQueueReceiver<RunnableVariant>,
    windows_opened: Cell<usize>,
    registry: WindowRegistry,
    pending_launch: RefCell<Option<Box<dyn 'static + FnOnce()>>>,
    /// 应用在平台线程上的存活凭据，`run_embedded` 返回后靠它不被释放。
    application: RefCell<Option<ApplicationHandle>>,
    app_menu_action: RefCell<Option<Box<dyn FnMut(&dyn Action)>>>,
    app_menu_will_open: RefCell<Option<Box<dyn FnMut()>>>,
    app_menu_validate: RefCell<Option<Box<dyn FnMut(&dyn Action) -> Option<MenuCommandState>>>>,
    open_urls: RefCell<Option<Box<dyn FnMut(Vec<String>)>>>,
    /// 通知被点击时的回调。点击由 JS 侧投成一条事件，这里只在平台线程上调用它。
    system_notification_response: RefCell<Option<Box<dyn FnMut(SystemNotificationResponse)>>>,
    on_quit: RefCell<Option<Box<dyn FnMut() -> bool>>>,
    /// 应用的关闭处理是否已经跑过。窗口是一个个消失的，而它只能跑一次。
    quit_delivered: Cell<bool>,
    on_reopen: RefCell<Option<Box<dyn FnMut()>>>,
    on_system_wake: RefCell<Option<Box<dyn FnMut()>>>,
    appearance: Cell<WindowAppearance>,
    /// Folder restored from the persisted authorization.
    restore_folder: RefCell<Option<PathBuf>>,
    /// Whether the folder was already pulled from the JS side.
    restore_pulled: Cell<bool>,
    restore_delivered: Cell<bool>,
    /// Focus changes of windows, i.e. whether each is active, applied from the frame loop.
    ///
    /// 一帧内可能报上来好几条：B 激活之后 A 失活。单槽会让后一条覆盖前一条，把 B 的
    /// 激活整条丢掉，所以按到达顺序排着，理由同 `pending_hover`。
    pending_window_focus: RefCell<Vec<(String, bool)>>,
    /// Hover changes reported by the JS side, applied from the frame loop for the same
    /// reason as the focus change.
    pending_hover: RefCell<Vec<(String, bool)>>,
    /// 每个 surface 最近一次报的尺寸，一拍应用一次。
    ///
    /// 重建交换链会阻塞到这个线程等 GPU 空闲，所以这件事等到帧循环里做。尺寸按 surface
    /// 分开存：尺寸只在变化时上报，共用一个槽位会让同一帧内改过尺寸的窗口只剩后一个。
    pending_surface_size: RefCell<HashMap<String, (u32, u32)>>,
    /// 窗口原点（设备像素），按 surface 存：(x, y)。
    ///
    /// 输入法候选窗按正在输入的那个窗口的原点摆放，共用一份会落到最后上报的那个窗口上。
    window_rect: RefCell<HashMap<String, (f32, f32)>>,
    /// A heat level change reported by the JS side, applied from the frame loop.
    pending_thermal: Cell<bool>,
    /// 系统最近报的热档位，以及变化时的订阅者。
    ///
    /// `thermal_state` 直接返回它：从别的线程同步询问会等一帧，而那一帧可能正在等这个
    /// 调用方。
    thermal: Cell<ThermalState>,
    on_thermal_change: RefCell<Option<Box<dyn FnMut()>>>,
    /// 「光标样式没有目标」这行日志已经记过。gpui 每帧都可能问一次样式，所以同一段
    /// 缺失只记一次，等指针事件记下新目标后重新允许记。
    cursor_target_logged: Cell<bool>,
    /// 光标是否可见。hide_cursor_until_mouse_moves 置假，收到鼠标移动置真。
    cursor_visible: Cell<bool>,
    /// 收到隐藏请求的那个窗口：恢复时发回同一个窗口。
    cursor_hidden_window: RefCell<Option<String>>,
    /// 最近一次要的指针样式：隐藏之后恢复它，不换成默认样式。
    cursor_style: Cell<CursorStyle>,
    /// 因缺授权而没读到的那次粘贴：焦点窗口与记下的时刻。
    pending_paste: RefCell<Option<PendingPaste>>,
    /// 剪贴板授权请求还在等答复；等答复期间不重复申请。
    clipboard_request_in_flight: Cell<bool>,
    /// read_from_clipboard_async 的等待者，授权结论由平台线程交回。
    clipboard_waiters: RefCell<Vec<oneshot::Sender<bool>>>,
    on_app_lifecycle: RefCell<Option<Box<dyn FnMut(AppLifecyclePhase)>>>,
    /// 报来的生命周期相位，从帧循环交给回调。
    pending_lifecycle: RefCell<Vec<AppLifecyclePhase>>,
    on_memory_warning: RefCell<Option<Box<dyn FnMut()>>>,
    pending_memory_warning: Cell<bool>,
    /// 显示器表，按 `displays` 事件的顺序；默认只有一块面板。
    displays: RefCell<Vec<Rc<OhosDisplay>>>,
    on_displays_changed: RefCell<Option<Box<dyn FnMut()>>>,
    /// 系统字体缩放比例，只接受有限且大于 0 的取值并夹到 0.5..=3.0。
    text_scale: Cell<f32>,
    on_text_scale_change: RefCell<Option<Box<dyn FnMut()>>>,
    power_mode: Cell<PowerMode>,
    on_power_mode_change: RefCell<Option<Box<dyn FnMut()>>>,
    on_system_sleep: RefCell<Option<Box<dyn FnMut()>>>,
    on_keyboard_layout_change: RefCell<Option<Box<dyn FnMut()>>>,
    /// 等下一帧画完再抬起的放下动作：窗口 id 与位置，按收到的顺序排队。
    pending_file_drop: RefCell<VecDeque<(String, Point<Pixels>)>>,
}

/// 一次因为缺授权而读不到剪贴板的粘贴。
struct PendingPaste {
    /// 发起粘贴的那个窗口；授权回来时往它重放 ctrl-v。
    window: Option<String>,
    at: Instant,
}

/// 授权回来后重放粘贴的时限：超过它说明用户早就走了，不再替他按一次粘贴。
const CLIPBOARD_REPLAY_WINDOW: Duration = Duration::from_secs(30);

/// 还活着的常亮 guard 数：0 到 1 时让屏幕常亮，最后一个释放时恢复。
static KEEP_SCREEN_ON_GUARDS: AtomicUsize = AtomicUsize::new(0);

/// prevent_idle_sleep 与 prevent_app_nap 共用的一份守卫。
pub(crate) fn keep_screen_on_guard() -> ActivityGuard {
    if KEEP_SCREEN_ON_GUARDS.fetch_add(1, Ordering::SeqCst) == 0 {
        set_keep_screen_on_everywhere(true);
    }
    ActivityGuard::new(|| {
        if KEEP_SCREEN_ON_GUARDS.fetch_sub(1, Ordering::SeqCst) == 1 {
            set_keep_screen_on_everywhere(false);
        }
    })
}

/// guard 可能在任意线程释放：不在平台线程上时排进主循环再发。
fn set_keep_screen_on_everywhere(on: bool) {
    super::post(move |platform| platform.send_keep_screen_on(on));
}

/// 进程的后台执行器：文件系统的异步入口把阻塞的 IO 交给它，跑在后台线程池里。
static BACKGROUND_EXECUTOR: std::sync::OnceLock<BackgroundExecutor> = std::sync::OnceLock::new();

/// 后台执行器；平台还没建起来时为 None。
pub(crate) fn background_executor() -> Option<BackgroundExecutor> {
    BACKGROUND_EXECUTOR.get().cloned()
}

impl OhosPlatform {
    pub(crate) fn new() -> Result<Self> {
        let (main_sender, main_receiver) = PriorityQueueReceiver::new();
        let dispatcher = Arc::new(OhosDispatcher::new(main_sender)?);
        let background_executor = BackgroundExecutor::new(dispatcher.clone());
        let foreground_executor = ForegroundExecutor::new(dispatcher.clone());
        if BACKGROUND_EXECUTOR.set(background_executor.clone()).is_err() {
            super::vk::log(
                "[gpui_ohos] another platform was built; the background executor stays the first one",
            );
        }
        // 档位由事件填上，这个默认值只代表事件到达之前的那一刻。
        let appearance = WindowAppearance::Light;
        Ok(Self {
            dispatcher,
            background_executor,
            foreground_executor,
            text_system: Arc::new(OhosTextSystem::new()),
            main_receiver,
            windows_opened: Cell::new(0),
            pending_launch: RefCell::new(None),
            application: RefCell::new(None),
            app_menu_action: RefCell::new(None),
            app_menu_will_open: RefCell::new(None),
            app_menu_validate: RefCell::new(None),
            open_urls: RefCell::new(None),
            system_notification_response: RefCell::new(None),
            on_quit: RefCell::new(None),
            quit_delivered: Cell::new(false),
            on_reopen: RefCell::new(None),
            on_system_wake: RefCell::new(None),
            pending_thermal: Cell::new(false),
            thermal: Cell::new(ThermalState::Nominal),
            on_thermal_change: RefCell::new(None),
            appearance: Cell::new(appearance),
            registry: WindowRegistry {
                node_focused_surface: RefCell::new(None),
                pointer_surface: RefCell::new(None),
                handles: RefCell::new(Vec::new()),
                windows: Rc::new(RefCell::new(Vec::new())),
                surfaces: Rc::new(RefCell::new(Vec::new())),
            },
            restore_folder: RefCell::new(None),
            restore_pulled: Cell::new(false),
            restore_delivered: Cell::new(false),
            pending_window_focus: RefCell::new(Vec::new()),
            pending_hover: RefCell::new(Vec::new()),
            pending_surface_size: RefCell::new(HashMap::new()),
            window_rect: RefCell::new(HashMap::new()),
            cursor_target_logged: Cell::new(false),
            cursor_visible: Cell::new(true),
            cursor_hidden_window: RefCell::new(None),
            cursor_style: Cell::new(CursorStyle::Arrow),
            pending_paste: RefCell::new(None),
            clipboard_request_in_flight: Cell::new(false),
            clipboard_waiters: RefCell::new(Vec::new()),
            on_app_lifecycle: RefCell::new(None),
            pending_lifecycle: RefCell::new(Vec::new()),
            on_memory_warning: RefCell::new(None),
            pending_memory_warning: Cell::new(false),
            displays: RefCell::new(vec![Rc::new(super::display::default_display())]),
            on_displays_changed: RefCell::new(None),
            text_scale: Cell::new(1.0),
            on_text_scale_change: RefCell::new(None),
            power_mode: Cell::new(PowerMode::Unknown),
            on_power_mode_change: RefCell::new(None),
            on_system_sleep: RefCell::new(None),
            on_keyboard_layout_change: RefCell::new(None),
            pending_file_drop: RefCell::new(VecDeque::new()),
        })
    }

    /// Record a node focus change reported by the JS side (`node_focus`).
    ///
    /// 只喂「这个 surface 是否已持有 ArkUI 焦点」一处判断（输入法绑定、焦点请求、选择器
    /// 落哪个窗口）；窗口的 active 不经过这里。
    /// Kept on the platform rather than in a thread local, which would be a second truth
    /// waiting to disagree with this one.
    pub(crate) fn note_node_focus(&self, id: &str, focused: bool) {
        let mut current = self.registry.node_focused_surface.borrow_mut();
        if focused {
            *current = Some(id.to_string());
        } else if current.as_deref() == Some(id) {
            *current = None;
        }
    }

    /// The surface whose ArkUI node holds focus, if any. The input method binds to that
    /// window only, so this decides when a pending request may be replayed.
    pub(crate) fn node_focused_surface(&self) -> Option<String> {
        self.registry.node_focused_surface.borrow().clone()
    }

    /// Record the surface a pointer event was sent for. JS 侧按 surface 发指针事件，
    /// 所以这里记的就是指针最近所在的那个窗口。
    pub(crate) fn note_pointer_surface(&self, id: &str) {
        if id.is_empty() {
            return;
        }
        let mut pointer = self.registry.pointer_surface.borrow_mut();
        if pointer.as_deref() != Some(id) {
            *pointer = Some(id.to_string());
            self.cursor_target_logged.set(false);
        }
    }

    /// 由应用发起的激活走这里。窗口监听报上来的焦点走 `window_focus`，帧循环里再经
    /// `apply_pending_window_focus`；两条入口用同一条规则，活动窗口的取值才不会随入口
    /// 不同而不同。
    pub(crate) fn note_activation(&self, id: &str) {
        self.apply_focus(id, true);
    }

    /// 活动窗口的唯一规则。
    ///
    /// `active` 只在这里落地（`window.set_active`），驱动它的入口有且只有三个——
    /// `window_focus` 事件（窗口监听，帧循环里经 `apply_pending_window_focus` 应用）、
    /// 应用自己调用的 `Window::activate()`（`note_activation`），以及首个窗口创建时的
    /// 默认值（`open_window`）。`node_focus` 不参与。
    fn apply_focus(&self, id: &str, active: bool) {
        if active && !id.is_empty() {
            for window in self.windows() {
                window.set_active(window.id() == id);
            }
            return;
        }
        for window in self.route_targets(id) {
            window.set_active(active);
        }
    }

    /// 鼠标动了：光标重新可见；隐藏过的窗口换回上一次要的样式。
    pub(crate) fn note_mouse_moved(&self) {
        if self.cursor_visible.replace(true) {
            return;
        }
        let Some(id) = self.cursor_hidden_window.borrow_mut().take() else {
            return;
        };
        let Some(window) = windows::get(&id) else {
            return;
        };
        window_ops::set_cursor(&window, cursor_style(self.cursor_style.get()));
    }

    /// 读一次粘贴板；缺授权时记下这次粘贴，等授权回来再读。
    fn read_pasteboard(&self) -> Option<ClipboardItem> {
        if !super::clipboard::read_permission_granted() {
            self.note_paste_awaiting_permission();
            return None;
        }
        let item = super::clipboard::read_item();
        if item.is_some() {
            // 已经读到，等授权的那次粘贴就兑现了，授权回来不必再重放。
            self.pending_paste.borrow_mut().take();
        }
        item
    }

    fn read_pasteboard_async(
        &self,
    ) -> Task<Result<Option<ClipboardItem>, ClipboardReadError>> {
        if super::clipboard::read_permission_granted() {
            return Task::ready(Ok(super::clipboard::read_item()));
        }
        let (sender, receiver) = oneshot::channel();
        self.clipboard_waiters.borrow_mut().push(sender);
        self.ensure_clipboard_permission_request();
        self.background_executor.spawn(async move {
            match receiver.await {
                Ok(true) => Ok(super::clipboard::read_item()),
                Ok(false) => Err(ClipboardReadError::Denied(
                    "the clipboard permission was refused".to_string(),
                )),
                Err(error) => {
                    super::vk::log(&format!("[gpui_ohos] 剪贴板异步读取的等待断了：{error}"));
                    Err(ClipboardReadError::Unavailable)
                }
            }
        })
    }

    /// 一次缺授权读不到的粘贴：记下焦点窗口与时刻，再申请一次剪贴板授权。
    fn note_paste_awaiting_permission(&self) {
        let window = self
            .active_window_shared()
            .map(|window| window.id().to_string());
        *self.pending_paste.borrow_mut() = Some(PendingPaste {
            window,
            at: Instant::now(),
        });
        self.ensure_clipboard_permission_request();
    }

    /// 剪贴板授权请求只发一次：上一次还在等答复时不重复拉起授权框。
    fn ensure_clipboard_permission_request(&self) {
        if self.clipboard_request_in_flight.replace(true) {
            return;
        }
        let sent = permissions::request_clipboard(move |granted| {
            super::post(move |platform| platform.handle_clipboard_permission(granted));
        });
        if !sent {
            self.clipboard_request_in_flight.set(false);
        }
    }

    /// 剪贴板授权的结论：唤醒异步读取者；授权成功、等待记录还在 30 秒内、期间没有成功
    /// 读取过，就向记下的那个窗口重放一次 ctrl-v 按下。
    pub(crate) fn handle_clipboard_permission(&self, granted: bool) {
        self.clipboard_request_in_flight.set(false);
        for waiter in self.clipboard_waiters.borrow_mut().drain(..) {
            if waiter.send(granted).is_err() {
                super::vk::log("[gpui_ohos] 剪贴板授权的等待者已经不在了");
            }
        }
        let Some(pending) = self.pending_paste.borrow_mut().take() else {
            return;
        };
        if !granted {
            super::vk::log("[gpui_ohos] 剪贴板授权被拒，等待中的粘贴不重放");
            return;
        }
        let waited = pending.at.elapsed();
        if waited > CLIPBOARD_REPLAY_WINDOW {
            super::vk::log(&format!(
                "[gpui_ohos] 剪贴板授权回来时粘贴已经过去 {}ms，不重放",
                waited.as_millis()
            ));
            return;
        }
        let Some(id) = pending.window else {
            super::vk::log("[gpui_ohos] 剪贴板授权回来时没有记下焦点窗口，粘贴不重放");
            return;
        };
        // 只重放按下：粘贴动作由按键表里的 ctrl-v 绑定决定。
        self.dispatch_key(
            &id,
            true,
            crate::Keystroke {
                modifiers: crate::Modifiers {
                    control: true,
                    ..Default::default()
                },
                key: "v".to_string(),
                key_char: None,
            },
            false,
        );
        super::vk::log(&format!(
            "[gpui_ohos] 剪贴板授权已给，向 {id} 重放一次 ctrl-v"
        ));
    }

    /// 对当前每个窗口发一次屏幕常亮设置；这个设置是窗口级的，每个窗口各调一次
    /// setWindowKeepScreenOn。
    fn send_keep_screen_on(&self, on: bool) {
        for window in self.windows() {
            let Some(record) = windows::get(window.id()) else {
                continue;
            };
            if let Err(error) = window_ops::set_keep_screen_on(&record, on) {
                super::vk::log(&format!("[gpui_ohos] keep screen on failed: {error}"));
            }
        }
    }

    /// 平台收到的一条事件。
    ///
    /// `match` 穷尽到每个变体：事件表里多一条，这里没跟上就编译不过。
    pub(crate) fn handle_host_event(&self, event: HostEvent) {
        super::vk::log(&format!(
            "[gpui_ohos] event {}: {event:?}",
            event.name()
        ));
        match event {
            HostEvent::Appearance { appearance } => {
                let appearance = match appearance {
                    Appearance::Dark => WindowAppearance::Dark,
                    Appearance::Light => WindowAppearance::Light,
                    Appearance::System => {
                        // 颜色模式没读出来：档位保持当前这个。
                        super::vk::log(
                            "[gpui_ohos] appearance event without a colour mode; keeping the current one",
                        );
                        return;
                    }
                };
                if self.appearance.get() != appearance {
                    self.appearance.set(appearance);
                    for window in self.windows() {
                        window.set_appearance(appearance);
                    }
                }
            }
            HostEvent::WindowFocus { window, focused } => {
                self.pending_window_focus.borrow_mut().push((window, focused));
            }
            HostEvent::NodeFocus { window, focused } => {
                self.note_node_focus(&window, focused);
                if !focused {
                    super::forget_modifiers_on_blur();
                }
            }
            HostEvent::WindowStatus {
                window,
                status,
                display_id,
            } => {
                let maximized = matches!(status, WindowStatus::Maximize);
                let fullscreen = matches!(status, WindowStatus::FullScreen);
                let hidden = matches!(status, WindowStatus::Minimize);
                super::vk::log(&format!(
                    "[gpui_ohos] window {window} status {status:?} -> maximized={maximized} fullscreen={fullscreen} hidden={hidden}"
                ));
                for target in self.route_targets(&window) {
                    target.set_maximized(maximized);
                    target.set_fullscreen(fullscreen);
                    target.set_hidden(hidden);
                    target.set_display_id(display_id as u64);
                    self.sync_window_display(&target);
                }
            }
            HostEvent::Lifecycle { phase } => {
                let phase = match phase {
                    LifecyclePhase::Foreground => AppLifecyclePhase::Active,
                    LifecyclePhase::Background => AppLifecyclePhase::Background,
                    LifecyclePhase::Destroy => AppLifecyclePhase::Disconnected,
                    LifecyclePhase::Reopen => AppLifecyclePhase::Foreground,
                };
                self.pending_lifecycle.borrow_mut().push(phase);
                match phase {
                    AppLifecyclePhase::Active => {
                        // 系统把这个应用放回前台并且开始接收输入。
                        invoke_callback(&self.on_system_wake);
                    }
                    AppLifecyclePhase::Foreground => {
                        // 又收到一个 want：应用重新可见，还没有输入。
                        invoke_callback(&self.on_reopen);
                    }
                    AppLifecyclePhase::Background | AppLifecyclePhase::Disconnected => {
                        self.end_run_if_no_windows_left("lifecycle");
                    }
                    AppLifecyclePhase::Inactive => {
                        // 这个平台的前后台只有两档，不产生 Inactive。
                    }
                }
            }
            HostEvent::WindowRect {
                window,
                left,
                top,
            } => {
                // 这里只留原点：surface 的尺寸由 XComponent 自己报。
                let rect = (left as f32, top as f32);
                let previous = self.window_rect.borrow().get(&window).copied();
                self.window_rect.borrow_mut().insert(window.clone(), rect);
                if previous.is_some_and(|(old_left, old_top)| old_left != rect.0 || old_top != rect.1) {
                    for target in self.route_targets(&window) {
                        target.notify_moved();
                    }
                }
            }
            HostEvent::Hover { window, hovered } => {
                self.pending_hover.borrow_mut().push((window, hovered));
            }
            HostEvent::Thermal { level } => {
                let state = match level {
                    ThermalLevel::Cool | ThermalLevel::Normal => ThermalState::Nominal,
                    ThermalLevel::Warm => ThermalState::Fair,
                    ThermalLevel::Hot => ThermalState::Serious,
                    ThermalLevel::Overheated
                    | ThermalLevel::Warning
                    | ThermalLevel::Emergency
                    | ThermalLevel::Escape => ThermalState::Critical,
                };
                if self.thermal.get() == state {
                    return;
                }
                self.thermal.set(state);
                self.pending_thermal.set(true);
            }
            HostEvent::OpenPath { path } => {
                let url = format!("file://{path}");
                let mut callback = self.open_urls.borrow_mut();
                if let Some(callback) = callback.as_mut() {
                    callback(vec![url]);
                } else {
                    super::vk::log(&format!("[gpui_ohos] no open-urls callback; {url} dropped"));
                }
            }
            HostEvent::NotificationResponse { tag, action_id } => {
                let response = SystemNotificationResponse {
                    tag: tag.into(),
                    action_id: action_id.map(Into::into),
                };
                if self.system_notification_response.borrow().is_none() {
                    super::vk::log(&format!(
                        "[gpui_ohos] no notification response callback; {response:?} dropped"
                    ));
                } else {
                    invoke_notification_callback(&self.system_notification_response, response);
                }
            }
            HostEvent::FileDrop {
                window,
                entries,
                x,
                y,
            } => {
                let position = crate::point(crate::px(x as f32), crate::px(y as f32));
                let paths: Vec<PathBuf> = entries
                    .iter()
                    .map(|entry| PathBuf::from(&entry.path))
                    .collect();
                for entry in &entries {
                    super::note_picked_path(PathBuf::from(&entry.path), entry.is_dir);
                }
                for target in self.route_targets(&window) {
                    target.dispatch_input(PlatformInput::FileDrop(FileDropEvent::Entered {
                        position,
                        paths: ExternalPaths(paths.iter().cloned().collect()),
                    }));
                }
                self.pending_file_drop
                    .borrow_mut()
                    .push_back((window, position));
            }
            HostEvent::DragEnded { window } => {
                for target in self.route_targets(&window) {
                    target.reset_pressed_button();
                    target.dispatch_input(PlatformInput::FileDrop(FileDropEvent::Ended));
                }
            }
            HostEvent::MemoryWarning => {
                self.pending_memory_warning.set(true);
            }
            HostEvent::Displays { items } => {
                let mut table: Vec<Rc<OhosDisplay>> = Vec::new();
                for info in &items {
                    if !(info.density_pixels > 0.0) {
                        super::vk::log(&format!(
                            "[gpui_ohos] display {} has density {}; skipped",
                            info.id, info.density_pixels
                        ));
                        continue;
                    }
                    table.push(Rc::new(OhosDisplay::from_info(info)));
                }
                if table.is_empty() {
                    super::vk::log(
                        "[gpui_ohos] displays: no usable display reported; keeping the current table",
                    );
                    return;
                }
                *self.displays.borrow_mut() = table;
                super::vk::log(&format!(
                    "[gpui_ohos] displays: {}",
                    self.displays.borrow().len()
                ));
                invoke_callback(&self.on_displays_changed);
                for window in self.windows() {
                    self.sync_window_display(&window);
                }
            }
            HostEvent::TextScale { factor } => {
                let requested = factor as f32;
                if !requested.is_finite() || requested <= 0.0 {
                    super::vk::log(&format!(
                        "[gpui_ohos] text scale {factor} is not usable; keeping {}",
                        self.text_scale.get()
                    ));
                    return;
                }
                let factor = requested.clamp(0.5, 3.0);
                if factor != requested {
                    super::vk::log(&format!(
                        "[gpui_ohos] text scale {requested} is out of 0.5..=3.0; using {factor}"
                    ));
                }
                if self.text_scale.get() == factor {
                    return;
                }
                self.text_scale.set(factor);
                super::vk::log(&format!("[gpui_ohos] text scale {factor}"));
                invoke_callback(&self.on_text_scale_change);
            }
            HostEvent::PowerMode { mode } => {
                let mode = match mode {
                    super::types::PowerMode::Normal => PowerMode::Balanced,
                    super::types::PowerMode::PowerSave
                    | super::types::PowerMode::ExtremePowerSave
                    | super::types::PowerMode::Custom => PowerMode::LowPower,
                    super::types::PowerMode::Performance => PowerMode::HighPower,
                    super::types::PowerMode::Unknown => PowerMode::Unknown,
                };
                if self.power_mode.get() == mode {
                    return;
                }
                self.power_mode.set(mode);
                invoke_callback(&self.on_power_mode_change);
            }
            HostEvent::SystemSleep => {
                super::vk::log("[gpui_ohos] system sleep");
                invoke_callback(&self.on_system_sleep);
            }
            HostEvent::KeyboardLayoutChanged => {
                super::vk::log("[gpui_ohos] keyboard layout changed");
                invoke_callback(&self.on_keyboard_layout_change);
            }
            HostEvent::A11yState { enabled } => {
                super::a11y::set_enabled(enabled);
            }
        }
    }

    fn sync_window_display(&self, window: &Rc<WindowShared>) {
        let id = window.display_id();
        let display = self
            .displays
            .borrow()
            .iter()
            .find(|display| u64::from(display.id()) == id)
            .cloned();
        let Some(display) = display else {
            super::vk::log(&format!(
                "[gpui_ohos] window {} is on display {id}, which the JS side did not report; keeping its current display",
                window.id()
            ));
            return;
        };
        window.apply_display((*display).clone());
        let scale = display.scale();
        if window.scale() != scale {
            window.apply_scale(scale);
        }
    }

    /// 主显示器，没有标主的那块时取表里第一块；显示器表还没报过时为 None。
    fn primary_ohos_display(&self) -> Option<Rc<OhosDisplay>> {
        let displays = self.displays.borrow();
        displays
            .iter()
            .find(|display| display.is_primary())
            .cloned()
            .or_else(|| displays.first().cloned())
    }

    pub(crate) fn take_restore_folder(&self) -> Option<PathBuf> {
        self.restore_folder.borrow_mut().take()
    }

    /// 向 JS 侧索取它恢复的目录，不等答案。
    ///
    /// 答案在 JS 线程上产生，交付却要平台线程，所以询问放在后台任务里等：在这里等会让
    /// 帧循环停住，停多久取决于 JS 线程。
    fn ask_restore_folder(&self) {
        let executor = self.background_executor.clone();
        executor
            .spawn(async move {
                let answer = match fs::restore_folder() {
                    Ok(Some(path)) => Some(PathBuf::from(path)),
                    Ok(None) => None,
                    Err(error) => {
                        super::vk::log(&format!(
                            "[gpui_ohos] asking for the restored folder failed: {error}"
                        ));
                        None
                    }
                };
                super::post(move |platform| platform.note_restore_folder(answer));
            })
            .detach();
    }

    /// Take the folder the pull answered with.
    pub(crate) fn note_restore_folder(&self, answer: Option<PathBuf>) {
        match answer {
            Some(path) => {
                super::note_picked_path(path.clone(), true);
                *self.restore_folder.borrow_mut() = Some(path);
            }
            None => {
                // 没有可恢复的目录，或者这次询问没有得到回答；两种都只问这一次。
                super::vk::log("[gpui_ohos] no folder to restore was named");
                return;
            }
        }
        self.deliver_restore_folder();
    }

    /// 把上一次会话的目录交给打开监听器。
    ///
    /// `OpenRequest::parse` 会去掉 `file://` 前缀，所以 URL 里原样放这条路径。
    fn deliver_restore_folder(&self) {
        let path = match self.take_restore_folder() {
            Some(path) => {
                // A pushed folder is the one delivery; the later pull would hand the same
                // folder over twice.
                self.restore_pulled.set(true);
                path
            }
            None if !self.restore_pulled.replace(true) => {
                // The folder may have been pushed before the backend could receive
                // events, so ask for it once and answer later.
                self.ask_restore_folder();
                return;
            }
            None => return,
        };
        let mut callback = self.open_urls.borrow_mut();
        match callback.as_mut() {
            Some(callback) => callback(vec![format!("file://{}", path.display())]),
            None => *self.restore_folder.borrow_mut() = Some(path),
        }
    }

    /// The window a picker should be shown in: the one the user is looking at.
    ///
    /// The picker renders inside the window it is given, so naming the wrong one
    /// puts it behind that window: with several open, the folder dialog opened in
    /// the first one was covered by the second and could not be dismissed.
    ///
    /// 没有聚焦窗口就没有地方开它，也不落回主窗口。
    fn picker_window(&self) -> Option<std::sync::Arc<WindowRecord>> {
        self.node_focused_surface()
            .and_then(|id| windows::get(&id))
    }

    /// Register the primary surface (the one that launched the application).
    pub(crate) fn set_surface(
        &self,
        id: &str,
        window: *mut c_void,
        width: u32,
        height: u32,
        density: f32,
    ) {
        let mut surfaces = self.registry.surfaces.borrow_mut();
        // Reuse the existing entry so any window already holding this Rc sees the
        // update; otherwise insert the primary at the front.
        let existing = surfaces
            .iter()
            .find(|(existing, _)| existing == id)
            .map(|(_, surface)| surface.clone());
        match existing {
            Some(surface) => {
                let mut state = surface.borrow_mut();
                if state.valid && !state.window.is_null() && state.window != window {
                    // Two native windows for one id. Overwriting would leave the first
                    // window drawing into the second one's surface.
                    super::vk::log(&format!(
                        "[gpui_ohos] surface {id} already has a window; not replacing it"
                    ));
                    return;
                }
                state.window = window;
                state.width = width;
                state.height = height;
                state.density = density;
                state.valid = true;
            }
            None => {
                surfaces.insert(
                    0,
                    (
                        id.to_string(),
                        Rc::new(RefCell::new(SurfaceState {
                            window,
                            width,
                            height,
                            density,
                            valid: true,
                            renderer: None,
                        })),
                    ),
                );
            }
        }
        drop(surfaces);

    }

    /// 应用首帧之前先呈现一帧背景色。
    ///
    /// 启动页撤掉之后到应用首帧之前，窗口里只有一块还没呈现过内容的 surface，合成器
    /// 显示的是黑色。渲染器在这里建好并提交一帧，第一个窗口接手这份渲染器。
    pub(crate) fn present_startup_background(&self) {
        let Some(surface) = self
            .registry
            .surfaces
            .borrow()
            .first()
            .map(|(_, surface)| surface.clone())
        else {
            return;
        };
        let (window, width, height) = {
            let state = surface.borrow();
            if !state.valid || state.window.is_null() || state.width == 0 || state.height == 0 {
                return;
            }
            (state.window, state.width, state.height)
        };
        let clear = super::window::clear_color(
            WindowBackground {
                kind: super::types::BackgroundKind::Opaque,
                color: window_ops::theme_background(),
            },
            self.appearance.get(),
        );
        let mut renderer = match super::vk::VkRenderer::new(window, width, height) {
            Ok(renderer) => renderer,
            Err(error) => {
                super::vk::log(&format!(
                    "[gpui_ohos] the startup background frame has no renderer: {error}"
                ));
                return;
            }
        };
        let extent = super::atlas::ATLAS_START_DIM;
        if let Err(error) = renderer.render_scene(
            clear,
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            super::vk::AtlasExtents {
                text: (extent, extent),
                sprites: (extent, extent),
            },
        ) {
            super::vk::log(&format!(
                "[gpui_ohos] the startup background frame failed: {error}"
            ));
            return;
        }
        super::vk::log("[gpui_ohos] the startup background frame is on screen");
        surface.borrow_mut().renderer = Some(renderer);
    }

    /// Register an additional XComponent surface created for another window. The
    /// window was opened with a placeholder for this id, so the entry is updated in
    /// place.
    pub(crate) fn add_surface(
        &self,
        id: &str,
        window: *mut c_void,
        width: u32,
        height: u32,
        density: f32,
    ) {
        let surface = {
            let mut surfaces = self.registry.surfaces.borrow_mut();
            if let Some((_, surface)) = surfaces.iter().find(|(existing, _)| existing == id) {
                surface.clone()
            } else {
                let surface = Rc::new(RefCell::new(SurfaceState::default()));
                surfaces.push((id.to_string(), surface.clone()));
                surface
            }
        };
        {
            let mut state = surface.borrow_mut();
            if state.valid && !state.window.is_null() && state.window != window {
                // Two native windows for one id; the second would take the entry
                // over and the first window would draw into it.
                super::vk::log(&format!(
                    "[gpui_ohos] surface {id} already has a window; not replacing it"
                ));
                return;
            }
            state.window = window;
            state.width = width;
            state.height = height;
            state.density = density;
            state.valid = true;
        }

        for window in self.registry.windows.borrow().iter() {
            if window.shares_surface(&surface) {
                window.on_surface_resized(width, height);
            }
        }
    }

    /// The surface a new window should use: an existing one, or a fresh
    /// placeholder plus a request to the JS side to create the XComponent.
    fn surface_for_window(&self, params: &WindowParams) -> (String, Rc<RefCell<SurfaceState>>) {
        let index = self.windows_opened.get();
        self.windows_opened.set(index + 1);
        super::vk::log(&format!(
            "[gpui_ohos] window request index={index} surfaces={} reopened={}",
            self.registry.surfaces.borrow().len(),
            index < self.registry.surfaces.borrow().len()
        ));
        let mut surfaces = self.registry.surfaces.borrow_mut();
        let (width, height, density) = surfaces
            .first()
            .map(|(_, surface)| {
                let state = surface.borrow();
                (state.width, state.height, state.density)
            })
            .unwrap_or((
                super::display::DEFAULT_PANEL.0,
                super::display::DEFAULT_PANEL.1,
                0.0,
            ));
        while surfaces.len() <= index {
            // 名字只发一次、从不重用：回来的名字会撞上表里仍然留着的那个窗口。
            let id = format!(
                "gpui_surface_{}",
                NEXT_SURFACE.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            );
            surfaces.push((
                id.clone(),
                Rc::new(RefCell::new(SurfaceState {
                    window: std::ptr::null_mut(),
                    width,
                    height,
                    density,
                    valid: false,
                    renderer: None,
                })),
            ));
            drop(surfaces);
            let request = create_window_request(
                &id,
                params,
                width,
                height,
                super::window::logical_scale(density),
            );
            let creating = window_ops::create_window(
                request.id,
                request.kind,
                request.left,
                request.top,
                request.width,
                request.height,
            );
            self.foreground_executor
                .spawn(async move {
                    if let Err(error) = creating.await {
                        super::vk::log(&format!(
                            "[gpui_ohos] the window could not be opened: {error}"
                        ));
                    }
                })
                .detach();
            surfaces = self.registry.surfaces.borrow_mut();
        }
        let id = surfaces[index].0.clone();
        let surface = surfaces[index].1.clone();
        if !surface.borrow().valid {
            // 复用一条还没起来的 surface（上次的窗口没建出来）。
            super::vk::log(&format!("[gpui_ohos] reusing surface {id} before it is up"));
        }
        (id, surface)
    }

    pub(crate) fn surface_resized(&self, id: &str, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        // 尺寸只记下来，帧循环开头再应用：重建交换链要等 GPU 空闲，而呈现就在那一拍里，
        // 不在这条投递路径上做。
        self.pending_surface_size
            .borrow_mut()
            .insert(id.to_string(), (width, height));
    }

    /// Apply the sizes the surfaces last reported. Leaving one behind would keep that
    /// window at its old size until it was resized again.
    fn apply_pending_surface_size(&self) {
        let pending: Vec<(String, u32, u32)> = self
            .pending_surface_size
            .borrow_mut()
            .drain()
            .map(|(id, (width, height))| (id, width, height))
            .collect();
        for (id, width, height) in pending {
            self.apply_surface_resized(&id, width, height);
        }
    }

    fn apply_surface_resized(&self, id: &str, width: u32, height: u32) {
        let surface = {
            let surfaces = self.registry.surfaces.borrow();
            surfaces
                .iter()
                .find(|(existing, _)| existing == id)
                .map(|(_, surface)| surface.clone())
        };
        let Some(surface) = surface else {
            return;
        };
        {
            let mut state = surface.borrow_mut();
            if state.valid && state.width == width && state.height == height {
                // 尺寸没变：边界与交换链已经是这个尺寸。
                return;
            }
            state.width = width;
            state.height = height;
            state.valid = true;
        }
        for window in self.registry.windows.borrow().iter() {
            if window.shares_surface(&surface) {
                window.on_surface_resized(width, height);
            }
        }
        self.request_frames();
    }

    pub(crate) fn surface_destroyed(&self, id: &str) {
        let surface = {
            let surfaces = self.registry.surfaces.borrow();
            surfaces
                .iter()
                .find(|(existing, _)| existing == id)
                .map(|(_, surface)| surface.clone())
        };
        let Some(surface) = surface else {
            // A second report about one window. The physical destruction is what
            // this stands for, and saying so twice must change nothing.
            super::vk::log(&format!("[gpui_ohos] surface destroyed again: {id}"));
            return;
        };
        {
            let mut state = surface.borrow_mut();
            state.valid = false;
            state.window = std::ptr::null_mut();
        }

        // The window is physically gone, and this is the only report the application
        // gets of it: its own close handling takes the workspace out of the session.
        let targets = self.route_targets(id);
        super::vk::log(&format!(
            "[gpui_ohos] surface gone {id}: {} window(s) matched",
            targets.len()
        ));
        for window in targets {
            window.notify_closed();
            window.mark_closed();
        }
        // 最后一个窗口的 surface 走了，这一轮就没有窗口了：它的 ability 实例也随之消失，
        // 不会再报 destroy，应用的关闭处理只能从这里起头。
        self.end_run_if_no_windows_left(id);
        forget_window(&self.registry.handles, id);
        self.registry
            .windows
            .borrow_mut()
            .retain(|window| !window.is_closed());
        // A window that closes never reports a blur, so the surface the JS side believes is
        // focused would keep naming it and the next focus request would look redundant.
        {
            let mut focused = self.registry.node_focused_surface.borrow_mut();
            if focused.as_deref() == Some(id) {
                *focused = None;
            }
        }
    }

    pub(crate) fn launch(&self) {
        let callback = self.pending_launch.borrow_mut().take();
        if let Some(callback) = callback {
            callback();
        }
    }

    pub(crate) fn retain_application(&self, handle: ApplicationHandle) {
        *self.application.borrow_mut() = Some(handle);
    }

    /// 逐个窗口重问处理器：可打印键该不该先给输入法，以及它收不收文本。
    ///
    /// 登记过的窗口才问，因为登记是「这一帧有处理器装上过」的唯一痕迹。窗口已经不在了
    /// 就注销；槽位空着的窗口两项都是 `false`。
    fn refresh_text_input_states(&self) {
        let windows = self.windows();
        for id in super::key_router::text_input_windows() {
            let window = windows
                .iter()
                .find(|window| !window.is_closed() && window.id() == id);
            let Some(window) = window else {
                super::key_router::forget_text_input(&id);
                continue;
            };
            let state = window.query_text_input_state();
            super::key_router::set_text_input_state(&id, state);
        }
    }

    /// One platform frame: apply pending sizes, drain input and foreground tasks, fire
    /// due timers, then draw.
    pub(crate) fn tick(&self) {
        // 按键归属要用的两个布尔在新的一帧里重问一遍，而且必须排在这一帧的任何输入
        // 之前：ArkUI 线程读的是这份登记。查询要进 gpui 的窗口更新，这里不在任何一次
        // 更新之内，是唯一安全的地方。
        self.refresh_text_input_states();
        // A resize waited for this moment: it blocks on the GPU.
        self.apply_pending_surface_size();
        // Asking for the previous folder while the app is still creating its startup
        // window opens the workspace in a second window and leaves an empty one on top,
        // so wait until a window has actually drawn.
        if !self.restore_delivered.get()
            && self
                .registry
                .windows
                .borrow()
                .iter()
                .any(|window| window.has_rendered())
        {
            self.restore_delivered.set(true);
            self.deliver_restore_folder();
        }
        // Input runs before the frame work: it arrives from other threads and the user
        // is waiting on it, while everything below is this thread's own schedule.
        super::run_queued_input(self);
        let mut receiver = self.main_receiver.clone();
        while let Ok(Some(runnable)) = receiver.try_pop() {
            runnable.run();
        }
        // The application installs its own panic handler while starting; take the
        // hook back so panics keep reaching hilog and the panic file.
        static HOOK_TICKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        if HOOK_TICKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 30 {
            super::install_panic_hook();
        }
        // Focus changes reach gpui through a callback that updates the window, which
        // must not happen while gpui still holds the app borrow: doing it between the
        // frame requests produced "RefCell already borrowed" on every window activation.
        self.dispatcher.run_due_timers();
        // 一帧里真正提交绘制的那一段单独计时：它和整帧的差就是定时器、焦点、悬停这些
        // 应用逻辑。
        let draw_started = std::time::Instant::now();
        // 绘制起点落在请求之前：gpui 的布局与绘制就发生在这个调用里，到它把场景交给
        // 渲染器为止，那一段才是应用自己算的那部分。
        super::frame_probe::begin_paint();
        self.request_frames();
        super::frame_probe::note_part(super::frame_probe::Part::Draw, draw_started.elapsed());
        self.apply_pending_file_drop();
        self.apply_pending_thermal();
        self.apply_pending_window_focus();
        self.apply_pending_hover();
        self.apply_pending_lifecycle();
        self.apply_pending_memory_warning();
        // The benchmark measures how fast frames can be produced, so keep drawing until
        // its budget runs out. The cap keeps a frame that never consumes budget from
        // hanging here.
        let mut burst = 0;
        while benchmark_enabled() && burst < Self::BENCHMARK_BURST {
            self.request_frames();
            burst += 1;
        }
    }

    /// How many frames one tick may produce while the benchmark runs.
    const BENCHMARK_BURST: usize = 32;

    /// 把等了一帧的落下动作发出去：先抬鼠标，再收掉可能还留着的拖拽。
    fn apply_pending_file_drop(&self) {
        let pending: Vec<(String, Point<Pixels>)> =
            self.pending_file_drop.borrow_mut().drain(..).collect();
        for (id, position) in pending {
            for window in self.route_targets(&id) {
                window.dispatch_input(PlatformInput::FileDrop(FileDropEvent::Submit { position }));
                window.dispatch_input(PlatformInput::FileDrop(FileDropEvent::Exited));
            }
        }
    }

    /// 把报来的热状态交给订阅者。
    ///
    /// 回调包着应用的状态，被调用方可能在回调里更新窗口，所以它不在收到事件的那次
    /// 更新里跑。
    fn apply_pending_thermal(&self) {
        if !self.pending_thermal.replace(false) {
            return;
        }
        invoke_callback(&self.on_thermal_change);
    }

    /// Apply the window focus changes queued by `handle_host_event`, in the order they
    /// arrived: several windows can report within one frame, and deactivating one window
    /// must not swallow another one's activation. Only one window is active at a time;
    /// leaving the others active keeps the input method attached to a window the user
    /// already left.
    fn apply_pending_window_focus(&self) {
        for (id, active) in self.pending_window_focus.borrow_mut().drain(..) {
            // 窗口换活动的那个起点是一次新的输入代次：上一个窗口还排着的输入作废。
            super::input_queue::next_generation();
            self.apply_focus(&id, active);
        }
    }

    /// Apply the hover changes queued by `handle_host_event`, in the order they arrived:
    /// several windows can report within one frame.
    fn apply_pending_hover(&self) {
        for (id, hovered) in self.pending_hover.borrow_mut().drain(..) {
            for window in self.route_targets(&id) {
                window.set_hovered(hovered);
            }
        }
    }

    /// 把报来的生命周期相位按到达顺序交给订阅者。
    fn apply_pending_lifecycle(&self) {
        let phases: Vec<AppLifecyclePhase> =
            self.pending_lifecycle.borrow_mut().drain(..).collect();
        if phases.is_empty() {
            return;
        }
        for phase in &phases {
            super::vk::log(&format!("[gpui_ohos] app lifecycle -> {phase:?}"));
        }
        for phase in phases {
            invoke_lifecycle_callback(&self.on_app_lifecycle, phase);
        }
    }

    /// 把报来的内存告急交给订阅者。
    fn apply_pending_memory_warning(&self) {
        if !self.pending_memory_warning.replace(false) {
            return;
        }
        super::vk::log("[gpui_ohos] memory warning");
        invoke_callback(&self.on_memory_warning);
    }

    pub(crate) fn request_frames(&self) {
        for window in self.registry.windows.borrow().iter() {
            if !window.is_closed() {
                window.request_frame();
            }
        }
    }

    pub(crate) fn window_count(&self) -> usize {
        self.registry
            .windows
            .borrow()
            .iter()
            .filter(|window| !window.is_closed())
            .count()
    }

    /// 每个窗口都是同一个 ability 的一个实例，而最先启动的那个实例在它自己的窗口关掉时
    /// 就报 destroy，此时应用里还有别的窗口在跑；它的关闭处理会把所有窗口一起清掉。所以
    /// 只有窗口真的一个不剩时才交给应用的关闭处理，最后归零由 surface_destroyed 报，那个
    /// 实例已经不在了，不会再报第二次。
    fn end_run_if_no_windows_left(&self, source: &str) {
        if self.quit_delivered.get() {
            return;
        }
        let remaining = self.window_count();
        if remaining > 0 {
            super::vk::log(&format!(
                "[gpui_ohos] {source}: {remaining} window(s) still open, the run continues"
            ));
            return;
        }
        self.quit_delivered.set(true);
        super::vk::log(&format!(
            "[gpui_ohos] {source}: no windows left, ending the run"
        ));
        if !invoke_quit_callback(&self.on_quit) {
            super::vk::log(
                "[gpui_ohos] quit handler could not shut down while the application was borrowed",
            );
        }
    }

    /// 问这个 id 下的窗口能不能关。
    ///
    /// 没有意见的窗口一律放行，所以未知的、已经关掉的 id 不会一直把窗口留住。
    pub(crate) fn should_close_window(&self, id: &str) -> bool {
        // Not route_targets: that one skips windows already marked closed, and a window
        // whose surface has gone is exactly the one the application still needs to be
        // asked about, since its answer saves the workspace out of the session.
        let targets = self.targets_for_surface(id);
        let allowed = targets.iter().all(|window| window.should_close());
        super::vk::log(&format!(
            "[gpui_ohos] asked to close {id}: {allowed} ({} window(s))",
            targets.len()
        ));
        allowed
    }

    /// Every window bound to a surface, closed one included.
    fn targets_for_surface(&self, id: &str) -> Vec<Rc<WindowShared>> {
        if id.is_empty() {
            return self.registry.windows.borrow().clone();
        }
        let surface = {
            let surfaces = self.registry.surfaces.borrow();
            surfaces
                .iter()
                .find(|(existing, _)| existing == id)
                .map(|(_, surface)| surface.clone())
        };
        let Some(surface) = surface else {
            return Vec::new();
        };
        self.registry
            .windows
            .borrow()
            .iter()
            .filter(|window| window.shares_surface(&surface))
            .cloned()
            .collect()
    }

    /// Windows an input event from a surface should reach. An empty id reaches every
    /// open window.
    pub(crate) fn route_targets(&self, id: &str) -> Vec<Rc<WindowShared>> {
        if id.is_empty() {
            return self.windows();
        }
        let surface = {
            let surfaces = self.registry.surfaces.borrow();
            surfaces
                .iter()
                .find(|(existing, _)| existing == id)
                .map(|(_, surface)| surface.clone())
        };
        let Some(surface) = surface else {
            return Vec::new();
        };
        self.registry
            .windows
            .borrow()
            .iter()
            .filter(|window| !window.is_closed() && window.shares_surface(&surface))
            .cloned()
            .collect()
    }

    /// Snapshot of live window state, for input routing and frame ticks.
    pub(crate) fn windows(&self) -> Vec<Rc<WindowShared>> {
        self.registry
            .windows
            .borrow()
            .iter()
            .filter(|window| !window.is_closed())
            .cloned()
            .collect()
    }

    /// 窗口背景生效之后同步给平台侧的窗口：清屏色跟着它走。
    pub(crate) fn set_window_background(&self, id: &str, background: WindowBackground) {
        for window in self.windows() {
            if window.id() == id {
                window.set_background(background);
                return;
            }
        }
        super::vk::log(&format!(
            "[gpui_ohos] no open window {id} to take the background {background:?}"
        ));
    }

    /// 当前活动窗口的窗口对象。节点焦点的那个窗口最贴近「用户正在这里的那个」，优先级
    /// 最高；退回活动标志时，两个以上窗口同时自称活动就不报，按创建顺序挑一个会把动作
    /// 送进第一个窗口。
    fn active_window_shared(&self) -> Option<Rc<WindowShared>> {
        let windows = self.windows();
        let focused = self.node_focused_surface();
        match windows
            .iter()
            .find(|window| focused.as_deref() == Some(window.id()))
        {
            Some(window) => Some(window.clone()),
            None => {
                let mut active_windows = windows.iter().filter(|window| window.is_active());
                let window = active_windows.next()?;
                active_windows.next().is_none().then(|| window.clone())
            }
        }
    }

    /// Text around the caret, the two UTF-16 indexes, and the absolute caret rect in
    /// physical pixels, for IME context notifications.
    pub(crate) fn ime_context(&self) -> Option<super::ImeContext> {
        let rects = self.window_rect.borrow();
        // The focused window first: with several windows open, the first one with an input
        // handler is not necessarily the one being typed into.
        let windows = self.windows();
        let ordered = windows
            .iter()
            .filter(|window| window.is_active())
            .chain(windows.iter().filter(|window| !window.is_active()));
        for window in ordered {
            if let Some(around) = window.ime_context() {
                let cursor = around.cursor;
                let scale = window.scale() as f64;
                // This window's own origin, not whichever window reported last.
                let (rect_x, rect_y) = rects
                    .get(window.id())
                    .map_or((0.0, 0.0), |(x, y)| (*x, *y));
                let left = rect_x as f64 + cursor.origin.x.as_f32() as f64 * scale;
                let top = rect_y as f64 + cursor.origin.y.as_f32() as f64 * scale;
                let width = cursor.size.width.as_f32() as f64 * scale;
                let height = cursor.size.height.as_f32() as f64 * scale;
                return Some(super::ImeContext {
                    left: around.left,
                    right: around.right,
                    cursor_index: around.cursor_index,
                    anchor_index: around.anchor_index,
                    cursor: (left, top, width, height),
                });
            }
        }
        None
    }

    /// 把一条输入法指令交给指定的窗口。
    ///
    /// 会话结束时对旧窗口的补交走这条路：那时焦点已经移走，按当前焦点去找窗口会把
    /// 文字插进用户刚切过去的那个。
    pub(crate) fn handle_ime_for(&self, id: &str, command: super::inputmethod::ImeCommand) {
        for window in self.route_targets(id) {
            window.handle_ime(&command);
        }
    }

    /// 把输入法指令交给正在输入的那个窗口。
    ///
    /// 交给每个窗口会把在别处输入的文字插进主窗口的编辑器，正在输入的就是那个活动的窗口。
    pub(crate) fn handle_ime(&self, command: super::inputmethod::ImeCommand) {
        let windows = self.windows();
        let active = windows.iter().find(|window| window.is_active());
        // Falling back to the first window sent text composed in another window into the
        // main one. The input method's own window is the only other legitimate target.
        let owner = super::inputmethod::owner();
        let target = active.or_else(|| {
            owner
                .as_deref()
                .and_then(|owner| windows.iter().find(|window| window.id() == owner))
        });
        let Some(window) = target else {
            super::vk::log("[gpui_ohos] ime command with no window to take it");
            return;
        };
        super::vk::log(&format!(
            "[gpui_ohos] ime -> {} ({})",
            window.id(),
            if active.is_some() { "active" } else { "owner" }
        ));
        window.handle_ime(&command);
    }

    /// 把修饰键状态的变化送给这个 surface 的窗口；焦点丢失时的复位用空 id 调用，把复位
    /// 之后的状态送到每个窗口。
    pub(crate) fn dispatch_modifiers(&self, id: &str, modifiers: Modifiers) {
        for window in self.route_targets(id) {
            window.dispatch_input(PlatformInput::ModifiersChanged(
                crate::ModifiersChangedEvent {
                    modifiers,
                    capslock: super::key_router::capslock(),
                },
            ));
        }
    }

    /// 把一次按下或抬起交给窗口；按键没有被消费时按需补投它的字符。
    ///
    /// 补投只在这次分派确实没有人消费时发生，判据是 GPUI 的返回值：绑定、多键前缀、
    /// 监听器只要要了它，顺序就停在它们那里。
    pub(crate) fn dispatch_key(
        &self,
        id: &str,
        down: bool,
        keystroke: crate::Keystroke,
        text_fallback: bool,
    ) {
        for window in self.route_targets(id) {
            if !down {
                window.dispatch_input(PlatformInput::KeyUp(crate::KeyUpEvent {
                    keystroke: keystroke.clone(),
                }));
                continue;
            }
            let result = window.dispatch_input(PlatformInput::KeyDown(crate::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }));
            if !text_fallback || !result.propagate {
                continue;
            }
            let Some(text) = keystroke
                .key_char
                .as_deref()
                .filter(|text| !text.chars().all(char::is_control))
            else {
                continue;
            };
            window.dispatch_text(text);
        }
    }

    /// Type text the input method left to the key path.
    pub(crate) fn dispatch_text(&self, id: &str, text: &str) {
        for window in self.route_targets(id) {
            window.dispatch_text(text);
        }
    }
}

/// Surface 名字的来源。名字只发一次、从不重用：回来的名字会撞上表里仍然留着的那个窗口。
static NEXT_SURFACE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

/// 窗口形态映射到协议层的取值：辅助窗口属于打开它的窗口并浮在它上面，只有编辑器
/// 窗口是顶层窗口。
fn window_kind(kind: &WindowKind) -> super::types::WindowKind {
    match kind {
        WindowKind::Normal => super::types::WindowKind::Normal,
        WindowKind::Floating => super::types::WindowKind::Floating,
        WindowKind::PopUp | WindowKind::AnchoredPopup(_) => super::types::WindowKind::Popup,
        WindowKind::Dialog => super::types::WindowKind::Dialog,
    }
}

/// 一次建窗请求：窗口 id、形态与设备像素几何。
struct WindowRequest {
    id: String,
    kind: super::types::WindowKind,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

fn create_window_request(
    id: &str,
    params: &WindowParams,
    fallback_width: u32,
    fallback_height: u32,
    scale: f32,
) -> WindowRequest {
    // 三种开窗状态都带着窗口的初始或还原尺寸。
    let bounds = match params.window_bounds {
        WindowBounds::Windowed(bounds)
        | WindowBounds::Maximized(bounds)
        | WindowBounds::Fullscreen(bounds) => bounds,
    };
    let left = (bounds.origin.x.as_f32() * scale).round() as i32;
    let top = (bounds.origin.y.as_f32() * scale).round() as i32;
    let width = (bounds.size.width.as_f32() * scale).round().max(0.0) as u32;
    let height = (bounds.size.height.as_f32() * scale).round().max(0.0) as u32;
    let (width, height) = if width == 0 || height == 0 {
        (fallback_width, fallback_height)
    } else {
        (width, height)
    };
    WindowRequest {
        id: id.to_string(),
        kind: window_kind(&params.kind),
        left,
        top,
        width: width as i32,
        height: height as i32,
    }
}

/// Map a GPUI cursor style to the schema's CursorStyle.
fn cursor_style(style: CursorStyle) -> CursorStyleName {
    match style {
        CursorStyle::Arrow => CursorStyleName::Default,
        CursorStyle::IBeam => CursorStyleName::TextCursor,
        CursorStyle::Crosshair => CursorStyleName::Cross,
        CursorStyle::ClosedHand => CursorStyleName::HandGrabbing,
        CursorStyle::OpenHand => CursorStyleName::HandOpen,
        CursorStyle::PointingHand => CursorStyleName::HandPointing,
        CursorStyle::ResizeLeft => CursorStyleName::West,
        CursorStyle::ResizeRight => CursorStyleName::East,
        CursorStyle::ResizeLeftRight => CursorStyleName::WestEast,
        CursorStyle::ResizeUp => CursorStyleName::North,
        CursorStyle::ResizeDown => CursorStyleName::South,
        CursorStyle::ResizeUpDown => CursorStyleName::NorthSouth,
        CursorStyle::ResizeUpLeftDownRight => CursorStyleName::NorthWestSouthEast,
        CursorStyle::ResizeUpRightDownLeft => CursorStyleName::NorthEastSouthWest,
        CursorStyle::ResizeColumn => CursorStyleName::ResizeLeftRight,
        CursorStyle::ResizeRow => CursorStyleName::ResizeUpDown,
        CursorStyle::IBeamCursorForVerticalLayout => CursorStyleName::HorizontalTextCursor,
        CursorStyle::OperationNotAllowed => CursorStyleName::CursorForbid,
        CursorStyle::DragLink => CursorStyleName::Move,
        CursorStyle::DragCopy => CursorStyleName::CursorCopy,
        CursorStyle::ContextualMenu => CursorStyleName::CursorCircle,
    }
}

/// 把一条选择结果变成 GPUI 传下去的句柄，连同「这是不是目录」交给登记表。
fn picked_handle(item: &PickedItem) -> (PathBuf, bool) {
    match item {
        PickedItem::File { path, .. } => (PathBuf::from(path), false),
        PickedItem::Dir { path } => (PathBuf::from(path), true),
    }
}

impl Platform for OhosPlatform {
    fn background_executor(&self) -> BackgroundExecutor {
        self.background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text_system.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        // 帧循环在平台线程上（`ohos.rs` 的主循环），JS 侧只调 `tick()`；回调先记下来，
        // XComponent surface 就绪之后由 `run_app_on_surface` 调用。
        *self.pending_launch.borrow_mut() = Some(on_finish_launching);
    }

    /// 关掉最后一个窗口之后应用自己退出，与桌面平台一致。
    fn quits_after_last_window_by_default(&self) -> bool {
        true
    }

    fn quit(&self) {
        // 结束进程由平台侧的退出请求做，但也不能从这里直接发出：这次调用返回之后的收尾
        // 工作排在同一个线程上，提前离开会把它丢掉，所以循环在队列空了之后才送出退出。
        super::window::QUITTING.store(true, std::sync::atomic::Ordering::Relaxed);
        super::request_quit();
    }

    fn restart(&self, _binary_path: Option<PathBuf>, _arguments: Vec<std::ffi::OsString>) {}

    /// 抬高当前活动窗口：对它调 showWindow()，已显示的应用主窗口因此提到最上层。
    /// 没有活动窗口时什么也不做，记一行。
    fn activate(&self, _ignoring_other_apps: bool) {
        let Some(shared) = self.active_window_shared() else {
            super::vk::log("[gpui_ohos] activate: no active window to raise");
            return;
        };
        let Some(window) = windows::get(shared.id()) else {
            return;
        };
        if let Err(error) = window_ops::show_window(&window) {
            super::vk::log(&format!("[gpui_ohos] activate failed: {error}"));
        }
    }

    /// 隐藏指针，直到下一次鼠标移动。目标是最近一次指针所在的窗口，没有就不发。
    fn hide_cursor_until_mouse_moves(&self) {
        if !self.cursor_visible.replace(false) {
            return;
        }
        let id = self.registry.pointer_surface.borrow().clone();
        let Some(id) = id else {
            super::vk::log("[gpui_ohos] 光标隐藏：指针还没落在任何窗口上，不发");
            return;
        };
        let Some(window) = windows::get(&id) else {
            return;
        };
        *self.cursor_hidden_window.borrow_mut() = Some(id);
        window_ops::hide_cursor(&window);
    }

    fn is_cursor_visible(&self) -> bool {
        self.cursor_visible.get()
    }

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        self.displays
            .borrow()
            .iter()
            .map(|display| display.clone() as Rc<dyn PlatformDisplay>)
            .collect()
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        self.primary_ohos_display()
            .map(|display| display as Rc<dyn PlatformDisplay>)
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        let active = self.active_window_shared()?;
        self.registry
            .handles
            .borrow()
            .iter()
            .find(|(_, shared)| {
                shared
                    .upgrade()
                    .map_or(false, |shared| Rc::ptr_eq(&shared, &active))
            })
            .map(|(handle, _)| *handle)
    }

    fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        // 已经关掉的窗口不列进来：会话存的就是这张表，留着它下次启动会又冒出来。
        Some(
            self.registry
                .handles
                .borrow()
                .iter()
                .filter(|(_, shared)| shared.upgrade().map_or(false, |shared| !shared.is_closed()))
                .map(|(handle, _)| *handle)
                .collect(),
        )
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        // The first window uses the primary surface; later windows get a fresh XComponent
        // the JS side creates on demand, whose surface is filled in when the JS side reports it.
        let (id, surface) = self.surface_for_window(&options);
        let shared = WindowShared::new(id, surface, self.foreground_executor.clone(), options);
        // The window holding the primary surface is the main one; nothing compares ids by
        // name.
        if self
            .registry
            .surfaces
            .borrow()
            .first()
            .map_or(false, |(first, _)| *first == shared.id())
        {
            shared.mark_primary();
        }
        // 应用启动时创建的第一个窗口就是用户眼前的那个：焦点事件还没报上来之前，它是唯一
        // 可以算作活动窗口的窗口，否则启动阶段那些按活动窗口定向的动作会进入全局分派。
        if self.windows().is_empty() {
            shared.set_active(true);
        }
        self.registry.windows.borrow_mut().push(shared.clone());
        self.registry
            .handles
            .borrow_mut()
            .push((handle, Rc::downgrade(&shared)));
        Ok(Box::new(OhosWindow::new(shared)))
    }

    fn window_appearance(&self) -> WindowAppearance {
        self.appearance.get()
    }

    fn set_window_background_color(&self, color: Hsla) {
        window_ops::set_theme_background(color.to_rgb());
    }

    /// 上游 trait 是同步的，而答复要等：起一条后台任务把应答接回来，失败按类型进日志。
    fn open_url(&self, url: &str) {
        let url = url.to_string();
        self.foreground_executor
            .spawn(async move {
                if let Err(error) = app::open_url(&url).await {
                    super::vk::log(&system_action_failure("open_url", &url, &error));
                }
            })
            .detach();
    }

    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>) {
        // Only remember the listener: the folder is delivered from tick once a window has
        // drawn.
        *self.open_urls.borrow_mut() = Some(callback);
    }

    fn register_url_scheme(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Err(anyhow::anyhow!(
            "URL scheme registration not supported on OHOS"
        )))
    }

    /// 上游 trait 是同步的，而发布要等平台的答复：起一条前台任务等它，失败按类型进日志。
    fn show_system_notification(&self, notification: SystemNotification) {
        let tag = notification.tag.to_string();
        let title = notification.title.to_string();
        let body = notification.body.to_string();
        let actions: Vec<NotificationAction> = notification
            .actions
            .iter()
            .map(|action| NotificationAction {
                id: action.id.to_string(),
                label: action.label.to_string(),
            })
            .collect();
        self.foreground_executor
            .spawn(async move {
                if let Err(error) = notifications::show(&tag, &title, &body, &actions).await {
                    super::vk::log(&system_action_failure("show_notification", &tag, &error));
                }
            })
            .detach();
    }

    /// 取消的请求在这里就发出去，答复由一条 detach 的任务等，失败记日志：返回的任务已经
    /// 就绪，调用方把它丢掉时取消照样发生（上游 `dismiss_system_notification` 的约定）。
    fn dismiss_system_notification(&self, tag: &str) -> Task<()> {
        let tag = tag.to_string();
        self.foreground_executor
            .spawn(async move {
                if let Err(error) = notifications::dismiss(&tag).await {
                    super::vk::log(&system_action_failure("dismiss_notification", &tag, &error));
                }
            })
            .detach();
        Task::ready(())
    }

    fn on_system_notification_response(
        &self,
        callback: Box<dyn FnMut(SystemNotificationResponse)>,
    ) {
        *self.system_notification_response.borrow_mut() = Some(callback);
    }

    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        let (sender, receiver) = oneshot::channel();
        let Some(window) = self.picker_window() else {
            super::vk::log("[gpui_ohos] no focused window for the picker; request dropped");
            // 丢掉发送端只会让调用方看到一次被取消的等待，与「用户没选」分不开。
            if sender
                .send(Err(anyhow::anyhow!("no window to open the picker in")))
                .is_err()
            {
                super::vk::log("[gpui_ohos] nobody is waiting for the picker answer");
            }
            return receiver;
        };
        self.foreground_executor
            .spawn(async move {
                // 结果走应答交回调用方。
                // 失败与用户没选必须是两回事：取消答 Ok(None)，打不开就答 Err，
                // 否则失败在界面上和取消长得一模一样。
                let answer = match picker::pick_paths(
                    &window,
                    options.files,
                    options.directories,
                    options.multiple,
                )
                .await
                {
                    Ok(items) => {
                        let paths: Vec<PathBuf> = items
                            .iter()
                            .map(|item| {
                                let (path, is_dir) = picked_handle(item);
                                super::note_picked_path(path.clone(), is_dir);
                                path
                            })
                            .collect();
                        Ok(if paths.is_empty() { None } else { Some(paths) })
                    }
                    Err(error) => Err(anyhow::anyhow!("the picker failed: {error}")),
                };
                // 应答被拒的原因必须出现在日志里：否则界面上只表现为没反应。
                if let Err(error) = &answer {
                    super::vk::log(&format!("[gpui_ohos] picker answer rejected: {error}"));
                }
                if sender.send(answer).is_err() {
                    super::vk::log("[gpui_ohos] nobody is waiting for the picker answer");
                }
            })
            .detach();
        receiver
    }

    fn prompt_for_new_path(
        &self,
        _directory: &std::path::Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        let (sender, receiver) = oneshot::channel();
        let Some(window) = self.picker_window() else {
            super::vk::log("[gpui_ohos] no focused window for the picker; request dropped");
            // 丢掉发送端只会让调用方看到一次被取消的等待，与「用户没选」分不开。
            if sender
                .send(Err(anyhow::anyhow!("no window to open the picker in")))
                .is_err()
            {
                super::vk::log("[gpui_ohos] nobody is waiting for the save dialog answer");
            }
            return receiver;
        };
        let suggested_name = suggested_name.unwrap_or("").to_string();
        self.foreground_executor
            .spawn(async move {
                // 答空表示用户没选，那不是错误；失败才答 Err。
                let answer = match picker::pick_new_path(&window, &suggested_name).await {
                    Ok(Some(path)) => {
                        let path = PathBuf::from(path);
                        super::note_picked_path(path.clone(), false);
                        Ok(Some(path))
                    }
                    Ok(None) => Ok(None),
                    Err(error) => Err(anyhow::anyhow!("the save dialog failed: {error}")),
                };
                if let Err(error) = &answer {
                    super::vk::log(&format!("[gpui_ohos] save dialog answer rejected: {error}"));
                }
                if sender.send(answer).is_err() {
                    super::vk::log("[gpui_ohos] nobody is waiting for the picker answer");
                }
            })
            .detach();
        receiver
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    /// 同 `open_url`：答复在平台队列上等，失败的类型落进日志。
    fn reveal_path(&self, path: &std::path::Path) {
        let path = path.to_path_buf();
        self.foreground_executor
            .spawn(async move {
                if let Err(error) = app::reveal_path(&path).await {
                    let subject = path.display().to_string();
                    super::vk::log(&system_action_failure("reveal_path", &subject, &error));
                }
            })
            .detach();
    }

    fn open_with_system(&self, path: &std::path::Path) {
        let path = path.to_path_buf();
        self.foreground_executor
            .spawn(async move {
                if let Err(error) = app::open_with(&path).await {
                    let subject = path.display().to_string();
                    super::vk::log(&system_action_failure("open_with", &subject, &error));
                }
            })
            .detach();
    }

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        *self.on_quit.borrow_mut() = Some(callback);
    }

    fn on_reopen(&self, callback: Box<dyn FnMut()>) {
        *self.on_reopen.borrow_mut() = Some(callback);
    }

    fn on_system_wake(&self, callback: Box<dyn FnMut()>) {
        *self.on_system_wake.borrow_mut() = Some(callback);
    }

    fn on_system_sleep(&self, callback: Box<dyn FnMut()>) {
        *self.on_system_sleep.borrow_mut() = Some(callback);
    }

    fn on_app_lifecycle(&self, callback: Box<dyn FnMut(AppLifecyclePhase)>) {
        *self.on_app_lifecycle.borrow_mut() = Some(callback);
    }

    fn on_memory_warning(&self, callback: Box<dyn FnMut()>) {
        *self.on_memory_warning.borrow_mut() = Some(callback);
    }

    fn on_displays_changed(&self, callback: Box<dyn FnMut()>) {
        *self.on_displays_changed.borrow_mut() = Some(callback);
    }

    fn platform_info(&self) -> crate::PlatformInfo {
        crate::PlatformInfo {
            os: crate::OperatingSystem::Linux,
            target: crate::PlatformTarget::Native,
        }
    }

    /// 屏幕常亮由每个窗口的设置管：计数从 0 变 1 时对每个窗口打开，最后一个 guard 释放时关掉。
    fn prevent_idle_sleep(&self, _reason: &str) -> Task<Result<crate::ActivityGuard>> {
        Task::ready(Ok(keep_screen_on_guard()))
    }

    /// OHOS 没有 App Nap 一类的后台节流，按屏幕常亮处理。
    fn prevent_app_nap(&self, _reason: &str) -> ActivityGuard {
        keep_screen_on_guard()
    }

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>) {
        *self.app_menu_action.borrow_mut() = Some(callback);
    }

    fn on_will_open_app_menu(&self, callback: Box<dyn FnMut()>) {
        *self.app_menu_will_open.borrow_mut() = Some(callback);
    }

    fn on_validate_app_menu_command(
        &self,
        callback: Box<dyn FnMut(&dyn Action) -> Option<MenuCommandState>>,
    ) {
        *self.app_menu_validate.borrow_mut() = Some(callback);
    }

    fn compositor_name(&self) -> &'static str {
        "OHOS"
    }

    fn app_path(&self) -> Result<PathBuf> {
        Err(anyhow::anyhow!("app_path not available on OHOS"))
    }

    fn path_for_auxiliary_executable(&self, _name: &str) -> Result<PathBuf> {
        Err(anyhow::anyhow!(
            "path_for_auxiliary_executable not available on OHOS"
        ))
    }

    /// 光标样式是窗口级属性，目标是指针最近所在的那个窗口，由指针事件自己带着。
    /// 没有窗口就没有目标：记不到就不发，不拿活动窗口或主窗口顶替。
    fn set_cursor_style(&self, style: CursorStyle) {
        self.cursor_style.set(style);
        let id = self.registry.pointer_surface.borrow().clone();
        let Some(id) = id else {
            if !self.cursor_target_logged.replace(true) {
                super::vk::log("[gpui_ohos] 指针还没落在任何窗口上，光标样式不发");
            }
            return;
        };
        let Some(window) = windows::get(&id) else {
            return;
        };
        // 失败由 `set_cursor` 记一行；成功不记，每帧都可能重设样式，记成功会淹掉日志。
        window_ops::set_cursor(&window, cursor_style(style));
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        // 探针还没跑完时按没有鼠标算：滚动条保持显示，探针确认有鼠标之后才自动隐藏。
        input_devices::has_mouse().unwrap_or(false)
    }

    fn read_clipboard(&self, kind: ClipboardKind) -> Option<ClipboardItem> {
        match kind {
            ClipboardKind::Standard | ClipboardKind::Primary => self.read_pasteboard(),
        }
    }

    /// 缺授权时等授权结论再读：授权框要用户回答，同步读只能先返回 None。
    fn read_clipboard_async(
        &self,
        kind: ClipboardKind,
    ) -> Task<Result<Option<ClipboardItem>, ClipboardReadError>> {
        match kind {
            ClipboardKind::Standard | ClipboardKind::Primary => self.read_pasteboard_async(),
        }
    }

    fn write_clipboard(&self, kind: ClipboardKind, item: ClipboardItem) {
        match kind {
            ClipboardKind::Standard | ClipboardKind::Primary => {
                super::clipboard::write_item(&item);
            }
        }
    }

    fn write_credentials(&self, url: &str, username: &str, password: &[u8]) -> Task<Result<()>> {
        let url = url.to_string();
        let username = username.to_string();
        let password = password.to_vec();
        self.background_executor
            .spawn(async move { Ok(super::credentials::write(&url, &username, &password).await?) })
    }

    fn read_credentials(&self, url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        let url = url.to_string();
        self.background_executor
            .spawn(async move { Ok(super::credentials::read(&url).await?) })
    }

    fn delete_credentials(&self, url: &str) -> Task<Result<()>> {
        let url = url.to_string();
        self.background_executor
            .spawn(async move { Ok(super::credentials::delete(&url).await?) })
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(OhosKeyboardLayout)
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(OhosKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>) {
        *self.on_keyboard_layout_change.borrow_mut() = Some(callback);
    }

    fn thermal_state(&self) -> ThermalState {
        self.thermal.get()
    }

    fn on_thermal_state_change(&self, callback: Box<dyn FnMut()>) {
        *self.on_thermal_change.borrow_mut() = Some(callback);
    }

    fn text_scale_factor(&self) -> f32 {
        self.text_scale.get()
    }

    fn on_text_scale_factor_change(&self, callback: Box<dyn FnMut()>) {
        *self.on_text_scale_change.borrow_mut() = Some(callback);
    }

    fn power_mode(&self) -> PowerMode {
        self.power_mode.get()
    }

    fn on_power_mode_change(&self, callback: Box<dyn FnMut()>) {
        *self.on_power_mode_change.borrow_mut() = Some(callback);
    }

    /// 诊断状态：窗口表与显示器表。窗口表与 `PlatformWindow` 报的单个窗口是同一份。
    fn debug_state(&self) -> serde_json::Value {
        let windows: Vec<serde_json::Value> = self
            .windows()
            .iter()
            .map(|window| window.debug_state())
            .collect();
        let displays: Vec<serde_json::Value> = self
            .displays()
            .into_iter()
            .map(|display| {
                serde_json::json!({
                    "id": u64::from(display.id()),
                    "bounds": display.bounds(),
                    "visible_bounds": display.visible_bounds(),
                    "refresh_interval_seconds": display
                        .refresh_interval()
                        .map(|interval| interval.as_secs_f64()),
                })
            })
            .collect();
        serde_json::json!({
            "windows": windows,
            "displays": displays,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::system_action_failure;
    use crate::ohos::types::PlatformError;

    #[test]
    fn each_system_action_failure_keeps_its_kind_and_reason() {
        let refused = system_action_failure(
            "open_url",
            "https://example.com",
            &PlatformError::NotPermitted("没有授权".to_string()),
        );
        assert!(refused.contains("open_url"), "{refused}");
        assert!(refused.contains("https://example.com"), "{refused}");
        assert!(refused.contains("not permitted"), "{refused}");
        assert!(refused.contains("没有授权"), "{refused}");

        let failed = system_action_failure(
            "reveal_path",
            "/data/storage/el2/a",
            &PlatformError::Failed {
                code: 13900012,
                message: "打不开".to_string(),
            },
        );
        assert!(failed.contains("reveal_path"), "{failed}");
        assert!(failed.contains("failed"), "{failed}");
        assert!(failed.contains("13900012"), "{failed}");
        assert!(failed.contains("打不开"), "{failed}");

        let missing = system_action_failure(
            "open_with",
            "/data/storage/el2/a",
            &PlatformError::NotFound("目标不存在".to_string()),
        );
        assert!(missing.contains("open_with"), "{missing}");
        assert!(missing.contains("not found"), "{missing}");
        assert!(missing.contains("目标不存在"), "{missing}");
    }
}
