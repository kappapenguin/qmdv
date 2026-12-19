//! Document layout: turns a [`Document`] into vertically stacked visual lines
//! with styled text fragments and glyph rasterization keys.
//!
//! The layout is virtual-scrolling aware: only blocks overlapping the
//! requested viewport range are shaped. Blocks outside the range use cached
//! measurements where available and cheap estimates otherwise. Off-screen
//! blocks are never skipped from the *height accumulation*, so the total
//! document height (and the scroll bar) stays stable while scrolling.

mod blocks;
mod inline;
mod table;
#[cfg(test)]
mod tests;
mod types;

pub use self::blocks::{
    estimate_block_height, estimate_block_height_with_cell_width,
    estimate_block_height_with_options,
};
pub use self::table::table_column_widths;
pub(crate) use self::types::task_checkbox_hits;
pub use self::types::{
    CodeBlockStyles, CodeCopy, Decoration, Fragment, Glyph, HScrollRegion, HeightCache,
    ImagePlacement, ImageState, LayoutKey, LeftBar, Line, Marker, MathPlacement, TaskCheckbox,
    TaskCheckboxHit, TextStyle,
};

use std::collections::HashMap;
use std::ops::Range;

use qmdv_core::doc::Document;
use qmdv_core::settings::PageWidthMode;

use crate::code::TAB_WIDTH;
use crate::fonts::Fonts;
use crate::math::MathRequest;
use crate::media::{ImageRequest, MediaContext};
use crate::mermaid::MermaidRequest;
use crate::theme::{Color, Theme};

use self::blocks::{estimate_into, layout_block};

/// Base readable / fixed page width in logical pixels at a 16px base font.
/// Scaled by `theme.base_font_size / 16.0`.
pub const PAGE_FIXED_WIDTH: f32 = 880.0;

/// Resolved horizontal page geometry for one viewport width and page mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageLayout {
    /// Width the document is laid out at (the whole page box including
    /// margins).
    pub content_width: f32,
    /// Horizontal draw / hit-test offset used to center a readable page.
    pub offset_x: f32,
    /// Largest document-level horizontal scroll offset (`FixedScroll` only).
    pub max_h_scroll: f32,
}

/// Compute the horizontal page geometry for `viewport_width`.
pub fn page_layout(viewport_width: f32, theme: &Theme, page_width: PageWidthMode) -> PageLayout {
    let viewport_width = if viewport_width.is_finite() {
        viewport_width.max(1.0)
    } else {
        1.0
    };
    let scale = theme.base_font_size / 16.0;
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let fixed = PAGE_FIXED_WIDTH * scale;
    match page_width {
        PageWidthMode::Auto => PageLayout {
            content_width: viewport_width,
            offset_x: 0.0,
            max_h_scroll: 0.0,
        },
        PageWidthMode::Readable => {
            let content_width = viewport_width.min(fixed);
            PageLayout {
                content_width,
                offset_x: ((viewport_width - content_width) * 0.5).max(0.0),
                max_h_scroll: 0.0,
            }
        }
        PageWidthMode::FixedScroll => {
            let content_width = viewport_width.max(fixed);
            PageLayout {
                content_width,
                offset_x: 0.0,
                max_h_scroll: (content_width - viewport_width).max(0.0),
            }
        }
    }
}

/// Horizontal indent applied per list/quote nesting level, in logical pixels.
pub(super) const INDENT_STEP: f32 = 24.0;

/// Indent step for the current physical font size.
///
/// `Theme::base_font_size` is in physical pixels (settings x zoom x DPI), so
/// the nesting indent must follow it. Without this, 200% windows keep a 24px
/// indent under a 36-48px body font, and list numbers / checkboxes overlap the
/// body text.
pub(super) fn indent_step(theme: &Theme) -> f32 {
    INDENT_STEP * (theme.base_font_size / 16.0).clamp(0.5, 4.0)
}
/// Vertical overscan (extra margin) applied around the viewport.
pub(super) const OVERSCAN_LINES: f32 = 2.0;
/// Trailing horizontal padding added to scrollable Markdown blocks so the
/// last glyph never touches the viewport edge at maximum scroll.
pub(super) const H_SCROLL_PAD: f32 = 12.0;
/// Padding around a block-level image.
pub(super) const IMAGE_PAD: f32 = 4.0;
/// Placeholder size used when no media context is available (headless tests).
pub(super) const DEFAULT_IMAGE_WIDTH: f32 = 320.0;
pub(super) const DEFAULT_IMAGE_HEIGHT: f32 = 180.0;
/// Modest placeholder box while a remote image is being fetched.
pub(super) const REMOTE_PLACEHOLDER_WIDTH: f32 = 480.0;
pub(super) const REMOTE_PLACEHOLDER_HEIGHT: f32 = 200.0;
/// Cap the rendered height so an extremely tall image cannot consume the
/// whole LRU budget (and the document stays navigable).
pub(super) const MAX_IMAGE_HEIGHT: f32 = 4096.0;
/// Largest Markdown code block that is prepared for highlighting. Bigger
/// blocks stay plain rather than walking megabytes on the UI thread.
pub(super) const MAX_HIGHLIGHTED_BLOCK_BYTES: usize = 512 * 1024;
/// Code blocks above this size keep only checkpoints and highlight the visible
/// rows on demand instead of storing every line's spans.
pub(super) const MAX_FULL_BLOCK_BYTES: usize = 128 * 1024;

