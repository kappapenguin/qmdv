//! qmdv-render: headless-testable layout & drawing engine for qmdv.
//!
//! Turns a parsed [`Document`] into styled visual lines and rasterizes them
//! into an XRGB [`CanvasMut`] (softbuffer's `u32` frame buffer). Headless tests
//! use the owned [`canvas::Canvas`]. This crate is window-free so layout and
//! drawing logic can be regression-tested without a display.
//!
//! [`Fonts`] is intentionally *not* owned by [`Renderer`]: a single font
//! system (and its rasterization cache) is shared by every window/tab, so
//! multi-window support in Phase 2 does not multiply memory usage.

pub mod canvas;
pub mod chapter;
pub mod code;
pub mod context_menu;
mod draw;
mod fonts;
pub mod icons;
pub mod image_cache;
mod layout;
pub mod math;
pub mod media;
pub mod mermaid;
pub mod overlay;
pub mod recent_view;
pub mod scrollbar;
pub mod searchbar;
pub mod selection;
pub mod settings_panel;
pub mod sidebar;
pub mod tabs;
mod theme;
pub mod toolbar;
pub mod tooltip;
mod ui;

pub use crate::chapter::{draw_chapter_badge, ChapterBadgeStyle};
pub use crate::code::{CodeView, TAB_WIDTH};
pub use crate::draw::{draw, Rect, Viewport};
pub use crate::fonts::{system_font_database, FontDatabase, Fonts};
pub use crate::image_cache::{
    DecodedImage, ImageCache, ImageKey, MathKey, MediaKey, MermaidKey, DEFAULT_IMAGE_CACHE_BYTES,
};
pub use crate::layout::{
    content_height, estimate_block_height, estimate_document_height, layout_lines,
    table_column_widths, CodeBlockStyles, CodeCopy, Decoration, Fragment, Glyph, HeightCache,
    ImagePlacement, ImageState, LayoutKey, LeftBar, Line, Marker, MathPlacement, TextStyle,
};
pub use crate::math::{
    check_katex_raster, decode_base64, decode_katex_png, layout_math_box, render_math,
    web_math_key, CosmicMeasurer, MathRender, MathRequest, MATH_PAD, MAX_KATEX_PIXELS,
    MAX_KATEX_RASTER, MAX_MATH_RASTER,
};
pub use crate::media::{
    decode_image, render_svg, DecodeScheduler, ImageRequest, ImageSource, MediaContext,
    SharedImages, MAX_DECODE_CONCURRENCY,
};
pub use crate::mermaid::{
    render_mermaid, svg_mermaid_key, MermaidRender, MermaidRequest, MAX_MERMAID_PIXELS,
    MAX_MERMAID_RASTER, MERMAID_PAD,
};
pub use crate::selection::{CurrentMatch, Highlights, Selection, TextPos};
pub use crate::theme::{Color, Theme};

/// Upper bound on the document height laid out for a full-range copy.
///
/// Copying a selection that spans several screens needs every line, but the
/// viewer must stay virtualized. Above this bound the app falls back to the
/// visible snapshot (a deliberate memory/time guard).
pub const MAX_FULL_COPY_HEIGHT: f32 = 120_000.0;
pub use crate::tooltip::{Tooltip, TooltipStyle};

use crate::canvas::CanvasMut;
use qmdv_core::doc::Document;
use qmdv_core::lines::LineSource;
use qmdv_highlight::HighlightJob;

/// One frame's input: the document slice, viewport metrics and target canvas.
pub struct Frame<'a> {
    pub doc: &'a Document,
    pub scroll_y: f32,
    /// Viewport width in logical pixels.
    pub width: f32,
    /// Viewport height in logical pixels.
    pub height: f32,
    pub canvas: &'a mut CanvasMut<'a>,
    pub theme: &'a Theme,
}

/// One frame's input for the code viewer.
pub struct CodeFrame<'a> {
    pub source: &'a LineSource,
    /// Prepared highlighting (plain text when `None`, e.g. before the
    /// background highlighter finishes loading).
    pub job: Option<&'a HighlightJob>,
    pub wrap: bool,
    pub h_scroll: f32,
    pub scroll_y: f32,
    /// Viewport width in logical pixels (including the gutter).
    pub width: f32,
    pub height: f32,
    pub canvas: &'a mut CanvasMut<'a>,
    pub theme: &'a Theme,
}

/// Metrics returned from one code render pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CodeRenderResult {
    pub total_height: f32,
    pub gutter_width: f32,
    pub line_count: usize,
    pub max_h_scroll: f32,
}

/// A snapshot of the most recently laid-out lines, used for mouse hit testing
/// and selection text extraction between frames.
#[derive(Debug, Clone)]
pub struct LayoutSnapshot {
    pub lines: Vec<Line>,
    /// Device-space origin the lines were drawn at.
    pub origin: (f32, f32),
    /// Document Y coordinate shown at `origin.1`.
    pub scroll_y: f32,
    /// For code views, device X of the gutter's right edge. Points left of it
    /// are line numbers and cannot start a selection.
    pub gutter_right: Option<f32>,
    /// Global Y offset of the laid-out slice for chunked Markdown.
    ///
    /// The lines themselves live in the visible chunk's local coordinates; the
    /// hit-testing helpers add this offset so selections stay in whole-document
    /// space. `0.0` for normal documents and code tabs.
    pub doc_offset: f32,
}

/// A stateful renderer that caches measured block heights across frames so
/// cumulative scroll offsets stay exact.
///
/// Call [`Renderer::reset`] when the document is replaced (new file / tab):
/// measurements are keyed by [`qmdv_core::doc::Block::id`], which is only
/// meaningful within one parsed document.
#[derive(Debug, Default)]
pub struct Renderer {
    heights: HeightCache,
    snapshot: Option<LayoutSnapshot>,
    code_styles: CodeBlockStyles,
    code_metrics: code::CodeMetrics,
    /// Wrap / horizontal scroll state for code tabs (one renderer per tab).
    code_view: CodeView,
    /// Longest line width seen by the last code layout, for clamping.
    code_max_h_scroll: f32,
    /// Image resolution for this tab (base directory + shared cache).
    media: Option<MediaContext>,
    /// Decode jobs discovered by the last layout pass.
    image_requests: Vec<ImageRequest>,
    /// mermaid.js (WebView) render jobs discovered by the last layout pass.
    mermaid_requests: Vec<MermaidRequest>,
    /// KaTeX (WebView) render jobs discovered by the last layout pass.
    math_requests: Vec<MathRequest>,
}

/// Replace a scroll-stable document selection with snapshot-local positions.
///
/// `doc_offset` is the global Y of the laid-out slice start. Stored selections
/// are in whole-document coordinates while `lines` use chunk-local Y, so the
/// offset is subtracted before resolving (matching
/// [`Renderer::selection_at_document`]).
fn resolve_highlights<'a>(
    highlights: &Highlights<'a>,
    lines: &[Line],
    doc_offset: f32,
) -> Highlights<'a> {
    let Some(((anchor_x, anchor_y), (focus_x, focus_y))) = highlights.selection_doc else {
        return highlights.clone();
    };
    let selection = selection::resolve_doc_selection(
        lines,
        (anchor_x, anchor_y - doc_offset),
        (focus_x, focus_y - doc_offset),
    );
    Highlights {
        selection,
        query: highlights.query,
        current: highlights.current.clone(),
        selection_doc: None,
    }
}

impl Renderer {
    pub fn new() -> Self {
        Self {
            heights: HeightCache::new(),
            snapshot: None,
            code_styles: CodeBlockStyles::default(),
            code_metrics: code::CodeMetrics::default(),
            code_view: CodeView::default(),
            code_max_h_scroll: 0.0,
            media: None,
            image_requests: Vec::new(),
            mermaid_requests: Vec::new(),
            math_requests: Vec::new(),
        }
    }

