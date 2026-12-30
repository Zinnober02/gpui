use anyhow::{Context as _, Result};
use cosmic_text::{
    Attrs, AttrsList, CacheKey, Family, Font as CosmicTextFont, FontFeatures as CosmicFontFeatures,
    FontSystem, ShapeBuffer, ShapeLine, SwashCache,
};
use gpui::{
    Bounds, DevicePixels, FallbackFontClass, Font, FontFeatures, FontId, FontMetrics, FontRun,
    FontStyle, FontWeight, GlyphId, LineLayout, MissingGlyph, MissingGlyphSink, Pixels,
    PlatformTextSystem, RenderGlyphParams, SUBPIXEL_VARIANTS_X, SUBPIXEL_VARIANTS_Y, ShapedGlyph,
    ShapedGlyphs, ShapedRun, SharedString, Size, TextRenderingMode, font_name_with_fallbacks, point,
    size,
};
use gpui_util::collections::FxHashMap as HashMap;
use itertools::Itertools;
use log::warn;
use parking_lot::RwLock;
use smallvec::SmallVec;
use std::{borrow::Cow, path::Path, sync::Arc};
use unicode_segmentation::UnicodeSegmentation;

pub(crate) struct OhosTextSystem(RwLock<OhosTextSystemState>);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FontKey {
    family: SharedString,
    features: FontFeatures,
    weight: FontWeight,
    style: FontStyle,
}

impl FontKey {
    fn new(
        family: SharedString,
        features: FontFeatures,
        weight: FontWeight,
        style: FontStyle,
    ) -> Self {
        Self {
            family,
            features,
            weight,
            style,
        }
    }
}

struct OhosTextSystemState {
    swash_cache: SwashCache,
    font_system: FontSystem,
    scratch: ShapeBuffer,
    loaded_fonts: Vec<LoadedFont>,
    font_ids_by_family_cache: HashMap<FontKey, SmallVec<[FontId; 4]>>,
    system_fonts_loaded: bool,
    missing_glyph_sink: Option<Arc<dyn MissingGlyphSink>>,
}

struct LoadedFont {
    font: Arc<CosmicTextFont>,
    font_weight: cosmic_text::Weight,
    features: CosmicFontFeatures,
    /// 字体是否带彩色数据：彩色 bitmap strike 或 COLR 调色板。没有时所有字形都按单色处理。
    has_color_data: bool,
    /// 字形 id 到「光栅化结果带彩色数据」的缓存。
    color_glyphs: HashMap<u16, bool>,
}

impl OhosTextSystem {
    pub(crate) fn new() -> Self {
        let font_system = FontSystem::new();

        Self(RwLock::new(OhosTextSystemState {
            font_system,
            swash_cache: SwashCache::new(),
            scratch: ShapeBuffer::default(),
            loaded_fonts: Vec::new(),
            font_ids_by_family_cache: HashMap::default(),
            system_fonts_loaded: false,
            missing_glyph_sink: None,
        }))
    }
}

