use bitflags::bitflags;

use super::FontAtlas;
use crate::sys;

bitflags! {
    /// Atlas texture options, configured before its first build.
    #[repr(transparent)]
    #[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
    pub struct FontAtlasFlags: i32 {
        const NONE = sys::ImFontAtlasFlags_None as i32;
        /// Do not round the texture height to a power of two.
        const NO_POWER_OF_TWO_HEIGHT = sys::ImFontAtlasFlags_NoPowerOfTwoHeight as i32;
        /// Omit software mouse cursor images.
        const NO_MOUSE_CURSORS = sys::ImFontAtlasFlags_NoMouseCursors as i32;
        /// Omit line textures. This also disables line and line-end anti-aliasing.
        const NO_BAKED_LINES = sys::ImFontAtlasFlags_NoBakedLines as i32;
        /// Omit round-corner textures, using tessellated geometry instead.
        const NO_BAKED_ROUND_CORNERS = sys::ImFontAtlasFlags_NoBakedRoundCorners as i32;
    }
}

impl FontAtlas {
    /// Returns atlas texture options.
    pub fn flags(&self) -> FontAtlasFlags {
        FontAtlasFlags::from_bits_retain(unsafe { (*self.raw()).Flags })
    }

    /// Configures atlas texture options before its first build.
    ///
    /// # Panics
    ///
    /// Panics during an open frame, while texture data is borrowed, for unknown flags,
    /// or after building has started. Call [`Self::clear`] and repopulate the atlas
    /// before changing options on an existing atlas.
    pub fn set_flags(&self, flags: FontAtlasFlags) {
        self.assert_mutation_allowed("FontAtlas::set_flags()");
        assert!(
            flags.difference(FontAtlasFlags::all()).is_empty(),
            "FontAtlas::set_flags() requires known atlas flags"
        );
        let raw = self.raw();
        assert!(
            unsafe { (*raw).Builder.is_null() && !(*raw).TexIsBuilt },
            "FontAtlas::set_flags() requires an atlas that has not started building; clear and repopulate it first"
        );
        unsafe { (*raw).Flags = flags.bits() };
    }
}


