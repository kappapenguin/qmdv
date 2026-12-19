//! Layout data structures, height cache, and cached code-block styling.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use qmdv_core::doc::Document;
use qmdv_core::lines::LineSource;
use qmdv_core::settings::PageWidthMode;
use qmdv_highlight::{HighlightJob, Highlighter};

use crate::code::TAB_WIDTH;
use crate::image_cache::DecodedImage;
use crate::media::MediaContext;
use crate::theme::{Color, Theme};

use super::{
    MAX_FULL_BLOCK_BYTES, MAX_HIGHLIGHTED_BLOCK_BYTES, content_width, estimate_all, page_layout,
};

/// Style flags of a text fragment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
    /// `<kbd>` keycap styling (monospace + bordered background).
    pub kbd: bool,
    /// `<sup>` (smaller font, raised baseline).
    pub sup: bool,
    /// `<sub>` (smaller font, lowered baseline).
    pub sub: bool,
}

/// A single rasterizable glyph.
#[derive(Debug, Clone)]
pub struct Glyph {
    /// cosmic-text cache key used to rasterize this glyph.
    pub cache_key: cosmic_text::CacheKey,
    /// Integer pixel X position of the glyph's logical cell in document
    /// logical coordinates (used by selection, highlights and hit testing).
    pub x: i32,
    /// Extra horizontal offset used when rasterizing the glyph inside its
    /// logical cell (e.g. centering a CJK glyph in a 2-cell slot).
    pub x_offset: i32,
    /// Integer pixel Y position in document logical coordinates.
    pub y: i32,
    pub color: Color,
    /// Logical advance width in logical pixels (for selection and
    /// strikethrough).
    pub w: f32,
    /// Font size in logical pixels (for strikethrough placement).
    pub font_size: f32,
    /// Whether this glyph is part of a strikethrough span.
    pub strike: bool,
    /// Byte offset of this glyph's first character inside
    /// [`Fragment::text`] (used for selection hit testing).
    pub byte: usize,
    /// Byte offset just past this glyph's last character.
    pub byte_end: usize,
}

/// A styled run of text within a visual line.
#[derive(Debug, Clone)]
pub struct Fragment {
    /// Text of the styled run on this visual line. Multi-line runs (wrapped
    /// paragraphs, tables, raw HTML, hard breaks) are split per visual line, so
    /// this never contains a newline.
    pub text: String,
    /// Byte range of `text` covered by this fragment's glyphs (normally
    /// `0..text.len()`).
    pub byte_range: Range<usize>,
    pub style: TextStyle,
    /// Destination URL when this fragment belongs to a Markdown link.
    pub link: Option<String>,
    pub glyphs: Vec<Glyph>,
    /// Original Markdown `(block_id, plain_byte_range)` matching
    /// `Document::source_slice_for_text_span` (`None` for synthetic/code-tab text).
    pub source_span: Option<(usize, Range<usize>)>,
}

/// State of an image on a laid-out line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageState {
    /// The pixels are still being decoded.
    Loading,
    /// The decoded pixels are embedded in the placement.
    Ready,
    /// The file is missing / unreadable / not an image.
    Error,
    /// An `http(s)` URL while remote image loading is disabled (setting off).
    Remote,
    /// Unsupported source (e.g. a `data:` URI or an oversized image).
    Unsupported,
}

/// A block-level image placed on a single reserved visual line.
#[derive(Debug, Clone)]
pub struct ImagePlacement {
    /// Placement rectangle relative to the line (document X for `x`).
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub image: Option<Arc<DecodedImage>>,
    pub alt: String,
    pub state: ImageState,
    /// Cache key when `image` is an animated entry (used for frame scheduling).
    pub animated_key: Option<crate::image_cache::ImageKey>,
}

/// A rasterized formula placed on a visual line.
///
/// Inline formulas share a text line with its baseline; display formulas get a
/// dedicated line. The raster size is known before pixels are available, so
/// the document layout never shifts (the renderer renders synchronously).
#[derive(Debug, Clone)]
pub struct MathPlacement {
    /// Left edge in document X.
    pub x: f32,
    /// Top edge relative to the line's top.
    pub y: f32,
    /// Raster width / height in logical pixels.
    pub w: f32,
    pub h: f32,
    pub image: Option<Arc<DecodedImage>>,
    pub tex: String,
    pub display: bool,
}

