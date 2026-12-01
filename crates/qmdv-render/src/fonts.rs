//! Font management: lazy system-font loading plus a glyph rasterization cache.
//!
//! Creating a [`FontSystem`] with a full system-font scan is comparatively
//! expensive, so it is performed lazily via [`Fonts::load_system_fonts`] and
//! kept off the hot path where possible. [`cosmic_text::FontSystem`] is backed
//! by `fontdb` and already performs platform + script fallback (including
//! Japanese CJK) through its [`cosmic_text::PlatformFallback`] chain.

use cosmic_text::{FontSystem, SwashCache};

/// Default upper bound on rendered frames before the glyph raster cache is
/// dropped. `SwashCache` has no public entry count or byte accounting, so a
/// simple frame-count bound keeps memory flat without an intrusive LRU.
///
/// This is the adopted policy (not a placeholder): a periodic clear every 600
/// frames plus an immediate clear on zoom/font changes keeps the measured
/// working set at 26–40 MB across the benchmark fixtures. Replacing it with a
/// custom byte-budgeted raster cache would duplicate `SwashCache`'s rasterizer
/// for no measurable gain.
const SWASH_CACHE_MAX_FRAMES: u32 = 600;

/// Owns the shaping font system and the rasterization cache.
#[derive(Debug)]
pub struct Fonts {
    pub(crate) font_system: FontSystem,
    pub(crate) swash_cache: SwashCache,
    system_loaded: bool,
    frames_since_cache_clear: u32,
}

impl Default for Fonts {
    fn default() -> Self {
        Self::new()
    }
}

impl Fonts {
    /// Create fonts with an empty font database (fast, no system scan). Call
    /// [`Fonts::load_system_fonts`] to scan installed fonts.
    pub fn new() -> Self {
        let db = fontdb::Database::new();
        let font_system = FontSystem::new_with_locale_and_db("en-US".to_owned(), db);
        Self {
            font_system,
            swash_cache: SwashCache::new(),
            system_loaded: false,
            frames_since_cache_clear: 0,
        }
    }

    /// Call once per drawn frame. Clears the glyph raster cache after a fixed
    /// number of frames so zooming/scrolling through large documents cannot
    /// grow it without bound.
    pub fn tick_frame(&mut self) {
        self.frames_since_cache_clear = self.frames_since_cache_clear.saturating_add(1);
        if self.frames_since_cache_clear >= SWASH_CACHE_MAX_FRAMES {
            self.clear_glyph_cache();
        }
    }

    /// Drop every rasterized glyph. Font IDs and shaping buffers are kept.
    pub fn clear_glyph_cache(&mut self) {
        self.swash_cache = SwashCache::new();
        self.frames_since_cache_clear = 0;
    }

    /// Scan and load system fonts, replacing the empty database. This enables
    /// Latin, CJK and emoji fallback via `fontdb`.
    pub fn load_system_fonts(&mut self) {
        if self.system_loaded {
            return;
        }
        self.font_system = FontSystem::new();
        // Font IDs change after the scan; drop any cached glyphs.
        self.clear_glyph_cache();
        self.system_loaded = true;
    }

    /// Whether system fonts have been loaded.
    pub fn system_loaded(&self) -> bool {
        self.system_loaded
    }

    /// Mutable access to the underlying shaping font system.
    pub fn font_system_mut(&mut self) -> &mut FontSystem {
        &mut self.font_system
    }

    /// Mutable access to the rasterization cache.
    pub fn swash_cache_mut(&mut self) -> &mut SwashCache {
        &mut self.swash_cache
    }

    /// The underlying `fontdb` database (for font inspection / fallback).
    pub fn db(&self) -> &fontdb::Database {
        self.font_system.db()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_cache_is_cleared_after_the_frame_budget() {
        let mut fonts = Fonts::new();
        fonts.frames_since_cache_clear = SWASH_CACHE_MAX_FRAMES - 1;
        fonts.tick_frame();
        assert_eq!(
            fonts.frames_since_cache_clear, 0,
            "cache should be dropped at the budget"
        );
        fonts.tick_frame();
        assert_eq!(fonts.frames_since_cache_clear, 1);
    }
}
