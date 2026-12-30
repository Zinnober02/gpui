//! 平台侧的类型：错误、窗口与显示器的取值，以及文件系统与能力的载荷形状。

use std::fmt;

/// 平台侧的失败。语义来自平台错误码，调用方按它决定分支。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformError {
    NotPermitted(String),
    NotFound(String),
    AlreadyExists(String),
    Unsupported(String),
    Failed { code: i32, message: String },
    NoWindowNumber,
    BadPayload { field: String, reason: String },
}

impl PlatformError {
    /// 平台错误码换成失败：越权、不存在、已存在与能力不支持各自成一类，其余带码答 Failed。
    pub fn from_platform_code(what: &str, code: i32, text: &str) -> Self {
        let detail = if code == 0 {
            format!("{what}: {text}")
        } else {
            format!("{what}: {text} ({code})")
        };
        match code {
            201 | 13900001 | 13900012 => Self::NotPermitted(detail),
            13900002 => Self::NotFound(detail),
            13900015 => Self::AlreadyExists(detail),
            801 | 1300004 => Self::Unsupported(detail),
            _ => Self::Failed { code, message: detail },
        }
    }
}

impl fmt::Display for PlatformError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotPermitted(detail) => write!(formatter, "not permitted: {detail}"),
            Self::NotFound(detail) => write!(formatter, "not found: {detail}"),
            Self::AlreadyExists(detail) => write!(formatter, "already exists: {detail}"),
            Self::Unsupported(detail) => write!(formatter, "unsupported: {detail}"),
            Self::Failed { code, message } => {
                write!(formatter, "failed: {message} (code {code})")
            }
            Self::NoWindowNumber => write!(formatter, "the window has no platform number"),
            Self::BadPayload { field, reason } => {
                write!(formatter, "bad payload field {field}: {reason}")
            }
        }
    }
}

/// 窗口的明暗档位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
    System,
}

/// 窗口状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowStatus {
    Undefined,
    FullScreen,
    Maximize,
    Minimize,
    Floating,
    SplitScreen,
}

impl WindowStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::FullScreen => "full_screen",
            Self::Maximize => "maximize",
            Self::Minimize => "minimize",
            Self::Floating => "floating",
            Self::SplitScreen => "split_screen",
        }
    }
}

/// 系统的八档热等级。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThermalLevel {
    Cool,
    Normal,
    Warm,
    Hot,
    Overheated,
    Warning,
    Emergency,
    Escape,
}

impl ThermalLevel {
    pub fn from_platform(value: i32) -> Option<Self> {
        Some(match value {
            0 => Self::Cool,
            1 => Self::Normal,
            2 => Self::Warm,
            3 => Self::Hot,
            4 => Self::Overheated,
            5 => Self::Warning,
            6 => Self::Emergency,
            7 => Self::Escape,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cool => "cool",
            Self::Normal => "normal",
            Self::Warm => "warm",
            Self::Hot => "hot",
            Self::Overheated => "overheated",
            Self::Warning => "warning",
            Self::Emergency => "emergency",
            Self::Escape => "escape",
        }
    }
}

/// 应用生命周期的相位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecyclePhase {
    Foreground,
    Background,
    Destroy,
    Reopen,
}

/// 电源模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerMode {
    Normal,
    PowerSave,
    Performance,
    ExtremePowerSave,
    Custom,
    Unknown,
}

impl PowerMode {
    pub fn from_platform(value: i32) -> Option<Self> {
        Some(match value {
            600 => Self::Normal,
            601 => Self::PowerSave,
            602 => Self::Performance,
            603 => Self::ExtremePowerSave,
            650 => Self::Custom,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::PowerSave => "power_save",
            Self::Performance => "performance",
            Self::ExtremePowerSave => "extreme_power_save",
            Self::Custom => "custom",
            Self::Unknown => "unknown",
        }
    }
}

/// 指针样式：与平台 Input_PointerStyle 的编号一致。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorStyle {
    Default,
    TextCursor,
    Cross,
    HandGrabbing,
    HandOpen,
    HandPointing,
    West,
    East,
    WestEast,
    North,
    South,
    NorthSouth,
    NorthWestSouthEast,
    NorthEastSouthWest,
    ResizeLeftRight,
    ResizeUpDown,
    HorizontalTextCursor,
    CursorForbid,
    Move,
    CursorCopy,
    CursorCircle,
}