impl Default for OhosTextSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformTextSystem for OhosTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.0.write().add_fonts(fonts)
    }

    fn set_missing_glyph_sink(&self, sink: Option<Arc<dyn MissingGlyphSink>>) {
        self.0.write().missing_glyph_sink = sink;
    }

    fn prewarm_fonts(&self, font_ids: &[FontId]) {
        self.0.write().prewarm_fonts(font_ids);
    }

    fn all_font_names(&self) -> Vec<String> {
        {
            let mut state = self.0.write();
            state.ensure_system_fonts_loaded();
        }
        let mut result = self
            .0
            .read()
            .font_system
            .db()
            .faces()
            .filter_map(|face| face.families.first().map(|family| family.0.clone()))
            .collect_vec();
        result.sort();
        result.dedup();
        result
    }

    fn font_id(&self, font: &Font) -> Result<FontId> {
        let mut state = self.0.write();
        let key = FontKey::new(
            font.family.clone(),
            font.features.clone(),
            font.weight,
            font.style,
        );
        let candidates = if let Some(font_ids) = state.font_ids_by_family_cache.get(&key) {
            font_ids.as_slice()
        } else {
            let font_ids =
                state.load_family(&font.family, &font.features, font.weight, font.style)?;
            state.font_ids_by_family_cache.insert(key.clone(), font_ids);
            state.font_ids_by_family_cache[&key].as_ref()
        };
        anyhow::ensure!(
            !candidates.is_empty(),
            "no candidate fonts for family '{}'",
            font.family
        );

        // Pick the candidate whose weight/style best matches the request.
        // (font-kit is not available on OHOS, so score against fontdb faces.)
        let want_weight = font.weight.0;
        let want_style = font.style;
        let mut index = 0usize;
        let mut best_score = i32::MAX;
        for (i, font_id) in candidates.iter().enumerate() {
            let database_id = state.loaded_font(*font_id).font.id();
            let score = state
                .font_system
                .db()
                .face(database_id)
                .map(|face| font_match_score(face, want_weight, want_style))
                .unwrap_or(i32::MAX);
            if score < best_score {
                best_score = score;
                index = i;
            }
        }

        Ok(candidates[index])
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        let metrics = self
            .0
            .read()
            .loaded_font(font_id)
            .font
            .as_swash()
            .metrics(&[]);

        FontMetrics {
            units_per_em: metrics.units_per_em as u32,
            ascent: metrics.ascent,
            descent: -metrics.descent,
            line_gap: metrics.leading,
            underline_position: metrics.underline_offset,
            underline_thickness: metrics.stroke_size,
            cap_height: metrics.cap_height,
            x_height: metrics.x_height,
            bounding_box: Bounds {
                origin: point(0.0, 0.0),
                size: size(metrics.max_width, metrics.ascent + metrics.descent),
            },
        }
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        let lock = self.0.read();
        let glyph_metrics = lock.loaded_font(font_id).font.as_swash().glyph_metrics(&[]);
        let glyph_id = glyph_id.0 as u16;
        Ok(Bounds {
            origin: point(0.0, 0.0),
            size: size(
                glyph_metrics.advance_width(glyph_id),
                glyph_metrics.advance_height(glyph_id),
            ),
        })
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        let started = std::time::Instant::now();
        let result = self.0.read().advance(font_id, glyph_id);
        super::frame_probe::note_text_advance(started.elapsed());
        result
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.0.read().glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        let started = std::time::Instant::now();
        let result = self.0.write().raster_bounds(params);
        super::frame_probe::note_text_bounds(started.elapsed());
        result
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        let started = std::time::Instant::now();
        let result = self.0.write().rasterize_glyph(params, raster_bounds);
        super::frame_probe::note_text_rasterize(started.elapsed());
        result
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        // 这一次调用就是一次完整的 cosmic-text 整形（`Shaping::Advanced`）。gpui 的行
        // 缓存命中时不会到这里，所以这个计数等于这一帧重新整形了几行。
        let started = std::time::Instant::now();
        let layout = self.0.write().layout_line(text, font_size, runs);
        super::frame_probe::note_text_layout(started.elapsed());
        layout
    }

    fn recommended_rendering_mode(
        &self,
        _font_id: FontId,
        _font_size: Pixels,
    ) -> TextRenderingMode {
        TextRenderingMode::Grayscale
    }
}