/// A painted rectangle attached to a line (table cells / grid, inline code
/// backgrounds). `x` is in document coordinates, `y` is relative to
/// [`Line::y`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Decoration {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color: Color,
    /// Corner radius for rounded fills (0 for plain rectangles / grid lines).
    pub radius: f32,
}

impl Decoration {
    pub fn fill(x: f32, y: f32, w: f32, h: f32, color: Color) -> Self {
        Self {
            x,
            y,
            w,
            h,
            color,
            radius: 0.0,
        }
    }

    pub fn rounded(x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) -> Self {
        Self {
            x,
            y,
            w,
            h,
            color,
            radius,
        }
    }
}

/// Metadata carried by a task-list checkbox marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCheckbox {
    /// Byte offset of the middle character of `[ ]` / `[x]` / `[X]` in the
    /// decoded source text (or whole-document space for chunked Markdown).
    pub byte_offset: usize,
    pub checked: bool,
}

/// Hit rectangle of one rendered task-list checkbox in document logical
/// coordinates (same space as [`Line`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TaskCheckboxHit {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub byte_offset: usize,
    pub checked: bool,
}

/// A list-marker (bullet / number / checkbox) attached to the first visual
/// line of a list item.
#[derive(Debug, Clone)]
pub struct Marker {
    pub text: String,
    pub x: f32,
    pub glyphs: Vec<Glyph>,
    /// Set for task-list checkboxes whose source offset is known.
    pub task: Option<TaskCheckbox>,
}

/// A vertical quote bar drawn to the left of a block quote line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LeftBar {
    pub x: f32,
    pub thickness: f32,
    pub color: Color,
}

/// Clickable copy-icon target in a Markdown code-block header.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CodeCopy {
    /// [`Block::id`] of the code block (not the top-level block ordinal).
    pub block: usize,
    /// Label hit area in document logical coordinates.
    pub rect: crate::Rect,
}

/// A horizontally scrollable block region (Markdown code block or table).
///
/// Coordinates are in document space (the same space as [`Line`]s). The
/// renderer resolves [`HScrollRegion::scroll_x`] from its per-block scroll map
/// and clamps it to [`HScrollRegion::max_scroll`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HScrollRegion {
    /// Stable [`Block::id`] of the code block or table.
    pub id: usize,
    /// Document X of the region's visible left edge.
    pub x: f32,
    /// Document Y of the region's top edge.
    pub y: f32,
    /// Visible viewport width in logical pixels.
    pub width: f32,
    /// Content height in logical pixels.
    pub height: f32,
    /// Full content width including trailing padding.
    pub content_width: f32,
    /// Largest useful horizontal scroll offset (`content_width - width`).
    pub max_scroll: f32,
    /// Current horizontal scroll offset (filled by the renderer).
    pub scroll_x: f32,
}

/// Collect clickable task-list checkbox rectangles from the visible lines.
///
/// The marker glyph bounds are expanded by ~3 logical pixels so the checkbox
/// is comfortable to click without overlapping the item text.
pub(crate) fn task_checkbox_hits(lines: &[Line]) -> Vec<TaskCheckboxHit> {
    const HIT_PAD: f32 = 3.0;
    let mut hits = Vec::new();
    for line in lines {
        let Some(marker) = &line.marker else {
            continue;
        };
        let Some(task) = marker.task else {
            continue;
        };
        let min_x = marker
            .glyphs
            .iter()
            .map(|glyph| glyph.x as f32)
            .fold(f32::INFINITY, f32::min);
        let max_x = marker
            .glyphs
            .iter()
            .map(|glyph| glyph.x as f32 + glyph.w.max(1.0))
            .fold(f32::NEG_INFINITY, f32::max);
        let font_size = marker
            .glyphs
            .iter()
            .map(|glyph| glyph.font_size)
            .fold(0.0f32, f32::max);
        let font_size = if font_size.is_finite() && font_size > 0.0 {
            font_size
        } else {
            line.height.max(1.0)
        };
        let (left, right) = if min_x.is_finite() && max_x.is_finite() && max_x > min_x {
            (min_x, max_x)
        } else {
            (marker.x, marker.x + font_size)
        };
        let top = line.y + ((line.height - font_size) * 0.5).max(0.0);
        let x = left - HIT_PAD;
        let y = top - HIT_PAD;
        let w = (right - left).max(1.0) + HIT_PAD * 2.0;
        let h = font_size + HIT_PAD * 2.0;
        if x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() {
            hits.push(TaskCheckboxHit {
                x,
                y,
                w,
                h,
                byte_offset: task.byte_offset,
                checked: task.checked,
            });
        }
    }
    hits
}

