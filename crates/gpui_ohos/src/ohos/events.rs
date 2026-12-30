//! 平台内部事件：窗口、能力与系统状态的变化都走这里，投给平台线程。

use crate::ohos::types::{
    Appearance, DisplayInfo, DragEntry, LifecyclePhase, PowerMode, ThermalLevel, WindowStatus,
};

/// 一条内部事件。
#[derive(Clone, Debug)]
pub enum HostEvent {
    Appearance {
        appearance: Appearance,
    },
    WindowFocus {
        window: String,
        focused: bool,
    },
    NodeFocus {
        window: String,
        focused: bool,
    },
    WindowStatus {
        window: String,
        status: WindowStatus,
        display_id: i64,
    },
    Lifecycle {
        phase: LifecyclePhase,
    },
    WindowRect {
        window: String,
        left: i32,
        top: i32,
    },
    Hover {
        window: String,
        hovered: bool,
    },
    Thermal {
        level: ThermalLevel,
    },
    OpenPath {
        path: String,
    },
    NotificationResponse {
        tag: String,
        action_id: Option<String>,
    },
    FileDrop {
        window: String,
        entries: Vec<DragEntry>,
        x: f64,
        y: f64,
    },
    DragEnded {
        window: String,
    },
    MemoryWarning,
    Displays {
        items: Vec<DisplayInfo>,
    },
    TextScale {
        factor: f64,
    },
    PowerMode {
        mode: PowerMode,
    },
    SystemSleep,
    KeyboardLayoutChanged,
    A11yState {
        enabled: bool,
    },
}

impl HostEvent {
    /// 事件名，只用于日志。
    pub fn name(&self) -> &'static str {
        match self {
            Self::Appearance { .. } => "appearance",
            Self::WindowFocus { .. } => "window_focus",
            Self::NodeFocus { .. } => "node_focus",
            Self::WindowStatus { .. } => "window_status",
            Self::Lifecycle { .. } => "lifecycle",
            Self::WindowRect { .. } => "window_rect",
            Self::Hover { .. } => "hover",
            Self::Thermal { .. } => "thermal",
            Self::OpenPath { .. } => "open_path",
            Self::NotificationResponse { .. } => "notification_response",
            Self::FileDrop { .. } => "file_drop",
            Self::DragEnded { .. } => "drag_ended",
            Self::MemoryWarning => "memory_warning",
            Self::Displays { .. } => "displays",
            Self::TextScale { .. } => "text_scale",
            Self::PowerMode { .. } => "power_mode",
            Self::SystemSleep => "system_sleep",
            Self::KeyboardLayoutChanged => "keyboard_layout_changed",
            Self::A11yState { .. } => "a11y_state",
        }
    }
}

/// 把一条事件投给平台线程。
pub fn post_event(event: HostEvent) {
    super::post(move |platform| platform.handle_host_event(event));
}