/// Drop a trailing region or script suffix such as " SC" from a family name, giving the
/// original name back when there is nothing to drop.
fn strip_region_suffix(name: &str) -> &str {
    const SUFFIXES: [&str; 7] = [" SC", " TC", " HK", " JP", " KR", " UI", " GB"];
    for suffix in SUFFIXES {
        if let Some(stripped) = name.strip_suffix(suffix) {
            if !stripped.is_empty() {
                return stripped;
            }
        }
    }
    name
}
/// Load the fonts the user installed through the system.
///
/// Those live outside every directory the scan above can read, so the drawing library is
/// the only thing that knows their paths. A missing symbol or library means no extra
/// fonts, never a failure to start.
fn load_installed_fonts(db: &mut cosmic_text::fontdb::Database) -> usize {
    #[repr(C)]
    struct DrawingString {
        data: *mut u8,
        length: u32,
    }

    const INSTALLED: i32 = 1 << 3;
    const RTLD_NOW: std::os::raw::c_int = 2;

    unsafe extern "C" {
        fn dlopen(
            filename: *const std::os::raw::c_char,
            flags: std::os::raw::c_int,
        ) -> *mut std::os::raw::c_void;
        fn dlsym(
            handle: *mut std::os::raw::c_void,
            symbol: *const std::os::raw::c_char,
        ) -> *mut std::os::raw::c_void;
    }

    type GetFontPaths = unsafe extern "C" fn(i32, *mut usize) -> *mut DrawingString;

    let mut loaded = 0;
    unsafe {
        let library = dlopen(c"libnative_drawing.so".as_ptr(), RTLD_NOW);
        if library.is_null() {
            return 0;
        }
        let symbol = dlsym(library, c"OH_Drawing_GetFontPathsByType".as_ptr());
        if symbol.is_null() {
            return 0;
        }
        let get_paths: GetFontPaths = std::mem::transmute(symbol);
        let mut count = 0usize;
        let paths = get_paths(INSTALLED, &mut count);
        if paths.is_null() {
            return 0;
        }
        for index in 0..count {
            let entry = &*paths.add(index);
            if entry.data.is_null() || entry.length == 0 {
                continue;
            }
            let bytes = std::slice::from_raw_parts(entry.data, entry.length as usize);
            // Paths come back as a byte string; a UTF-16 buffer would show up as
            // interleaved NULs, which no real path contains.
            let path = if bytes.len() > 1 && bytes[1] == 0 {
                let units: Vec<u16> = bytes
                    .chunks_exact(2)
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .collect();
                String::from_utf16_lossy(&units)
            } else {
                String::from_utf8_lossy(bytes).into_owned()
            };
            if !path.is_empty() && db.load_font_file(std::path::Path::new(&path)).is_ok() {
                loaded += 1;
            }
        }
    }
    loaded
}
impl OhosTextSystemState {
    /// Fold a family name down to what actually identifies it.
    ///
    /// The system fonts disagree with the settings about separators: the file
    /// FTAeroSans-Regular.ttf reports the family "FT AeroSans" while the settings store it
    /// without the space, and dropping every separator makes the two spellings one font.

    fn normalize_family_name(name: &str) -> String {
        name.chars()
            .filter(|character| {
                !character.is_whitespace() && *character != '-' && *character != '_'
            })
            .flat_map(char::to_lowercase)
            .collect()
    }

    fn ensure_system_fonts_loaded(&mut self) {
        if self.system_fonts_loaded {
            return;
        }

        let db = self.font_system.db_mut();
        let initial_count = db.faces().count();

        const FONT_DIRS: [&str; 5] = [
            "/system/fonts",
            "/system/font",
            "/vendor/fonts",
            "/system_ext/fonts",
            "/data/fonts",
        ];
        for dir in FONT_DIRS {
            let path = Path::new(dir);
            if path.is_dir() {
                db.load_fonts_dir(path);
            }
        }

        // Fonts the user installed are not in any of those directories; see
        // load_installed_fonts.
        let installed = load_installed_fonts(db);

        let final_count = db.faces().count();
        // Always reported: "0" is what tells whether the library was missing,
        // the symbol was missing, or the device simply has no installed fonts.
        super::vk::log(&format!(
            "[gpui_ohos] user-installed fonts loaded={installed}"
        ));
        if final_count == initial_count {
            db.load_system_fonts();
        }

        // One line that says whether the font picker can offer anything.
        {
            let mut families: Vec<String> = db
                .faces()
                .filter_map(|face| face.families.first().map(|family| family.0.clone()))
                .collect();
            families.sort();
            families.dedup();
            let sample: Vec<&str> = families.iter().take(20).map(String::as_str).collect();
            super::vk::log(&format!(
                "[gpui_ohos] fonts faces={} families={} system_fonts_readable={} sample={sample:?}",
                db.faces().count(),
                families.len(),
                Path::new("/system/fonts").is_dir(),
            ));
            // What the settings ask for has to be findable here by name, so report
            // the entries that look like the two families the settings name.
            for needle in ["zhong", "harmony"] {
                let hits: Vec<&str> = families
                    .iter()
                    .filter(|family| family.to_lowercase().contains(needle))
                    .map(String::as_str)
                    .take(8)
                    .collect();
                super::vk::log(&format!("[gpui_ohos] fonts matching {needle:?}: {hits:?}"));
            }
        }

        self.system_fonts_loaded = true;
        if db.faces().next().is_none() {
            warn!(
                "OHOS text system: no system fonts found in common directories or fontdb defaults"
            );
        }
    }

