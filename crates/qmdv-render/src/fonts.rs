//! Font management: lazy system-font loading plus a glyph rasterization cache.
//!
//! Creating a [`FontSystem`] with a full system-font scan is comparatively
//! expensive, so it is performed lazily via [`Fonts::load_system_fonts`] and
//! kept off the hot path where possible. [`cosmic_text::FontSystem`] is backed
//! by `fontdb` and already performs platform + script fallback (including
//! Japanese CJK) through its [`cosmic_text::PlatformFallback`] chain.
//!
//! # Japanese-first CJK shaping
//!
//! Han characters share code points across Chinese, Japanese and Korean, so
//! the *font* that ends up being used decides the glyph shapes. A Windows
//! install typically exposes several Chinese fonts (SimSun, Microsoft YaHei,
//! …) that `fontdb`'s fallback chain may pick before a Japanese font, which
//! renders Japanese text with Chinese glyphs. To keep the viewer
//! Japanese-first we:
//!
//! 1. drop faces whose *every* family name is a known Chinese-only family
//!    (JP/KR fonts are kept, as are fonts that also list a JP name), and
//! 2. point the generic `sans-serif` / `serif` / `monospace` families at the
//!    platform's Japanese UI fonts, and
//! 3. construct the system with the `ja` locale so `cosmic-text` matches its
//!    Windows `han_unification` fallback to Japanese fonts.
//!
//! Family lists are matched against a fixed known list (not substrings) so
//! e.g. "Noto Sans" or "Yu Gothic" are never dropped by accident.

use std::collections::{HashMap, HashSet};

use cosmic_text::{
    Attrs, Buffer, CacheKey, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap,
};

/// Upper bound on the estimated bytes held by the glyph raster cache. New
/// rasterisations are accounted for as they happen; when the budget is
/// exceeded the cache is dropped on the next frame (never mid-frame, so the
/// glyph being drawn stays valid).
const SWASH_GLYPH_BUDGET_BYTES: usize = 6 * 1024 * 1024;

/// Secondary safety net: clear after this many frames even if the byte
/// estimate stays under budget (guards against accounting drift).
const SWASH_CACHE_MAX_FRAMES: u32 = 3600;

/// Locale used for CJK shaping. Han-unification glyph selection follows this
/// (fixed to Japanese; no user setting is planned).
///
/// Must be the bare language tag `ja`: `cosmic-text` 0.17 matches its Windows
/// `han_unification` tables against a bare tag, and a region-qualified
/// `ja-JP` falls through to missing Chinese fonts.
pub const LOCALE: &str = "ja";

/// Known Chinese-only font families (case-insensitive exact match).
///
/// Both English names and the localized Chinese family names that ship in the
/// same font files are listed, so a face that exposes `Microsoft YaHei` *and*
/// its Chinese localized name is still recognised as Chinese-only. Japanese/
/// Korean families (Yu Gothic, Meiryo, MS Gothic, Malgun Gothic, …) are
/// deliberately absent.
const CHINESE_ONLY_FAMILIES: &[&str] = &[
    // Simplified Chinese core fonts.
    "SimSun",
    "NSimSun",
    "SimHei",
    "Microsoft YaHei",
    "Microsoft YaHei UI",
    "DengXian",
    "FangSong",
    "KaiTi",
    "STSong",
    "STKaiti",
    "STFangsong",
    "Songti SC",
    "Songti TC",
    "PingFang SC",
    "PingFang TC",
    // Traditional Chinese (Taiwan/Hong Kong) fonts.
    "Microsoft JhengHei",
    "Microsoft JhengHei UI",
    "MingLiU",
    "PMingLiU",
    "DFKai-SB",
    // Open-source CJK fonts whose SC/TC/HK cuts are Chinese-only.
    "Noto Sans CJK SC",
    "Noto Sans CJK TC",
    "Noto Sans CJK HK",
    "Noto Serif CJK SC",
    "Noto Serif CJK TC",
    "Source Han Sans SC",
    "Source Han Sans TC",
    "Source Han Serif SC",
    "Source Han Serif TC",
    "Sarasa Gothic SC",
    "Sarasa Mono SC",
    "Sarasa Term SC",
    // Localized (Chinese) family names for the fonts above.
    "宋体",
    "新宋体",
    "黑体",
    "微软雅黑",
    "微软雅黑 UI",
    "等线",
    "仿宋",
    "楷体",
    "华文宋体",
    "华文楷体",
    "华文仿宋",
    "宋体-简",
    "宋体-繁",
    "宋體-簡",
    "宋體-繁",
    "苹方-简",
    "苹方-繁",
    "蘋方-簡",
    "蘋方-繁",
    "微軟正黑體",
    "微軟正黑體 Light",
    "細明體",
    "新細明體",
    "標楷體",
];