/// A single visual line ready to be drawn.
#[derive(Debug, Clone)]
pub struct Line {
    /// Top Y in document logical coordinates.
    pub y: f32,
    pub height: f32,
    /// Left content indent.
    pub x: f32,
    /// Ordinal of the top-level block this line belongs to (`index` into
    /// `Document::blocks`; nested list/quote content shares its outermost
    /// block).
    pub block: usize,
    /// Logical source row inside the block when the line is one row of code
    /// (code view or Markdown code block). `None` for prose. Used to keep the
    /// "current search match" highlight on exactly one row even when the same
    /// text appears on several rows.
    pub source_row: Option<usize>,
    /// Groups the visual rows that came from one logical unit of the source
    /// (a wrapped paragraph/list item/table cell, or one logical code line).
    /// `0` means "no group". Triple-click and copy use this so a soft-wrapped
    /// line is treated as its original text, not as several display rows.
    pub logical: u32,
    /// Whether the soft wrap that ended this visual line consumed a whitespace
    /// character from the source. Copy uses this to restore the space that
    /// shaping removed (`"Hello," + " world"`), while mid-word wraps such as
    /// long URLs keep their text contiguous. Always `false` for hard breaks,
    /// CJK wraps and code rows.
    pub soft_break: bool,
    /// Horizontal cell box for table cells (`None` for other lines). Points in
    /// this range hit this line when several lines share the same Y band.
    pub x_range: Option<(f32, f32)>,
    /// Horizontal scroll region id when this line belongs to a scrollable
    /// Markdown code block or table. Drawing shifts these lines by the
    /// region's `scroll_x` and clips them to the region's viewport.
    pub h_region: Option<usize>,
    pub fragments: Vec<Fragment>,
    /// Full-width background (code blocks).
    pub background: Option<Color>,
    /// Quote bars, outermost first (nested quotes add more).
    pub left_bars: Vec<LeftBar>,
    /// Draw a horizontal rule through this line.
    pub rule: bool,
    pub marker: Option<Marker>,
    /// Table grid/cell fills and inline-code backgrounds drawn under the text.
    pub decorations: Vec<Decoration>,
    /// Stable [`Block::id`] when this line belongs to a `<details>` summary and
    /// clicking it toggles the block.
    pub details: Option<usize>,
    /// Block-level image reserved by this line.
    pub image: Option<ImagePlacement>,
    /// Rasterized formulas placed on this line (inline or display).
    pub maths: Vec<MathPlacement>,
    /// Markdown code-block header copy target, when this is a header line.
    pub code_copy: Option<CodeCopy>,
}

/// An internal styled text run (post-flatten).
pub(super) struct Run {
    pub(super) text: String,
    pub(super) style: TextStyle,
    pub(super) link: Option<String>,
    /// `(block_id, plain_start)` inside `Document::block_source_map(block_id)`.
    pub(super) source_span: Option<(usize, usize)>,
}

/// Layout parameters that invalidate cached measurements when they change.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutKey {
    pub width: f32,
    pub base_font_size: f32,
    pub font_weight: u16,
    pub line_height_factor: f32,
    pub margin: f32,
    pub block_gap: f32,
    pub heading_scale: [f32; 6],
    /// `wrap_lines` setting: code blocks / tables wrap instead of scrolling
    /// horizontally.
    pub wrap: bool,
    /// Document page width mode (`Auto` / `Readable` / `FixedScroll`).
    pub page_width: PageWidthMode,
    /// Render single newlines (soft breaks) as real line breaks.
    pub hard_breaks: bool,
    /// Tab stop width in columns for fenced code blocks.
    pub tab_width: usize,
}

impl LayoutKey {
    pub fn new(width: f32, theme: &Theme) -> Self {
        Self::new_with_wrap(width, theme, true)
    }

    pub fn new_with_wrap(width: f32, theme: &Theme, wrap: bool) -> Self {
        Self::new_with_options(width, theme, wrap, PageWidthMode::Auto, false)
    }

    pub fn new_with_options(
        width: f32,
        theme: &Theme,
        wrap: bool,
        page_width: PageWidthMode,
        hard_breaks: bool,
    ) -> Self {
        Self {
            width,
            base_font_size: theme.base_font_size,
            font_weight: theme.font_weight,
            line_height_factor: theme.line_height_factor,
            margin: theme.margin,
            block_gap: theme.block_gap,
            heading_scale: theme.heading_scale,
            wrap,
            page_width,
            hard_breaks,
            tab_width: TAB_WIDTH,
        }
    }