/// Layout context threaded through recursive layout calls.
pub(super) struct Ctx<'a> {
    pub(super) fonts: &'a mut Fonts,
    pub(super) theme: &'a Theme,
    pub(super) y_range: Range<f32>,
    pub(super) cache: &'a mut HeightCache,
    /// Syntax highlighting for code blocks (loaded lazily).
    pub(super) code_styles: &'a mut CodeBlockStyles,
    /// Image resolution context (None in headless tests without media).
    pub(super) media: Option<&'a MediaContext>,
    /// Image decode jobs discovered during this pass.
    pub(super) image_requests: &'a mut Vec<ImageRequest>,
    /// mermaid.js (WebView) render jobs discovered during this pass.
    pub(super) mermaid_requests: &'a mut Vec<MermaidRequest>,
    /// KaTeX (WebView) render jobs discovered during this pass.
    pub(super) math_requests: &'a mut Vec<MathRequest>,
    /// Ordinal (index into `Document::blocks`) of the top-level block, shared
    /// by every nested line (for search highlighting).
    pub(super) block: usize,
    /// Wrap Markdown code blocks / tables instead of scrolling horizontally.
    pub(super) wrap: bool,
    /// Render Markdown soft breaks as real line breaks.
    pub(super) hard_breaks: bool,
    /// Tab stop width in columns for fenced code blocks.
    pub(super) tab_width: usize,
    /// Horizontal scroll regions discovered during this layout pass.
    pub(super) h_regions: &'a mut Vec<HScrollRegion>,
    /// Per-block horizontal scroll offsets applied by the renderer, used to
    /// window huge unwrapped code rows to the visible columns.
    pub(super) h_scrolls: &'a HashMap<usize, f32>,
    /// Next logical-line group id within the current block (see
    /// [`Line::logical`]). Starts at 1 so `0` can mean "no group".
    pub(super) next_logical: u32,
    /// Logical id of the last non-empty hard-break segment shaped by the most
    /// recent [`shape_runs_all`] call. `None` when the input ended at an
    /// explicit hard break, so a continuation starts a fresh group.
    pub(super) last_logical: Option<u32>,
    /// Full-document copy layout: shape every unwrapped line whole instead of
    /// clipping it to the visible horizontal column window.
    pub(super) full_copy: bool,
}

impl Ctx<'_> {
    /// Allocate a fresh logical-line group id.
    pub(super) fn take_logical(&mut self) -> u32 {
        let id = self.next_logical;
        self.next_logical = self.next_logical.wrapping_add(1);
        if self.next_logical == 0 {
            self.next_logical = 1;
        }
        id
    }
}

/// A rectangular layout area in logical document coordinates.
#[derive(Debug, Clone, Copy)]
pub(super) struct Area {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) width: f32,
}

/// Text shaping parameters for a block.
#[derive(Debug, Clone, Copy)]
pub(super) struct TextSpec {
    pub(super) font_size: f32,
    pub(super) color: Color,
    /// Added to `Theme::font_weight` (headings get a small boost so their
    /// hierarchy stays visible above heavy body weights).
    pub(super) weight_delta: i16,
}

impl TextSpec {
    pub(super) fn new(font_size: f32, color: Color) -> Self {
        Self {
            font_size,
            color,
            weight_delta: 0,
        }
    }

    pub(super) fn heading(font_size: f32, color: Color) -> Self {
        Self {
            font_size,
            color,
            weight_delta: qmdv_core::settings::HEADING_WEIGHT_DELTA as i16,
        }
    }
}

/// Result of one layout pass.
pub(crate) struct LayoutOutput {
    pub lines: Vec<Line>,
    pub total: f32,
    pub image_requests: Vec<ImageRequest>,
    pub mermaid_requests: Vec<MermaidRequest>,
    pub math_requests: Vec<MathRequest>,
    pub h_regions: Vec<HScrollRegion>,
}