    fn loaded_font(&self, font_id: FontId) -> &LoadedFont {
        &self.loaded_fonts[font_id.0]
    }

    /// 探测彩色字形用的字号：字号不改变字形有没有彩色数据，小字号让探测的光栅化开销更低。
    const COLOR_PROBE_FONT_SIZE: f32 = 16.0;

    /// 字形是否带彩色数据。swash 取图像时优先选彩色轮廓与彩色位图，所以用同一个光栅化器
    /// 在一个小字号上取一次图像，得到的 content 就是这个字形的彩色属性。
    fn is_color_glyph(&mut self, font_id: FontId, glyph_id: u16) -> bool {
        if !self.loaded_fonts[font_id.0].has_color_data {
            return false;
        }
        if let Some(&is_color) = self.loaded_fonts[font_id.0].color_glyphs.get(&glyph_id) {
            return is_color;
        }
        let font = self.loaded_fonts[font_id.0].font.clone();
        let font_weight = self.loaded_fonts[font_id.0].font_weight;
        let cache_key = CacheKey::new(
            font.id(),
            glyph_id,
            Self::COLOR_PROBE_FONT_SIZE,
            (0.0, 0.0),
            font_weight,
            cosmic_text::CacheKeyFlags::empty(),
        )
        .0;
        let is_color = self
            .swash_cache
            .get_image(&mut self.font_system, cache_key)
            .as_ref()
            .is_some_and(|image| image.content == cosmic_text::SwashContent::Color);
        self.loaded_fonts[font_id.0]
            .color_glyphs
            .insert(glyph_id, is_color);
        is_color
    }

    fn add_fonts(&mut self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        let db = self.font_system.db_mut();
        for bytes in fonts {
            match bytes {
                Cow::Borrowed(embedded_font) => {
                    db.load_font_data(embedded_font.to_vec());
                }
                Cow::Owned(bytes) => {
                    db.load_font_data(bytes);
                }
            }
        }
        Ok(())
    }

