//! 工厂表的键：模板的 OhosExportModules.ts 与这里一一对应。

/// ArkUI 的工厂：LocalStorage 与 focusControl 两个 ArkTS 全局名字。
pub const KIT_ARKUI: &str = "@kit.ArkUI";

/// 系统预览：filePreview。
pub const KIT_PREVIEW: &str = "@kit.PreviewKit";

/// 工厂表的全部键。
pub const KITS: &[&str] = &[KIT_ARKUI, KIT_PREVIEW];
