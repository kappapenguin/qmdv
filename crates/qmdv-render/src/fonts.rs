//! Font management: lazy system-font loading plus a glyph rasterization cache.
//!
//! Creating a [`FontSystem`] with a full system-font scan is comparatively
//! expensive, so it is performed lazily via [`Fonts::load_system_fonts`] and
//! kept off the hot path where possible. [`cosmic_text::FontSystem`] is backed
//! by `fontdb` and already performs platform + script fallback (including
//! Japanese CJK) through its [`cosmic_text::PlatformFallback`] chain.

use cosmic_text::{FontSystem, SwashCache};

/// Owns the shaping font system and the rasterization cache.
#[derive(Debug)]
pub struct Fonts {
    pub(crate) font_system: FontSystem,
    pub(crate) swash_cache: SwashCache,
    system_loaded: bool,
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
        }
    }

    /// Scan and load system fonts, replacing the empty database. This enables
    /// Latin, CJK and emoji fallback via `fontdb`.
    pub fn load_system_fonts(&mut self) {
        if self.system_loaded {
            return;
        }
        self.font_system = FontSystem::new();
        // Font IDs change after the scan; drop any cached glyphs.
        self.swash_cache = SwashCache::new();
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
