//! Frame-bound baked font data.

use std::marker::PhantomData;
use std::ptr::NonNull;
use std::rc::Rc;

use crate::fonts::{FontId, Glyph, validate_font_id_for_current_context};
use crate::{Ui, sys};

fn validate_positive_finite(caller: &str, name: &str, value: f32) {
    assert!(value.is_finite(), "{caller} {name} must be finite");
    assert!(value > 0.0, "{caller} {name} must be positive");
}

fn validate_font_size(caller: &str, size: f32) {
    validate_positive_finite(caller, "size", size);
    assert!(
        size <= 512.0,
        "{caller} size must not exceed Dear ImGui's 512px font-size limit"
    );
}

fn wchar(c: char) -> Option<sys::ImWchar> {
    let codepoint = c as u32;
    if std::mem::size_of::<sys::ImWchar>() == 2 && codepoint > u16::MAX as u32 {
        None
    } else {
        Some(codepoint as sys::ImWchar)
    }
}

/// Runtime font data baked for one size and rasterizer density in the current frame.
///
/// Dear ImGui may compact and move baked-font storage at the next frame boundary. This view is
/// therefore tied to the [`Ui`] borrow that created it and cannot be retained across rendering or
/// a subsequent frame. Glyph queries return owned [`Glyph`] metric copies because lazy loading may
/// reallocate the native glyph vector; atlas-relative UVs are deliberately omitted because a
/// later glyph load may repack them within the same frame.
#[derive(Debug)]
pub struct BakedFont<'ui> {
    ui: &'ui Ui,
    font: FontId,
    size: f32,
    rasterizer_density: f32,
    _not_send_sync: PhantomData<Rc<()>>,
}

impl<'ui> BakedFont<'ui> {
    unsafe fn from_raw(ui: &'ui Ui, font: FontId, raw: *mut sys::ImFontBaked) -> Option<Self> {
        if raw.is_null() {
            return None;
        }
        Some(Self {
            ui,
            font,
            size: unsafe { (*raw).Size },
            rasterizer_density: unsafe { (*raw).RasterizerDensity },
            _not_send_sync: PhantomData,
        })
    }

    fn raw(&self) -> *mut sys::ImFontBaked {
        self.ui.run_with_bound_context(|| {
            let font = validate_font_id_for_current_context(self.font, "BakedFont");
            let raw = unsafe { sys::ImFont_GetFontBaked(font, self.size, self.rasterizer_density) };
            assert!(
                !raw.is_null(),
                "BakedFont could not resolve its validated font, size, and rasterizer density"
            );
            raw
        })
    }

    /// Baked character height in logical pixels.
    pub fn size(&self) -> f32 {
        self.size
    }

    /// Rasterizer density used for this baked data.
    pub fn rasterizer_density(&self) -> f32 {
        self.rasterizer_density
    }

    /// Font ascent for this baked size.
    pub fn ascent(&self) -> f32 {
        unsafe { (*self.raw()).Ascent }
    }

    /// Font descent for this baked size.
    pub fn descent(&self) -> f32 {
        unsafe { (*self.raw()).Descent }
    }

    /// Approximate texture surface occupied by the loaded glyphs.
    pub fn metrics_total_surface(&self) -> u32 {
        unsafe { (*self.raw()).MetricsTotalSurface() }
    }

    /// Persistent ID of the font that owns this frame-local baked data.
    pub fn font_id(&self) -> FontId {
        self.font
    }

    /// Returns whether a glyph is already loaded without requesting a new glyph.
    #[doc(alias = "IsGlyphLoaded")]
    pub fn is_glyph_loaded(&self, c: char) -> bool {
        let Some(c) = wchar(c) else {
            return false;
        };
        unsafe { sys::ImFontBaked_IsGlyphLoaded(self.raw(), c) }
    }

    /// Find a glyph, falling back to the font's replacement glyph when necessary.
    ///
    /// This may lazily load glyph data and update the managed atlas texture.
    #[doc(alias = "FindGlyph")]
    pub fn glyph_or_fallback(&mut self, c: char) -> Option<Glyph> {
        let c = wchar(c)?;
        let glyph = unsafe { sys::ImFontBaked_FindGlyph(self.raw(), c) };
        NonNull::new(glyph).map(|glyph| Glyph::from_raw(unsafe { *glyph.as_ptr() }))
    }

    /// Find a glyph without using the replacement glyph.
    ///
    /// This may lazily load glyph data and update the managed atlas texture.
    #[doc(alias = "FindGlyphNoFallback")]
    pub fn glyph(&mut self, c: char) -> Option<Glyph> {
        let c = wchar(c)?;
        let glyph = unsafe { sys::ImFontBaked_FindGlyphNoFallback(self.raw(), c) };
        NonNull::new(glyph).map(|glyph| Glyph::from_raw(unsafe { *glyph.as_ptr() }))
    }

    /// Return the horizontal advance for a character.
    ///
    /// This may lazily load glyph metrics.
    #[doc(alias = "GetCharAdvance")]
    pub fn char_advance(&mut self, c: char) -> Option<f32> {
        let c = wchar(c)?;
        Some(unsafe { sys::ImFontBaked_GetCharAdvance(self.raw(), c) })
    }
}

impl Ui {
    /// Return baked data for the currently bound font, size, and rasterizer density.
    ///
    /// ```compile_fail
    /// # use dear_imgui_rs::Context;
    /// let baked = {
    ///     let mut ctx = Context::create();
    ///     let ui = ctx.frame();
    ///     ui.current_baked_font()
    /// };
    /// baked.size();
    /// ```
    #[doc(alias = "GetFontBaked")]
    pub fn current_baked_font(&self) -> BakedFont<'_> {
        self.run_with_bound_context(|| {
            let font = unsafe { FontId::from_font(sys::igGetFont(), "Ui::current_baked_font()") };
            let raw = unsafe { sys::igGetFontBaked() };
            unsafe { BakedFont::from_raw(self, font, raw) }
                .expect("Ui::current_baked_font() requires an open frame with a current font")
        })
    }

    /// Return baked data for a font at the requested size and its current rasterizer density.
    ///
    /// Returns `None` for a legacy renderer while the atlas is locked, because creating an
    /// arbitrary baked size during that frame is unsupported by Dear ImGui.
    #[doc(alias = "ImFont::GetFontBaked")]
    pub fn baked_font(&self, font: FontId, size: f32) -> Option<BakedFont<'_>> {
        validate_font_size("Ui::baked_font()", size);
        self.baked_font_impl(font, size, -1.0)
    }

    /// Return baked data for a font at an explicit size and rasterizer density.
    ///
    /// Returns `None` for a legacy renderer while the atlas is locked.
    #[doc(alias = "ImFont::GetFontBaked")]
    pub fn baked_font_with_density(
        &self,
        font: FontId,
        size: f32,
        density: f32,
    ) -> Option<BakedFont<'_>> {
        validate_font_size("Ui::baked_font_with_density()", size);
        validate_positive_finite("Ui::baked_font_with_density()", "density", density);
        self.baked_font_impl(font, size, density)
    }

    fn baked_font_impl(&self, font: FontId, size: f32, density: f32) -> Option<BakedFont<'_>> {
        self.run_with_bound_context(|| {
            let raw_font = validate_font_id_for_current_context(font, "Ui::baked_font()");
            let atlas = unsafe { (*raw_font).OwnerAtlas };
            if atlas.is_null() || unsafe { (*atlas).Locked } {
                return None;
            }
            let raw = unsafe { sys::ImFont_GetFontBaked(raw_font, size, density) };
            unsafe { BakedFont::from_raw(self, font, raw) }
        })
    }
}