    fn load_family(
        &mut self,
        name: &str,
        features: &FontFeatures,
        _requested_weight: FontWeight,
        _requested_style: FontStyle,
    ) -> Result<SmallVec<[FontId; 4]>> {
        self.ensure_system_fonts_loaded();

        let mut families = SmallVec::<[(cosmic_text::fontdb::ID, String); 4]>::new();
        let mut seen_ids = HashMap::<cosmic_text::fontdb::ID, ()>::default();

        let system_name = "HarmonyOS Sans";
        let primary_name = font_name_with_fallbacks(name, system_name);
        // A family is often written with a suffix the font itself does not carry: the
        // settings ask for "HarmonyOS Sans SC" while the family is "HarmonyOS Sans".
        let trimmed_name = strip_region_suffix(primary_name);
        let mut candidates = SmallVec::<[&str; 6]>::new();
        candidates.push(trimmed_name);
        candidates.push(primary_name);
        candidates.push("HarmonyOS Sans");
        candidates.push("HarmonyOS_Sans");
        candidates.push("sans-serif");
        candidates.push("Noto Sans");

        // What the editor asks for decides everything below, so report it with what it
        // matched.
        super::vk::log(&format!(
            "[gpui_ohos] font request name={name:?} primary={primary_name:?}"
        ));

        let mut matched_candidate = "";
        for candidate in candidates {
            let normalized_candidate = Self::normalize_family_name(candidate);
            for face in self.font_system.db().faces().filter(|face| {
                face.families.iter().any(|family| {
                    candidate == family.0
                        || normalized_candidate == Self::normalize_family_name(&family.0)
                })
            }) {
                if seen_ids.insert(face.id, ()).is_none() {
                    families.push((face.id, face.post_script_name.clone()));
                }
            }
            if !families.is_empty() {
                matched_candidate = candidate;
                break;
            }
        }

        {
            let matched: Vec<&str> = families
                .iter()
                .map(|(_, post_script)| post_script.as_str())
                .take(6)
                .collect();
            super::vk::log(&format!(
                "[gpui_ohos] font request name={name:?} matched={} via={matched_candidate:?} faces={matched:?}",
                families.len()
            ));
        }

        if families.is_empty() {
            let normalized_system_name = Self::normalize_family_name(system_name);
            for face in self.font_system.db().faces().filter(|face| {
                face.families.iter().any(|family| {
                    system_name == family.0
                        || normalized_system_name == Self::normalize_family_name(&family.0)
                })
            }) {
                if seen_ids.insert(face.id, ()).is_none() {
                    families.push((face.id, face.post_script_name.clone()));
                }
            }
        }

        if families.is_empty() {
            if let Some(first_face) = self.font_system.db().faces().next() {
                warn!(
                    "OHOS text system: no family match for '{name}', fallback to first font '{}'",
                    first_face.post_script_name
                );
                families.push((first_face.id, first_face.post_script_name.clone()));
            } else {
                anyhow::bail!("OHOS text system: no system fonts available");
            }
        }

        let mut loaded_font_ids = SmallVec::new();
        for (font_id, _) in families {
            let font_weight = self
                .font_system
                .db()
                .face(font_id)
                .map(|face| face.weight)
                .unwrap_or(cosmic_text::Weight::NORMAL);
            let font = self
                .font_system
                .get_font(font_id, font_weight)
                .context("could not load font")?;

            let font_id = FontId(self.loaded_fonts.len());
            loaded_font_ids.push(font_id);
            let has_color_data = font_has_color_data(&font);
            self.loaded_fonts.push(LoadedFont {
                font,
                font_weight,
                features: cosmic_font_features_from(features)?,
                has_color_data,
                color_glyphs: HashMap::default(),
            });
        }

        Ok(loaded_font_ids)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        let glyph_metrics = self.loaded_font(font_id).font.as_swash().glyph_metrics(&[]);
        Ok(Size {
            width: glyph_metrics.advance_width(glyph_id.0 as u16),
            height: glyph_metrics.advance_height(glyph_id.0 as u16),
        })
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        let glyph_id = self.loaded_font(font_id).font.as_swash().charmap().map(ch);
        if glyph_id == 0 {
            None
        } else {
            Some(GlyphId(glyph_id.into()))
        }
    }

    fn raster_bounds(&mut self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        let loaded_font = &self.loaded_fonts[params.font_id.0];
        let font = &loaded_font.font;
        let subpixel_shift = point(
            params.subpixel_variant.x as f32 / SUBPIXEL_VARIANTS_X as f32 / params.scale_factor,
            params.subpixel_variant.y as f32 / SUBPIXEL_VARIANTS_Y as f32 / params.scale_factor,
        );
        let image = self
            .swash_cache
            .get_image(
                &mut self.font_system,
                CacheKey::new(
                    font.id(),
                    params.glyph_id.0 as u16,
                    (params.font_size * params.scale_factor).into(),
                    (subpixel_shift.x, subpixel_shift.y.trunc()),
                    loaded_font.font_weight,
                    cosmic_text::CacheKeyFlags::empty(),
                )
                .0,
            )
            .clone()
            .with_context(|| format!("no image for {params:?} in font {font:?}"))?;
        Ok(Bounds {
            origin: point(image.placement.left.into(), (-image.placement.top).into()),
            size: size(image.placement.width.into(), image.placement.height.into()),
        })
    }