    /// Return a copy of this layout key with a sanitized tab stop width.
    pub fn with_tab_width(mut self, tab_width: usize) -> Self {
        self.tab_width = qmdv_core::settings::sanitize_tab_width(tab_width);
        self
    }
}

/// Key identifying cached code-block metrics for one layout combination.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CodeBlockMetricKey {
    pub(super) block_id: usize,
    pub(super) width_bits: u32,
    pub(super) wrap: bool,
    pub(super) tab_width: usize,
    pub(super) font_size_bits: u32,
    pub(super) cell_w_bits: u32,
}

/// Measured layout metrics of one Markdown code block.
#[derive(Debug)]
pub(super) enum CodeBlockMetric {
    /// Longest logical line in display cells (unwrapped horizontal scroll).
    Unwrapped { max_cells: usize },
    /// Total visual rows and the cumulative row prefix sums (length
    /// `line_count + 1`) for a wrapped block.
    Wrapped {
        total_rows: usize,
        cumulative: Vec<usize>,
    },
}

#[derive(Debug)]
pub(super) struct CachedCodeBlockMetrics {
    pub(super) key: CodeBlockMetricKey,
    pub(super) metric: CodeBlockMetric,
}

/// Per-block height cache keyed by [`Block::id`].
///
/// `estimated` heights are valid for one [`LayoutKey`] (width / font metrics);
/// `measured` heights are overwritten whenever a block is actually shaped.
#[derive(Debug, Default)]
pub struct HeightCache {
    pub(super) key: Option<LayoutKey>,
    /// Number of blocks the cached data was built for (guards accidental reuse
    /// across different documents).
    pub(super) slots: usize,
    pub(super) estimates: Vec<f32>,
    pub(super) measured: Vec<Option<f32>>,
    pub(super) total: Option<f32>,
    /// Last measured monospace cell width (physical px) supplied by a layout
    /// pass. Callers that only query heights (and have no `Fonts`) reuse it.
    pub(super) mono_cell_w: Option<f32>,
    /// Cell width the current estimates were computed with.
    pub(super) estimated_mono_cell_w: Option<f32>,
    /// Per-block code metrics (max display cells / wrapped row prefix sums)
    /// keyed by block id and validated by the full metric key.
    pub(super) code_blocks: HashMap<usize, CachedCodeBlockMetrics>,
    #[cfg(test)]
    pub(super) code_metric_builds: usize,
}

