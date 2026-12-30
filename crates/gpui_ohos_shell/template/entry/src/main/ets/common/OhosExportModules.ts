import { filePreview } from '@kit.PreviewKit';

/// @kit 工厂表：键与 gpui_ohos 的 js/kits.rs 一一对应。
/// LocalStorage 与 focusControl 是 ArkTS 的全局名字，这里一并交出去。
export const kitFactories: Record<string, () => Object> = {
  '@kit.ArkUI': () => ({ LocalStorage, focusControl }),
  '@kit.PreviewKit': () => filePreview,
};
