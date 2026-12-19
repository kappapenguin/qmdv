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
pub mod image_view;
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

pub use crate::chapter::{ChapterBadgeStyle, draw_chapter_badge};
pub use crate::code::{CodeView, TAB_WIDTH};
pub use crate::draw::{Rect, Viewport, draw};
pub use crate::fonts::{FontDatabase, Fonts, fast_startup_font_database, system_font_database};
pub use crate::image_cache::{
    AnimationFrame, DEFAULT_IMAGE_CACHE_BYTES, DecodedImage, ImageCache, ImageKey, MathKey,
    MediaKey, MermaidKey,
};
pub use crate::image_view::{ImageView, draw_image_view, draw_image_view_at};
pub use crate::layout::{
    CodeBlockStyles, CodeCopy, Decoration, Fragment, Glyph, HScrollRegion, HeightCache,
    ImagePlacement, ImageState, LayoutKey, LeftBar, Line, Marker, MathPlacement, PAGE_FIXED_WIDTH,
    PageLayout, TaskCheckbox, TaskCheckboxHit, TextStyle, content_height,
    content_height_with_options, estimate_block_height, estimate_block_height_with_cell_width,
    estimate_block_height_with_options, estimate_document_height,
    estimate_document_height_with_cell_width, estimate_document_height_with_options, layout_lines,
    page_layout, table_column_widths,
};
pub use crate::math::{
    CosmicMeasurer, MATH_PAD, MAX_KATEX_PIXELS, MAX_KATEX_RASTER, MAX_MATH_RASTER, MathRender,
    MathRequest, check_katex_raster, decode_base64, decode_katex_png, layout_math_box, render_math,
    web_math_key,
};
pub use crate::media::{
    DecodeScheduler, ImageDecodeStatus, ImageRequest, ImageSource, ImageWebRequest,
    MAX_ANIMATION_BYTES, MAX_ANIMATION_FRAMES, MAX_DECODE_CONCURRENCY, MAX_WEBVIEW_IMAGE_BYTES,
    MediaContext, REMOTE_FAILURE_TTL_MS, REMOTE_MTIME, SharedImages, WEBVIEW_IMAGE_MAX_EDGE,
    WEBVIEW_IMAGE_MAX_PIXELS, clamp_frame_delay_ms, decode_bytes, decode_bytes_status,
    decode_image, decode_image_bytes, decode_image_bytes_status, decode_image_status,
    image_data_url, is_iso_bmff_image_bytes, is_webview_image_bytes, is_webview_image_path,
    probe_image_bytes, remote_decode_size, render_svg, webview_image_dimensions,
    webview_image_mime,
};
pub use crate::mermaid::{
    MAX_MERMAID_PIXELS, MAX_MERMAID_RASTER, MERMAID_PAD, MermaidRender, MermaidRequest,
    render_mermaid, svg_mermaid_key,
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

use std::collections::HashMap;

use crate::canvas::CanvasMut;
use crate::scrollbar::HScrollbarGeometry;
use qmdv_core::doc::Document;
use qmdv_core::lines::LineSource;
use qmdv_core::settings::PageWidthMode;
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
    /// Device-space origin the lines were drawn at (includes page centering
    /// and the document horizontal scroll shift).
    pub origin: (f32, f32),
    /// Device-space origin of the content viewport before page centering /
    /// document horizontal scrolling (used to reject outside points).
    pub viewport_origin: (f32, f32),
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
    /// Horizontally scrollable Markdown regions (code blocks / tables) from
    /// the last layout pass, with their resolved `scroll_x` offsets.
    pub h_regions: Vec<HScrollRegion>,
    /// Size of the rendered content viewport in device logical pixels.
    ///
    /// Hit-testing helpers use this to reject points outside the content
    /// rectangle (e.g. over the toolbar or sidebar) instead of matching
    /// off-screen overscan lines.
    pub viewport_size: (f32, f32),
    /// Clickable task-list checkbox rectangles on the visible lines (document
    /// logical coordinates).
    pub task_checkboxes: Vec<TaskCheckboxHit>,
}

/// A stateful renderer that caches measured block heights across frames so
/// cumulative scroll offsets stay exact.
///
/// Call [`Renderer::reset`] when the document is replaced (new file / tab):
/// measurements are keyed by [`qmdv_core::doc::Block::id`], which is only
/// meaningful within one parsed document.
#[derive(Debug)]
pub struct Renderer {
    heights: HeightCache,
    snapshot: Option<LayoutSnapshot>,
    code_styles: CodeBlockStyles,
    code_metrics: code::CodeMetrics,
    /// Wrap / horizontal scroll state for code tabs (one renderer per tab).
    code_view: CodeView,
    /// Longest line width seen by the last code layout, for clamping.
    code_max_h_scroll: f32,
    /// Measured monospace cell width from the last code layout (used by
    /// height queries before the next frame is shaped).
    code_cell_w: f32,
    /// Markdown `wrap_lines` mode (false = horizontal scroll for code blocks
    /// and wide tables).
    wrap_lines: bool,
    /// Horizontal page sizing of the Markdown document body.
    page_width: PageWidthMode,
    /// Render Markdown soft breaks as real line breaks.
    hard_breaks: bool,
    /// Tab stop width in columns for code views and Markdown code blocks.
    tab_width: usize,
    /// Document-level horizontal scroll (FixedScroll mode when the page is
    /// wider than the viewport).
    doc_h_scroll: f32,
    /// Largest document-level horizontal scroll for the last rendered frame.
    doc_max_h_scroll: f32,
    /// Per-block horizontal scroll offsets for Markdown scroll regions, keyed
    /// by the stable block id.
    h_scrolls: HashMap<usize, f32>,
    /// Image resolution for this tab (base directory + shared cache).
    media: Option<MediaContext>,
    /// Whether `http(s)` remote Markdown images should be requested.
    pub load_remote_images: bool,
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
        search_options: highlights.search_options,
        current: highlights.current.clone(),
        selection_doc: None,
    }
}