    fn rasterize_glyph(
        &mut self,
        params: &RenderGlyphParams,
        glyph_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        if glyph_bounds.size.width.0 == 0 || glyph_bounds.size.height.0 == 0 {
            anyhow::bail!("glyph bounds are empty");
        }

        let bitmap_size = glyph_bounds.size;
        let loaded_font = &self.loaded_fonts[params.font_id.0];
        let font = &loaded_font.font;
        let subpixel_shift = point(
            params.subpixel_variant.x as f32 / SUBPIXEL_VARIANTS_X as f32 / params.scale_factor,
            params.subpixel_variant.y as f32 / SUBPIXEL_VARIANTS_Y as f32 / params.scale_factor,
        );
        let mut image = self
            .swash_cache
            .get_image(
                &mut self.font_system,
                CacheKey::new(
                    font.id(),
                    params.glyph_id.0 as u16,
                    (params.font_size * params.scale_factor).into(),
                    (subpixel_shift.x, subpixel_shift.y.trunc()),
                    loaded_font.font_weight,
                    cosmic_text::CacheKeyFlags::empty(),
                )
                .0,
            )
            .clone()
            .with_context(|| format!("no image for {params:?} in font {font:?}"))?;

        let content_is_color = image.content == cosmic_text::SwashContent::Color;
        anyhow::ensure!(
            content_is_color == params.is_emoji,
            "glyph {} of font {:?} rasterized to {:?} while the atlas was chosen for is_emoji={}",
            params.glyph_id.0,
            font.id(),
            image.content,
            params.is_emoji
        );

        if params.is_emoji {
            for pixel in image.data.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
        }

        Ok((bitmap_size, image.data))
    }

    fn font_id_for_cosmic_id(&mut self, id: cosmic_text::fontdb::ID) -> FontId {
        if let Some(index) = self
            .loaded_fonts
            .iter()
            .position(|loaded_font| loaded_font.font.id() == id)
        {
            FontId(index)
        } else {
            // An id the database no longer knows means it changed under us; an already
            // loaded font is reused.
            let Some(weight) = self.font_system.db().face(id).map(|face| face.weight) else {
                warn!("font id {id:?} is not in the database; reusing an already loaded font");
                return FontId(0);
            };
            let Some(font) = self.font_system.get_font(id, weight) else {
                warn!("font id {id:?} could not be loaded; reusing an already loaded font");
                return FontId(0);
            };

            let font_id = FontId(self.loaded_fonts.len());
            let has_color_data = font_has_color_data(&font);
            self.loaded_fonts.push(LoadedFont {
                font,
                font_weight: weight,
                features: CosmicFontFeatures::new(),
                has_color_data,
                color_glyphs: HashMap::default(),
            });

            font_id
        }
    }