/// Whether `name` is a known Chinese-only font family.
///
/// Matching is case-insensitive but otherwise exact: a JP/KR family such as
/// `Yu Gothic` must never be filtered out.
pub fn is_chinese_only_family(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && CHINESE_ONLY_FAMILIES
            .iter()
            .any(|known| name.eq_ignore_ascii_case(known))
}

/// Whether a face exposing `families` should be dropped.
///
/// Only faces whose *every* family name is Chinese-only are dropped; a font
/// that also lists a Japanese/Korean/Latin family (or any unknown family) is
/// kept. Faces without family names are never dropped.
fn is_chinese_only_face<'a>(families: impl Iterator<Item = &'a str>) -> bool {
    let mut any = false;
    for family in families {
        any = true;
        if !is_chinese_only_family(family) {
            return false;
        }
    }
    any
}

/// Remove Chinese-only faces from `db`.
///
/// A face is dropped only when *every* family name it exposes is a known
/// Chinese-only family. Fonts that also carry a Japanese/Korean (or Latin)
/// family name are kept so JP text keeps working. Returns the number of
/// removed faces (diagnostics / tests).
pub fn drop_chinese_fonts(db: &mut fontdb::Database) -> usize {
    let ids: Vec<fontdb::ID> = db
        .faces()
        .filter(|face| is_chinese_only_face(face.families.iter().map(|(name, _)| name.as_str())))
        .map(|face| face.id)
        .collect();
    let removed = ids.len();
    for id in ids {
        db.remove_face(id);
    }
    removed
}

/// Known Japanese font families (case-insensitive exact match).
///
/// Used as a safety valve for the Chinese-font filter: dropping Chinese faces
/// is only safe when a Japanese font remains to render Japanese text. If none
/// of these is installed, [`system_font_database`] keeps every font (tofu is
/// worse than Chinese glyph shapes).
const JAPANESE_FAMILIES: &[&str] = &[
    // Windows
    "Yu Gothic",
    "Yu Gothic UI",
    "Yu Mincho",
    "Meiryo",
    "Meiryo UI",
    "MS Gothic",
    "MS PGothic",
    "MS UI Gothic",
    "MS Mincho",
    "MS PMincho",
    "BIZ UDGothic",
    "BIZ UDMincho",
    // macOS
    "Hiragino Sans",
    "Hiragino Kaku Gothic ProN",
    "Hiragino Kaku Gothic StdN",
    "Hiragino Maru Gothic ProN",
    "Hiragino Mincho ProN",
    // Open-source / Linux / Android
    "Noto Sans CJK JP",
    "Noto Serif CJK JP",
    "Noto Sans JP",
    "Noto Serif JP",
    "Source Han Sans JP",
    "Source Han Serif JP",
    // Localized family names
    "游ゴシック",
    "游明朝",
    "メイリオ",
    "ヒラギノ角ゴシック",
    "ヒラギノ明朝",
];

/// Whether `name` is a known Japanese font family.
pub fn is_japanese_family(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && JAPANESE_FAMILIES
            .iter()
            .any(|known| name.eq_ignore_ascii_case(known))
}

/// Whether any face in `families` is a Japanese font.
fn has_japanese_font<'a>(families: impl Iterator<Item = &'a str>) -> bool {
    families.into_iter().any(is_japanese_family)
}

/// Whether `db` contains at least one Japanese font family.
///
/// The Chinese-only faces are only removed when this is `true`: otherwise the
/// viewer would have no Japanese font left and would render tofu.
pub fn database_has_japanese_font(db: &fontdb::Database) -> bool {
    db.faces()
        .any(|face| has_japanese_font(face.families.iter().map(|(name, _)| name.as_str())))
}