    /// Set the image base directory + shared cache for this tab.
    ///
    /// Re-applying the same context (every `sync_media` call) is a no-op: the
    /// measured heights and snapshot stay valid, so adding or reloading one
    /// tab does not throw away every other tab's layout caches.
    pub fn set_media(&mut self, media: Option<MediaContext>) {
        let unchanged = match (&self.media, &media) {
            (Some(current), Some(next)) => {
                current.base_dir == next.base_dir && current.images.is_same_cache(&next.images)
            }
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        self.media = media;
        self.image_requests.clear();
        self.mermaid_requests.clear();
        self.math_requests.clear();
        self.heights.clear();
        self.snapshot = None;
    }

    pub fn media(&self) -> Option<&MediaContext> {
        self.media.as_ref()
    }

    /// Take the image decode jobs found by the last render pass.
    pub fn take_image_requests(&mut self) -> Vec<ImageRequest> {
        std::mem::take(&mut self.image_requests)
    }

    /// Take the mermaid.js (WebView → SVG) render jobs found by the last pass.
    pub fn take_mermaid_requests(&mut self) -> Vec<MermaidRequest> {
        std::mem::take(&mut self.mermaid_requests)
    }

    /// Take the KaTeX (WebView → PNG) render jobs found by the last pass.
    pub fn take_math_requests(&mut self) -> Vec<MathRequest> {
        std::mem::take(&mut self.math_requests)
    }

    /// `<details>` block id on the line under a device-space point.
    pub fn details_at(&self, x: f32, y: f32) -> Option<usize> {
        let snapshot = self.snapshot.as_ref()?;
        let doc_x = x - snapshot.origin.0;
        let doc_y = y - snapshot.origin.1 + snapshot.scroll_y;
        snapshot.lines.iter().find_map(|line| {
            let id = line.details?;
            let inside_y = doc_y >= line.y && doc_y < line.y + line.height;
            let inside_x = doc_x >= line.x - 8.0;
            (inside_y && inside_x).then_some(id)
        })
    }

    /// Code-block id whose "コピー" header target contains a device-space point.
    ///
    /// Only Markdown snapshots carry code-block headers (code tabs have a line
    /// gutter and no header), so points in a code view always return `None`.
    pub fn code_copy_at(&self, x: f32, y: f32) -> Option<usize> {
        let snapshot = self.snapshot.as_ref()?;
        if snapshot.gutter_right.is_some() {
            return None;
        }
        let doc_x = x - snapshot.origin.0;
        let doc_y = y - snapshot.origin.1 + snapshot.scroll_y;
        snapshot.lines.iter().find_map(|line| {
            let copy = line.code_copy?;
            let rect = copy.rect;
            (doc_x >= rect.x
                && doc_x < rect.x + rect.width
                && doc_y >= rect.y
                && doc_y < rect.y + rect.height)
                .then_some(copy.block)
        })
    }

    /// Drop cached layout so a newly-loaded document (or a new font database)
    /// starts fresh.
    pub fn reset(&mut self) {
        self.heights.clear();
        self.snapshot = None;
        self.code_styles.clear();
        self.code_metrics.clear();
        self.code_view.h_scroll = 0.0;
        self.code_max_h_scroll = 0.0;
        self.image_requests.clear();
        self.mermaid_requests.clear();
        self.math_requests.clear();
    }

    /// Drop only the laid-out line snapshot (selection/hit-test data) while
    /// keeping measured block heights. Used to release the comparatively large
    /// per-line text of inactive tabs; the next activation re-lays them out.
    pub fn clear_snapshot(&mut self) {
        self.snapshot = None;
    }

    /// Release every per-tab asset that can be rebuilt from the document:
    /// the laid-out snapshot *and* the cached code-block highlights (token
    /// span vectors, which can be several times the source text). Measured
    /// block heights are kept so re-activating a tab stays cheap.
    pub fn release_inactive(&mut self) {
        self.snapshot = None;
        self.code_styles.clear();
    }

    /// Drop measured layout data (heights + snapshot) but keep the parsed
    /// document and its code-block highlight cache. Used when a `<details>`
    /// block is toggled: only heights change, token colors do not.
    pub fn clear_layout(&mut self) {
        self.heights.clear();
        self.snapshot = None;
        self.image_requests.clear();
        self.mermaid_requests.clear();
        self.math_requests.clear();
    }

    /// Lines from the most recent render pass (document coordinates).
    pub fn snapshot(&self) -> Option<&LayoutSnapshot> {
        self.snapshot.as_ref()
    }

    /// Caret position for a device-space point.
    ///
    /// Clicks on a code view's line-number gutter return `None`: the gutter is
    /// not selectable or searchable.
    pub fn position_at(&self, x: f32, y: f32) -> Option<TextPos> {
        let snapshot = self.snapshot.as_ref()?;
        if snapshot.gutter_right.is_some_and(|right| x < right) {
            return None;
        }
        let doc_x = x - snapshot.origin.0;
        let doc_y = y - snapshot.origin.1 + snapshot.scroll_y;
        selection::hit_test(&snapshot.lines, doc_x, doc_y)
    }

    /// Scroll-stable document coordinates of a device-space point.
    ///
    /// Returns `None` for the line-number gutter of a code tab. The document
    /// space is stable across scrolling, so selections stored in it can be
    /// resolved again after the visible line range changes.
    pub fn document_point(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let snapshot = self.snapshot.as_ref()?;
        if snapshot.gutter_right.is_some_and(|right| x < right) {
            return None;
        }
        Some((
            x - snapshot.origin.0,
            y - snapshot.origin.1 + snapshot.scroll_y + snapshot.doc_offset,
        ))
    }

    /// Like [`Renderer::document_point`] but for a scroll offset that has just
    /// been applied (before the next frame re-lays out the document).
    ///
    /// `scroll_y` is in whole-document coordinates, so the chunk offset cancels
    /// out: `(local scroll - offset) + offset`.
    pub fn document_point_at_scroll(&self, x: f32, y: f32, scroll_y: f32) -> Option<(f32, f32)> {
        let snapshot = self.snapshot.as_ref()?;
        if snapshot.gutter_right.is_some_and(|right| x < right) {
            return None;
        }
        Some((x - snapshot.origin.0, y - snapshot.origin.1 + scroll_y))
    }

    /// Like [`Renderer::document_point`] but clamps points in a code tab's
    /// gutter to the start of the code text (drag selections keep updating).
    pub fn document_point_clamped(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let snapshot = self.snapshot.as_ref()?;
        let x = snapshot.gutter_right.map_or(x, |right| x.max(right));
        Some((
            x - snapshot.origin.0,
            y - snapshot.origin.1 + snapshot.scroll_y + snapshot.doc_offset,
        ))
    }

    /// Clamped document point for a scroll offset just applied (whole-document
    /// coordinates).
    pub fn document_point_clamped_at_scroll(
        &self,
        x: f32,
        y: f32,
        scroll_y: f32,
    ) -> Option<(f32, f32)> {
        let snapshot = self.snapshot.as_ref()?;
        let x = snapshot.gutter_right.map_or(x, |right| x.max(right));
        Some((x - snapshot.origin.0, y - snapshot.origin.1 + scroll_y))
    }

    /// Caret position at document-space `(x, y)` in the current snapshot.
    pub fn position_at_document(&self, x: f32, y: f32) -> Option<TextPos> {
        let snapshot = self.snapshot.as_ref()?;
        selection::hit_test(&snapshot.lines, x, y - snapshot.doc_offset)
    }

    /// Resolve a document-space selection against the current snapshot.
    pub fn selection_at_document(
        &self,
        anchor: (f32, f32),
        focus: (f32, f32),
    ) -> Option<Selection> {
        let snapshot = self.snapshot.as_ref()?;
        selection::resolve_doc_selection(
            &snapshot.lines,
            (anchor.0, anchor.1 - snapshot.doc_offset),
            (focus.0, focus.1 - snapshot.doc_offset),
        )
    }

    /// Extract a document-space selection across the whole Markdown document.
    ///
    /// Lays out every line (bounded by [`MAX_FULL_COPY_HEIGHT`]) instead of only
    /// the virtualized viewport, so a multi-screen drag copies all of it.
    pub fn selection_text_full(
        &mut self,
        fonts: &mut Fonts,
        doc: &Document,
        width: f32,
        theme: &Theme,
        anchor: (f32, f32),
        focus: (f32, f32),
    ) -> Option<String> {
        let total = self.total_height(doc, width, theme);
        if !total.is_finite() || total > MAX_FULL_COPY_HEIGHT {
            return None;
        }
        let mut cache = HeightCache::new();
        let mut styles = CodeBlockStyles::default();
        let output = layout::layout_with_heights(
            fonts,
            doc,
            &mut cache,
            &mut styles,
            0.0..total.max(1.0),
            width,
            theme,
            self.media.as_ref(),
        );
        let selection = selection::resolve_doc_selection(&output.lines, anchor, focus)?;
        Some(selection::text_for(&output.lines, &selection))
    }

    /// Full-range copy for a code tab (line-number gutter excluded).
    #[allow(clippy::too_many_arguments)]
    pub fn selection_text_full_code(
        &mut self,
        fonts: &mut Fonts,
        source: &LineSource,
        width: f32,
        theme: &Theme,
        wrap: bool,
        anchor: (f32, f32),
        focus: (f32, f32),
    ) -> Option<String> {
        self.set_code_wrap(wrap);
        let total = self.code_total_height(source, width, theme, wrap);
        if !total.is_finite() || total > MAX_FULL_COPY_HEIGHT {
            return None;
        }
        let output = code::layout_code(
            fonts,
            source,
            None,
            self.code_view,
            &mut self.code_metrics,
            0.0..total.max(1.0),
            width,
            theme,
        );
        let selection = selection::resolve_doc_selection(&output.lines, anchor, focus)?;
        Some(selection::text_for(&output.lines, &selection))
    }

    /// Document-space caret point of a snapshot-local [`TextPos`].
    pub fn caret_point_at(&self, pos: TextPos) -> Option<(f32, f32)> {
        let snapshot = self.snapshot.as_ref()?;
        selection::caret_point(&snapshot.lines, pos).map(|(x, y)| (x, y + snapshot.doc_offset))
    }

    /// Word under a document-space point (double-click selection).
    pub fn word_at_document(&self, x: f32, y: f32) -> Option<(TextPos, TextPos)> {
        let snapshot = self.snapshot.as_ref()?;
        let pos = selection::hit_test(&snapshot.lines, x, y - snapshot.doc_offset)?;
        selection::word_at(&snapshot.lines, pos)
    }

    /// Whole visual line under a document-space point (triple-click selection).
    pub fn line_range_at_document(&self, x: f32, y: f32) -> Option<(TextPos, TextPos)> {
        let snapshot = self.snapshot.as_ref()?;
        let pos = selection::hit_test(&snapshot.lines, x, y - snapshot.doc_offset)?;
        selection::line_range(&snapshot.lines, pos.line)
    }

    /// Text covered by a selection in the most recent snapshot.
    pub fn selection_text(&self, selection: &Selection) -> String {
        match self.snapshot.as_ref() {
            Some(snapshot) => selection::text_for(&snapshot.lines, selection),
            None => String::new(),
        }
    }

    /// Link destination under a device-space point (for click navigation).
    ///
    /// Clicks on a code view's gutter or on non-link text return `None`.
    pub fn link_at(&self, x: f32, y: f32) -> Option<String> {
        let snapshot = self.snapshot.as_ref()?;
        if snapshot.gutter_right.is_some_and(|right| x < right) {
            return None;
        }
        let doc_x = x - snapshot.origin.0;
        let doc_y = y - snapshot.origin.1 + snapshot.scroll_y;
        selection::link_at(&snapshot.lines, doc_x, doc_y).map(str::to_owned)
    }

    /// Selection covering the currently laid-out lines.
    pub fn select_all(&self) -> Option<Selection> {
        self.snapshot
            .as_ref()
            .and_then(|snapshot| selection::select_all(&snapshot.lines))
    }

    /// Top edge (document Y) of the top-level block at `index`.
    ///
    /// Uses measured heights where available and estimates otherwise, which is
    /// accurate enough for scrolling the viewport to a search result.
    pub fn block_top(
        &mut self,
        doc: &Document,
        index: usize,
        width: f32,
        theme: &Theme,
    ) -> Option<f32> {
        if index >= doc.blocks.len() {
            return None;
        }
        self.heights.prepare(doc, width, theme, self.media.as_ref());
        let mut y = 0.0;
        for block in &doc.blocks[..index] {
            y += self.heights.height(block.id);
        }
        Some(y)
    }

    /// Top-level block top offsets (`offsets[i]` is the Y of `doc.blocks[i]`).
    ///
    /// Computes the whole cumulative sum once, so callers that need many block
    /// positions (e.g. highlighting the current heading in the outline) do not
    /// pay O(n) per query like repeated [`Renderer::block_top`] calls.
    pub fn block_offsets(&mut self, doc: &Document, width: f32, theme: &Theme) -> Vec<f32> {
        self.heights.prepare(doc, width, theme, self.media.as_ref());
        let mut offsets = Vec::with_capacity(doc.blocks.len());
        let mut y = 0.0;
        for block in &doc.blocks {
            offsets.push(y);
            y += self.heights.height(block.id);
        }
        offsets
    }

    /// Index into `doc.outline()` of the heading at or above `target`.
    ///
    /// Scans block heights once without allocating an offset table; the
    /// floating chapter badge calls this every frame, so the old
    /// `block_offsets` vector was pure overhead.
    pub fn outline_index_at(
        &mut self,
        doc: &Document,
        width: f32,
        theme: &Theme,
        target: f32,
    ) -> Option<usize> {
        self.outline_span_at(doc, width, theme, target)
            .map(|(index, _, _)| index)
    }

    /// Index, document top and height of the heading at or above `target`.
    ///
    /// One block scan returns the outline row *and* the geometry the floating
    /// chapter pill needs, so showing the pill does not add a second full-block
    /// pass per frame.
    pub fn outline_span_at(
        &mut self,
        doc: &Document,
        width: f32,
        theme: &Theme,
        target: f32,
    ) -> Option<(usize, f32, f32)> {
        self.heights.prepare(doc, width, theme, self.media.as_ref());
        let outline = doc.outline();
        if outline.is_empty() {
            return None;
        }
        let mut outline_index = 0usize;
        let mut y = 0.0f32;
        let mut active = None;
        for (block_index, block) in doc.blocks.iter().enumerate() {
            // `OutlineItem::block` is a top-level index into `doc.blocks`,
            // while `block.id` is a dense id that also counts nested blocks.
            while outline_index < outline.len() && outline[outline_index].block == block_index {
                if y <= target {
                    active = Some((outline_index, y, self.heights.height(block.id)));
                }
                outline_index += 1;
            }
            if outline_index >= outline.len() || y > target {
                break;
            }
            y += self.heights.height(block.id);
        }
        active
    }

    /// Best-known document height (measured blocks where available, estimates
    /// otherwise) for the given viewport width.
    pub fn total_height(&mut self, doc: &Document, width: f32, theme: &Theme) -> f32 {
        self.heights
            .total_height(doc, width, theme, self.media.as_ref())
    }

    /// Lay out and draw the visible slice of `frame.doc` into `frame.canvas`.
    ///
    /// Fills the whole canvas with the background first, so callers that need
    /// window chrome (the tab bar) should draw it *after* this call.
    ///
    /// Returns the best-known total document height.
    pub fn render(&mut self, fonts: &mut Fonts, frame: Frame<'_>) -> f32 {
        self.render_in(fonts, frame, (0.0, 0.0), None)
    }

    /// Like [`Renderer::render`], but places the content at `origin` (device
    /// logical pixels) and optionally clips it to `clip`.
    ///
    /// Used to draw the document body below a tab bar while keeping the
    /// virtual-scroll coordinates relative to the document.
    pub fn render_in(
        &mut self,
        fonts: &mut Fonts,
        frame: Frame<'_>,
        origin: (f32, f32),
        clip: Option<Rect>,
    ) -> f32 {
        self.render_in_marked(fonts, frame, origin, clip, &Highlights::default())
    }

    /// Like [`Renderer::render_in`], with selection/search highlights.
    pub fn render_in_marked(
        &mut self,
        fonts: &mut Fonts,
        frame: Frame<'_>,
        origin: (f32, f32),
        clip: Option<Rect>,
        highlights: &Highlights<'_>,
    ) -> f32 {
        self.render_in_marked_offset(fonts, frame, origin, clip, highlights, 0.0)
    }

    /// Like [`Renderer::render_in_marked`], for the visible slice of a chunked
    /// Markdown document.
    ///
    /// `frame.scroll_y` is the offset inside the displayed chunk while
    /// `doc_offset` is the chunk's start in whole-document coordinates. Drawing
    /// uses the local range; hit testing and selection mapping add `doc_offset`
    /// so the app can keep storing document-space selections.
    pub fn render_in_marked_offset(
        &mut self,
        fonts: &mut Fonts,
        frame: Frame<'_>,
        origin: (f32, f32),
        clip: Option<Rect>,
        highlights: &Highlights<'_>,
        doc_offset: f32,
    ) -> f32 {
        let Frame {
            doc,
            scroll_y,
            width,
            height,
            canvas,
            theme,
        } = frame;
        canvas.fill(theme.background);
        let y_range = scroll_y..(scroll_y + height);
        let output = layout::layout_with_heights(
            fonts,
            doc,
            &mut self.heights,
            &mut self.code_styles,
            y_range,
            width,
            theme,
            self.media.as_ref(),
        );
        self.image_requests = output.image_requests;
        self.mermaid_requests = output.mermaid_requests;
        self.math_requests = output.math_requests;
        let mut view = Viewport::new(width, height, scroll_y).with_origin(origin.0, origin.1);
        if let Some(rect) = clip {
            view = view.with_clip(rect);
        }
        let resolved = resolve_highlights(highlights, &output.lines, doc_offset);
        draw(fonts, &output.lines, canvas, theme, &view, &resolved);
        self.snapshot = Some(LayoutSnapshot {
            lines: output.lines,
            origin,
            scroll_y,
            gutter_right: None,
            doc_offset,
        });
        self.heights
            .total_height(doc, width, theme, self.media.as_ref())
            .max(output.total)
    }

    /// Best-known heights of the top-level blocks in `doc`.
    ///
    /// After a render pass the visible blocks carry measured heights; the
    /// chunk view uses this to replace its scroll-height estimates.
    pub fn top_block_heights(&self, doc: &Document) -> Vec<f32> {
        doc.blocks
            .iter()
            .map(|block| self.heights.height(block.id))
            .collect()
    }

    /// Lay out and draw a code file.
    ///
    /// The whole canvas is cleared to the theme background first (like
    /// [`Renderer::render`]); the caller draws window chrome afterwards.
    pub fn render_code(
        &mut self,
        fonts: &mut Fonts,
        frame: CodeFrame<'_>,
        origin: (f32, f32),
        clip: Option<Rect>,
        highlights: &Highlights<'_>,
    ) -> CodeRenderResult {
        let CodeFrame {
            source,
            job,
            wrap,
            h_scroll,
            scroll_y,
            width,
            height,
            canvas,
            theme,
        } = frame;
        canvas.fill(theme.background);

        self.set_code_wrap(wrap);
        let output = code::layout_code(
            fonts,
            source,
            job,
            self.code_view,
            &mut self.code_metrics,
            scroll_y..(scroll_y + height),
            width,
            theme,
        );
        self.code_max_h_scroll = output.max_h_scroll;
        let h_scroll = h_scroll.clamp(0.0, output.max_h_scroll);
        self.code_view.h_scroll = h_scroll;

        let content_clip = clip.unwrap_or(Rect::new(0.0, 0.0, width, height));
        let line_height = theme.line_height_for(theme.base_font_size);
        code::draw_code_gutter(
            fonts,
            canvas,
            &output.gutter,
            theme,
            theme.base_font_size,
            output.gutter_width,
            origin,
            scroll_y,
            content_clip,
            line_height,
        );

        let text_clip = code::clip_for_gutter(content_clip, output.gutter_width);
        let view = code::code_viewport(
            width,
            height,
            scroll_y,
            origin,
            output.gutter_width,
            h_scroll,
            text_clip,
        );
        let resolved = resolve_highlights(highlights, &output.lines, 0.0);
        draw(fonts, &output.lines, canvas, theme, &view, &resolved);

        self.snapshot = Some(LayoutSnapshot {
            lines: output.lines,
            origin: (
                code::text_origin_x(origin.0, output.gutter_width) - h_scroll,
                origin.1,
            ),
            scroll_y,
            gutter_right: Some(origin.0 + output.gutter_width),
            doc_offset: 0.0,
        });

        CodeRenderResult {
            total_height: output.total,
            gutter_width: output.gutter_width,
            line_count: source.line_count(),
            max_h_scroll: output.max_h_scroll,
        }
    }

    /// Wrap width changes only; keeps the horizontal offset for wrap-off views.
    pub fn set_code_wrap(&mut self, wrap: bool) {
        if self.code_view.wrap == wrap {
            return;
        }
        self.code_view.wrap = wrap;
        self.code_view.h_scroll = 0.0;
        self.code_metrics.clear();
    }

    /// Current horizontal scroll offset of the code view.
    pub fn code_h_scroll(&self) -> f32 {
        self.code_view.h_scroll
    }

    /// Largest horizontal scroll offset from the last code layout.
    pub fn code_max_h_scroll(&self) -> f32 {
        self.code_max_h_scroll
    }

    /// Scroll the code view horizontally (only effective while wrapping is
    /// off). The offset is clamped to the last measured line width.
    pub fn scroll_code_horizontal(&mut self, dx: f32) {
        if self.code_view.wrap || !dx.is_finite() {
            return;
        }
        self.code_view.h_scroll = (self.code_view.h_scroll + dx).clamp(0.0, self.code_max_h_scroll);
    }

    /// Total height of a code source at `width` (measured rows where known,
    /// estimated otherwise). Used for scroll clamping before the next frame.
    pub fn code_total_height(
        &mut self,
        source: &LineSource,
        width: f32,
        theme: &Theme,
        wrap: bool,
    ) -> f32 {
        let gutter = code::gutter_width(source.line_count(), theme.base_font_size);
        let text_width = code::text_width(width, gutter);
        self.code_metrics.prepare(source, text_width, theme, wrap);
        self.code_metrics.total()
    }

    /// Document Y of a logical code line, for scrolling search hits into view.
    pub fn code_line_top(&self, line: usize) -> Option<f32> {
        self.code_metrics
            .is_prepared()
            .then(|| self.code_metrics.top_of(line))
    }

    /// Drop only the code block highlighting cache (theme change).
    pub fn clear_code_block_styles(&mut self) {
        self.code_styles.clear();
    }
}

/// Fill an axis-aligned rectangle in device logical pixels (UI chrome).
pub fn fill_area(canvas: &mut CanvasMut<'_>, x: f32, y: f32, w: f32, h: f32, color: Color) {
    let bounds = Rect::new(0.0, 0.0, canvas.width() as f32, canvas.height() as f32);
    let clip = draw::Clip::from_rect(bounds, canvas);
    draw::fill_rect(canvas, x, y, w, h, color, &clip);
}

/// Draw a subtle centered hint in the empty document body.
///
/// Used when a folder without a README leaves no tab open (and the recent view
/// is not showing). Returns the drawn text rectangle, or `None` when the area
/// or text is empty.
pub fn draw_body_hint(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    area: Rect,
    text: &str,
    theme: &Theme,
) -> Option<Rect> {
    let text = text.trim();
    if text.is_empty() || area.width <= 0.0 || area.height <= 0.0 {
        return None;
    }
    let font_size = (theme.base_font_size * 0.95).max(11.0);
    let width = crate::ui::estimate_text_width(text, font_size);
    let x = (area.x + (area.width - width) * 0.5).max(area.x);
    let height = font_size * 1.3;
    let y = (area.y + (area.height - height) * 0.5).max(area.y);
    let clip = Rect::new(x, y, width.min(area.width), height.min(area.height));
    crate::ui::draw_text(
        fonts,
        canvas,
        crate::ui::UiText {
            text,
            x,
            y,
            font_size,
            color: theme.sidebar_text,
            clip,
        },
    );
    Some(clip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;
    use std::sync::Arc;

    fn fonts() -> Option<Fonts> {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        (!fonts.db().is_empty()).then_some(fonts)
    }

    fn non_background_pixels(canvas: &Canvas, theme: &Theme) -> usize {
        let bg = theme.background.to_xrgb();
        canvas.pixels().iter().filter(|&&px| px != bg).count()
    }

    fn pixel_at(canvas: &Canvas, x: u32, y: u32) -> [u8; 3] {
        canvas.pixel(x, y).expect("pixel")
    }

    fn row(canvas: &Canvas, y: u32) -> Vec<u32> {
        let width = canvas.width() as usize;
        let start = y as usize * width;
        canvas.pixels()[start..start + width].to_vec()
    }

    #[test]
    fn renders_something_offscreen() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let doc = Document::parse("```\ncode line\n```\n\n---\n\n# Heading\n");
        let theme = Theme::light();
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(200, 200);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 200.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert!(
            non_background_pixels(&canvas, &theme) > 0,
            "expected non-background pixels to be drawn"
        );
    }

    #[test]
    fn selection_highlights_subtract_the_chunk_offset() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("first paragraph line\n\nsecond paragraph line\n");
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(300, 200);
        let offset = 500.0f32;
        renderer.render_in_marked_offset(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 300.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, 0.0),
            None,
            &Highlights::default(),
            offset,
        );
        let snapshot = renderer.snapshot().expect("snapshot");
        assert!((snapshot.doc_offset - offset).abs() < f32::EPSILON);
        let line = snapshot.lines.first().expect("laid out line");
        // Whole-document coordinates: local Y plus the chunk offset. Before the
        // fix `resolve_highlights` compared this directly against chunk-local
        // line Y, so the selection silently disappeared.
        let point = (line.x + 1.0, line.y + line.height * 0.5 + offset);
        let highlights = Highlights {
            selection: None,
            query: None,
            current: None,
            selection_doc: Some((point, point)),
        };
        let resolved = resolve_highlights(&highlights, &snapshot.lines, snapshot.doc_offset);
        assert!(
            resolved.selection.is_some(),
            "document-space selection must resolve after subtracting doc_offset"
        );
    }

    #[test]
    fn scroll_y_shifts_content_up() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(
            "# Title\n\nfirst\n\nsecond\n\nthird\n\nfourth\n\nfifth\n\nsixth\n\nseventh\n\n\
             eighth\n\nninth\n\ntenth\n",
        );
        let size = 240u32;
        let line_height = theme.line_height_for(theme.base_font_size);
        let shift = (line_height * 2.0).round() as u32;
        assert!(shift > 0 && shift < size);

        let mut renderer = Renderer::new();
        let mut top = Canvas::new(size, size);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: size as f32,
                height: size as f32,
                canvas: &mut top.as_mut(),
                theme: &theme,
            },
        );

        let mut scrolled = Canvas::new(size, size);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: shift as f32,
                width: size as f32,
                height: size as f32,
                canvas: &mut scrolled.as_mut(),
                theme: &theme,
            },
        );

        // Content must still be visible after scrolling.
        assert!(
            non_background_pixels(&scrolled, &theme) > 0,
            "scrolled frame was blank"
        );

        // Rows must have moved up by exactly `shift` pixels.
        let mut equal = 0;
        let mut compared = 0;
        for y in 0..(size - shift) {
            compared += 1;
            if row(&scrolled, y) == row(&top, y + shift) {
                equal += 1;
            }
        }
        assert!(
            equal + 2 >= compared,
            "scroll offset not applied to drawing ({equal}/{compared} rows matched)"
        );
        assert_ne!(
            top.pixels(),
            scrolled.pixels(),
            "scrolled frame is identical"
        );
    }

    #[test]
    fn renders_rich_block_mix() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(
            "- **bold**\n- [link](https://example.com)\n\n1. *em*\n\n\
             > [!WARNING]\n> careful\n\n| a | b |\n| - | - |\n| 1 | 2 |\n",
        );
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(320, 320);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 320.0,
                height: 320.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert!(non_background_pixels(&canvas, &theme) > 0);
    }

    #[test]
    fn layout_produces_lines_for_visible_range() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("# A\n\nparagraph text\n\n## B\n\nmore\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..40.0, 300.0, &theme);
        assert!(!lines.is_empty());
    }

    #[test]
    fn width_change_rebuilds_cache_and_redraws() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(&"word ".repeat(400));
        let mut renderer = Renderer::new();

        let mut narrow = Canvas::new(200, 200);
        let narrow_total = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 200.0,
                height: 200.0,
                canvas: &mut narrow.as_mut(),
                theme: &theme,
            },
        );
        let mut wide = Canvas::new(600, 200);
        let wide_total = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 200.0,
                canvas: &mut wide.as_mut(),
                theme: &theme,
            },
        );
        assert!(
            wide_total < narrow_total,
            "expected fewer lines at a wider viewport: {wide_total} vs {narrow_total}"
        );
        assert!(non_background_pixels(&wide, &theme) > 0);
    }

    #[test]
    fn render_in_offsets_and_clips_content() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("# Title\n\nbody text\n");
        let mut renderer = Renderer::new();
        let (w, h) = (240u32, 200u32);
        let bar = 40.0;
        let mut canvas = Canvas::new(w, h);
        renderer.render_in(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: w as f32,
                height: h as f32 - bar,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, bar),
            Some(Rect::new(0.0, bar, w as f32, h as f32 - bar)),
        );

        // The tab-bar strip must stay untouched (background).
        let bg = theme.background.to_xrgb();
        for y in 0..(bar as u32) {
            let start = (y * w) as usize;
            let strip = &canvas.pixels()[start..start + w as usize];
            assert!(
                strip.iter().all(|&px| px == bg),
                "row {y} inside the clip-excluded strip was painted"
            );
        }
        // Text must be drawn below the offset.
        assert!(non_background_pixels(&canvas, &theme) > 0);
    }

    #[test]
    fn outline_index_at_finds_the_heading_above_the_viewport() {
        let theme = Theme::light();
        let doc = Document::parse("# A\n\nfirst\n\n## B\n\nsecond\n");
        let mut renderer = Renderer::new();
        assert_eq!(renderer.outline_index_at(&doc, 300.0, &theme, -1.0), None);
        assert_eq!(renderer.outline_index_at(&doc, 300.0, &theme, 0.0), Some(0));
        let total = renderer.total_height(&doc, 300.0, &theme);
        assert_eq!(
            renderer.outline_index_at(&doc, 300.0, &theme, total - 1.0),
            Some(1)
        );
    }

    #[test]
    fn outline_span_at_returns_the_same_index_and_heading_geometry() {
        let theme = Theme::light();
        let doc = Document::parse("# A\n\nfirst\n\n## B\n\nsecond\n");
        let mut renderer = Renderer::new();
        let outline = doc.outline();
        let heading = outline[0].block;
        let top = renderer
            .block_top(&doc, heading, 300.0, &theme)
            .expect("heading top");
        let (index, span_top, span_height) = renderer
            .outline_span_at(&doc, 300.0, &theme, 0.0)
            .expect("heading span");
        assert_eq!(index, 0);
        assert!((span_top - top).abs() < 0.01);
        assert!(span_height > 0.0);
        // The geometry-free wrapper reports the same outline index.
        assert_eq!(
            renderer.outline_index_at(&doc, 300.0, &theme, 0.0),
            Some(index)
        );
        assert!(renderer
            .outline_span_at(&doc, 300.0, &theme, -1.0)
            .is_none());
    }

    #[test]
    fn outline_index_at_handles_nested_blocks_before_headings() {
        let theme = Theme::light();
        let doc = Document::parse("- item\n\n> quote\n\n# A\n\nfirst\n\n## B\n\nsecond\n");
        let mut renderer = Renderer::new();
        // The first heading follows the list/quote, so Y=0 is before it.
        assert_eq!(renderer.outline_index_at(&doc, 300.0, &theme, 0.0), None);
        let total = renderer.total_height(&doc, 300.0, &theme);
        assert_eq!(
            renderer.outline_index_at(&doc, 300.0, &theme, total - 1.0),
            Some(1)
        );
    }

    #[test]
    fn total_height_matches_scroll_extent() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("# A\n\nparagraph\n\n- a\n- b\n\n> quote\n");
        let mut renderer = Renderer::new();
        let height = renderer.total_height(&doc, 300.0, &theme);
        assert!(height > 0.0);
        let mut canvas = Canvas::new(300, 100);
        let rendered = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 300.0,
                height: 100.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert!((height - rendered).abs() < 0.01);
    }

    #[test]
    fn table_header_text_is_visible_in_every_column() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(
            "| 項目 | 数量 | 単価 | メモ |\n| - | - | - | - |\n| a | b | c | d |\n",
        );
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(640, 200);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 640.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let snapshot = renderer.snapshot().expect("snapshot");
        let header = snapshot
            .lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.text == "項目"))
            .expect("header line");
        let mut boundaries: Vec<f32> = header
            .decorations
            .iter()
            .filter(|decoration| decoration.w <= 1.5 && decoration.h > 3.0)
            .map(|decoration| decoration.x)
            .collect();
        boundaries.sort_by(|a, b| a.partial_cmp(b).unwrap());
        boundaries.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        assert!(boundaries.len() >= 5, "missing grid: {boundaries:?}");
        let y0 = header.y.round() as u32 + 2;
        let y1 = ((header.y + header.height).round() as u32).saturating_sub(2);
        for pair in boundaries.windows(2) {
            let x0 = (pair[0] as u32).saturating_add(3);
            let x1 = (pair[1] as u32).saturating_sub(3);
            let mut dark = 0;
            for y in y0..y1 {
                for x in x0..x1 {
                    if let Some(pixel) = canvas.pixel(x, y) {
                        if pixel[0] < 96 && pixel[1] < 96 && pixel[2] < 96 {
                            dark += 1;
                        }
                    }
                }
            }
            assert!(
                dark > 0,
                "header column {x0}..{x1} has no visible text (background painted over it?)"
            );
        }
    }

    #[test]
    fn renderer_link_at_maps_device_points_through_origin() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("intro\n\n[the link](https://example.com/page)\n");
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(420, 180);
        let origin = (30.0, 50.0);
        renderer.render_in(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 420.0,
                height: 180.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            origin,
            Some(Rect::new(30.0, 50.0, 390.0, 130.0)),
        );
        let snapshot = renderer.snapshot().expect("snapshot");
        let line = snapshot
            .lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.link.is_some()))
            .expect("link line");
        let fragment = line
            .fragments
            .iter()
            .find(|f| f.link.is_some())
            .expect("link fragment");
        let glyph = fragment.glyphs.first().expect("glyph");
        let x = origin.0 + glyph.x as f32 + 1.0;
        let y = origin.1 + line.y + line.height * 0.5;
        assert_eq!(
            renderer.link_at(x, y).as_deref(),
            Some("https://example.com/page")
        );
        // Device points outside the link (or the content) return nothing.
        assert!(renderer.link_at(origin.0 + 2.0, origin.1 + 2.0).is_none());
    }

    #[test]
    fn document_coordinates_keep_selection_stable_across_scroll() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("alpha beta gamma\n\nsecond paragraph\n\nthird\n");
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(600, 300);
        let mut render = |renderer: &mut Renderer, scroll: f32, canvas: &mut Canvas| {
            renderer.render(
                &mut fonts,
                Frame {
                    doc: &doc,
                    scroll_y: scroll,
                    width: 600.0,
                    height: 300.0,
                    canvas: &mut canvas.as_mut(),
                    theme: &theme,
                },
            );
        };
        render(&mut renderer, 0.0, &mut canvas);
        let snapshot = renderer.snapshot().expect("snapshot");
        let line_index = snapshot
            .lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.text.contains("beta")))
            .expect("text line");
        let fragment = &snapshot.lines[line_index].fragments[0];
        let beta = fragment.text.find("beta").expect("beta");
        let start = TextPos {
            line: line_index,
            frag: 0,
            byte: beta,
        };
        let end = TextPos {
            line: line_index,
            frag: 0,
            byte: beta + 4,
        };
        let start_point = crate::selection::caret_point(&snapshot.lines, start).expect("caret");
        let end_point = crate::selection::caret_point(&snapshot.lines, end).expect("caret end");
        assert_eq!(renderer.selection_text(&Selection::new(start, end)), "beta");

        // Word / line helpers used by double- and triple-click.
        let (word_start, word_end) = renderer
            .word_at_document(start_point.0, start_point.1)
            .expect("word");
        assert_eq!(
            renderer.selection_text(&Selection::new(word_start, word_end)),
            "beta"
        );
        let (line_start, line_end) = renderer
            .line_range_at_document(start_point.0, start_point.1)
            .expect("line");
        assert_eq!(
            renderer.selection_text(&Selection::new(line_start, line_end)),
            "alpha beta gamma"
        );

        // Scrolling changes the snapshot line indices. The document-space
        // points must still resolve to the same text.
        render(&mut renderer, 20.0, &mut canvas);
        let start_again = renderer
            .position_at_document(start_point.0, start_point.1)
            .expect("start after scroll");
        let end_again = renderer
            .position_at_document(end_point.0, end_point.1)
            .expect("end after scroll");
        assert_eq!(
            renderer.selection_text(&Selection::new(start_again, end_again)),
            "beta",
            "selection must survive scrolling"
        );
    }

    #[test]
    fn full_copy_includes_off_screen_lines() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let mut md = String::new();
        for index in 0..200 {
            md.push_str(&format!("line {index}\n\n"));
        }
        let doc = Document::parse(&md);
        let mut renderer = Renderer::new();
        let width = 600.0;
        let total = renderer.total_height(&doc, width, &theme);
        assert!(total > 300.0, "fixture must exceed one screen");
        let text = renderer
            .selection_text_full(
                &mut fonts,
                &doc,
                width,
                &theme,
                (0.0, 0.0),
                (width, total - 1.0),
            )
            .expect("full layout copy");
        assert!(text.contains("line 0"), "missing first line");
        assert!(text.contains("line 199"), "missing off-screen last line");
    }

    #[test]
    fn decoded_images_are_blitted_into_the_frame() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let dir = std::env::temp_dir().join(format!(
            "qmdv-draw-image-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("red.png");
        let mut buffer = image::RgbaImage::new(8, 4);
        for pixel in buffer.pixels_mut() {
            *pixel = image::Rgba([255, 0, 0, 255]);
        }
        image::DynamicImage::ImageRgba8(buffer)
            .save(&path)
            .expect("write png");

        let shared = SharedImages::default();
        let doc = Document::parse("![red](red.png)\n");
        let mut renderer = Renderer::new();
        renderer.set_media(Some(MediaContext::new(dir.clone(), shared.clone())));
        let mut canvas = Canvas::new(300, 200);
        let mut render = |renderer: &mut Renderer, canvas: &mut Canvas| {
            renderer.render(
                &mut fonts,
                Frame {
                    doc: &doc,
                    scroll_y: 0.0,
                    width: 300.0,
                    height: 200.0,
                    canvas: &mut canvas.as_mut(),
                    theme: &theme,
                },
            );
        };
        render(&mut renderer, &mut canvas);
        let requests = renderer.take_image_requests();
        assert_eq!(requests.len(), 1);
        let image = decode_image(&requests[0]).expect("decode");
        shared.finish(requests[0].key.clone(), Ok(image));
        render(&mut renderer, &mut canvas);

        let placement = renderer
            .snapshot()
            .expect("snapshot")
            .lines
            .iter()
            .find_map(|line| line.image.clone())
            .expect("image line");
        assert_eq!(placement.state, ImageState::Ready);
        // The fixture is 8×4; sample a pixel inside the placement.
        let x = (placement.x + placement.w * 0.5).round() as u32;
        let y = placement.y.round() as u32 + 2;
        let pixel = canvas.pixel(x, y).expect("image pixel");
        assert!(
            pixel[0] > 200 && pixel[1] < 40 && pixel[2] < 40,
            "image pixels not drawn: {pixel:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn current_match_highlights_only_the_matching_code_row() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        // Two identical rows: the old text-only matching painted both.
        let doc = Document::parse("```\nsame text\nsame text\n```\n");
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(300, 200);
        let clip = Rect::new(0.0, 0.0, 300.0, 200.0);
        renderer.render_in_marked(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 300.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, 0.0),
            Some(clip),
            &Highlights::default(),
        );
        let snapshot = renderer.snapshot().cloned().expect("snapshot");
        let mut rows: Vec<(usize, usize)> = snapshot
            .lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| line.source_row.map(|row| (index, row)))
            .collect();
        rows.sort_by_key(|(_, row)| *row);
        assert_eq!(rows.len(), 2, "expected two code rows");
        let block = snapshot.lines[rows[1].0].block;
        let current = CurrentMatch {
            block,
            line_index: Some(rows[1].1),
            line: "same text",
            range: 0..4,
        };
        let highlights = Highlights {
            selection: None,
            query: None,
            current: Some(current),
            selection_doc: None,
        };
        renderer.render_in_marked(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 300.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, 0.0),
            Some(clip),
            &highlights,
        );

        let snapshot = renderer.snapshot().expect("snapshot");
        let sample = |row: usize| {
            let line = snapshot
                .lines
                .iter()
                .find(|line| line.source_row == Some(row))
                .expect("row");
            let glyph = line.fragments[0].glyphs.first().expect("glyph");
            let x = (glyph.x as f32 + 1.0) as u32;
            let y = (line.y + line.height - 2.0) as u32;
            pixel_at(&canvas, x, y)
        };
        let first = sample(0);
        let second = sample(1);
        assert_ne!(
            first, second,
            "current highlight leaked onto the other identical row"
        );
        // The non-current row keeps the plain code background.
        let code_bg = theme.code_bg.premultiplied();
        assert_eq!(first, [code_bg[0], code_bg[1], code_bg[2]]);
    }

    fn math_render(
        renderer: &mut Renderer,
        fonts: &mut Fonts,
        doc: &Document,
        theme: &Theme,
        shared: &SharedImages,
        dir: std::path::PathBuf,
        canvas: &mut Canvas,
    ) -> f32 {
        renderer.set_media(Some(MediaContext::new(dir, shared.clone())));
        renderer.render(
            fonts,
            Frame {
                doc,
                scroll_y: 0.0,
                width: canvas.width() as f32,
                height: canvas.height() as f32,
                canvas: &mut canvas.as_mut(),
                theme,
            },
        )
    }

    #[test]
    fn display_math_is_rendered_and_cached() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(
            "before\n\n$$\n\\frac{1}{2} + \\sqrt{x^2 + y^2} + \\sum_{i=0}^{n} i^2\n$$\n\nafter\n",
        );
        let shared = SharedImages::default();
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(720, 420);
        let dir = std::env::temp_dir();
        let height = math_render(
            &mut renderer,
            &mut fonts,
            &doc,
            &theme,
            &shared,
            dir,
            &mut canvas,
        );
        assert!(height > 0.0);
        let snapshot = renderer.snapshot().expect("snapshot");
        let placement = snapshot
            .lines
            .iter()
            .find_map(|line| line.maths.first().cloned())
            .expect("display math placement");
        assert!(placement.display);
        let image = placement.image.expect("raster");
        assert!(image.width() > 0 && image.height() > 0);
        assert!(image.pixels().chunks_exact(4).any(|px| px[3] > 0));
        assert!(shared.cached_media_count() >= 1, "formula not cached");
        assert!(non_background_pixels(&canvas, &theme) > 0);

        // A second frame reuses the same raster (same 10 MB LRU entry).
        let before = shared.cached_media_count();
        let mut again = Canvas::new(720, 420);
        let height_again = math_render(
            &mut renderer,
            &mut fonts,
            &doc,
            &theme,
            &shared,
            std::env::temp_dir(),
            &mut again,
        );
        assert!((height - height_again).abs() < 0.01, "math height wobbled");
        assert_eq!(shared.cached_media_count(), before, "cache entry was lost");
    }

    #[test]
    fn inline_math_shares_the_text_line_and_baseline() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("energy $e^{i\\pi}+1=0$\n");
        let shared = SharedImages::default();
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(640, 240);
        math_render(
            &mut renderer,
            &mut fonts,
            &doc,
            &theme,
            &shared,
            std::env::temp_dir(),
            &mut canvas,
        );
        let snapshot = renderer.snapshot().expect("snapshot");
        let line = snapshot
            .lines
            .iter()
            .find(|line| !line.maths.is_empty())
            .expect("inline math line");
        assert!(
            !line.fragments.is_empty(),
            "inline math was not placed on the text line"
        );
        let placement = line.maths.first().expect("math");
        assert!(!placement.display);
        assert!(placement.y >= 0.0, "inline raster has a negative offset");
        assert!(placement.h > 0.0);
        assert!(non_background_pixels(&canvas, &theme) > 0);
    }

    #[test]
    fn invalid_math_falls_back_to_visible_tex() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("$$\n\\frac{1}{\\left(}\n$$\n");
        let shared = SharedImages::default();
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(520, 240);
        math_render(
            &mut renderer,
            &mut fonts,
            &doc,
            &theme,
            &shared,
            std::env::temp_dir(),
            &mut canvas,
        );
        let snapshot = renderer.snapshot().expect("snapshot");
        // Either the parser accepted the input (and rendered) or the fallback
        // text is shown; in both cases the raw TeX stays visible and nothing
        // panicked.
        let visible: String = snapshot
            .lines
            .iter()
            .flat_map(|line| line.fragments.iter())
            .map(|fragment| fragment.text.as_str())
            .collect();
        assert!(
            visible.contains("frac") || snapshot.lines.iter().any(|line| !line.maths.is_empty()),
            "formula content disappeared: {visible:?}"
        );
        assert!(non_background_pixels(&canvas, &theme) > 0);
    }

    #[test]
    fn sample5_fixture_renders_its_formulas() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(include_str!("../../../fixtures/sample5.md"));
        let shared = SharedImages::default();
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(800, 3000);
        math_render(
            &mut renderer,
            &mut fonts,
            &doc,
            &theme,
            &shared,
            std::env::temp_dir(),
            &mut canvas,
        );
        let placements: Vec<_> = renderer
            .snapshot()
            .expect("snapshot")
            .lines
            .iter()
            .flat_map(|line| line.maths.iter().cloned())
            .collect();
        assert!(
            placements.len() >= 10,
            "expected many formulas in sample5, got {}",
            placements.len()
        );
        assert!(placements.iter().any(|placement| placement.display));
        assert!(placements.iter().any(|placement| !placement.display));
        assert!(placements.iter().all(|placement| placement.image.is_some()));
        assert!(
            shared.cache_used_bytes() > 0,
            "formula rasters missing from the shared cache"
        );
        assert!(shared.cache_used_bytes() <= DEFAULT_IMAGE_CACHE_BYTES);
    }

    #[test]
    fn snapshot_maps_points_to_selection_text() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("hello world\n");
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(300, 120);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 300.0,
                height: 120.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let snapshot = renderer.snapshot().expect("snapshot");
        let line_index = snapshot
            .lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.text.contains("hello")))
            .expect("text line");
        let line = &snapshot.lines[line_index];
        let fragment = &line.fragments[0];
        let word = fragment.text.find("world").expect("world");
        let glyph = fragment
            .glyphs
            .iter()
            .find(|glyph| glyph.byte == word)
            .expect("glyph at word start");
        let pos = renderer
            .position_at(glyph.x as f32 + 1.0, line.y + 2.0)
            .expect("hit position");
        assert_eq!(pos.line, line_index);
        assert_eq!(pos.byte, word);
        let selection = Selection::new(
            pos,
            TextPos {
                line: line_index,
                frag: 0,
                byte: fragment.text.len(),
            },
        );
        assert_eq!(renderer.selection_text(&selection), "world");
    }

    #[test]
    fn chunk_offset_maps_snapshot_points_to_whole_document_space() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("# chunk head\n\nbody text\n");
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(400, 200);
        renderer.render_in_marked_offset(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 400.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, 100.0),
            None,
            &Highlights::default(),
            5_000.0,
        );
        // A point at the top of the body maps to 5,000 (not 0) in document
        // space, while the drawn lines still start at the origin.
        let point = renderer
            .document_point(10.0, 100.0)
            .expect("document point");
        assert!((point.1 - 5_000.0).abs() < 0.01, "got {}", point.1);
        // Resolving the same document-space point finds the first line again.
        let pos = renderer
            .position_at_document(point.0, point.1 + 2.0)
            .expect("hit position");
        assert_eq!(pos.line, 0);
    }

    #[test]
    fn sample6_lays_out_mermaid_blocks_and_falls_back_for_bad_sources() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(include_str!("../../../fixtures/sample6.md"));
        let lines = layout::layout_lines(&mut fonts, &doc, 0.0..400_000.0, 900.0, &theme);
        let diagrams = lines
            .iter()
            .filter(|line| {
                line.image
                    .as_ref()
                    .is_some_and(|image| image.image.is_some() && image.alt.is_empty())
            })
            .count();
        assert!(
            diagrams >= 7,
            "expected the seven valid diagrams, got {diagrams}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.fragments.iter().any(|f| f.text.contains("Mermaid:"))),
            "invalid mermaid block should show an error message"
        );
        assert!(
            lines.iter().any(|line| line
                .fragments
                .iter()
                .any(|f| f.text.contains("thisIsNotADiagram"))),
            "invalid mermaid source should be shown as a code block"
        );
    }

    #[test]
    fn katex_requests_are_swapped_for_the_webview_raster() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("$$\n\\binom{n}{k} + \\underbrace{a+b}_{n}\n$$\n");
        let shared = SharedImages::default();
        let mut renderer = Renderer::new();
        renderer.set_media(Some(MediaContext::new(
            std::env::temp_dir(),
            shared.clone(),
        )));
        let mut canvas = Canvas::new(640, 300);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 640.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let requests = renderer.take_math_requests();
        assert_eq!(requests.len(), 1, "one KaTeX request expected");
        let request = requests[0].clone();
        assert!(request.display);
        assert!(request.width > 0 && request.height > 0);
        assert!(request.font_px > 0.0 && request.max_width > 0.0);

        // Simulate the WebView PNG (a 2x HiDPI raster of the same box).
        let web_width = request.width * 2;
        let web_height = request.height * 2;
        let web = Arc::new(
            DecodedImage::new(
                web_width,
                web_height,
                vec![0x40; (web_width * web_height * 4) as usize],
            )
            .expect("web raster"),
        );
        assert!(shared.insert_math(request.key, web.clone()));
        renderer.clear_layout();
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 640.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert!(
            renderer.take_math_requests().is_empty(),
            "a cached KaTeX raster was requested again"
        );
        let placement = renderer
            .snapshot()
            .expect("snapshot")
            .lines
            .iter()
            .find_map(|line| line.maths.first().cloned())
            .expect("formula placement");
        // The KaTeX pixels are used while the reserved box (and therefore the
        // document height) stays exactly the Pure Rust size.
        assert!(Arc::ptr_eq(placement.image.as_ref().expect("raster"), &web));
        assert_eq!(
            (placement.w as u32, placement.h as u32),
            (request.width, request.height)
        );
    }

    #[test]
    fn math_requests_target_the_visible_formulas_only() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("inline $a+b$\n\n```math\nc+d\n```\n");
        let shared = SharedImages::default();
        let mut renderer = Renderer::new();
        renderer.set_media(Some(MediaContext::new(
            std::env::temp_dir(),
            shared.clone(),
        )));
        let mut canvas = Canvas::new(480, 200);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 480.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let requests = renderer.take_math_requests();
        assert_eq!(requests.len(), 2, "inline + display formulas expected");
        assert!(requests.iter().any(|request| request.display));
        assert!(requests.iter().any(|request| !request.display));
        // Inline and display keys never collide for the same TeX.
        let display = crate::math::web_math_key("a+b", true, 16.0, 30, 20, false);
        let inline = crate::math::web_math_key("a+b", false, 16.0, 30, 20, false);
        assert_ne!(display, inline);
    }

    #[test]
    fn mermaid_requests_are_swapped_for_the_webview_svg_raster() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("```mermaid\nflowchart TD\nA[開始] --> B[終了]\n```\n");
        let shared = SharedImages::default();
        let media = MediaContext::new(std::env::temp_dir(), shared.clone());
        let mut renderer = Renderer::new();
        renderer.set_media(Some(media));
        let mut canvas = Canvas::new(600, 400);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 400.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let requests = renderer.take_mermaid_requests();
        assert_eq!(requests.len(), 1, "one diagram request expected");
        let request = &requests[0];
        // Simulate the WebView result and re-render: the request disappears and
        // the block keeps the same reserved size.
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}"><rect width="{}" height="{}" fill="#88aaff"/></svg>"##,
            request.width, request.height, request.width, request.height
        );
        let image = crate::media::render_svg(&svg, request.width, request.height).expect("svg");
        assert!(shared.insert_mermaid(request.key, image));
        renderer.clear_layout();
        let mut canvas = Canvas::new(600, 400);
        let height = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 400.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert!(renderer.take_mermaid_requests().is_empty());
        assert!(height > 0.0);
        let line = renderer
            .snapshot()
            .expect("snapshot")
            .lines
            .iter()
            .find(|line| line.image.is_some())
            .expect("diagram line");
        let placement = line.image.as_ref().expect("placement");
        assert_eq!(
            (placement.w as u32, placement.h as u32),
            (request.width, request.height)
        );
    }

    #[test]
    fn unsupported_mermaid_still_requests_the_webview_engine() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        // `gitGraph` is not supported by the Pure Rust parser; the shared
        // WebView (mermaid.js) must still be asked, not a code block.
        let doc = Document::parse("```mermaid\ngitGraph\n commit\n```\n");
        let shared = SharedImages::default();
        let mut renderer = Renderer::new();
        renderer.set_media(Some(MediaContext::new(
            std::env::temp_dir(),
            shared.clone(),
        )));
        let mut canvas = Canvas::new(600, 400);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 400.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let requests = renderer.take_mermaid_requests();
        assert_eq!(requests.len(), 1, "WebView request expected for gitGraph");
        assert!(requests[0].width > 0 && requests[0].height > 0);
        // The reserved box keeps the document height stable.
        assert!(renderer.total_height(&doc, 600.0, &theme) > 0.0);
    }

    #[test]
    fn webview_math_raster_skips_the_pure_rust_raster() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("$$\n\\frac{a}{b}\n$$\n");
        let placeholder = SharedImages::default();
        let mut renderer = Renderer::new();
        renderer.set_media(Some(MediaContext::new(
            std::env::temp_dir(),
            placeholder.clone(),
        )));
        let mut canvas = Canvas::new(500, 300);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 500.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let request = renderer
            .take_math_requests()
            .into_iter()
            .next()
            .expect("KaTeX request");
        let web = Arc::new(DecodedImage::new(20, 10, vec![0x40; 20 * 10 * 4]).expect("web raster"));
        // Fresh cache with only the WebView raster: a render must not insert a
        // second (Pure Rust) copy, which would double the LRU footprint.
        let shared = SharedImages::default();
        assert!(shared.insert_math(request.key, web.clone()));
        renderer.set_media(Some(MediaContext::new(
            std::env::temp_dir(),
            shared.clone(),
        )));
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 500.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert_eq!(
            shared.cached_media_count(),
            1,
            "the Pure Rust raster must not be re-inserted when KaTeX is cached"
        );
        assert!(renderer.take_math_requests().is_empty());
    }

    #[test]
    fn webview_mermaid_raster_skips_the_pure_rust_raster() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let source = "flowchart TD\nA[開始] --> B[終了]\n";
        let doc = Document::parse(&format!("```mermaid\n{source}```\n"));
        let mut renderer = Renderer::new();
        renderer.set_media(Some(MediaContext::new(
            std::env::temp_dir(),
            SharedImages::default(),
        )));
        let mut canvas = Canvas::new(600, 400);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 400.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let request = renderer
            .take_mermaid_requests()
            .into_iter()
            .next()
            .expect("mermaid request");
        let web = Arc::new(
            DecodedImage::new(
                request.width,
                request.height,
                vec![0x40; (request.width * request.height * 4) as usize],
            )
            .expect("web raster"),
        );
        let shared = SharedImages::default();
        assert!(shared.insert_mermaid(request.key, web.clone()));
        renderer.set_media(Some(MediaContext::new(
            std::env::temp_dir(),
            shared.clone(),
        )));
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 400.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert_eq!(
            shared.cached_media_count(),
            1,
            "the Pure Rust raster must not be re-inserted when mermaid.js is cached"
        );
        assert!(renderer.take_mermaid_requests().is_empty());
    }

    #[test]
    fn webview_failure_keys_fall_back_without_re_requesting() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("$$\nx+y\n$$\n");
        let shared = SharedImages::default();
        let mut renderer = Renderer::new();
        renderer.set_media(Some(MediaContext::new(
            std::env::temp_dir(),
            shared.clone(),
        )));
        let mut canvas = Canvas::new(500, 300);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 500.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let request = renderer
            .take_math_requests()
            .into_iter()
            .next()
            .expect("KaTeX request");
        shared.mark_math_web_failed(request.key);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 500.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert!(
            renderer.take_math_requests().is_empty(),
            "a failed WebView key must not be requested again"
        );
        // WebView-unavailable documents stop queueing entirely.
        shared.mark_web_unavailable();
        assert!(shared.web_unavailable());
    }

    #[test]
    fn consecutive_inline_math_does_not_overlap() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("$a$$b$\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..300.0, 500.0, &theme);
        let maths: Vec<_> = lines.iter().flat_map(|line| line.maths.iter()).collect();
        assert_eq!(maths.len(), 2, "both formulas must be placed");
        let (first, second) = (maths[0], maths[1]);
        assert!(
            second.x + 0.01 >= first.x + first.w,
            "inline formulas overlap: {first:?} / {second:?}"
        );
    }
}