    fn layout_line(&mut self, text: &str, font_size: Pixels, font_runs: &[FontRun]) -> LineLayout {
        let mut attrs_list = AttrsList::new(&Attrs::new());
        let mut offset = 0;
        for run in font_runs {
            let loaded_font = self.loaded_font(run.font_id);
            // The run names a font whose face is gone; skipping the run keeps the line
            // drawable.
            let Some(font) = self.font_system.db().face(loaded_font.font.id()) else {
                warn!("face {:?} vanished; skipping a run", loaded_font.font.id());
                continue;
            };

            attrs_list.add_span(
                offset..(offset + run.len),
                &Attrs::new()
                    .metadata(run.font_id.0)
                    .family(Family::Name(
                        font.families
                            .first()
                            .map(|family| family.0.as_str())
                            .unwrap_or("sans-serif"),
                    ))
                    .stretch(font.stretch)
                    .style(font.style)
                    .weight(font.weight)
                    .font_features(loaded_font.features.clone()),
            );
            offset += run.len;
        }

        let line = ShapeLine::new(
            &mut self.font_system,
            text,
            &attrs_list,
            cosmic_text::Shaping::Advanced,
            4,
        );
        let mut layout_lines = Vec::with_capacity(1);
        line.layout_to_buffer(
            &mut self.scratch,
            font_size.as_f32(),
            None,
            cosmic_text::Wrap::None,
            None,
            &mut layout_lines,
            None,
            cosmic_text::Hinting::Disabled,
        );
        // Shaping can produce no lines at all - an empty string does - and the caller gets
        // an empty layout instead of the application going down.
        let Some(layout) = layout_lines.first() else {
            warn!("shaped {text:?} into no lines");
            return LineLayout {
                font_size,
                width: f32::default().into(),
                ascent: f32::default().into(),
                descent: f32::default().into(),
                runs: Vec::new(),
                len: 0,
            };
        };

        let mut runs: Vec<ShapedRun> = Vec::new();
        for glyph in &layout.glyphs {
            let mut font_id = FontId(glyph.metadata);
            if self.loaded_font(font_id).font.id() != glyph.font_id {
                font_id = self.font_id_for_cosmic_id(glyph.font_id);
            }
            let is_emoji = self.is_color_glyph(font_id, glyph.glyph_id);

            if glyph.glyph_id == 3 && is_emoji {
                continue;
            }

            // `glyph.y` 只是基线网格上的位置，cosmic-text 把一部分纵向修正放在 `y_offset`
            // 里（`Shaping::Advanced` 下形如声调、组合符号的位移）。省掉它，这些字形就回到
            // 网格位置，与同一行里没有位移的图形错开几个像素。上游三个后端都把它算进去：
            // wgpu 用同一份写法，windows 加 `advanceOffset`，apple 取 `CTLine` 的位置。
            let shaped_glyph = ShapedGlyph {
                id: GlyphId(glyph.glyph_id as u32),
                position: point(
                    (glyph.x + glyph.x_offset * f32::from(font_size)).into(),
                    (glyph.y - glyph.y_offset * f32::from(font_size)).into(),
                ),
                index: glyph.start,
                is_emoji,
            };

            if let Some(last_run) = runs
                .last_mut()
                .filter(|last_run| last_run.font_id == font_id)
            {
                last_run.glyphs.push(shaped_glyph);
            } else {
                runs.push(ShapedRun {
                    font_id,
                    glyphs: ShapedGlyphs::from_vec(vec![shaped_glyph]),
                });
            }
        }

        let missing_glyphs = self.missing_glyph_sink.as_ref().map(|_| {
            let missing = layout
                .glyphs
                .iter()
                .filter(|glyph| glyph.glyph_id == 0)
                .map(|glyph| glyph.start);
            self.missing_glyphs(text, font_runs, missing)
        });
        if let Some((sink, reports)) = self.missing_glyph_sink.as_ref().zip(missing_glyphs) {
            sink.report(reports);
        }

        LineLayout {
            font_size,
            width: layout.w.into(),
            ascent: layout.max_ascent.into(),
            descent: layout.max_descent.into(),
            runs,
            len: text.len(),
        }
    }

    /// 让整张字体表的匹配结果先进缓存，glyph 查询不用首次整形时再扫一遍。
    fn prewarm_fonts(&mut self, font_ids: &[FontId]) {
        let mut matches = 0usize;
        for &font_id in font_ids {
            let Some(loaded) = self.loaded_fonts.get(font_id.0) else {
                continue;
            };
            let Some(face) = self.font_system.db().face(loaded.font.id()) else {
                continue;
            };
            let family = face
                .families
                .first()
                .map(|family| family.0.clone())
                .unwrap_or_else(|| "sans-serif".to_string());
            let stretch = face.stretch;
            let style = face.style;
            let weight = face.weight;
            let features = loaded.features.clone();
            let attrs = Attrs::new()
                .metadata(font_id.0)
                .family(Family::Name(&family))
                .stretch(stretch)
                .style(style)
                .weight(weight)
                .font_features(features);
            matches += self.font_system.get_font_matches(&attrs).len();
        }
        super::vk::log(&format!(
            "[gpui_ohos] prewarm fonts requested={} matches={matches} loaded={}",
            font_ids.len(),
            self.loaded_fonts.len()
        ));
    }