/// Generic `sans-serif` candidates per platform, most preferred first.
#[cfg(target_os = "windows")]
const SANS_SERIF_CANDIDATES: &[&str] = &["Yu Gothic UI", "Yu Gothic", "Meiryo", "Segoe UI"];
#[cfg(target_os = "macos")]
const SANS_SERIF_CANDIDATES: &[&str] = &["Hiragino Sans", "Hiragino Kaku Gothic ProN"];
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const SANS_SERIF_CANDIDATES: &[&str] = &["Noto Sans CJK JP", "Noto Sans"];

/// Generic `serif` candidates per platform, most preferred first.
#[cfg(target_os = "windows")]
const SERIF_CANDIDATES: &[&str] = &["Yu Mincho", "MS Mincho"];
#[cfg(target_os = "macos")]
const SERIF_CANDIDATES: &[&str] = &["Hiragino Mincho ProN"];
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const SERIF_CANDIDATES: &[&str] = &["Noto Serif CJK JP", "Noto Serif"];

/// Generic `monospace` candidates per platform, most preferred first.
#[cfg(target_os = "windows")]
const MONOSPACE_CANDIDATES: &[&str] = &["Cascadia Mono", "Consolas"];
#[cfg(not(target_os = "windows"))]
const MONOSPACE_CANDIDATES: &[&str] = &["DejaVu Sans Mono", "Noto Sans Mono"];

/// Find the first candidate family that exists in `db`, returning the exact
/// spelling stored in the database (fontdb queries compare names exactly).
fn find_family(db: &fontdb::Database, candidates: &[&str]) -> Option<String> {
    for candidate in candidates {
        for face in db.faces() {
            if let Some((name, _)) = face
                .families
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(candidate))
            {
                return Some(name.clone());
            }
        }
    }
    None
}

/// Point the generic families at the platform's Japanese fonts when available.
fn set_generic_families(db: &mut fontdb::Database) {
    if let Some(family) = find_family(db, SANS_SERIF_CANDIDATES) {
        db.set_sans_serif_family(family);
    }
    if let Some(family) = find_family(db, SERIF_CANDIDATES) {
        db.set_serif_family(family);
    }
    if let Some(family) = find_family(db, MONOSPACE_CANDIDATES) {
        db.set_monospace_family(family);
    }
}

/// `fontdb` database type used to build the shaping font system.
///
/// Re-exported through `qmdv_render` so the app layer can hand a database that
/// was scanned on a worker thread back to [`Fonts`] without depending on
/// `fontdb` directly.
pub type FontDatabase = fontdb::Database;

/// Build a Japanese-first system font database (`fontdb` + generic families).
/// Chinese-only faces are dropped **only when a Japanese font remains**: on a
/// machine without any Japanese font dropping them would leave nothing to
/// shape CJK with (tofu), so the filter is skipped instead.
pub fn system_font_database() -> fontdb::Database {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    if database_has_japanese_font(&db) {
        drop_chinese_fonts(&mut db);
    }
    set_generic_families(&mut db);
    db
}