impl HeightCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ensure estimates exist for `doc` at the given width/theme, dropping all
    /// cached data when the layout key changed.
    pub fn prepare(
        &mut self,
        doc: &Document,
        width: f32,
        theme: &Theme,
        media: Option<&MediaContext>,
    ) {
        self.prepare_with_wrap(doc, width, theme, media, true, None);
    }

    /// Like [`HeightCache::prepare`], with the `wrap_lines` layout mode and an
    /// optional measured monospace cell width (`None` reuses the last measured
    /// value or falls back to `0.6em`).
    pub fn prepare_with_wrap(
        &mut self,
        doc: &Document,
        width: f32,
        theme: &Theme,
        media: Option<&MediaContext>,
        wrap: bool,
        mono_cell_w: Option<f32>,
    ) {
        self.prepare_with_options(
            doc,
            width,
            theme,
            media,
            wrap,
            mono_cell_w,
            PageWidthMode::Auto,
            false,
        );
    }

    /// Like [`HeightCache::prepare_with_wrap`], with the page width mode and
    /// hard-break setting threaded into the cache key and height estimates.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_with_options(
        &mut self,
        doc: &Document,
        width: f32,
        theme: &Theme,
        media: Option<&MediaContext>,
        wrap: bool,
        mono_cell_w: Option<f32>,
        page_width: PageWidthMode,
        hard_breaks: bool,
    ) {
        self.prepare_with_tab_width(
            doc,
            width,
            theme,
            media,
            wrap,
            mono_cell_w,
            page_width,
            hard_breaks,
            TAB_WIDTH,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_with_tab_width(
        &mut self,
        doc: &Document,
        width: f32,
        theme: &Theme,
        media: Option<&MediaContext>,
        wrap: bool,
        mono_cell_w: Option<f32>,
        page_width: PageWidthMode,
        hard_breaks: bool,
        tab_width: usize,
    ) {
        if let Some(measured) = mono_cell_w.filter(|w| w.is_finite() && *w > 0.0) {
            self.mono_cell_w = Some(measured);
        }
        let key = LayoutKey::new_with_options(width, theme, wrap, page_width, hard_breaks)
            .with_tab_width(tab_width);
        let slots = doc.block_slot_count();
        let effective_mono = self.mono_cell_w;
        if self.key.as_ref() == Some(&key)
            && self.slots == slots
            && self.slots > 0
            && self.estimated_mono_cell_w == effective_mono
        {
            return;
        }
        self.key = Some(key);
        self.total = None;
        self.estimated_mono_cell_w = effective_mono;
        self.code_blocks.clear();
        let layout_width = page_layout(width, theme, page_width).content_width;
        self.estimates = estimate_all(
            doc,
            content_width(layout_width, theme),
            theme,
            media,
            wrap,
            effective_mono,
            hard_breaks,
        );
        self.slots = slots;
        self.measured = vec![None; self.estimates.len()];
    }

    /// Drop all cached measurements (e.g. after the font database changed).
    pub fn clear(&mut self) {
        self.key = None;
        self.slots = 0;
        self.estimates.clear();
        self.measured.clear();
        self.total = None;
        self.mono_cell_w = None;
        self.estimated_mono_cell_w = None;
        self.code_blocks.clear();
        #[cfg(test)]
        {
            self.code_metric_builds = 0;
        }
    }

    /// Fetch cached per-block code metrics, rebuilding them once when the key
    /// changed. Layout passes then reuse these values across frames instead of
    /// rescanning every line of large code blocks.
    pub(super) fn code_block_metrics(
        &mut self,
        key: CodeBlockMetricKey,
        build: impl FnOnce() -> CodeBlockMetric,
    ) -> &CodeBlockMetric {
        let stale = match self.code_blocks.get(&key.block_id) {
            Some(entry) => entry.key != key,
            None => true,
        };
        if stale {
            #[cfg(test)]
            {
                self.code_metric_builds += 1;
            }
            let metric = build();
            self.code_blocks.insert(
                key.block_id,
                CachedCodeBlockMetrics {
                    key: key.clone(),
                    metric,
                },
            );
        }
        &self
            .code_blocks
            .get(&key.block_id)
            .expect("inserted above")
            .metric
    }

    pub(super) fn estimate(&self, id: usize) -> f32 {
        self.estimates.get(id).copied().unwrap_or(0.0)
    }

    /// Best known height: measured if available, estimated otherwise.
    pub fn height(&self, id: usize) -> f32 {
        match self.measured.get(id) {
            Some(Some(h)) => *h,
            _ => self.estimate(id),
        }
    }

    /// Record a measured height. Invalidates the cached total when it changes.
    pub(super) fn set_measured(&mut self, id: usize, height: f32) {
        if self.measured.len() <= id {
            self.measured.resize(id + 1, None);
        }
        let slot = &mut self.measured[id];
        let changed = match *slot {
            Some(prev) => (prev - height).abs() > 0.01,
            None => true,
        };
        if changed {
            *slot = Some(height);
            self.total = None;
        }
    }

    /// Sum of the best-known top-level block heights.
    pub fn total_height(
        &mut self,
        doc: &Document,
        width: f32,
        theme: &Theme,
        media: Option<&MediaContext>,
    ) -> f32 {
        self.total_height_with_wrap(doc, width, theme, media, true, None)
    }

    /// Like [`HeightCache::total_height`], with the `wrap_lines` layout mode.
    pub fn total_height_with_wrap(
        &mut self,
        doc: &Document,
        width: f32,
        theme: &Theme,
        media: Option<&MediaContext>,
        wrap: bool,
        mono_cell_w: Option<f32>,
    ) -> f32 {
        self.total_height_with_options(
            doc,
            width,
            theme,
            media,
            wrap,
            mono_cell_w,
            PageWidthMode::Auto,
            false,
        )
    }

    /// Like [`HeightCache::total_height_with_wrap`], with page width and hard
    /// break options.
    #[allow(clippy::too_many_arguments)]
    pub fn total_height_with_options(
        &mut self,
        doc: &Document,
        width: f32,
        theme: &Theme,
        media: Option<&MediaContext>,
        wrap: bool,
        mono_cell_w: Option<f32>,
        page_width: PageWidthMode,
        hard_breaks: bool,
    ) -> f32 {
        self.prepare_with_options(
            doc,
            width,
            theme,
            media,
            wrap,
            mono_cell_w,
            page_width,
            hard_breaks,
        );
        if let Some(total) = self.total {
            return total;
        }
        let total: f32 = doc.blocks.iter().map(|b| self.height(b.id)).sum();
        self.total = Some(total);
        total
    }
}

/// Cached syntax highlighting for Markdown code blocks.
///
/// Each entry owns a line index of the block text plus (once the highlighter is
/// loaded) a full [`HighlightJob`]. Blocks are rebuilt only when their text
/// length, language or theme polarity changes.
#[derive(Debug, Default)]
pub struct CodeBlockStyles {
    pub(super) entries: HashMap<usize, CachedBlock>,
}

#[derive(Debug)]
pub(super) struct CachedBlock {
    pub(super) lang: String,
    pub(super) text_len: usize,
    /// Identity of the source slice. The AST is immutable while a tab is open,
    /// so an unchanged pointer + length means the content cannot have changed
    /// and the full-content hash can be skipped on every frame.
    pub(super) text_ptr: usize,
    /// Full content hash; two blocks in the same container can share `lang`
    /// and even the same length, so length alone is not a safe cache key.
    pub(super) content_hash: u64,
    pub(super) dark: bool,
    pub(super) tab_width: usize,
    pub(super) source: Arc<LineSource>,
    pub(super) job: Option<Arc<HighlightJob>>,
    pub(super) attempted: bool,
}

/// Upper bound on cached code blocks. Each entry keeps a copy of the block
/// source, so a document full of small fences must not grow the cache without
/// bound while scrolling.
pub(super) const MAX_CACHED_CODE_BLOCKS: usize = 256;

pub(super) fn content_hash(text: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

impl CodeBlockStyles {
    /// Drop all cached block highlighting (new document / font reset).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub(super) fn highlight_for(
        &mut self,
        block_id: usize,
        text: &str,
        lang: &str,
        dark: bool,
        tab_width: usize,
    ) -> (Arc<LineSource>, Option<Arc<HighlightJob>>) {
        let tab_width = qmdv_core::settings::sanitize_tab_width(tab_width);
        let text_ptr = text.as_ptr() as usize;
        // Only hash the content when the slice actually changed; on the steady
        // state (same AST, every frame) pointer + length identify it.
        let stale_source = match self.entries.get(&block_id) {
            None => true,
            Some(entry) => {
                entry.text_len != text.len()
                    || (entry.text_ptr != text_ptr && entry.content_hash != content_hash(text))
            }
        };
        if let Some(entry) = self.entries.get_mut(&block_id) {
            if !stale_source && entry.text_ptr != text_ptr {
                // Same content at a new address: remember it so later frames
                // can take the pointer fast path instead of re-hashing.
                entry.text_ptr = text_ptr;
            }
        }
        if stale_source {
            if self.entries.len() >= MAX_CACHED_CODE_BLOCKS {
                self.entries.clear();
            }
            self.entries.insert(
                block_id,
                CachedBlock {
                    lang: lang.to_owned(),
                    text_len: text.len(),
                    text_ptr,
                    content_hash: content_hash(text),
                    dark,
                    tab_width,
                    source: Arc::new(LineSource::from_text(text)),
                    job: None,
                    attempted: false,
                },
            );
        }
        let entry = self.entries.get_mut(&block_id).expect("inserted above");
        if entry.lang != lang || entry.dark != dark || entry.tab_width != tab_width {
            entry.lang = lang.to_owned();
            entry.dark = dark;
            entry.tab_width = tab_width;
            entry.job = None;
            entry.attempted = false;
        }
        if !entry.attempted && qmdv_highlight::is_loaded() {
            entry.attempted = true;
            if !lang.is_empty() && text.len() <= MAX_HIGHLIGHTED_BLOCK_BYTES {
                let highlighter = Highlighter::global();
                let syntax = highlighter.syntax_for_token(lang);
                let full = text.len() <= MAX_FULL_BLOCK_BYTES;
                let job = highlighter.prepare_with_tab_width(
                    &entry.source,
                    syntax,
                    dark,
                    full,
                    tab_width,
                );
                entry.job = Some(Arc::new(job));
            }
        }
        (entry.source.clone(), entry.job.clone())
    }
}