/// Lay out only the blocks overlapping `y_range` at the given viewport width.
///
/// This is the stateless entry point: block heights above the viewport are
/// estimated. For exact cumulative heights across frames, use
/// [`crate::Renderer`], which keeps a [`HeightCache`].
pub fn layout_lines(
    fonts: &mut Fonts,
    doc: &Document,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
) -> Vec<Line> {
    let mut cache = HeightCache::new();
    let mut code_styles = CodeBlockStyles::default();
    layout_with_heights(
        fonts,
        doc,
        &mut cache,
        &mut code_styles,
        y_range,
        width,
        theme,
        None,
    )
    .lines
}

/// Total estimated height of the document at the given viewport width
/// (suitable for scroll clamping when no measurements exist yet).
pub fn content_height(doc: &Document, width: f32, theme: &Theme) -> f32 {
    content_height_with_options(doc, width, theme, None, true)
}

/// Like [`content_height`], with an optional measured monospace cell width and
/// an explicit `wrap_lines` mode.
pub fn content_height_with_options(
    doc: &Document,
    width: f32,
    theme: &Theme,
    mono_cell_w: Option<f32>,
    wrap: bool,
) -> f32 {
    let content_width = content_width(width, theme);
    doc.blocks
        .iter()
        .map(|b| {
            estimate_block_height_with_cell_width(b, content_width, theme, None, wrap, mono_cell_w)
        })
        .sum()
}

/// Lay out visible blocks, updating the height cache (wrap mode on).
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_with_heights(
    fonts: &mut Fonts,
    doc: &Document,
    cache: &mut HeightCache,
    code_styles: &mut CodeBlockStyles,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
) -> LayoutOutput {
    layout_with_wrap(
        fonts,
        doc,
        cache,
        code_styles,
        y_range,
        width,
        theme,
        media,
        true,
    )
}

/// Lay out visible blocks for the given `wrap_lines` mode, updating the
/// height cache.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_with_wrap(
    fonts: &mut Fonts,
    doc: &Document,
    cache: &mut HeightCache,
    code_styles: &mut CodeBlockStyles,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
) -> LayoutOutput {
    layout_with_wrap_scrolled(
        fonts,
        doc,
        cache,
        code_styles,
        y_range,
        width,
        theme,
        media,
        wrap,
        &HashMap::new(),
        PageWidthMode::Auto,
        false,
    )
}