impl CursorStyle {
    /// 平台编号取自 multimodalinput/oh_pointer_style.h 的 Input_PointerStyle。
    pub fn platform_value(self) -> i32 {
        match self {
            Self::Default => 0,
            Self::TextCursor => 26,
            Self::Cross => 13,
            Self::HandGrabbing => 17,
            Self::HandOpen => 18,
            Self::HandPointing => 19,
            Self::West => 2,
            Self::East => 1,
            Self::WestEast => 5,
            Self::North => 4,
            Self::South => 3,
            Self::NorthSouth => 6,
            Self::NorthWestSouthEast => 12,
            Self::NorthEastSouthWest => 11,
            Self::ResizeLeftRight => 22,
            Self::ResizeUpDown => 23,
            Self::HorizontalTextCursor => 39,
            Self::CursorForbid => 15,
            Self::Move => 21,
            Self::CursorCopy => 14,
            Self::CursorCircle => 41,
        }
    }
}

/// 窗口的形态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    Normal,
    Floating,
    Popup,
    Dialog,
}

impl WindowKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Floating => "floating",
            Self::Popup => "popup",
            Self::Dialog => "dialog",
        }
    }
}

/// 窗口背景档位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackgroundKind {
    Opaque,
    Transparent,
    Blurred,
}

/// 装饰栏由谁画。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecorMode {
    Client,
    Server,
}

/// 一次文件打开意图。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    Read,
    Write,
    Create,
    CreateNew,
}

impl OpenMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Create => "create",
            Self::CreateNew => "create_new",
        }
    }
}

/// 显示器表里的一块屏幕。坐标与尺寸是设备像素。
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayInfo {
    pub id: i64,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub density_pixels: f64,
    pub refresh_rate: i32,
    pub primary: bool,
}

/// 列目录的一项。
#[derive(Clone, Debug, PartialEq)]
pub struct DirectoryEntry {
    pub name: String,
    pub is_dir: bool,
    pub path: String,
}

/// 一条路径的元数据。
#[derive(Clone, Debug, PartialEq)]
pub struct FileMetadata {
    pub len: i64,
    pub mtime_ms: i64,
    pub inode: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_writable: bool,
    pub is_executable: bool,
}

/// 拖拽里的一个文件。
#[derive(Clone, Debug, PartialEq)]
pub struct DragEntry {
    pub path: String,
    pub is_dir: bool,
}

/// 选择器交出的一项。
#[derive(Clone, Debug, PartialEq)]
pub enum PickedItem {
    File { path: String, name: String },
    Dir { path: String },
}

/// 通知上的一个按钮。
#[derive(Clone, Debug, PartialEq)]
pub struct NotificationAction {
    pub id: String,
    pub label: String,
}

/// 窗口矩形（设备像素）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowRect {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

/// 窗口的编号与属性，取自 OH_WindowManager_GetWindowProperties。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowProperties {
    pub id: i32,
    pub rect: WindowRect,
    pub drawable_rect: WindowRect,
    pub display_id: u32,
    pub is_layout_full_screen: bool,
}

/// 打开别的应用时用的 want。
#[derive(Clone, Debug, Default)]
pub struct Want {
    pub bundle_name: String,
    pub ability_name: String,
    pub action: String,
    pub uri: String,
    pub flags: u32,
    pub parameters: Vec<(String, WantParameter)>,
}

/// want 参数里用到的取值。
#[derive(Clone, Debug)]
pub enum WantParameter {
    String(String),
    Number(i32),
}

#[cfg(test)]
mod tests {
    use super::PlatformError;

    #[test]
    fn platform_codes_map_to_their_kinds() {
        assert!(matches!(
            PlatformError::from_platform_code("open", 201, "denied"),
            PlatformError::NotPermitted(_)
        ));
        assert!(matches!(
            PlatformError::from_platform_code("open", 13900012, "denied"),
            PlatformError::NotPermitted(_)
        ));
        assert!(matches!(
            PlatformError::from_platform_code("open", 13900002, "missing"),
            PlatformError::NotFound(_)
        ));
        assert!(matches!(
            PlatformError::from_platform_code("open", 13900015, "exists"),
            PlatformError::AlreadyExists(_)
        ));
        assert!(matches!(
            PlatformError::from_platform_code("open", 801, "nope"),
            PlatformError::Unsupported(_)
        ));
        assert!(matches!(
            PlatformError::from_platform_code("open", 1300004, "nope"),
            PlatformError::Unsupported(_)
        ));
        assert!(matches!(
            PlatformError::from_platform_code("open", 42, "other"),
            PlatformError::Failed { code: 42, .. }
        ));
    }
}