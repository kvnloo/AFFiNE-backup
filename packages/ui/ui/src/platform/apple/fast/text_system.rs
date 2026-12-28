//! Native fonts made once per size and kept, so CoreText's shaping caches survive from line to line.

use crate::collections::HashMap;
use crate::{FontId, Pixels};
use core_text::font::CTFont;
use font_kit::font::Font as FontKitFont;

/// Each font at each size a line has been laid out at. CoreText keeps the
/// caches it builds for shaping — the advances and glyphs of ASCII among
/// them — on the font object, so a font made afresh for every line built
/// them again for every line.
#[derive(Default)]
pub(crate) struct SizedFonts(HashMap<(FontId, u32), CTFont>);

impl SizedFonts {
    /// The native font for `font`, whose id is `font_id`, at `font_size`, made
    /// once and kept.
    pub(crate) fn get(
        &mut self,
        font_id: FontId,
        font: &FontKitFont,
        font_size: Pixels,
    ) -> &CTFont {
        // Sizes can animate, and every size a font is drawn at would otherwise
        // be kept for good.
        const MAX_SIZED_FONTS: usize = 1024;
        let key = (font_id, f32::from(font_size).to_bits());
        if self.0.len() >= MAX_SIZED_FONTS && !self.0.contains_key(&key) {
            self.0.clear();
        }
        self.0.entry(key).or_insert_with(|| {
            font.native_font()
                .clone_with_font_size(f32::from(font_size).into())
        })
    }
}

/// Bounded map from retained `CTFontRef` pointer addresses to `FontId`.
///
/// Holding a strong `CTFont` reference in each entry guarantees that
/// CoreFoundation does not recycle that pointer address while it stays cached.
#[derive(Default)]
pub(crate) struct NativeFontIds(HashMap<usize, (CTFont, FontId)>);

impl NativeFontIds {
    pub(crate) const MAX_ENTRIES: usize = 1024;

    pub(crate) fn get(&self, ptr: usize) -> Option<FontId> {
        self.0.get(&ptr).map(|(_, font_id)| *font_id)
    }

    pub(crate) fn insert(&mut self, ptr: usize, font: CTFont, font_id: FontId) {
        if self.0.len() >= Self::MAX_ENTRIES && !self.0.contains_key(&ptr) {
            self.0.clear();
        }
        self.0.insert(ptr, (font, font_id));
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

/// A glyph drawn at dilation 0 is smoothed only when the user allows smoothing.
///
/// `glyph_dilation_for_color` gives 0 both for dark text and when
/// `AppleFontSmoothing` is 0, but CoreGraphics' own smoothing flag defaults to
/// on and CoreGraphics reads only the persistent value of the preference: an
/// app that turns smoothing off for itself (a launch argument, the argument
/// domain) still got every dark glyph dilated, 10–22 % more ink than the same
/// glyph with smoothing off. With smoothing allowed this keeps CoreGraphics'
/// default, so the usual look does not change.
#[cfg(target_os = "macos")]
pub(crate) fn smooth_undilated(cx: &core_graphics::context::CGContext, allowed: bool) {
    if !allowed {
        cx.set_should_smooth_fonts(false);
    }
}