/// Fast-path startup font loader: loads only a small set of core platform font
/// files (Japanese UI, Latin UI, monospace, emoji/symbols, serif) instead of
/// scanning every installed font.
///
/// Uses only `std::env` / `std::path` + `fontdb::Database::load_font_file` (no
/// direct OS API calls). Returns `None` if no Japanese core font could be
/// loaded (or on platforms without a fast list), signaling the caller to fall
/// back to [`system_font_database`].
pub fn fast_startup_font_database() -> Option<fontdb::Database> {
    #[cfg(target_os = "windows")]
    {
        let mut db = fontdb::Database::new();
        let windir = std::env::var_os("WINDIR")?;
        let sys_fonts = std::path::PathBuf::from(windir).join("Fonts");
        let user_fonts = std::env::var_os("LOCALAPPDATA").map(|dir| {
            std::path::PathBuf::from(dir)
                .join("Microsoft")
                .join("Windows")
                .join("Fonts")
        });

        let load_from = |db: &mut fontdb::Database, dir: &std::path::Path, file: &str| -> bool {
            let path = dir.join(file);
            if path.is_file() {
                db.load_font_file(path).is_ok()
            } else {
                false
            }
        };

        // Stage-1 startup fonts: core Japanese + Latin UI + monospace + emoji/
        // symbols so the first frame avoids missing-glyph fallback scans. Heavy
        // secondary weights/serifs (`YuGothM.ttc`, `yumin.ttf`, etc.) arrive
        // right after the first frame via the background full scan.
        let mut loaded_jp = false;
        for file in ["YuGothR.ttc", "YuGothB.ttc"] {
            loaded_jp |= load_from(&mut db, &sys_fonts, file);
        }
        if !loaded_jp {
            for file in ["meiryo.ttc", "meiryob.ttc", "msgothic.ttc"] {
                let _ = load_from(&mut db, &sys_fonts, file);
            }
        }

        for file in [
            "segoeui.ttf",
            "segoeuib.ttf",
            "segoeuii.ttf",
            "segoeuiz.ttf",
            "consola.ttf",
            "consolab.ttf",
            "seguiemj.ttf",
            "seguisym.ttf",
        ] {
            let _ = load_from(&mut db, &sys_fonts, file);
        }

        // Cascadia Mono may live in system Fonts or per-user Fonts.
        if !load_from(&mut db, &sys_fonts, "CascadiaMono.ttf") {
            if let Some(ref user_dir) = user_fonts {
                let _ = load_from(&mut db, user_dir, "CascadiaMono.ttf");
            }
        }

        if !db.is_empty() && database_has_japanese_font(&db) {
            drop_chinese_fonts(&mut db);
            set_generic_families(&mut db);
            Some(db)
        } else {
            None
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Owns the shaping font system and the rasterization cache.
#[derive(Debug)]
pub struct Fonts {
    pub(crate) font_system: FontSystem,
    pub(crate) swash_cache: SwashCache,
    /// Cache keys seen since the last clear, for byte accounting.
    pub(crate) seen_glyphs: HashSet<CacheKey>,
    /// Measured advance width of one monospace cell keyed by font-size bits.
    mono_cell_widths: HashMap<u32, f32>,
    /// Estimated bytes of rasterised glyph data (pixels + per-entry overhead).
    glyph_bytes: usize,
    /// Set when the byte budget was exceeded; applied on the next frame.
    glyph_budget_exceeded: bool,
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
        let font_system = FontSystem::new_with_locale_and_db(LOCALE.to_owned(), db);
        Self {
            font_system,
            swash_cache: SwashCache::new(),
            seen_glyphs: HashSet::new(),
            mono_cell_widths: HashMap::new(),
            glyph_bytes: 0,
            glyph_budget_exceeded: false,
            system_loaded: false,
            frames_since_cache_clear: 0,
        }
    }

    /// Estimate the memory of one newly rasterised glyph and arm the budget
    /// clear when it is exceeded.
    pub(crate) fn note_glyph_bytes(&mut self, bytes: usize) {
        self.glyph_bytes = self.glyph_bytes.saturating_add(bytes);
        if self.glyph_bytes >= SWASH_GLYPH_BUDGET_BYTES {
            self.glyph_budget_exceeded = true;
        }
    }

    /// Call once per drawn frame. Drops the glyph raster cache when the byte
    /// budget or the frame safety net is exceeded.
    pub fn tick_frame(&mut self) {
        self.frames_since_cache_clear = self.frames_since_cache_clear.saturating_add(1);
        if self.glyph_budget_exceeded || self.frames_since_cache_clear >= SWASH_CACHE_MAX_FRAMES {
            self.clear_glyph_cache();
        }
    }

    /// Drop every rasterized glyph. Font IDs and shaping buffers are kept.
    pub fn clear_glyph_cache(&mut self) {
        self.swash_cache = SwashCache::new();
        // Replace the set rather than clearing it: `clear()` keeps the old
        // buckets alive, so the budget reset would not actually release the
        // memory it is meant to reclaim.
        self.seen_glyphs = HashSet::new();
        self.mono_cell_widths.clear();
        self.glyph_bytes = 0;
        self.glyph_budget_exceeded = false;
        self.frames_since_cache_clear = 0;
    }

    /// Scan and load system fonts with Japanese-priority fallback.
    ///
    /// Chinese-only faces are removed, the generic families are pointed at
    /// Japanese UI fonts and the locale is fixed to `ja`, so Han
    /// unification prefers Japanese glyph shapes.
    pub fn load_system_fonts(&mut self) {
        if self.system_loaded {
            return;
        }
        let db = system_font_database();
        self.font_system = FontSystem::new_with_locale_and_db(LOCALE.to_owned(), db);
        // Font IDs change after the scan; drop any cached glyphs.
        self.clear_glyph_cache();
        self.system_loaded = true;
    }

    /// Install a system font database that was scanned on a worker thread.
    ///
    /// Equivalent to [`Fonts::load_system_fonts`] but reuses an already built
    /// database, so the (slow) system scan can overlap window creation and the
    /// first frame instead of blocking the UI thread.
    pub fn install_database(&mut self, db: fontdb::Database) {
        self.font_system = FontSystem::new_with_locale_and_db(LOCALE.to_owned(), db);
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

    /// Advance width of one monospace cell at `font_size`.
    ///
    /// Measured once from a shaped `'0'` in the active monospace family and
    /// cached per font size; falls back to `font_size * 0.6` when the font
    /// database has no usable monospace glyph.
    pub fn mono_cell_width(&mut self, font_size: f32) -> f32 {
        if !font_size.is_finite() || font_size <= 0.0 {
            return 0.0;
        }
        let key = font_size.to_bits();
        if let Some(&width) = self.mono_cell_widths.get(&key) {
            return width;
        }
        let fallback = font_size * 0.6;
        if self.font_system.db().is_empty() {
            self.mono_cell_widths.insert(key, fallback);
            return fallback;
        }
        let metrics = Metrics::new(font_size, font_size);
        let mut buffer = Buffer::new_empty(metrics);
        let measured = {
            let fs = &mut self.font_system;
            buffer.set_wrap(fs, Wrap::None);
            buffer.set_size(fs, None, None);
            let attrs = Attrs::new().family(Family::Monospace);
            buffer.set_rich_text(
                fs,
                std::iter::once(("0", attrs)),
                &Attrs::new(),
                Shaping::Advanced,
                None,
            );
            buffer
                .layout_runs()
                .flat_map(|run| run.glyphs.iter())
                .map(|glyph| glyph.w)
                .find(|width| width.is_finite() && *width > 0.0)
                .unwrap_or(fallback)
        };
        let width = if measured.is_finite() && measured > 0.0 {
            measured
        } else {
            fallback
        };
        self.mono_cell_widths.insert(key, width);
        width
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
    fn locale_is_bare_ja_for_windows_han_unification() {
        assert_eq!(LOCALE, "ja");
        assert!(!LOCALE.contains('-'));
    }

    #[test]
    fn mono_cell_width_falls_back_and_caches_without_fonts() {
        let mut fonts = Fonts::new();
        let width = fonts.mono_cell_width(20.0);
        assert!((width - 12.0).abs() < 0.01, "fallback width {width}");
        // Cached per size: a second call returns the same entry.
        assert_eq!(width.to_bits(), fonts.mono_cell_width(20.0).to_bits());
        assert!(fonts.mono_cell_widths.contains_key(&20.0f32.to_bits()));
        // Degenerate sizes are rejected instead of panicking.
        assert_eq!(fonts.mono_cell_width(0.0), 0.0);
        assert_eq!(fonts.mono_cell_width(f32::NAN), 0.0);
    }

    #[test]
    fn mono_cell_width_is_measured_from_the_active_monospace_font() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return;
        }
        let width = fonts.mono_cell_width(16.0);
        assert!(width.is_finite() && width > 0.0, "measured width {width}");
        let larger = fonts.mono_cell_width(32.0);
        assert!(
            larger > width,
            "32px cell {larger} should exceed 16px {width}"
        );
        // A measured monospace advance is close to the classic 0.6em ratio.
        assert!((width - 9.6).abs() < 2.0, "unexpected cell width {width}");
    }

    #[test]
    fn glyph_cache_is_cleared_when_the_byte_budget_is_exceeded() {
        let mut fonts = Fonts::new();
        fonts.note_glyph_bytes(SWASH_GLYPH_BUDGET_BYTES);
        fonts.tick_frame();
        assert_eq!(fonts.glyph_bytes, 0, "budget clear must reset accounting");
        assert!(fonts.seen_glyphs.is_empty());
        fonts.tick_frame();
        assert_eq!(fonts.frames_since_cache_clear, 1);
    }

    #[test]
    fn glyph_cache_clear_releases_the_seen_set_capacity() {
        let mut fonts = Fonts::new();
        fonts.seen_glyphs.reserve(128);
        assert!(fonts.seen_glyphs.capacity() >= 128);
        fonts.clear_glyph_cache();
        assert_eq!(
            fonts.seen_glyphs.capacity(),
            0,
            "clearing must release the HashSet buckets, not just its entries"
        );
    }

    #[test]
    fn glyph_cache_is_cleared_after_the_frame_safety_net() {
        let mut fonts = Fonts::new();
        fonts.frames_since_cache_clear = SWASH_CACHE_MAX_FRAMES - 1;
        fonts.tick_frame();
        assert_eq!(fonts.frames_since_cache_clear, 0);
    }

    #[test]
    fn chinese_families_are_recognised_case_insensitively() {
        for name in [
            "SimSun",
            "NSimSun",
            "SimHei",
            "Microsoft YaHei",
            "Microsoft YaHei UI",
            "DengXian",
            "FangSong",
            "KaiTi",
            "STSong",
            "STKaiti",
            "STFangsong",
            "Songti SC",
            "Songti TC",
            "PingFang SC",
            "PingFang TC",
            "Microsoft JhengHei",
            "MingLiU",
            "PMingLiU",
            "DFKai-SB",
            "Noto Sans CJK SC",
            "Noto Sans CJK TC",
            "Noto Sans CJK HK",
            "Noto Serif CJK SC",
            "Source Han Sans SC",
            "Source Han Sans TC",
            "Source Han Serif SC",
            "Sarasa Gothic SC",
            "宋体",
            "微软雅黑",
            "微軟正黑體",
        ] {
            assert!(
                is_chinese_only_family(name),
                "{name} should be treated as Chinese-only"
            );
            assert!(
                is_chinese_only_family(&name.to_ascii_uppercase()),
                "{name} should match case-insensitively"
            );
        }
    }

    #[test]
    fn japanese_and_latin_families_are_kept() {
        for name in [
            "Yu Gothic",
            "Yu Gothic UI",
            "Meiryo",
            "Meiryo UI",
            "MS Gothic",
            "MS Mincho",
            "Yu Mincho",
            "Hiragino Sans",
            "Hiragino Mincho ProN",
            "Noto Sans CJK JP",
            "Noto Serif CJK JP",
            "Noto Sans",
            "Malgun Gothic",
            "Segoe UI",
            "Consolas",
            "Cascadia Mono",
            "游ゴシック",
            "SimSun-ExtB-like",
        ] {
            assert!(
                !is_chinese_only_family(name),
                "{name} must not be classified as Chinese-only"
            );
        }
        // Empty / whitespace-only names are never treated as Chinese.
        assert!(!is_chinese_only_family(""));
        assert!(!is_chinese_only_family("   "));
    }

    #[test]
    fn chinese_only_face_detection_keeps_mixed_fonts() {
        assert!(is_chinese_only_face(["SimSun", "宋体"].into_iter()));
        assert!(is_chinese_only_face(["Microsoft YaHei"].into_iter()));
        // A face that also lists a Japanese / Korean / Latin family is kept.
        assert!(!is_chinese_only_face(["SimSun", "Yu Gothic"].into_iter()));
        assert!(!is_chinese_only_face(
            ["Noto Sans CJK SC", "Noto Sans"].into_iter()
        ));
        assert!(!is_chinese_only_face(
            ["SimSun", "Malgun Gothic"].into_iter()
        ));
        // No family names -> never dropped.
        assert!(!is_chinese_only_face(std::iter::empty::<&str>()));
    }

    #[test]
    fn japanese_font_detection_guards_the_chinese_filter() {
        for name in [
            "Yu Gothic",
            "Yu Gothic UI",
            "Meiryo",
            "Noto Sans CJK JP",
            "Noto Sans JP",
            "Hiragino Sans",
            "Hiragino Kaku Gothic ProN",
            "MS Gothic",
            "游ゴシック",
            "メイリオ",
        ] {
            assert!(is_japanese_family(name), "{name} is a Japanese font");
            assert!(is_japanese_family(&name.to_ascii_uppercase()));
        }
        for name in [
            "SimSun",
            "Microsoft YaHei",
            "Noto Sans CJK SC",
            "Segoe UI",
            "",
            "   ",
        ] {
            assert!(!is_japanese_family(name), "{name} is not Japanese");
        }

        assert!(has_japanese_font(["SimSun", "Meiryo"].into_iter()));
        assert!(!has_japanese_font(
            ["SimSun", "Microsoft YaHei"].into_iter()
        ));
        assert!(!has_japanese_font(std::iter::empty::<&str>()));
        // An empty database cannot vouch for Japanese coverage.
        assert!(!database_has_japanese_font(&fontdb::Database::new()));
    }

    #[cfg(windows)]
    #[test]
    fn system_database_drops_chinese_fonts_and_keeps_japanese() {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        if db.is_empty() {
            return; // headless/CI environment without fonts: nothing to check.
        }
        let before: Vec<String> = db
            .faces()
            .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
            .collect();
        let removed = drop_chinese_fonts(&mut db);
        let after: Vec<String> = db
            .faces()
            .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
            .collect();

        let had_chinese = before.iter().any(|name| {
            name.eq_ignore_ascii_case("Microsoft YaHei") || name.eq_ignore_ascii_case("SimSun")
        });
        if !had_chinese {
            return; // This Windows install does not ship the Chinese fonts.
        }
        assert!(removed > 0, "Chinese-only faces should have been removed");
        for blocked in ["Microsoft YaHei", "SimSun", "SimHei", "NSimSun"] {
            assert!(
                !after.iter().any(|name| name.eq_ignore_ascii_case(blocked)),
                "{blocked} must not remain in the database"
            );
        }
        // A Japanese font must survive the filter (when the machine has one).
        let has_japanese = after.iter().any(|name| {
            name.eq_ignore_ascii_case("Yu Gothic")
                || name.eq_ignore_ascii_case("Yu Gothic UI")
                || name.eq_ignore_ascii_case("Meiryo")
                || name.eq_ignore_ascii_case("Noto Sans CJK JP")
        });
        assert!(
            has_japanese,
            "Japanese fonts must survive the Chinese-font filter"
        );
    }

    #[cfg(windows)]
    #[test]
    fn loaded_fonts_use_japanese_generic_families() {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        if db.is_empty() {
            return;
        }
        drop_chinese_fonts(&mut db);
        set_generic_families(&mut db);
        // With `Yu Gothic UI` installed (Windows 10+), sans-serif resolves to it.
        if db
            .faces()
            .any(|face| face.families.iter().any(|(n, _)| n == "Yu Gothic UI"))
        {
            let name = db.family_name(&fontdb::Family::SansSerif).to_owned();
            assert_eq!(name, "Yu Gothic UI");
        }
    }

    #[test]
    fn monospace_generic_family_is_configured_when_available() {
        let db = system_font_database();
        if db.is_empty() {
            return;
        }
        let mono = db.family_name(&fontdb::Family::Monospace);
        assert!(!mono.is_empty(), "a monospace family should be configured");
        // The configured family must actually resolve to a face.
        let query = fontdb::Query {
            families: &[fontdb::Family::Monospace],
            ..fontdb::Query::default()
        };
        assert!(
            db.query(&query).is_some(),
            "configured monospace family should resolve to an installed face"
        );
    }

    #[cfg(windows)]
    #[test]
    fn fast_startup_font_database_loads_japanese_and_core_fonts() {
        let Some(db) = fast_startup_font_database() else {
            return;
        };
        assert!(!db.is_empty());
        assert!(database_has_japanese_font(&db));
        let sans = db.family_name(&fontdb::Family::SansSerif);
        assert!(!sans.is_empty());
        let mono = db.family_name(&fontdb::Family::Monospace);
        assert!(!mono.is_empty());
    }
}
