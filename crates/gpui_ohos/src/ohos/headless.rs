//! 没有窗口的渲染器：画进离屏图像，并能把像素读回来，所以窗口用的那份 draw list
//! 不在 surface 上也能用。

use std::sync::Arc;

use anyhow::Result;
use image::RgbaImage;

use super::atlas::OhosAtlas;
use super::types::BackgroundKind;
use super::vk::{AtlasExtents, VkRenderer};
use crate::{AtlasTextureKind, DevicePixels, Scene, Size, WindowAppearance};

pub struct OhosHeadlessRenderer {
    renderer: VkRenderer,
    atlas: Arc<OhosAtlas>,
}

/// 建一个带自己 atlas 的离屏渲染器。图像在第一次 `render_scene` 要求尺寸时才建，
/// 与窗口渲染器等 surface 的做法一致。
pub fn headless_renderer() -> Result<OhosHeadlessRenderer> {
    let renderer = match VkRenderer::new_headless(1, 1) {
        Ok(renderer) => renderer,
        Err(error) => {
            super::vk::log(&format!(
                "[gpui_ohos] headless renderer creation failed: {error:?}"
            ));
            return Err(error);
        }
    };
    let atlas = Arc::new(OhosAtlas::new());
    atlas.set_device_limit(renderer.max_image_dimension_2d());
    Ok(OhosHeadlessRenderer { renderer, atlas })
}

impl OhosHeadlessRenderer {
    pub fn render_scene_to_image(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> Result<RgbaImage> {
        let (width, height) = device_size(size)?;
        let (atlas_width, atlas_height, sprite_width, sprite_height, uploads) =
            self.prepare_frame(width, height)?;
        let (quads, shadows, paths, path_curves, glyphs, sprites, batches) =
            super::window::build_draw_list(
                scene,
                width,
                height,
                atlas_width,
                atlas_height,
                sprite_width,
                sprite_height,
            );
        let pixels = match self.renderer.render_to_rgba(
            super::window::clear_color(BackgroundKind::Opaque, WindowAppearance::Light),
            &quads,
            &shadows,
            &paths,
            &path_curves,
            &glyphs,
            &sprites,
            &batches,
            &uploads,
            AtlasExtents {
                text: (atlas_width, atlas_height),
                sprites: (sprite_width, sprite_height),
            },
        ) {
            Ok(pixels) => pixels,
            Err(error) => {
                super::vk::log(&format!("[gpui_ohos] headless readback failed: {error:?}"));
                return Err(error);
            }
        };
        match RgbaImage::from_raw(width, height, pixels) {
            Some(image) => Ok(image),
            None => {
                super::vk::log("[gpui_ohos] headless readback size mismatch");
                anyhow::bail!("the readback does not hold {width}x{height} RGBA pixels");
            }
        }
    }

    pub fn render_scene(&mut self, scene: &Scene, size: Size<DevicePixels>) -> Result<()> {
        let (width, height) = device_size(size)?;
        let (atlas_width, atlas_height, sprite_width, sprite_height, uploads) =
            self.prepare_frame(width, height)?;
        let (quads, shadows, paths, path_curves, glyphs, sprites, batches) =
            super::window::build_draw_list(
                scene,
                width,
                height,
                atlas_width,
                atlas_height,
                sprite_width,
                sprite_height,
            );
        let rendered = self.renderer.render_scene(
            super::window::clear_color(BackgroundKind::Opaque, WindowAppearance::Light),
            &quads,
            &shadows,
            &paths,
            &path_curves,
            &glyphs,
            &sprites,
            &batches,
            &uploads,
            AtlasExtents {
                text: (atlas_width, atlas_height),
                sprites: (sprite_width, sprite_height),
            },
        )?;
        if !rendered {
            super::vk::log("[gpui_ohos] headless frame not rendered: a pipeline is missing");
            anyhow::bail!("the offscreen frame was not rendered");
        }
        Ok(())
    }

    /// 重设目标尺寸，并按窗口帧构建 draw list 之前的顺序取走 atlas 这一帧的产出。
    fn prepare_frame(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<(u32, u32, u32, u32, Vec<super::atlas::AtlasUpload>)> {
        self.renderer.resize(width, height)?;
        let (atlas_width, atlas_height) = self.atlas.texture_size(AtlasTextureKind::Monochrome);
        let (sprite_width, sprite_height) = self.atlas.texture_size(AtlasTextureKind::Polychrome);
        let uploads = self.atlas.take_uploads();
        Ok((
            atlas_width,
            atlas_height,
            sprite_width,
            sprite_height,
            uploads,
        ))
    }
}

fn device_size(size: Size<DevicePixels>) -> Result<(u32, u32)> {
    if size.width.0 <= 0 || size.height.0 <= 0 {
        super::vk::log(&format!(
            "[gpui_ohos] headless render asked for {}x{}",
            size.width.0, size.height.0
        ));
        anyhow::bail!("a headless render needs a positive size");
    }
    Ok((size.width.0 as u32, size.height.0 as u32))
}

#[cfg(any(test, feature = "test-support", feature = "bench-support"))]
impl crate::PlatformHeadlessRenderer for OhosHeadlessRenderer {
    fn render_scene_to_image(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> Result<RgbaImage> {
        OhosHeadlessRenderer::render_scene_to_image(self, scene, size)
    }

    fn render_scene(&mut self, scene: &Scene, size: Size<DevicePixels>) -> Result<()> {
        OhosHeadlessRenderer::render_scene(self, scene, size)
    }

    fn sprite_atlas(&self) -> Arc<dyn crate::PlatformAtlas> {
        self.atlas.clone()
    }
}
