//! 窗口表：按窗口 id 索引的窗口对象、窗口号与关闭状态。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::ohos::js::event::Listener;
use crate::ohos::js::object::JsObject;
use crate::ohos::types::{BackgroundKind, DecorMode, PlatformError};

/// 一个窗口的 native 记录。
pub struct WindowRecord {
    /// 窗口 id：native 命名，只用于日志与窗口表。
    pub id: String,
    /// 所属 ability 实例的编号。
    pub ability_id: u64,
    /// 持有的 `window.Window` 对象。
    pub window: JsObject,
    /// 平台窗口号（OH_WindowManager 的 id），还没取到时为 -1。
    pub window_number: i32,
    /// 是不是子窗（属于别的窗口的 stage）。
    pub is_sub_window: bool,
    /// 窗口是否已经关闭。
    closed: AtomicBool,
    /// 子窗是不是模态的：模态子窗不支持调层级。
    modal: AtomicBool,
    /// 页面是否已经把 NodeContent 交来。
    page_attached: AtomicBool,
    /// 请求的背景档位：页面就绪之前先记着，就绪之后在 `window_ops::dress` 里应用。
    background: Mutex<BackgroundKind>,
    /// 页面就绪之前请求的标题，页面就绪之后补上。
    pending_title: Mutex<Option<String>>,
    /// 页面就绪之前请求的装饰栏，页面就绪之后补上。
    pending_decor: Mutex<Option<DecorMode>>,
    /// 挂在这个窗口上的事件监听。
    pub listeners: Mutex<Vec<Listener>>,
}

impl WindowRecord {
    pub fn new(
        id: String,
        ability_id: u64,
        window: JsObject,
        window_number: i32,
        is_sub_window: bool,
    ) -> Self {
        Self {
            id,
            ability_id,
            window,
            window_number,
            is_sub_window,
            closed: AtomicBool::new(false),
            modal: AtomicBool::new(false),
            page_attached: AtomicBool::new(false),
            background: Mutex::new(BackgroundKind::Opaque),
            pending_title: Mutex::new(None),
            pending_decor: Mutex::new(None),
            listeners: Mutex::new(Vec::new()),
        }
    }

    /// 窗口是否已经关闭。
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// 标记窗口关闭。
    pub fn mark_closed(&self) {
        self.closed.store(true, Ordering::Release);
    }

    /// 子窗是不是模态的。
    pub fn is_modal(&self) -> bool {
        self.modal.load(Ordering::Acquire)
    }

    /// 记下这个子窗是模态的。
    pub fn mark_modal(&self) {
        self.modal.store(true, Ordering::Release);
    }

    /// 页面是否已经把 NodeContent 交来：窗口内容就绪之后才调窗口的 JS 方法。
    pub fn page_attached(&self) -> bool {
        self.page_attached.load(Ordering::Acquire)
    }

    /// 记下页面已经交来 NodeContent。
    pub fn mark_page_attached(&self) {
        self.page_attached.store(true, Ordering::Release);
    }

    /// 请求的背景档位。
    pub fn background(&self) -> BackgroundKind {
        *self
            .background
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 记下请求的背景档位。
    pub fn request_background(&self, kind: BackgroundKind) {
        *self
            .background
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = kind;
    }

    /// 记下页面就绪之前的标题。
    pub fn request_title(&self, title: String) {
        *self
            .pending_title
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(title);
    }

    /// 取走页面就绪之前记下的标题。
    pub fn take_title(&self) -> Option<String> {
        self.pending_title
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    /// 记下页面就绪之前的装饰栏。
    pub fn request_decor(&self, mode: DecorMode) {
        *self
            .pending_decor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(mode);
    }

    /// 取走页面就绪之前记下的装饰栏。
    pub fn take_decor(&self) -> Option<DecorMode> {
        self.pending_decor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    /// 平台窗口号；还没取到时答 NoWindowNumber。
    pub fn window_number(&self) -> Result<i32, PlatformError> {
        if self.window_number < 0 {
            Err(PlatformError::NoWindowNumber)
        } else {
            Ok(self.window_number)
        }
    }
}

static WINDOWS: OnceLock<Mutex<HashMap<String, Arc<WindowRecord>>>> = OnceLock::new();

fn windows() -> &'static Mutex<HashMap<String, Arc<WindowRecord>>> {
    WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 主窗的窗口 id：应用自己开的窗口用 surface 名字（`gpui_surface_N`）。
pub fn next_id() -> String {
    "gpui_surface".to_string()
}

/// 登记一个窗口。
pub fn register(record: WindowRecord) -> Arc<WindowRecord> {
    let record = Arc::new(record);
    windows()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(record.id.clone(), record.clone());
    record
}

/// 按 id 找窗口。
pub fn get(id: &str) -> Option<Arc<WindowRecord>> {
    windows()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(id)
        .cloned()
}

/// 释放一个窗口：置关闭标记、摘掉它的事件监听，并从窗口表移除。
///
/// 监听在锁内取出、出锁之后按逆序丢（设计 6.3）：`Listener` 的 `off` 要回调 JS，
/// 不能握着 listeners 的锁做。
pub fn release(window: &Arc<WindowRecord>) {
    window.mark_closed();
    let mut listeners = {
        let mut guard = window
            .listeners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *guard)
    };
    remove(&window.id);
    while let Some(listener) = listeners.pop() {
        drop(listener);
    }
}

/// 摘下一个窗口。
pub fn remove(id: &str) -> Option<Arc<WindowRecord>> {
    windows()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(id)
}

/// 全部窗口。
pub fn all() -> Vec<Arc<WindowRecord>> {
    windows()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .values()
        .cloned()
        .collect()
}

/// 某个 ability 实例的全部窗口。
pub fn for_ability(ability_id: u64) -> Vec<Arc<WindowRecord>> {
    all()
        .into_iter()
        .filter(|record| record.ability_id == ability_id)
        .collect()
}
