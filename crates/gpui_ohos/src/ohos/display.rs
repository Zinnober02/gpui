use std::{fmt::Debug, time::Duration};

use uuid::Uuid;

use crate::{Bounds, DisplayId, Pixels, PlatformDisplay, Result, point, px, size};

use super::types::DisplayInfo;

/// 这台 2in1 的面板尺寸，设备像素。显示器表还没报过时只有这一个可用的值。
pub(crate) const DEFAULT_PANEL: (u32, u32) = (3120, 2080);

/// 屏幕 id 换成 uuid：同一块屏幕每次启动得到同一个值。
fn display_uuid(display_id: i64) -> Uuid {
    Uuid::from_u128(0x6f68_6f73_6469_7370_0000_0000_0000_0000u128 + display_id as u128)
}

/// 比例为零或负数时没有可显示的字号，按 1.0 算。
fn usable_scale(scale: f32) -> f32 {
    if scale > 0.0 { scale } else { 1.0 }
}

/// 一块显示器，取值来自 `displays` 事件。
#[derive(Clone)]
pub(crate) struct OhosDisplay {
    id: DisplayId,
    uuid: Uuid,
    bounds: Bounds<Pixels>,
    refresh_interval: Option<Duration>,
    primary: bool,
    /// 窗口的逻辑像素比例由这块显示器的密度算出来，平台按它同步窗口的 scale。
    scale: f32,
}

impl OhosDisplay {
    /// 显示器表还没报过时的默认面板，`scale` 无效时按 1.0 算。
    pub(crate) fn new(width_px: u32, height_px: u32, scale: f32) -> Self {
        let scale = usable_scale(scale);
        let bounds = if width_px > 0 && height_px > 0 {
            Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(width_px as f32 / scale), px(height_px as f32 / scale)),
            )
        } else {
            Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(DEFAULT_PANEL.0 as f32), px(DEFAULT_PANEL.1 as f32)),
            )
        };
        Self {
            id: DisplayId::new(0),
            uuid: display_uuid(0),
            bounds,
            refresh_interval: Some(Duration::from_nanos(8_333_333)),
            primary: true,
            scale,
        }
    }

    /// 报来的一项：坐标与尺寸是设备像素，换成逻辑像素要除以这块显示器的 scale。
    pub(crate) fn from_info(info: &DisplayInfo) -> Self {
        let scale = usable_scale(super::window::logical_scale(info.density_pixels as f32));
        let bounds = Bounds::new(
            point(px(info.x as f32 / scale), px(info.y as f32 / scale)),
            size(
                px(info.width as f32 / scale),
                px(info.height as f32 / scale),
            ),
        );
        let refresh_interval = if info.refresh_rate > 0 {
            Some(Duration::from_nanos(
                1_000_000_000 / info.refresh_rate as u64,
            ))
        } else {
            None
        };
        Self {
            id: DisplayId::new(info.id as u64),
            uuid: display_uuid(info.id),
            bounds,
            refresh_interval,
            primary: info.primary,
            scale,
        }
    }

    pub(crate) fn is_primary(&self) -> bool {
        self.primary
    }

    /// 窗口的 scale 是所在显示器的这个值。
    pub(crate) fn scale(&self) -> f32 {
        self.scale
    }
}

/// 显示器表上报之前的初始项：面板取这台 2in1 的尺寸，比例按系统默认显示的密度算。
pub(crate) fn default_display() -> OhosDisplay {
    let mut density = 0.0f32;
    // SAFETY: density 是本地的一块。
    let code = unsafe {
        crate::ohos::napi::ndk::OH_NativeDisplayManager_GetDefaultDisplayDensityPixels(&mut density)
    };
    if code != 0 {
        crate::ohos::vk::log(&format!(
            "[gpui_ohos] default display density unavailable: code={code}; the initial panel keeps scale 1"
        ));
    }
    OhosDisplay::new(
        DEFAULT_PANEL.0,
        DEFAULT_PANEL.1,
        super::window::logical_scale(density),
    )
}

/// 主屏的设备像素尺寸。显示器表报的宽度与高度是设备像素，gpui 的显示器 bounds 是它们按
/// 这块显示器的密度缩小后的逻辑像素，捕获需要的像素数是缩小前的值。
pub(crate) fn primary_device_pixels() -> Option<(u32, u32)> {
    let displays = super::system_events::displays();
    let primary = displays.iter().find(|info| info.primary)?;
    if primary.width <= 0 || primary.height <= 0 {
        return None;
    }
    Some((primary.width as u32, primary.height as u32))
}

impl Debug for OhosDisplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OhosDisplay")
            .field("id", &self.id)
            .field("bounds", &self.bounds)
            .field("refresh_interval", &self.refresh_interval)
            .field("primary", &self.primary)
            .finish()
    }
}

impl PlatformDisplay for OhosDisplay {
    fn id(&self) -> DisplayId {
        self.id
    }

    fn uuid(&self) -> Result<Uuid> {
        Ok(self.uuid)
    }

    fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    /// 2in1 没有可避让的任务栏区域接口，可见范围就是整块屏幕。
    fn visible_bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    fn refresh_interval(&self) -> Option<Duration> {
        self.refresh_interval
    }
}