/// Horizontal scroll offset that applies to a document-space point.
///
/// Lines inside a horizontally scrollable Markdown block are stored in
/// unshifted content coordinates; device-space X is mapped back by adding the
/// region's `scroll_x`.
fn region_scroll_x(snapshot: &LayoutSnapshot, doc_x: f32, doc_y: f32) -> f32 {
    snapshot
        .h_regions
        .iter()
        .find(|region| {
            region.max_scroll > 0.0
                && doc_y >= region.y
                && doc_y < region.y + region.height
                && doc_x >= region.x - 1.0
                && doc_x <= region.x + region.width + 1.0
        })
        .map_or(0.0, |region| region.scroll_x)
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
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
            code_cell_w: 0.0,
            wrap_lines: false,
            page_width: PageWidthMode::Auto,
            hard_breaks: false,
            tab_width: TAB_WIDTH,
            doc_h_scroll: 0.0,
            doc_max_h_scroll: 0.0,
            h_scrolls: HashMap::new(),
            media: None,
            load_remote_images: true,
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
                current.base_dir == next.base_dir
                    && current.images.is_same_cache(&next.images)
                    && current.load_remote_images == next.load_remote_images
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

    /// Task-list checkbox `(byte_offset, checked)` under a device-space point.
    ///
    /// `byte_offset` is the middle-character offset of `[ ]` / `[x]` / `[X]`
    /// in the decoded document source (already adjusted to whole-document
    /// coordinates for chunked Markdown composites). Clicking toggles the
    /// returned `checked` value.
    pub fn task_checkbox_at(&self, x: f32, y: f32) -> Option<(usize, bool)> {
        let snapshot = self.snapshot.as_ref()?;
        if snapshot.gutter_right.is_some() {
            return None;
        }
        let doc_x = x - snapshot.origin.0;
        let doc_y = y - snapshot.origin.1 + snapshot.scroll_y;
        snapshot.task_checkboxes.iter().find_map(|hit| {
            (doc_x >= hit.x && doc_x < hit.x + hit.w && doc_y >= hit.y && doc_y < hit.y + hit.h)
                .then_some((hit.byte_offset, hit.checked))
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
        self.code_cell_w = 0.0;
        self.doc_h_scroll = 0.0;
        self.doc_max_h_scroll = 0.0;
        self.h_scrolls.clear();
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
        self.h_scrolls.clear();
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
        let base_x = x - snapshot.origin.0;
        let doc_y = y - snapshot.origin.1 + snapshot.scroll_y;
        let doc_x = base_x + region_scroll_x(snapshot, base_x, doc_y);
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
        let base_x = x - snapshot.origin.0;
        let local_y = y - snapshot.origin.1 + snapshot.scroll_y;
        let doc_x = base_x + region_scroll_x(snapshot, base_x, local_y);
        Some((doc_x, local_y + snapshot.doc_offset))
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
        let base_x = x - snapshot.origin.0;
        let local_y = y - snapshot.origin.1 + scroll_y;
        let doc_x = base_x + region_scroll_x(snapshot, base_x, local_y - snapshot.doc_offset);
        Some((doc_x, local_y))
    }

    /// Like [`Renderer::document_point`] but clamps points in a code tab's
    /// gutter to the start of the code text (drag selections keep updating).
    pub fn document_point_clamped(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let snapshot = self.snapshot.as_ref()?;
        let x = snapshot.gutter_right.map_or(x, |right| x.max(right));
        let base_x = x - snapshot.origin.0;
        let local_y = y - snapshot.origin.1 + snapshot.scroll_y;
        let doc_x = base_x + region_scroll_x(snapshot, base_x, local_y);
        Some((doc_x, local_y + snapshot.doc_offset))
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
        let base_x = x - snapshot.origin.0;
        let local_y = y - snapshot.origin.1 + scroll_y;
        let doc_x = base_x + region_scroll_x(snapshot, base_x, local_y - snapshot.doc_offset);
        Some((doc_x, local_y))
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

    /// Extract the original Markdown source corresponding to a document-space
    /// selection (`anchor`..`focus`), shifting byte offsets by `base_offset`
    /// for chunked Markdown sections.
    ///
    /// Returns `None` when the selection cannot be mapped back to `source`
    /// (unmapped region, empty selection, or exceeding [`MAX_FULL_COPY_HEIGHT`]).
    #[allow(clippy::too_many_arguments)]
    pub fn extract_selected_markdown_source(
        &mut self,
        fonts: &mut Fonts,
        doc: &Document,
        source: &str,
        base_offset: usize,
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
        let output = layout::layout_with_wrap_full_tab_width(
            fonts,
            doc,
            &mut cache,
            &mut styles,
            0.0..total.max(1.0),
            width,
            theme,
            self.media.as_ref(),
            self.wrap_lines,
            self.page_width,
            self.hard_breaks,
            self.tab_width,
        );
        let selection = selection::resolve_doc_selection(&output.lines, anchor, focus)?;
        let (start_block, start_plain, end_block, end_plain) =
            selection::markdown_source_span(&output.lines, &selection)?;
        doc.source_slice_for_text_span_with_offset(
            source,
            base_offset,
            start_block,
            start_plain,
            end_block,
            end_plain,
        )
        .map(str::to_owned)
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
        let output = layout::layout_with_wrap_full_tab_width(
            fonts,
            doc,
            &mut cache,
            &mut styles,
            0.0..total.max(1.0),
            width,
            theme,
            self.media.as_ref(),
            self.wrap_lines,
            self.page_width,
            self.hard_breaks,
            self.tab_width,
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
        let output = code::layout_code_full(
            fonts,
            source,
            None,
            CodeView {
                wrap,
                h_scroll: 0.0,
                tab_width: self.tab_width,
            },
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

    /// Animated image keys rendered in the most recent snapshot.
    pub fn visible_animations(&self) -> Vec<ImageKey> {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return Vec::new();
        };
        snapshot
            .lines
            .iter()
            .filter_map(|line| line.image.as_ref()?.animated_key.clone())
            .collect()
    }

    /// Link destination under a device-space point (for click navigation).
    ///
    /// Clicks on a code view's gutter or on non-link text return `None`.
    pub fn link_at(&self, x: f32, y: f32) -> Option<String> {
        let snapshot = self.snapshot.as_ref()?;
        if snapshot.gutter_right.is_some_and(|right| x < right) {
            return None;
        }
        let base_x = x - snapshot.origin.0;
        let doc_y = y - snapshot.origin.1 + snapshot.scroll_y;
        let doc_x = base_x + region_scroll_x(snapshot, base_x, doc_y);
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
        self.heights.prepare_with_tab_width(
            doc,
            width,
            theme,
            self.media.as_ref(),
            self.wrap_lines,
            None,
            self.page_width,
            self.hard_breaks,
            self.tab_width,
        );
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
        self.heights.prepare_with_tab_width(
            doc,
            width,
            theme,
            self.media.as_ref(),
            self.wrap_lines,
            None,
            self.page_width,
            self.hard_breaks,
            self.tab_width,
        );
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
        self.heights.prepare_with_tab_width(
            doc,
            width,
            theme,
            self.media.as_ref(),
            self.wrap_lines,
            None,
            self.page_width,
            self.hard_breaks,
            self.tab_width,
        );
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
        self.heights.total_height_with_options(
            doc,
            width,
            theme,
            self.media.as_ref(),
            self.wrap_lines,
            None,
            self.page_width,
            self.hard_breaks,
        )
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
        let page = layout::page_layout(width, theme, self.page_width);
        self.doc_max_h_scroll = page.max_h_scroll;
        self.doc_h_scroll = if page.max_h_scroll > 0.0 {
            self.doc_h_scroll.clamp(0.0, page.max_h_scroll)
        } else {
            0.0
        };
        let doc_scroll = self.doc_h_scroll;
        let output = layout::layout_with_wrap_scrolled_tab_width(
            fonts,
            doc,
            &mut self.heights,
            &mut self.code_styles,
            y_range,
            width,
            theme,
            self.media.as_ref(),
            self.wrap_lines,
            &self.h_scrolls,
            self.page_width,
            self.hard_breaks,
            self.tab_width,
        );
        self.image_requests = output.image_requests;
        self.mermaid_requests = output.mermaid_requests;
        self.math_requests = output.math_requests;
        let mut regions = output.h_regions;
        for region in &mut regions {
            let stored = self.h_scrolls.get(&region.id).copied().unwrap_or(0.0);
            let scroll_x = if stored.is_finite() {
                stored.clamp(0.0, region.max_scroll)
            } else {
                0.0
            };
            region.scroll_x = scroll_x;
            if scroll_x > 0.0 {
                self.h_scrolls.insert(region.id, scroll_x);
            } else {
                self.h_scrolls.remove(&region.id);
            }
        }
        let content_origin_x = origin.0 + page.offset_x - doc_scroll;
        let mut view = Viewport::new(page.content_width, height, scroll_y)
            .with_origin(content_origin_x, origin.1);
        if let Some(rect) = clip {
            view = view.with_clip(rect);
        }
        let resolved = resolve_highlights(highlights, &output.lines, doc_offset);
        let anim_elapsed_ms = self
            .media
            .as_ref()
            .map(|media| media.images.animation_elapsed_ms(std::time::Instant::now()))
            .unwrap_or(0);
        crate::draw::draw_with_regions_at(
            fonts,
            &output.lines,
            canvas,
            theme,
            &view,
            &resolved,
            &regions,
            anim_elapsed_ms,
        );
        let task_checkboxes = layout::task_checkbox_hits(&output.lines);
        self.snapshot = Some(LayoutSnapshot {
            lines: output.lines,
            origin: (content_origin_x, origin.1),
            viewport_origin: (origin.0, origin.1),
            scroll_y,
            gutter_right: None,
            doc_offset,
            h_regions: regions,
            viewport_size: (width, height),
            task_checkboxes,
        });
        self.heights
            .total_height_with_options(
                doc,
                width,
                theme,
                self.media.as_ref(),
                self.wrap_lines,
                None,
                self.page_width,
                self.hard_breaks,
            )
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
        self.code_cell_w = fonts.mono_cell_width(theme.base_font_size);
        // The frame carries the horizontal scroll to apply right now; layout
        // uses it to size the shaped horizontal window without a one-frame lag.
        let layout_view = CodeView {
            wrap: self.code_view.wrap,
            h_scroll,
            tab_width: self.tab_width,
        };
        let output = code::layout_code(
            fonts,
            source,
            job,
            layout_view,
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

        // Page width / document horizontal scrolling apply to Markdown only.
        self.doc_max_h_scroll = 0.0;
        self.doc_h_scroll = 0.0;
        self.snapshot = Some(LayoutSnapshot {
            lines: output.lines,
            origin: (
                code::text_origin_x(origin.0, output.gutter_width) - h_scroll,
                origin.1,
            ),
            viewport_origin: (origin.0, origin.1),
            scroll_y,
            gutter_right: Some(origin.0 + output.gutter_width),
            doc_offset: 0.0,
            h_regions: Vec::new(),
            viewport_size: (width, height),
            task_checkboxes: Vec::new(),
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

    /// Set the Markdown `wrap_lines` mode for this tab.
    ///
    /// Toggling re-layouts Markdown on the next frame and clears every
    /// obsolete horizontal scroll offset; code tabs follow the same flag.
    pub fn set_wrap_lines(&mut self, wrap: bool) {
        if self.wrap_lines == wrap {
            return;
        }
        self.wrap_lines = wrap;
        self.heights.clear();
        self.snapshot = None;
        self.h_scrolls.clear();
        self.set_code_wrap(wrap);
    }

    /// Current Markdown `wrap_lines` mode.
    pub fn wrap_lines(&self) -> bool {
        self.wrap_lines
    }

    /// Set the tab stop width (in columns) for code views and fenced code
    /// blocks. Changing it clears cached layouts and code highlights so the new
    /// width takes effect on the next frame.
    pub fn set_tab_width(&mut self, width: usize) {
        let width = qmdv_core::settings::sanitize_tab_width(width);
        if self.tab_width == width && self.code_view.tab_width == width {
            return;
        }
        self.tab_width = width;
        self.code_view.tab_width = width;
        self.heights.clear();
        self.code_styles.clear();
        self.code_metrics.clear();
        self.snapshot = None;
        self.h_scrolls.clear();
    }

    /// Current tab stop width in columns.
    pub fn tab_width(&self) -> usize {
        self.tab_width
    }

    /// Set the Markdown page width mode. Toggling invalidates cached layout
    /// and resets the document horizontal scroll offset.
    pub fn set_page_width(&mut self, page_width: PageWidthMode) {
        if self.page_width == page_width {
            return;
        }
        self.page_width = page_width;
        self.doc_h_scroll = 0.0;
        self.doc_max_h_scroll = 0.0;
        self.heights.clear();
        self.snapshot = None;
        self.h_scrolls.clear();
    }

    /// Current Markdown page width mode.
    pub fn page_width(&self) -> PageWidthMode {
        self.page_width
    }

    /// Set whether single newlines render as real line breaks. Toggling
    /// invalidates cached layout and resets the document horizontal scroll.
    pub fn set_hard_breaks(&mut self, hard_breaks: bool) {
        if self.hard_breaks == hard_breaks {
            return;
        }
        self.hard_breaks = hard_breaks;
        self.doc_h_scroll = 0.0;
        self.doc_max_h_scroll = 0.0;
        self.heights.clear();
        self.snapshot = None;
        self.h_scrolls.clear();
    }

    /// Whether soft breaks render as real line breaks.
    pub fn hard_breaks(&self) -> bool {
        self.hard_breaks
    }

    /// Enable/disable remote Markdown image fetching. Toggling invalidates
    /// cached layout so placeholders switch between loading and disabled.
    pub fn set_load_remote_images(&mut self, enabled: bool) {
        if self.load_remote_images == enabled
            && self
                .media
                .as_ref()
                .is_none_or(|media| media.load_remote_images == enabled)
        {
            return;
        }
        self.load_remote_images = enabled;
        if let Some(media) = self.media.as_mut() {
            media.load_remote_images = enabled;
        }
        self.heights.clear();
        self.snapshot = None;
        self.h_scrolls.clear();
        self.image_requests.clear();
    }

    /// Whether remote images are currently enabled for this renderer.
    pub fn load_remote_images(&self) -> bool {
        self.load_remote_images
    }

    /// Current document-level horizontal scroll offset.
    pub fn doc_h_scroll(&self) -> f32 {
        self.doc_h_scroll
    }

    /// Largest document-level horizontal scroll from the last layout pass.
    pub fn doc_max_h_scroll(&self) -> f32 {
        self.doc_max_h_scroll
    }

    /// Scroll the document horizontally by `dx` pixels. Returns `true` when
    /// the offset actually changed.
    pub fn scroll_doc_horizontal(&mut self, dx: f32) -> bool {
        if !dx.is_finite() || dx == 0.0 {
            return false;
        }
        let current = self.doc_h_scroll;
        self.set_doc_h_scroll(current + dx)
    }

    /// Set the absolute document-level horizontal scroll offset.
    pub fn set_doc_h_scroll(&mut self, scroll_x: f32) -> bool {
        if !scroll_x.is_finite() || self.doc_max_h_scroll <= 0.0 {
            return false;
        }
        let next = scroll_x.clamp(0.0, self.doc_max_h_scroll);
        let current = self.doc_h_scroll;
        if (next - current).abs() <= 0.001 {
            self.doc_h_scroll = next;
            return false;
        }
        self.doc_h_scroll = next;
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.origin.0 += current - next;
        }
        true
    }

    /// Geometry of the bottom document horizontal scrollbar, or `None` when
    /// the page does not overflow the viewport horizontally.
    pub fn doc_hscrollbar_geometry(
        &self,
        viewport: Rect,
        bar_height: f32,
    ) -> Option<HScrollbarGeometry> {
        if self.doc_max_h_scroll <= 0.0
            || bar_height <= 0.0
            || !bar_height.is_finite()
            || viewport.width <= 0.0
            || viewport.height <= 0.0
        {
            return None;
        }
        let track = Rect::new(
            viewport.x,
            viewport.y + viewport.height - bar_height,
            viewport.width,
            bar_height,
        );
        HScrollbarGeometry::compute_with_height(
            viewport.width + self.doc_max_h_scroll,
            viewport.width,
            self.doc_h_scroll,
            track,
            bar_height,
        )
    }

    /// Scroll a Markdown horizontal region by `dx` pixels. Returns `true` when
    /// the offset actually changed.
    pub fn scroll_h_region(&mut self, id: usize, dx: f32) -> bool {
        if !dx.is_finite() || dx == 0.0 {
            return false;
        }
        let Some(current) = self.h_region_scroll(id) else {
            return false;
        };
        self.set_h_region_scroll(id, current + dx)
    }

    /// Absolute scroll offset for a Markdown horizontal region.
    pub fn set_h_region_scroll(&mut self, id: usize, scroll_x: f32) -> bool {
        if !scroll_x.is_finite() {
            return false;
        }
        let Some(max_scroll) = self.h_region_limits(id) else {
            return false;
        };
        let next = scroll_x.clamp(0.0, max_scroll);
        let current = self.h_scrolls.get(&id).copied().unwrap_or(0.0);
        // Keep the snapshot in sync so drags / repeated wheel events between
        // frames accumulate from the new offset.
        if let Some(snapshot) = self.snapshot.as_mut() {
            if let Some(region) = snapshot.h_regions.iter_mut().find(|r| r.id == id) {
                region.scroll_x = next;
            }
        }
        if (next - current).abs() <= 0.001 {
            if next == 0.0 {
                self.h_scrolls.remove(&id);
            }
            return false;
        }
        if next == 0.0 {
            self.h_scrolls.remove(&id);
        } else {
            self.h_scrolls.insert(id, next);
        }
        true
    }

    fn h_region_limits(&self, id: usize) -> Option<f32> {
        self.snapshot
            .as_ref()?
            .h_regions
            .iter()
            .find(|region| region.id == id)
            .map(|region| region.max_scroll)
    }

    fn h_region_scroll(&self, id: usize) -> Option<f32> {
        self.snapshot
            .as_ref()?
            .h_regions
            .iter()
            .find(|region| region.id == id)
            .map(|region| region.scroll_x)
    }

    /// Scrollable Markdown region under a device-space point, if any.
    pub fn h_region_at(&self, x: f32, y: f32) -> Option<usize> {
        let snapshot = self.snapshot.as_ref()?;
        if snapshot.gutter_right.is_some() {
            return None;
        }
        let (viewport_width, viewport_height) = snapshot.viewport_size;
        let inside_viewport = x >= snapshot.viewport_origin.0
            && x < snapshot.viewport_origin.0 + viewport_width
            && y >= snapshot.viewport_origin.1
            && y < snapshot.viewport_origin.1 + viewport_height;
        if !inside_viewport {
            return None;
        }
        let doc_x = x - snapshot.origin.0;
        let doc_y = y - snapshot.origin.1 + snapshot.scroll_y;
        snapshot
            .h_regions
            .iter()
            .find(|region| {
                region.max_scroll > 0.0
                    && doc_y >= region.y
                    && doc_y < region.y + region.height
                    && doc_x >= region.x
                    && doc_x <= region.x + region.width
            })
            .map(|region| region.id)
    }

    /// Horizontal scrollbar geometries for visible Markdown regions, in device
    /// coordinates. The bar sits along the bottom edge of the visible portion
    /// of each region (sticky at the viewport bottom for tall tables).
    pub fn markdown_h_scrollbars(
        &self,
        viewport: Rect,
        bar_height: f32,
    ) -> Vec<(usize, HScrollbarGeometry)> {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return Vec::new();
        };
        if snapshot.gutter_right.is_some() || bar_height <= 0.0 {
            return Vec::new();
        }
        let mut bars = Vec::new();
        for region in &snapshot.h_regions {
            if region.max_scroll <= 0.0 || region.width <= 0.0 {
                continue;
            }
            let device_x = snapshot.origin.0 + region.x;
            let device_top = snapshot.origin.1 + region.y - snapshot.scroll_y;
            let device_bottom = device_top + region.height;
            let x0 = device_x.max(viewport.x);
            let x1 = (device_x + region.width).min(viewport.x + viewport.width);
            let y_top = device_top.max(viewport.y);
            let y_bottom = device_bottom.min(viewport.y + viewport.height);
            if x1 <= x0 || y_bottom <= y_top {
                continue;
            }
            let track_h = bar_height.min(y_bottom - y_top);
            let track = Rect::new(x0, y_bottom - track_h, x1 - x0, track_h);
            if let Some(geometry) = HScrollbarGeometry::compute_with_height(
                region.content_width,
                region.width,
                region.scroll_x,
                track,
                track_h,
            ) {
                bars.push((region.id, geometry));
            }
        }
        bars
    }

    /// Scroll the code view horizontally (only effective while wrapping is
    /// off). The offset is clamped to the last measured line width. Returns
    /// `true` when the offset actually changed.
    pub fn scroll_code_horizontal(&mut self, dx: f32) -> bool {
        if self.code_view.wrap || !dx.is_finite() || dx == 0.0 {
            return false;
        }
        let before = self.code_view.h_scroll;
        self.code_view.h_scroll = (self.code_view.h_scroll + dx).clamp(0.0, self.code_max_h_scroll);
        (self.code_view.h_scroll - before).abs() > 0.0001
    }

    /// Absolute horizontal scroll offset for the code view.
    pub fn set_code_h_scroll(&mut self, scroll_x: f32) -> bool {
        if self.code_view.wrap || !scroll_x.is_finite() {
            return false;
        }
        let before = self.code_view.h_scroll;
        self.code_view.h_scroll = scroll_x.clamp(0.0, self.code_max_h_scroll);
        (self.code_view.h_scroll - before).abs() > 0.0001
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
        let cell_w = if self.code_cell_w > 0.0 {
            self.code_cell_w
        } else {
            theme.base_font_size * 0.6
        };
        self.code_metrics.prepare_with_tab_width(
            source,
            text_width,
            theme,
            wrap,
            cell_w,
            self.tab_width,
        );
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
    use qmdv_core::doc::{Block, BlockKind};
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
            search_options: qmdv_core::search::SearchOptions::default(),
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
        assert!(
            renderer
                .outline_span_at(&doc, 300.0, &theme, -1.0)
                .is_none()
        );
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
    fn task_checkbox_at_maps_offsets_padding_scroll_and_chunk_offset() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let source = "- [ ] first\n- [x] second\n\nparagraph text\n";
        let doc = Document::parse(source);
        // Expected source offsets from the parsed AST.
        let expected: Vec<(usize, bool)> = {
            let mut out = Vec::new();
            if let Some(Block {
                kind: BlockKind::List { items, .. },
                ..
            }) = doc.blocks.first()
            {
                for item in items {
                    out.push((item.task_offset.expect("offset"), item.checked.unwrap()));
                }
            }
            out
        };
        assert_eq!(expected.len(), 2);
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(500, 300);
        let origin = (40.0, 60.0);
        renderer.render_in_marked_offset(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 500.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            origin,
            Some(Rect::new(origin.0, origin.1, 500.0, 300.0)),
            &Highlights::default(),
            120.0,
        );
        let snapshot = renderer.snapshot().expect("snapshot");
        assert_eq!(snapshot.task_checkboxes.len(), 2);
        assert_eq!(
            snapshot.task_checkboxes[0].byte_offset, expected[0].0,
            "document-space byte offsets are preserved through doc_offset"
        );
        let hit = snapshot.task_checkboxes[0];
        // The clickable rect includes ~3px padding beyond the glyph cell.
        assert!(hit.w > 3.0 && hit.h > 3.0);
        let device_x = origin.0 + hit.x + 1.0;
        let device_y = origin.1 + hit.y + 1.0;
        assert_eq!(
            renderer.task_checkbox_at(device_x, device_y),
            Some((expected[0].0, false))
        );
        assert_eq!(
            renderer.task_checkbox_at(origin.0 + hit.x + hit.w * 0.5, device_y),
            Some((expected[0].0, false))
        );
        let second = snapshot.task_checkboxes[1];
        assert_eq!(
            renderer.task_checkbox_at(
                origin.0 + second.x + second.w * 0.5,
                origin.1 + second.y + second.h * 0.5
            ),
            Some((expected[1].0, true))
        );
        // Outside the padded rect / over the paragraph text: no hit.
        assert_eq!(
            renderer.task_checkbox_at(origin.0 + hit.x - 2.0, device_y),
            None
        );
        assert_eq!(
            renderer.task_checkbox_at(origin.0 + 300.0, origin.1 + 250.0),
            None
        );

        // Scroll moves the hit rectangle with the document.
        renderer.render_in_marked(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 12.0,
                width: 500.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            origin,
            None,
            &Highlights::default(),
        );
        let snapshot = renderer.snapshot().expect("scrolled snapshot");
        let hit = snapshot.task_checkboxes[0];
        let device_y = origin.1 + hit.y + hit.h * 0.5 - 12.0;
        assert_eq!(
            renderer.task_checkbox_at(origin.0 + hit.x + hit.w * 0.5, device_y),
            Some((expected[0].0, false))
        );
        // The pre-scroll device Y no longer hits (it moved up).
        assert_eq!(
            renderer.task_checkbox_at(
                origin.0 + hit.x + hit.w * 0.5,
                origin.1 + hit.y + hit.h * 0.5
            ),
            None
        );
    }

    #[test]
    fn task_checkbox_at_follows_page_centering_and_doc_h_scroll() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("- [ ] clickable item\n");
        let mut renderer = Renderer::new();
        // Readable mode centers the page inside a wide viewport.
        renderer.set_page_width(PageWidthMode::Readable);
        let mut canvas = Canvas::new(1200, 300);
        renderer.render_in(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 1200.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (10.0, 20.0),
            None,
        );
        let snapshot = renderer.snapshot().expect("readable snapshot");
        let hit = snapshot.task_checkboxes[0];
        let center_offset = (1200.0 - PAGE_FIXED_WIDTH) * 0.5;
        let device_x = 10.0 + center_offset + hit.x + hit.w * 0.5;
        let device_y = 20.0 + hit.y + hit.h * 0.5;
        assert!(renderer.task_checkbox_at(device_x, device_y).is_some());
        assert!(
            renderer
                .task_checkbox_at(10.0 + hit.x + hit.w * 0.5, device_y)
                .is_none(),
            "uncentered X must not hit"
        );

        // Fixed-scroll mode shifts the document left by doc_h_scroll.
        renderer.set_page_width(PageWidthMode::FixedScroll);
        let mut canvas = Canvas::new(600, 300);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert!(renderer.set_doc_h_scroll(80.0));
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let snapshot = renderer.snapshot().expect("scrolled snapshot");
        let hit = snapshot.task_checkboxes[0];
        let shifted_x = hit.x - 80.0 + hit.w * 0.5;
        let device_y = hit.y + hit.h * 0.5;
        assert_eq!(
            renderer
                .task_checkbox_at(shifted_x, device_y)
                .map(|(_, checked)| checked),
            Some(false)
        );
        assert!(
            renderer
                .task_checkbox_at(hit.x + hit.w * 0.5, device_y)
                .is_none(),
            "unscrolled X (now shifted right) must not hit"
        );
    }

    #[test]
    fn chunked_document_task_offsets_return_global_source_offsets() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let source = format!("{}tail\n\n- [x] section task\n", "filler\n\n".repeat(4));
        let base = source.find("- [x]").expect("task marker");
        let slice = &source[base..];
        let mut doc = Document::parse(slice);
        // Simulate the chunked composite: add the section byte start to every
        // task offset, as the app does when composing visible sections.
        fn offset(items: &mut [qmdv_core::doc::Block], base: usize) {
            for block in items {
                match &mut block.kind {
                    BlockKind::List { items, .. } => {
                        for item in items {
                            if let Some(offset) = item.task_offset.as_mut() {
                                *offset += base;
                            }
                            offset(&mut item.blocks, base);
                        }
                    }
                    BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                        offset(blocks, base);
                    }
                    _ => {}
                }
            }
        }
        offset(&mut doc.blocks, base);
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(400, 300);
        renderer.render_in_marked_offset(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 400.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, 0.0),
            None,
            &Highlights::default(),
            250.0,
        );
        let hit = renderer.snapshot().expect("snapshot").task_checkboxes[0];
        let (byte_offset, checked) = renderer
            .task_checkbox_at(hit.x + hit.w * 0.5, hit.y + hit.h * 0.5)
            .expect("checkbox hit");
        assert!(checked);
        assert!(base > 0);
        assert_eq!(byte_offset, base + offset_in_slice(slice));
        assert_eq!(source.as_bytes()[byte_offset], b'x');
        assert_eq!(source.as_bytes()[byte_offset - 1], b'[');
        assert_eq!(source.as_bytes()[byte_offset + 1], b']');
    }

    fn offset_in_slice(slice: &str) -> usize {
        slice.find("[x]").expect("marker") + 1
    }

    #[test]
    fn clear_layout_preserves_document_h_scroll_for_checkbox_toggle() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("- [ ] item\n\n");
        let mut renderer = Renderer::new();
        renderer.set_page_width(PageWidthMode::FixedScroll);
        let mut canvas = Canvas::new(600, 200);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert!(renderer.set_doc_h_scroll(45.0));
        assert!((renderer.doc_h_scroll() - 45.0).abs() < 0.01);
        renderer.clear_layout();
        assert!(
            (renderer.doc_h_scroll() - 45.0).abs() < 0.01,
            "checkbox toggles must keep the document horizontal scroll"
        );
        // The next layout still applies the preserved offset.
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert!((renderer.doc_h_scroll() - 45.0).abs() < 0.01);
        assert!(
            renderer.snapshot().expect("snapshot").origin.0 <= -44.0,
            "origin must stay shifted by doc_h_scroll"
        );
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
    fn full_copy_keeps_long_unwrapped_code_lines_whole() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let long: String = (0..700)
            .map(|index| (b'a' + (index % 26) as u8) as char)
            .collect();
        let source = LineSource::from_text(&long);
        let mut renderer = Renderer::new();
        let width = 240.0;
        let mut canvas = Canvas::new(240, 120);
        let rendered = renderer.render_code(
            &mut fonts,
            CodeFrame {
                source: &source,
                job: None,
                wrap: false,
                h_scroll: 900.0,
                scroll_y: 0.0,
                width,
                height: 120.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, 0.0),
            Some(Rect::new(0.0, 0.0, width, 120.0)),
            &Highlights::default(),
        );
        assert!(rendered.max_h_scroll > 900.0);
        assert!(renderer.code_h_scroll() > 0.0, "fixture must be h-scrolled");
        let line_height = theme.line_height_for(theme.base_font_size);
        let y = line_height * 0.5;
        let copied = renderer
            .selection_text_full_code(
                &mut fonts,
                &source,
                width,
                &theme,
                false,
                (0.0, y),
                (1_000_000.0, y),
            )
            .expect("full code copy");
        assert_eq!(copied, long, "full code copy truncated the line");
    }

    #[test]
    fn full_copy_keeps_long_unwrapped_markdown_code_lines_whole() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let long: String = (0..700)
            .map(|index| (b'a' + (index % 26) as u8) as char)
            .collect();
        let doc = Document::parse(&format!("```\n{long}\n```\n"));
        let mut renderer = Renderer::new();
        let width = 240.0;
        let mut canvas = Canvas::new(240, 200);
        let render = |renderer: &mut Renderer, fonts: &mut Fonts, canvas: &mut Canvas| {
            renderer.render(
                fonts,
                Frame {
                    doc: &doc,
                    scroll_y: 0.0,
                    width,
                    height: 200.0,
                    canvas: &mut canvas.as_mut(),
                    theme: &theme,
                },
            );
        };
        render(&mut renderer, &mut fonts, &mut canvas);
        let region_id = renderer
            .snapshot()
            .expect("snapshot")
            .h_regions
            .first()
            .expect("scroll region")
            .id;
        assert!(renderer.set_h_region_scroll(region_id, 900.0));
        render(&mut renderer, &mut fonts, &mut canvas);
        let snapshot = renderer.snapshot().expect("snapshot");
        let region = snapshot
            .h_regions
            .iter()
            .find(|region| region.id == region_id)
            .expect("region");
        assert!(region.scroll_x > 0.0, "fixture must be h-scrolled");
        let code_line = snapshot
            .lines
            .iter()
            .find(|line| line.h_region == Some(region_id))
            .expect("code line");
        let y = code_line.y + code_line.height * 0.5;
        let copied = renderer
            .selection_text_full(
                &mut fonts,
                &doc,
                width,
                &theme,
                (code_line.x, y),
                (1_000_000.0, y),
            )
            .expect("full markdown copy");
        assert_eq!(copied, long, "full markdown copy truncated the line");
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
            search_options: qmdv_core::search::SearchOptions::default(),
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

    // --- Wave 3: horizontal scroll regions & wrap_lines wiring ---

    const WIDE_MD: &str = "```rust\nfn main() { let message = \"日本語の長いコードと box ──────▶ テスト\"; }\nfn second() { let value = 1234567890; }\n```\n\n| first column | second column | third column | fourth column |\n| - | - | - | - |\n| a fairly long prose sentence that wraps inside its capped column | another long prose sentence for scrolling | third long prose cell | fourth long prose cell |\n";

    #[test]
    fn markdown_wrap_toggle_relayouts_and_resets_hscroll() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(WIDE_MD);
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(340, 600);
        assert!(!renderer.wrap_lines(), "default is horizontal scroll");
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 340.0,
                height: 600.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let snapshot = renderer.snapshot().expect("snapshot");
        assert_eq!(snapshot.h_regions.len(), 2, "code block + table scroll");
        assert!(
            snapshot
                .h_regions
                .iter()
                .all(|region| region.max_scroll > 0.0)
        );
        assert!(snapshot.lines.iter().any(|line| line.h_region.is_some()));
        let region_id = snapshot.h_regions[0].id;
        assert!(renderer.scroll_h_region(region_id, 50.0));
        // Negative input clamps to zero (a real change from 50).
        assert!(renderer.scroll_h_region(region_id, -1_000_000.0));
        assert_eq!(
            renderer
                .snapshot()
                .unwrap()
                .h_regions
                .iter()
                .find(|region| region.id == region_id)
                .unwrap()
                .scroll_x,
            0.0
        );
        assert!(renderer.scroll_h_region(region_id, 30.0));
        let scrolled = renderer
            .snapshot()
            .unwrap()
            .h_regions
            .iter()
            .find(|region| region.id == region_id)
            .copied()
            .unwrap();
        assert!((scrolled.scroll_x - 30.0).abs() < 0.01);

        // Re-render keeps the stored offset for the stable block id.
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 340.0,
                height: 600.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let kept = renderer
            .snapshot()
            .unwrap()
            .h_regions
            .iter()
            .find(|region| region.id == region_id)
            .copied()
            .unwrap();
        assert!((kept.scroll_x - 30.0).abs() < 0.01);

        // Turning wrap on re-layouts immediately and drops every region.
        renderer.set_wrap_lines(true);
        assert!(renderer.snapshot().is_none(), "toggle invalidates layout");
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 340.0,
                height: 600.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let wrapped = renderer.snapshot().expect("wrapped snapshot");
        assert!(wrapped.h_regions.is_empty());
        assert!(wrapped.lines.iter().all(|line| line.h_region.is_none()));
        let code_rows = wrapped
            .lines
            .iter()
            .filter(|line| line.fragments.iter().any(|f| f.style.code))
            .count();
        assert!(code_rows > 2, "long code lines should wrap into more rows");

        // Turning wrap back off clears obsolete offsets back to zero.
        renderer.set_wrap_lines(false);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 340.0,
                height: 600.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let reset = renderer.snapshot().expect("reset snapshot");
        assert_eq!(reset.h_regions.len(), 2);
        assert!(reset.h_regions.iter().all(|region| region.scroll_x == 0.0));
    }

    #[test]
    fn region_scroll_x_is_bounded_to_the_region() {
        let region = HScrollRegion {
            id: 1,
            x: 10.0,
            y: 0.0,
            width: 100.0,
            height: 50.0,
            content_width: 300.0,
            max_scroll: 200.0,
            scroll_x: 40.0,
        };
        let snapshot = LayoutSnapshot {
            lines: Vec::new(),
            origin: (0.0, 0.0),
            viewport_origin: (0.0, 0.0),
            scroll_y: 0.0,
            gutter_right: None,
            doc_offset: 0.0,
            h_regions: vec![region],
            viewport_size: (300.0, 400.0),
            task_checkboxes: Vec::new(),
        };
        assert_eq!(region_scroll_x(&snapshot, 50.0, 20.0), 40.0);
        assert_eq!(region_scroll_x(&snapshot, 9.0, 20.0), 40.0);
        assert_eq!(region_scroll_x(&snapshot, 111.0, 20.0), 40.0);
        // Right margin beside the region never inherits its horizontal scroll.
        assert_eq!(region_scroll_x(&snapshot, 112.0, 20.0), 0.0);
        assert_eq!(region_scroll_x(&snapshot, 250.0, 20.0), 0.0);
    }

    #[test]
    fn at_scroll_document_points_use_composite_local_y_for_h_regions() {
        let region = HScrollRegion {
            id: 3,
            x: 10.0,
            y: 10.0,
            width: 100.0,
            height: 50.0,
            content_width: 300.0,
            max_scroll: 200.0,
            scroll_x: 40.0,
        };
        let mut renderer = Renderer::new();
        renderer.snapshot = Some(LayoutSnapshot {
            lines: Vec::new(),
            origin: (20.0, 40.0),
            viewport_origin: (20.0, 40.0),
            scroll_y: 5.0,
            gutter_right: None,
            doc_offset: 100.0,
            h_regions: vec![region],
            viewport_size: (300.0, 400.0),
            task_checkboxes: Vec::new(),
        });
        // Whole-document scroll 105 -> composite-local Y = 50 - 40 + 105 - 100 = 15.
        let (doc_x, doc_y) = renderer
            .document_point_at_scroll(50.0, 50.0, 105.0)
            .expect("point");
        assert!(
            (doc_x - 70.0).abs() <= 0.01,
            "doc_x {doc_x} should include the region's scroll_x 40"
        );
        assert!(
            (doc_y - 115.0).abs() <= 0.01,
            "document Y {doc_y} must include doc_offset"
        );
        // Outside the region band (composite-local Y = 65) no horizontal scroll.
        let (doc_x, doc_y) = renderer
            .document_point_at_scroll(50.0, 50.0, 155.0)
            .expect("point");
        assert!((doc_x - 30.0).abs() <= 0.01);
        assert!((doc_y - 165.0).abs() <= 0.01);

        // The clamped variant uses the same composite-local Y lookup.
        if let Some(snapshot) = renderer.snapshot.as_mut() {
            snapshot.gutter_right = Some(60.0);
        }
        let (clamped_x, clamped_y) = renderer
            .document_point_clamped_at_scroll(10.0, 50.0, 105.0)
            .expect("clamped point");
        // x clamps to the gutter 60 -> base_x 40, plus scroll_x 40.
        assert!(
            (clamped_x - 80.0).abs() <= 0.01,
            "clamped doc_x {clamped_x}"
        );
        assert!((clamped_y - 115.0).abs() <= 0.01);
    }

    #[test]
    fn h_region_at_rejects_points_outside_the_content_viewport() {
        let region = HScrollRegion {
            id: 7,
            x: 10.0,
            y: 80.0,
            width: 100.0,
            height: 30.0,
            content_width: 300.0,
            max_scroll: 200.0,
            scroll_x: 0.0,
        };
        let mut renderer = Renderer::new();
        renderer.snapshot = Some(LayoutSnapshot {
            lines: Vec::new(),
            origin: (20.0, 40.0),
            viewport_origin: (20.0, 40.0),
            scroll_y: 100.0,
            gutter_right: None,
            doc_offset: 0.0,
            h_regions: vec![region],
            viewport_size: (300.0, 200.0),
            task_checkboxes: Vec::new(),
        });
        // Inside the content viewport over the region's document band.
        assert_eq!(renderer.h_region_at(50.0, 45.0), Some(7));
        // A point above the content origin (toolbar / tab bar) maps to the
        // same overscan band in document coordinates but must not hit it.
        assert_eq!(renderer.h_region_at(50.0, 20.0), None);
        assert_eq!(renderer.h_region_at(10.0, 45.0), None);
        assert_eq!(renderer.h_region_at(330.0, 45.0), None);
        assert_eq!(renderer.h_region_at(50.0, 250.0), None);
    }

    #[test]
    fn scrolled_markdown_region_maps_hit_testing_and_scrollbars() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(WIDE_MD);
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(340, 400);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 340.0,
                height: 400.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let (region_id, line_index, glyph_x, glyph_y) = {
            let snapshot = renderer.snapshot().expect("snapshot");
            let region = snapshot
                .h_regions
                .iter()
                .find(|region| {
                    snapshot.lines.iter().any(|line| {
                        line.h_region == Some(region.id)
                            && line.fragments.iter().any(|f| {
                                f.style.code
                                    && f.glyphs.iter().any(|g| g.x >= region.x as i32 + 120)
                            })
                    })
                })
                .copied()
                .expect("scrollable code block region");
            let (line_index, line) = snapshot
                .lines
                .iter()
                .enumerate()
                .find(|(_, line)| {
                    line.h_region == Some(region.id)
                        && line
                            .fragments
                            .iter()
                            .any(|f| f.glyphs.iter().any(|g| g.x >= region.x as i32 + 120))
                })
                .expect("code row");
            let glyph = line
                .fragments
                .iter()
                .flat_map(|fragment| &fragment.glyphs)
                .find(|glyph| glyph.x >= region.x as i32 + 120)
                .expect("glyph");
            (
                region.id,
                line_index,
                glyph.x as f32,
                line.y + line.height * 0.5,
            )
        };
        assert!(renderer.scroll_h_region(region_id, 60.0));
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 340.0,
                height: 400.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let snapshot = renderer.snapshot().expect("snapshot after scroll");
        let region = snapshot
            .h_regions
            .iter()
            .find(|region| region.id == region_id)
            .copied()
            .unwrap();
        assert!((region.scroll_x - 60.0).abs() < 0.01);
        let device_x = glyph_x - region.scroll_x + 1.0;
        assert_eq!(renderer.h_region_at(device_x, glyph_y), Some(region_id));
        // The right margin beside the scrolled region must not inherit its
        // horizontal scroll offset.
        let margin_x = snapshot.origin.0 + region.x + region.width + 5.0;
        assert_eq!(renderer.h_region_at(margin_x, glyph_y), None);
        let (margin_doc_x, _) = renderer
            .document_point(margin_x, glyph_y)
            .expect("margin document point");
        assert!(
            (margin_doc_x - (region.x + region.width + 5.0)).abs() <= 0.1,
            "right margin mapped to {margin_doc_x}, expected unshifted {}",
            region.x + region.width + 5.0
        );
        // Device X maps back into unshifted content coordinates, so the caret
        // lands on the glyph that is now drawn under the pointer.
        let (doc_x, _) = renderer
            .document_point(device_x, glyph_y)
            .expect("document point");
        assert!(
            (doc_x - (glyph_x + 1.0)).abs() <= 1.5,
            "mapped doc x {doc_x} should match glyph x {glyph_x}"
        );
        let pos = renderer
            .position_at(device_x, glyph_y)
            .expect("hit test inside region");
        assert_eq!(pos.line, line_index);
        let span = crate::selection::caret_point(&snapshot.lines, pos).expect("caret");
        assert!(
            (span.0 - glyph_x).abs() <= 1.5,
            "caret x {} vs {glyph_x}",
            span.0
        );

        // Scrollbar geometry mirrors the region and thumb moves with scroll.
        let viewport = Rect::new(0.0, 0.0, 340.0, 400.0);
        let bars = renderer.markdown_h_scrollbars(viewport, 8.0);
        let (_, geometry) = bars
            .iter()
            .find(|(id, _)| *id == region_id)
            .expect("scrollbar for region");
        assert!((geometry.max_scroll - region.max_scroll).abs() < 0.01);
        assert!(geometry.thumb.x > geometry.track.x);
        assert!(geometry.track.x >= viewport.x);
        assert!(geometry.track.x + geometry.track.width <= viewport.x + viewport.width + 0.5);
    }

    #[test]
    fn scrolled_markdown_drawing_is_clipped_to_the_region() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(&format!("```\n{}\n```\n", "MMMMMMMMMMMMMM".repeat(12)));
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(320, 160);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 320.0,
                height: 160.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let region = renderer.snapshot().unwrap().h_regions[0];
        let header_height = renderer
            .snapshot()
            .unwrap()
            .lines
            .iter()
            .find(|line| line.code_copy.is_some())
            .map(|line| line.height)
            .expect("header");
        let row_y = (region.y + header_height * 0.6) as u32;
        // The code background spans the viewport, but glyphs are clipped at
        // the region's right edge and never bleed into the right margin.
        assert!(!renderer.scroll_h_region(region.id, 0.0));
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 320.0,
                height: 160.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let margin_x = (region.x + region.width + 4.0) as u32;
        let margin_pixel = canvas.pixel(margin_x, row_y).expect("margin pixel");
        let bg_pixel = [theme.code_bg.r, theme.code_bg.g, theme.code_bg.b];
        assert_eq!(
            margin_pixel, bg_pixel,
            "glyphs leaked into the clipped right margin"
        );
        let x0 = region.x.round() as u32;
        let x1 = (region.x + region.width).round() as u32;
        let before: Vec<[u8; 3]> = (x0..x1)
            .map(|x| canvas.pixel(x, row_y).unwrap_or(bg_pixel))
            .collect();
        assert!(
            before.iter().any(|pixel| *pixel != bg_pixel),
            "glyphs should be visible inside the region before scrolling"
        );
        // Scrolling to the far right moves the clipped glyphs (pixels change
        // inside the region) while the margin stays clean.
        assert!(renderer.scroll_h_region(region.id, 10_000.0));
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 320.0,
                height: 160.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let after = canvas.pixel(margin_x, row_y).expect("margin pixel");
        assert_eq!(after, bg_pixel);
        let changed = (x0..x1)
            .zip(before.iter())
            .filter(|(x, old)| {
                let now = canvas.pixel(*x, row_y).unwrap_or(bg_pixel);
                now != **old
            })
            .count();
        assert!(
            changed > 20,
            "scrolled glyphs should redraw inside the clipped region ({changed} px changed)"
        );
    }

    #[test]
    fn code_view_horizontal_scroll_and_wrap_toggle() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let source = LineSource::from_text(
            "┌──┐ 自宅 PC の nonce + HMAC 検証 ───────▶ TCP 8080 を ESP32 へ許可 ────────×\n",
        );
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(300, 160);
        let render = |renderer: &mut Renderer,
                      fonts: &mut Fonts,
                      canvas: &mut Canvas,
                      wrap: bool,
                      h_scroll: f32| {
            renderer.render_code(
                fonts,
                CodeFrame {
                    source: &source,
                    job: None,
                    wrap,
                    h_scroll,
                    scroll_y: 0.0,
                    width: 300.0,
                    height: 160.0,
                    canvas: &mut canvas.as_mut(),
                    theme: &theme,
                },
                (0.0, 0.0),
                Some(Rect::new(0.0, 0.0, 300.0, 160.0)),
                &Highlights::default(),
            )
        };
        let first = render(&mut renderer, &mut fonts, &mut canvas, false, 0.0);
        assert!(first.max_h_scroll > 0.0, "unwrapped long line scrolls");
        assert!(renderer.code_max_h_scroll() > 0.0);
        assert!(renderer.scroll_code_horizontal(40.0));
        assert!((renderer.code_h_scroll() - 40.0).abs() < 0.01);
        assert!(renderer.set_code_h_scroll(10_000.0));
        assert!((renderer.code_h_scroll() - first.max_h_scroll).abs() < 0.01);
        assert!(!renderer.scroll_code_horizontal(10.0), "clamped at max");
        assert!(renderer.set_code_h_scroll(0.0));
        assert!(!renderer.scroll_code_horizontal(-10.0), "clamped at zero");
        // Scrolled rendering keeps the same grid (gutter fixed, text shifted).
        let _ = render(&mut renderer, &mut fonts, &mut canvas, false, 80.0);
        let scrolled = renderer.render_code(
            &mut fonts,
            CodeFrame {
                source: &source,
                job: None,
                wrap: false,
                h_scroll: 80.0,
                scroll_y: 0.0,
                width: 300.0,
                height: 160.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, 0.0),
            Some(Rect::new(0.0, 0.0, 300.0, 160.0)),
            &Highlights::default(),
        );
        assert!(scrolled.max_h_scroll > 80.0);

        // Wrapping turns off horizontal scrolling and produces multiple rows.
        let wrapped = render(&mut renderer, &mut fonts, &mut canvas, true, 0.0);
        assert_eq!(wrapped.max_h_scroll, 0.0);
        assert_eq!(renderer.code_h_scroll(), 0.0);
        let rows = renderer.snapshot().unwrap().lines.len();
        assert!(rows > 1, "wrapped code tab should show multiple rows");
        // Toggle via set_wrap_lines also resets the code view offset.
        renderer.set_wrap_lines(false);
        assert!(!renderer.wrap_lines());
    }

    #[test]
    fn scrolled_markdown_table_maps_cell_hit_testing_through_scroll_x() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let long = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda";
        let doc = Document::parse(&format!(
            "| one | two | three | four |\n| - | - | - | - |\n| {long} | {long} | {long} | {long} |\n"
        ));
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(320, 260);
        let render = |renderer: &mut Renderer, fonts: &mut Fonts, canvas: &mut Canvas| {
            renderer.render(
                fonts,
                Frame {
                    doc: &doc,
                    scroll_y: 0.0,
                    width: 320.0,
                    height: 260.0,
                    canvas: &mut canvas.as_mut(),
                    theme: &theme,
                },
            );
        };
        render(&mut renderer, &mut fonts, &mut canvas);
        let (region_id, target_text, target_cell_left) = {
            let snapshot = renderer.snapshot().expect("snapshot");
            let region = snapshot
                .h_regions
                .iter()
                .find(|region| {
                    region.max_scroll > 0.0
                        && snapshot
                            .lines
                            .iter()
                            .any(|line| line.h_region == Some(region.id))
                })
                .copied()
                .expect("scrollable table region");
            // Pick a cell in a right-hand column so the scroll offset needed
            // to bring it into view is clearly non-zero.
            let line = snapshot
                .lines
                .iter()
                .find(|line| {
                    line.h_region == Some(region.id)
                        && line
                            .x_range
                            .is_some_and(|(left, _)| left > region.x + 100.0)
                        && line
                            .fragments
                            .iter()
                            .any(|fragment| fragment.text.contains("alpha"))
                })
                .expect("table cell line");
            let left = line.x_range.map(|(left, _)| left).unwrap_or(region.x);
            (region.id, "alpha".to_owned(), left)
        };
        let region = renderer
            .snapshot()
            .unwrap()
            .h_regions
            .iter()
            .find(|region| region.id == region_id)
            .copied()
            .unwrap();
        let target_glyph_x = renderer
            .snapshot()
            .unwrap()
            .lines
            .iter()
            .filter(|line| line.h_region == Some(region_id))
            .filter(|line| {
                line.x_range
                    .is_some_and(|(left, _)| (left - target_cell_left).abs() < 1.0)
            })
            .flat_map(|line| &line.fragments)
            .flat_map(|fragment| &fragment.glyphs)
            .map(|glyph| glyph.x)
            .min()
            .expect("target cell glyph");
        // Scroll so that target cell glyph sits ~80px inside the viewport.
        let scroll = (target_glyph_x as f32 - region.x - 80.0).clamp(0.0, region.max_scroll);
        assert!(scroll > 0.0, "test needs a non-zero scroll offset");
        assert!(renderer.set_h_region_scroll(region_id, scroll));
        render(&mut renderer, &mut fonts, &mut canvas);
        let snapshot = renderer.snapshot().expect("scrolled snapshot");
        let region = snapshot
            .h_regions
            .iter()
            .find(|region| region.id == region_id)
            .copied()
            .unwrap();
        let (line_index, line) = snapshot
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| {
                line.h_region == Some(region.id)
                    && line
                        .x_range
                        .is_some_and(|(left, _)| (left - target_cell_left).abs() < 1.0)
                    && line
                        .fragments
                        .iter()
                        .any(|fragment| fragment.text.contains(&target_text))
            })
            .expect("scrolled cell line");
        let glyph = line
            .fragments
            .iter()
            .flat_map(|fragment| &fragment.glyphs)
            .min_by_key(|glyph| glyph.x)
            .expect("cell glyph");
        let device_x = glyph.x as f32 - region.scroll_x + 1.0;
        assert!(
            device_x >= region.x && device_x <= region.x + region.width,
            "test glyph should be visible after scrolling"
        );
        let device_y = line.y + line.height * 0.5;
        let pos = renderer
            .position_at(device_x, device_y)
            .expect("table cell hit");
        assert_eq!(pos.line, line_index);
        let (doc_x, _) = renderer
            .document_point(device_x, device_y)
            .expect("table cell doc point");
        assert!(
            (doc_x - (glyph.x as f32 + 1.0)).abs() <= 1.5,
            "mapped doc x {doc_x} vs glyph {}",
            glyph.x
        );
    }

    #[test]
    fn readable_page_width_centers_content_and_invalidates_layout() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(&"word ".repeat(300));
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(1400, 400);
        let auto_total = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 1400.0,
                height: 400.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert_eq!(renderer.page_width(), PageWidthMode::Auto);
        assert_eq!(renderer.doc_max_h_scroll(), 0.0);
        assert_eq!(renderer.snapshot().expect("auto snapshot").origin.0, 0.0);

        renderer.set_page_width(PageWidthMode::Readable);
        assert_eq!(renderer.page_width(), PageWidthMode::Readable);
        assert!(
            renderer.snapshot().is_none(),
            "toggling page width invalidates the layout snapshot"
        );
        let readable_total = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 1400.0,
                height: 400.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert!(
            readable_total > auto_total,
            "narrower readable page ({readable_total}) must wrap taller than auto ({auto_total})"
        );
        assert_eq!(renderer.doc_max_h_scroll(), 0.0);
        let snapshot = renderer.snapshot().expect("readable snapshot");
        let center_offset = (1400.0 - PAGE_FIXED_WIDTH) * 0.5;
        assert!((snapshot.origin.0 - center_offset).abs() < 0.01);
        // Hit testing maps device points back through the centering offset.
        let (line_index, line) = snapshot
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| !line.fragments.is_empty())
            .expect("text line");
        let glyph = line
            .fragments
            .iter()
            .flat_map(|fragment| &fragment.glyphs)
            .next()
            .expect("glyph");
        let device_x = snapshot.origin.0 + glyph.x as f32 + 1.0;
        let device_y = line.y + line.height * 0.5;
        let pos = renderer
            .position_at(device_x, device_y)
            .expect("centered hit test");
        assert_eq!(pos.line, line_index);
        let (doc_x, _) = renderer
            .document_point(device_x, device_y)
            .expect("centered document point");
        assert!((doc_x - (glyph.x as f32 + 1.0)).abs() <= 1.5);
    }

    #[test]
    fn fixed_scroll_page_scrolls_document_horizontally() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(&"word ".repeat(100));
        let mut renderer = Renderer::new();
        renderer.set_page_width(PageWidthMode::FixedScroll);
        let mut canvas = Canvas::new(600, 300);
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let max_scroll = PAGE_FIXED_WIDTH - 600.0;
        assert!((renderer.doc_max_h_scroll() - max_scroll).abs() < 0.01);
        assert_eq!(renderer.doc_h_scroll(), 0.0);

        assert!(renderer.scroll_doc_horizontal(50.0));
        assert!((renderer.doc_h_scroll() - 50.0).abs() < 0.01);
        assert!(renderer.scroll_doc_horizontal(10_000.0));
        assert!((renderer.doc_h_scroll() - max_scroll).abs() < 0.01);
        assert!(!renderer.scroll_doc_horizontal(10.0), "clamped at the edge");
        assert!(renderer.set_doc_h_scroll(0.0));
        assert_eq!(renderer.doc_h_scroll(), 0.0);

        // A rendered shifted frame moves the document origin and keeps hit
        // testing in unshifted document coordinates.
        assert!(renderer.set_doc_h_scroll(40.0));
        renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let snapshot = renderer.snapshot().expect("fixed snapshot");
        assert!((snapshot.origin.0 + 40.0).abs() < 0.01);
        let line = snapshot
            .lines
            .iter()
            .find(|line| !line.fragments.is_empty())
            .expect("text line");
        let glyph = line
            .fragments
            .iter()
            .flat_map(|fragment| &fragment.glyphs)
            .next()
            .expect("glyph");
        let device_x = snapshot.origin.0 + glyph.x as f32 + 1.0;
        let (doc_x, _) = renderer
            .document_point(device_x, line.y + line.height * 0.5)
            .expect("shifted document point");
        assert!((doc_x - (glyph.x as f32 + 1.0)).abs() <= 1.5);

        // Expose the bottom document scrollbar while the page overflows.
        let viewport = Rect::new(0.0, 0.0, 600.0, 300.0);
        let geometry = renderer
            .doc_hscrollbar_geometry(viewport, 8.0)
            .expect("document h scrollbar");
        assert!((geometry.max_scroll - max_scroll).abs() < 0.01);
        assert_eq!(geometry.track.y, 292.0);
        assert_eq!(geometry.track.width, 600.0);
        assert!(geometry.thumb.x > geometry.track.x);

        // In Auto mode the page fits the viewport: no document scrollbar.
        renderer.set_page_width(PageWidthMode::Auto);
        assert_eq!(renderer.doc_max_h_scroll(), 0.0);
        assert!(renderer.doc_hscrollbar_geometry(viewport, 8.0).is_none());
    }

    #[test]
    fn hard_breaks_toggle_breaks_soft_newlines_and_invalidates_layout() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("alpha\nbeta\n");
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(400, 200);
        let soft_total = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 400.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let soft_lines = renderer
            .snapshot()
            .expect("soft snapshot")
            .lines
            .iter()
            .filter(|line| !line.fragments.is_empty())
            .count();
        assert_eq!(soft_lines, 1);
        assert!(!renderer.hard_breaks());

        renderer.set_hard_breaks(true);
        assert!(renderer.hard_breaks());
        assert!(
            renderer.snapshot().is_none(),
            "toggling hard breaks invalidates the layout snapshot"
        );
        let hard_total = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 400.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let hard_lines = renderer
            .snapshot()
            .expect("hard snapshot")
            .lines
            .iter()
            .filter(|line| !line.fragments.is_empty())
            .count();
        assert_eq!(hard_lines, 2);
        assert!(
            hard_total > soft_total,
            "hard breaks ({hard_total}) must be taller than soft breaks ({soft_total})"
        );

        renderer.set_hard_breaks(false);
        assert!(!renderer.hard_breaks());
        let back = renderer.render(
            &mut fonts,
            Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 400.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        assert!((back - soft_total).abs() < 0.01);
    }

    #[test]
    fn tab_width_updates_code_view_and_fenced_code_block_layout() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return;
        }
        let theme = Theme::light();
        let source = LineSource::from_text("\tindent\n");
        let mut renderer = Renderer::new();
        renderer.set_tab_width(2);
        assert_eq!(renderer.tab_width(), 2);
        let mut canvas = Canvas::new(400, 120);
        let _ = renderer.render_code(
            &mut fonts,
            CodeFrame {
                source: &source,
                job: None,
                wrap: false,
                h_scroll: 0.0,
                scroll_y: 0.0,
                width: 400.0,
                height: 120.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, 0.0),
            None,
            &Highlights::default(),
        );
        let two_text: String = renderer
            .snapshot()
            .expect("snapshot")
            .lines
            .iter()
            .flat_map(|l| l.fragments.iter())
            .map(|f| f.text.as_str())
            .collect();
        assert!(two_text.starts_with("  indent"), "got {two_text:?}");

        renderer.set_tab_width(8);
        assert_eq!(renderer.tab_width(), 8);
        let _ = renderer.render_code(
            &mut fonts,
            CodeFrame {
                source: &source,
                job: None,
                wrap: false,
                h_scroll: 0.0,
                scroll_y: 0.0,
                width: 400.0,
                height: 120.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, 0.0),
            None,
            &Highlights::default(),
        );
        let eight_text: String = renderer
            .snapshot()
            .expect("snapshot")
            .lines
            .iter()
            .flat_map(|l| l.fragments.iter())
            .map(|f| f.text.as_str())
            .collect();
        assert!(
            eight_text.starts_with("        indent"),
            "got {eight_text:?}"
        );
    }

    fn markdown_selection_points(lines: &[Line], needle: &str) -> ((f32, f32), (f32, f32)) {
        for line in lines {
            let mut full = String::new();
            let mut spans = Vec::new();
            for frag in &line.fragments {
                let start = full.len();
                full.push_str(&frag.text);
                spans.push((start, full.len(), frag));
            }
            if let Some(byte_start) = full.find(needle) {
                let byte_end = byte_start + needle.len();
                let x_for = |byte: usize, right: bool| -> f32 {
                    for &(s, e, frag) in &spans {
                        if (!right && byte >= s && byte < e) || (right && byte > s && byte <= e) {
                            let local = byte - s;
                            for g in &frag.glyphs {
                                if !right && local >= g.byte && local < g.byte_end {
                                    return g.x as f32 + 0.5;
                                }
                                if right && local > g.byte && local <= g.byte_end {
                                    return g.x as f32 + g.w - 0.5;
                                }
                            }
                            if let Some(g) = if right {
                                frag.glyphs.last()
                            } else {
                                frag.glyphs.first()
                            } {
                                return if right { g.x as f32 + g.w } else { g.x as f32 };
                            }
                        }
                    }
                    line.x
                };
                let y = line.y + line.height * 0.5;
                return ((x_for(byte_start, false), y), (x_for(byte_end, true), y));
            }
        }
        panic!("needle {needle:?} not found in laid-out lines");
    }

    #[test]
    fn extract_selected_markdown_source_covers_headings_inlines_tasks_and_chunks() {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        if fonts.db().is_empty() {
            return;
        }
        let theme = Theme::light();
        let src = "## 見出し\n\nこれは **太字** と [リンク](https://example.com) です。\n\n- [ ] タスク\n";
        let doc = Document::parse(src);
        let mut renderer = Renderer::new();
        let lines = layout::layout_lines(&mut fonts, &doc, 0.0..1000.0, 600.0, &theme);

        // Heading full selection restores `## `
        let (a, f) = markdown_selection_points(&lines, "見出し");
        assert_eq!(
            renderer
                .extract_selected_markdown_source(&mut fonts, &doc, src, 0, 600.0, &theme, a, f),
            Some("## 見出し".to_owned())
        );

        // Bold whole selection restores `**太字**`
        let (a, f) = markdown_selection_points(&lines, "太字");
        assert_eq!(
            renderer
                .extract_selected_markdown_source(&mut fonts, &doc, src, 0, 600.0, &theme, a, f),
            Some("**太字**".to_owned())
        );

        // Bold partial selection returns only selected inner text
        let (a, f) = markdown_selection_points(&lines, "太");
        assert_eq!(
            renderer
                .extract_selected_markdown_source(&mut fonts, &doc, src, 0, 600.0, &theme, a, f),
            Some("太".to_owned())
        );

        // Link selection restores `[リンク](https://example.com)`
        let (a, f) = markdown_selection_points(&lines, "リンク");
        assert_eq!(
            renderer
                .extract_selected_markdown_source(&mut fonts, &doc, src, 0, 600.0, &theme, a, f),
            Some("[リンク](https://example.com)".to_owned())
        );

        // Task list item selection restores `- [ ] タスク`
        let (a, f) = markdown_selection_points(&lines, "タスク");
        assert_eq!(
            renderer
                .extract_selected_markdown_source(&mut fonts, &doc, src, 0, 600.0, &theme, a, f),
            Some("- [ ] タスク".to_owned())
        );

        // Multi-block selection spans across blocks
        let (start, _) = markdown_selection_points(&lines, "見出し");
        let (_, end) = markdown_selection_points(&lines, "タスク");
        let multi = renderer
            .extract_selected_markdown_source(&mut fonts, &doc, src, 0, 600.0, &theme, start, end)
            .expect("multi-block slice");
        assert!(multi.starts_with("## 見出し"), "got {multi:?}");
        assert!(multi.ends_with("タスク"), "got {multi:?}");

        // Chunked Markdown offset shifts into the full document buffer
        let prefix = "# 前の章\n\n";
        let full = format!("{prefix}{src}");
        let (a, f) = markdown_selection_points(&lines, "太字");
        assert_eq!(
            renderer.extract_selected_markdown_source(
                &mut fonts,
                &doc,
                &full,
                prefix.len(),
                600.0,
                &theme,
                a,
                f,
            ),
            Some("**太字**".to_owned())
        );
    }
}