/// Like [`layout_with_wrap`], with the renderer's per-block horizontal scroll
/// offsets so huge unwrapped code lines only shape the visible columns.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_with_wrap_scrolled(
    fonts: &mut Fonts,
    doc: &Document,
    cache: &mut HeightCache,
    code_styles: &mut CodeBlockStyles,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
    h_scrolls: &HashMap<usize, f32>,
    page_width: PageWidthMode,
    hard_breaks: bool,
) -> LayoutOutput {
    layout_with_wrap_scrolled_tab_width(
        fonts,
        doc,
        cache,
        code_styles,
        y_range,
        width,
        theme,
        media,
        wrap,
        h_scrolls,
        page_width,
        hard_breaks,
        TAB_WIDTH,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_with_wrap_scrolled_tab_width(
    fonts: &mut Fonts,
    doc: &Document,
    cache: &mut HeightCache,
    code_styles: &mut CodeBlockStyles,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
    h_scrolls: &HashMap<usize, f32>,
    page_width: PageWidthMode,
    hard_breaks: bool,
    tab_width: usize,
) -> LayoutOutput {
    layout_with_wrap_inner(
        fonts,
        doc,
        cache,
        code_styles,
        y_range,
        width,
        theme,
        media,
        wrap,
        h_scrolls,
        false,
        page_width,
        hard_breaks,
        tab_width,
    )
}

/// Like [`layout_with_wrap`], for full-document copy: shapes every unwrapped
/// line whole (no horizontal column window) so copied text never drops
/// characters from long lines.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_with_wrap_full_tab_width(
    fonts: &mut Fonts,
    doc: &Document,
    cache: &mut HeightCache,
    code_styles: &mut CodeBlockStyles,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
    page_width: PageWidthMode,
    hard_breaks: bool,
    tab_width: usize,
) -> LayoutOutput {
    layout_with_wrap_inner(
        fonts,
        doc,
        cache,
        code_styles,
        y_range,
        width,
        theme,
        media,
        wrap,
        &HashMap::new(),
        true,
        page_width,
        hard_breaks,
        tab_width,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn layout_with_wrap_inner(
    fonts: &mut Fonts,
    doc: &Document,
    cache: &mut HeightCache,
    code_styles: &mut CodeBlockStyles,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
    h_scrolls: &HashMap<usize, f32>,
    full_copy: bool,
    page_width: PageWidthMode,
    hard_breaks: bool,
    tab_width: usize,
) -> LayoutOutput {
    let tab_width = qmdv_core::settings::sanitize_tab_width(tab_width);
    let measured = fonts.mono_cell_width(theme.base_font_size);
    let mono_cell_w = (measured.is_finite() && measured > 0.0).then_some(measured);
    cache.prepare_with_tab_width(
        doc,
        width,
        theme,
        media,
        wrap,
        mono_cell_w,
        page_width,
        hard_breaks,
        tab_width,
    );
    let layout_width = page_layout(width, theme, page_width).content_width;
    let content_width = content_width(layout_width, theme);
    let overscan = overscan(theme);
    let mut out = Vec::new();
    let mut image_requests = Vec::new();
    let mut mermaid_requests = Vec::new();
    let mut math_requests = Vec::new();
    let mut h_regions = Vec::new();
    let mut y = 0.0;
    for (top_index, block) in doc.blocks.iter().enumerate() {
        let known = cache.height(block.id);
        // No early `break`: every block contributes its height so the total
        // stays correct while scrolling through long lists/quotes.
        if y + known < y_range.start - overscan || y > y_range.end + overscan {
            y += known;
            continue;
        }
        let area = Area {
            x: theme.margin,
            y,
            width: content_width,
        };
        let real_h = {
            let mut ctx = Ctx {
                fonts: &mut *fonts,
                theme,
                y_range: y_range.clone(),
                cache: &mut *cache,
                code_styles: &mut *code_styles,
                media,
                image_requests: &mut image_requests,
                mermaid_requests: &mut mermaid_requests,
                math_requests: &mut math_requests,
                block: top_index,
                wrap,
                hard_breaks,
                tab_width,
                h_regions: &mut h_regions,
                h_scrolls,
                next_logical: 1,
                last_logical: None,
                full_copy,
            };
            layout_block(&mut ctx, block, area, &mut out)
        };
        cache.set_measured(block.id, real_h);
        y += real_h;
    }
    let total = y;
    cache.total = Some(total);
    LayoutOutput {
        lines: out,
        total,
        image_requests,
        mermaid_requests,
        math_requests,
        h_regions,
    }
}

/// Estimate the height of every block in the document (cheap, no shaping).
pub(super) fn estimate_all(
    doc: &Document,
    content_width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
    mono_cell_w: Option<f32>,
    hard_breaks: bool,
) -> Vec<f32> {
    let mut estimates = Vec::new();
    for block in &doc.blocks {
        estimate_into(
            block,
            content_width,
            theme,
            media,
            wrap,
            mono_cell_w,
            hard_breaks,
            &mut estimates,
        );
    }
    estimates
}

/// Total estimated height of the document at the given viewport width
/// (cheap, no shaping). Used by the chunked Markdown view to size sections
/// before they are displayed.
pub fn estimate_document_height(
    doc: &Document,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
) -> f32 {
    estimate_document_height_with_cell_width(doc, width, theme, media, wrap, None)
}

/// Like [`estimate_document_height`], with an optional measured monospace cell
/// width so wrapped code block estimates match the rendered wrap width.
pub fn estimate_document_height_with_cell_width(
    doc: &Document,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
    mono_cell_w: Option<f32>,
) -> f32 {
    estimate_document_height_with_options(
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

/// Like [`estimate_document_height_with_cell_width`], with the page width
/// mode and hard-break setting threaded into the estimates.
#[allow(clippy::too_many_arguments)]
pub fn estimate_document_height_with_options(
    doc: &Document,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    wrap: bool,
    mono_cell_w: Option<f32>,
    page_width: PageWidthMode,
    hard_breaks: bool,
) -> f32 {
    let layout_width = page_layout(width, theme, page_width).content_width;
    let estimates = estimate_all(
        doc,
        content_width(layout_width, theme),
        theme,
        media,
        wrap,
        mono_cell_w,
        hard_breaks,
    );
    doc.blocks
        .iter()
        .map(|block| estimates.get(block.id).copied().unwrap_or(0.0))
        .sum()
}

pub(super) fn content_width(width: f32, theme: &Theme) -> f32 {
    (width - theme.margin * 2.0).max(1.0)
}

pub(super) fn overscan(theme: &Theme) -> f32 {
    theme.line_height_for(theme.base_font_size) * OVERSCAN_LINES
}