    fn missing_glyphs(
        &self,
        text: &str,
        font_runs: &[FontRun],
        missing_text_indices: impl IntoIterator<Item = usize>,
    ) -> Vec<MissingGlyph> {
        let mut missing_text_indices = missing_text_indices.into_iter().peekable();
        if missing_text_indices.peek().is_none() {
            return Vec::new();
        }
        let mut missing_text_indices = missing_text_indices.collect::<Vec<_>>();
        missing_text_indices.sort_unstable();
        missing_text_indices.dedup();

        let mut font_run_index = 0;
        let mut font_run_end = font_runs.first().map_or(0, |font_run| font_run.len);
        let mut missing_glyphs = Vec::new();
        let mut missing_index = 0;
        for (grapheme_start, grapheme) in text.grapheme_indices(true) {
            let grapheme_end = grapheme_start + grapheme.len();
            while missing_text_indices
                .get(missing_index)
                .is_some_and(|text_index| *text_index < grapheme_start)
            {
                missing_index += 1;
            }
            let Some(&text_index) = missing_text_indices.get(missing_index) else {
                break;
            };
            if text_index >= grapheme_end {
                continue;
            }

            while font_run_end <= text_index && font_run_index + 1 < font_runs.len() {
                font_run_index += 1;
                let Some(font_run) = font_runs.get(font_run_index) else {
                    break;
                };
                font_run_end += font_run.len;
            }
            let font_class = self.fallback_font_class(
                font_runs
                    .get(font_run_index)
                    .or_else(|| font_runs.last())
                    .map(|font_run| font_run.font_id),
            );
            missing_glyphs.push(MissingGlyph::new(grapheme.into(), font_class));
            while missing_text_indices
                .get(missing_index)
                .is_some_and(|text_index| *text_index < grapheme_end)
            {
                missing_index += 1;
            }
        }
        missing_glyphs
    }

    fn fallback_font_class(&self, font_id: Option<FontId>) -> FallbackFontClass {
        let Some(font_id) = font_id else {
            return FallbackFontClass::Proportional;
        };
        let Some(loaded_font) = self.loaded_fonts.get(font_id.0) else {
            return FallbackFontClass::Proportional;
        };
        let is_monospace = self
            .font_system
            .db()
            .face(loaded_font.font.id())
            .is_some_and(|face| face.monospaced);
        if is_monospace {
            FallbackFontClass::Monospace
        } else {
            FallbackFontClass::Proportional
        }
    }
}

fn cosmic_font_features_from(features: &FontFeatures) -> Result<CosmicFontFeatures> {
    let mut result = CosmicFontFeatures::new();
    for (tag, value) in features.tag_value_list() {
        let name_bytes = tag.to_bytes();
        result.set(cosmic_text::FeatureTag::new(&name_bytes), *value);
    }
    Ok(result)
}

fn font_match_score(
    face: &cosmic_text::fontdb::FaceInfo,
    want_weight: f32,
    want_style: FontStyle,
) -> i32 {
    let style_penalty = match (want_style, face.style) {
        (FontStyle::Normal, cosmic_text::Style::Normal) => 0,
        (FontStyle::Italic, cosmic_text::Style::Italic) => 0,
        (FontStyle::Oblique, cosmic_text::Style::Oblique) => 0,
        (FontStyle::Italic, cosmic_text::Style::Oblique) => 1,
        (FontStyle::Oblique, cosmic_text::Style::Italic) => 1,
        _ => 10,
    };
    let weight_penalty = (face.weight.0 as f32 - want_weight).abs() as i32;
    style_penalty + weight_penalty
}

/// 字体是否带彩色数据：彩色 bitmap strike 或 COLR 调色板。
fn font_has_color_data(font: &CosmicTextFont) -> bool {
    let font = font.as_swash();
    font.color_strikes().len() > 0 || font.color_palettes().len() > 0
}
