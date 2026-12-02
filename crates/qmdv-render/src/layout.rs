//! Document layout: turns a [`Document`] into vertically stacked visual lines
//! with styled text fragments and glyph rasterization keys.
//!
//! The layout is virtual-scrolling aware: only blocks overlapping the
//! requested viewport range are shaped. Blocks outside the range use cached
//! measurements where available and cheap estimates otherwise. Off-screen
//! blocks are never skipped from the *height accumulation*, so the total
//! document height (and the scroll bar) stays stable while scrolling.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Wrap};
use qmdv_core::doc::{AlertKind, Align, Block, BlockKind, Document, Inline};
use qmdv_core::lines::LineSource;
use qmdv_highlight::{HighlightJob, Highlighter};

use crate::code::{shape_code_row, CodeRowSpec, TAB_WIDTH};
use crate::fonts::Fonts;
use crate::image_cache::DecodedImage;
use crate::math::{self, MathRequest};
use crate::media::{resolve_source, ImageRequest, ImageSource, MediaContext};
use crate::mermaid::{self, MermaidRequest};
use crate::theme::{Color, Theme};

/// Horizontal indent applied per list/quote nesting level, in logical pixels.
const INDENT_STEP: f32 = 24.0;

/// Indent step for the current physical font size.
///
/// `Theme::base_font_size` is in physical pixels (settings x zoom x DPI), so
/// the nesting indent must follow it. Without this, 200% windows keep a 24px
/// indent under a 36-48px body font, and list numbers / checkboxes overlap the
/// body text.
fn indent_step(theme: &Theme) -> f32 {
    INDENT_STEP * (theme.base_font_size / 16.0).clamp(0.5, 4.0)
}
/// Vertical overscan (extra margin) applied around the viewport.
const OVERSCAN_LINES: f32 = 2.0;
/// Padding around a block-level image.
const IMAGE_PAD: f32 = 4.0;
/// Placeholder size used when no media context is available (headless tests).
const DEFAULT_IMAGE_WIDTH: f32 = 320.0;
const DEFAULT_IMAGE_HEIGHT: f32 = 180.0;
/// Cap the rendered height so an extremely tall image cannot consume the
/// whole LRU budget (and the document stays navigable).
const MAX_IMAGE_HEIGHT: f32 = 4096.0;
/// Largest Markdown code block that is prepared for highlighting. Bigger
/// blocks stay plain rather than walking megabytes on the UI thread.
const MAX_HIGHLIGHTED_BLOCK_BYTES: usize = 512 * 1024;
/// Code blocks above this size keep only checkpoints and highlight the visible
/// rows on demand instead of storing every line's spans.
const MAX_FULL_BLOCK_BYTES: usize = 128 * 1024;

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
    /// Integer pixel X position in document logical coordinates.
    pub x: i32,
    /// Integer pixel Y position in document logical coordinates.
    pub y: i32,
    pub color: Color,
    /// Advance width in logical pixels (for strikethrough).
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
    /// An `http(s)` URL; remote images are never fetched.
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

/// A list-marker (bullet / number / checkbox) attached to the first visual
/// line of a list item.
#[derive(Debug, Clone)]
pub struct Marker {
    pub text: String,
    pub x: f32,
    pub glyphs: Vec<Glyph>,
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
struct Run {
    text: String,
    style: TextStyle,
    link: Option<String>,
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
}

impl LayoutKey {
    pub fn new(width: f32, theme: &Theme) -> Self {
        Self {
            width,
            base_font_size: theme.base_font_size,
            font_weight: theme.font_weight,
            line_height_factor: theme.line_height_factor,
            margin: theme.margin,
            block_gap: theme.block_gap,
            heading_scale: theme.heading_scale,
        }
    }
}

/// Per-block height cache keyed by [`Block::id`].
///
/// `estimated` heights are valid for one [`LayoutKey`] (width / font metrics);
/// `measured` heights are overwritten whenever a block is actually shaped.
#[derive(Debug, Default)]
pub struct HeightCache {
    key: Option<LayoutKey>,
    /// Number of blocks the cached data was built for (guards accidental reuse
    /// across different documents).
    slots: usize,
    estimates: Vec<f32>,
    measured: Vec<Option<f32>>,
    total: Option<f32>,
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
        let key = LayoutKey::new(width, theme);
        let slots = doc.block_slot_count();
        if self.key.as_ref() == Some(&key) && self.slots == slots && self.slots > 0 {
            return;
        }
        self.key = Some(key);
        self.total = None;
        self.estimates = estimate_all(doc, content_width(width, theme), theme, media);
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
    }

    fn estimate(&self, id: usize) -> f32 {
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
    fn set_measured(&mut self, id: usize, height: f32) {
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
        self.prepare(doc, width, theme, media);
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
    entries: HashMap<usize, CachedBlock>,
}

#[derive(Debug)]
struct CachedBlock {
    lang: String,
    text_len: usize,
    /// Identity of the source slice. The AST is immutable while a tab is open,
    /// so an unchanged pointer + length means the content cannot have changed
    /// and the full-content hash can be skipped on every frame.
    text_ptr: usize,
    /// Full content hash; two blocks in the same container can share `lang`
    /// and even the same length, so length alone is not a safe cache key.
    content_hash: u64,
    dark: bool,
    source: Arc<LineSource>,
    job: Option<Arc<HighlightJob>>,
    attempted: bool,
}

/// Upper bound on cached code blocks. Each entry keeps a copy of the block
/// source, so a document full of small fences must not grow the cache without
/// bound while scrolling.
const MAX_CACHED_CODE_BLOCKS: usize = 256;

fn content_hash(text: &str) -> u64 {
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

    fn highlight_for(
        &mut self,
        block_id: usize,
        text: &str,
        lang: &str,
        dark: bool,
    ) -> (Arc<LineSource>, Option<Arc<HighlightJob>>) {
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
                    source: Arc::new(LineSource::from_text(text)),
                    job: None,
                    attempted: false,
                },
            );
        }
        let entry = self.entries.get_mut(&block_id).expect("inserted above");
        if entry.lang != lang || entry.dark != dark {
            entry.lang = lang.to_owned();
            entry.dark = dark;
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
                    TAB_WIDTH,
                );
                entry.job = Some(Arc::new(job));
            }
        }
        (entry.source.clone(), entry.job.clone())
    }
}

/// Layout context threaded through recursive layout calls.
struct Ctx<'a> {
    fonts: &'a mut Fonts,
    theme: &'a Theme,
    y_range: Range<f32>,
    cache: &'a mut HeightCache,
    /// Syntax highlighting for code blocks (loaded lazily).
    code_styles: &'a mut CodeBlockStyles,
    /// Image resolution context (None in headless tests without media).
    media: Option<&'a MediaContext>,
    /// Image decode jobs discovered during this pass.
    image_requests: &'a mut Vec<ImageRequest>,
    /// mermaid.js (WebView) render jobs discovered during this pass.
    mermaid_requests: &'a mut Vec<MermaidRequest>,
    /// KaTeX (WebView) render jobs discovered during this pass.
    math_requests: &'a mut Vec<MathRequest>,
    /// Ordinal (index into `Document::blocks`) of the top-level block, shared
    /// by every nested line (for search highlighting).
    block: usize,
    /// Next logical-line group id within the current block (see
    /// [`Line::logical`]). Starts at 1 so `0` can mean "no group".
    next_logical: u32,
    /// Logical id of the last non-empty hard-break segment shaped by the most
    /// recent [`shape_runs_all`] call. `None` when the input ended at an
    /// explicit hard break, so a continuation starts a fresh group.
    last_logical: Option<u32>,
}

impl Ctx<'_> {
    /// Allocate a fresh logical-line group id.
    fn take_logical(&mut self) -> u32 {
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
struct Area {
    x: f32,
    y: f32,
    width: f32,
}

/// Text shaping parameters for a block.
#[derive(Debug, Clone, Copy)]
struct TextSpec {
    font_size: f32,
    color: Color,
    /// Added to `Theme::font_weight` (headings get a small boost so their
    /// hierarchy stays visible above heavy body weights).
    weight_delta: i16,
}

impl TextSpec {
    fn new(font_size: f32, color: Color) -> Self {
        Self {
            font_size,
            color,
            weight_delta: 0,
        }
    }

    fn heading(font_size: f32, color: Color) -> Self {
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
    let content_width = content_width(width, theme);
    doc.blocks
        .iter()
        .map(|b| estimate_block_height(b, content_width, theme, None))
        .sum()
}

/// Lay out visible blocks, updating the height cache.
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
    cache.prepare(doc, width, theme, media);
    let content_width = content_width(width, theme);
    let overscan = overscan(theme);
    let mut out = Vec::new();
    let mut image_requests = Vec::new();
    let mut mermaid_requests = Vec::new();
    let mut math_requests = Vec::new();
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
                next_logical: 1,
                last_logical: None,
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
    }
}

/// Estimate the height of every block in the document (cheap, no shaping).
fn estimate_all(
    doc: &Document,
    content_width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
) -> Vec<f32> {
    let mut estimates = Vec::new();
    for block in &doc.blocks {
        estimate_into(block, content_width, theme, media, &mut estimates);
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
) -> f32 {
    let estimates = estimate_all(doc, content_width(width, theme), theme, media);
    doc.blocks
        .iter()
        .map(|block| estimates.get(block.id).copied().unwrap_or(0.0))
        .sum()
}

fn content_width(width: f32, theme: &Theme) -> f32 {
    (width - theme.margin * 2.0).max(1.0)
}

fn overscan(theme: &Theme) -> f32 {
    theme.line_height_for(theme.base_font_size) * OVERSCAN_LINES
}

/// Layout a single block, pushing visible lines into `out` and returning the
/// block's real total height (including the inter-block gap).
fn layout_block(ctx: &mut Ctx, block: &Block, area: Area, out: &mut Vec<Line>) -> f32 {
    let content = match &block.kind {
        BlockKind::Heading { level, inlines, .. } => {
            let font_size = ctx.theme.heading_font_size(*level);
            shape_runs(
                ctx,
                &flatten(inlines),
                area,
                TextSpec::heading(font_size, ctx.theme.heading),
                out,
            )
        }
        BlockKind::Paragraph { inlines, align } => layout_paragraph(
            ctx,
            inlines,
            *align,
            area,
            TextSpec::new(ctx.theme.base_font_size, ctx.theme.text),
            out,
        ),
        BlockKind::List {
            ordered,
            start,
            items,
        } => layout_list(ctx, *ordered, *start, items, area, out),
        BlockKind::Quote { kind, blocks } => layout_quote(ctx, *kind, blocks, area, out),
        BlockKind::Details {
            summary,
            blocks,
            open,
        } => layout_details(ctx, block.id, summary, blocks, *open, area, out),
        BlockKind::CodeBlock {
            text,
            lang,
            filename,
        } => layout_code_block(ctx, block.id, text, lang, filename.as_deref(), area, out),
        BlockKind::MathBlock { tex } => layout_display_math(ctx, tex, Align::Center, area, out),
        BlockKind::Mermaid { source } => layout_mermaid(ctx, block.id, source, area, out),
        BlockKind::Rule => {
            let height = ctx.theme.line_height_for(ctx.theme.base_font_size);
            push_line(
                out,
                Line {
                    y: area.y,
                    height,
                    x: area.x,
                    block: ctx.block,
                    fragments: Vec::new(),
                    background: None,
                    left_bars: Vec::new(),
                    rule: true,
                    marker: None,
                    decorations: Vec::new(),
                    details: None,
                    image: None,
                    maths: Vec::new(),
                    source_row: None,
                    logical: 0,
                    soft_break: false,
                    x_range: None,
                    code_copy: None,
                },
                &ctx.y_range,
            );
            height
        }
        BlockKind::RawHtml { text } => shape_plain_text(
            ctx,
            text,
            area,
            TextSpec::new(ctx.theme.base_font_size, ctx.theme.text),
            out,
        ),
        BlockKind::Table {
            alignments,
            header,
            rows,
        } => layout_table(ctx, alignments, header, rows, area, out),
    };
    content + ctx.theme.block_gap
}

/// Layout a paragraph, splitting block-level images and formulas out of the
/// text flow. Inline formulas are appended to the preceding text line (baseline
/// aligned) when they fit; display formulas get their own centred line.
fn layout_paragraph(
    ctx: &mut Ctx,
    inlines: &[Inline],
    align: Align,
    area: Area,
    spec: TextSpec,
    out: &mut Vec<Line>,
) -> f32 {
    let mut y = area.y;
    // Track the logical group that continues across inline formulas. A hard
    // break ends it (`ctx.last_logical == None`), so the next piece starts a
    // fresh group instead of reusing an id from the previous source line.
    let mut current_logical: Option<u32> = None;
    let mut start = 0usize;
    let mut index = 0usize;
    while index < inlines.len() {
        match &inlines[index] {
            Inline::Image(image) => {
                if index > start {
                    let runs = flatten(&inlines[start..index]);
                    y += shape_paragraph_text(
                        ctx,
                        &runs,
                        area,
                        y,
                        spec,
                        align,
                        &mut current_logical,
                        out,
                    );
                }
                y += layout_image(
                    ctx,
                    &image.url,
                    &image.alt,
                    image.width,
                    image.height,
                    align,
                    Area {
                        x: area.x,
                        y,
                        width: area.width,
                    },
                    out,
                );
                // The image is its own logical unit; text on either side must
                // not be joined into one triple-click/copy group.
                current_logical = None;
                start = index + 1;
                index += 1;
            }
            Inline::Math(math) if math.display => {
                if index > start {
                    let runs = flatten(&inlines[start..index]);
                    y += shape_paragraph_text(
                        ctx,
                        &runs,
                        area,
                        y,
                        spec,
                        align,
                        &mut current_logical,
                        out,
                    );
                }
                y += layout_display_math(
                    ctx,
                    &math.tex,
                    align,
                    Area {
                        x: area.x,
                        y,
                        width: area.width,
                    },
                    out,
                );
                // A display formula is a block of its own; the following text
                // is a new logical group.
                current_logical = None;
                start = index + 1;
                index += 1;
            }
            Inline::Math(math) => {
                let had_text = index > start;
                if had_text {
                    let runs = flatten(&inlines[start..index]);
                    y += shape_paragraph_text(
                        ctx,
                        &runs,
                        area,
                        y,
                        spec,
                        align,
                        &mut current_logical,
                        out,
                    );
                }
                let next = inlines[index + 1..]
                    .iter()
                    .position(|inline| {
                        matches!(
                            inline,
                            Inline::Image(_) | Inline::Math(_) | Inline::HardBreak
                        )
                    })
                    .map(|offset| index + 1 + offset)
                    .unwrap_or(inlines.len());
                let logical = match current_logical {
                    Some(id) => id,
                    None => ctx.take_logical(),
                };
                let (advance, consumed) = layout_inline_math(
                    ctx,
                    &math.tex,
                    &inlines[index + 1..next],
                    Area {
                        x: area.x,
                        y,
                        width: area.width,
                    },
                    spec,
                    // Attach only when the preceding content stayed on the
                    // same logical line. A hard break clears `current_logical`
                    // so the formula starts on the next line instead of being
                    // glued to the line before the break.
                    current_logical.is_some(),
                    logical,
                    out,
                );
                y += advance;
                // An attached tail always shares this formula's logical group.
                // A tail that could not be attached (a hard break or a wide
                // formula) is reprocessed by the outer loop, which assigns the
                // next group id itself.
                current_logical = Some(logical);
                start = index + 1 + consumed;
                index = start;
            }
            _ => index += 1,
        }
    }
    if start < inlines.len() {
        let runs = flatten(&inlines[start..]);
        y += shape_paragraph_text(ctx, &runs, area, y, spec, align, &mut current_logical, out);
    }
    y - area.y
}

/// Shape one stretch of paragraph text, carrying the logical group id across
/// the inline formulas that split the paragraph.
#[allow(clippy::too_many_arguments)]
fn shape_paragraph_text(
    ctx: &mut Ctx,
    runs: &[Run],
    area: Area,
    y: f32,
    spec: TextSpec,
    align: Align,
    current_logical: &mut Option<u32>,
    out: &mut Vec<Line>,
) -> f32 {
    let advance = shape_runs_aligned(
        ctx,
        runs,
        Area {
            x: area.x,
            y,
            width: area.width,
        },
        spec,
        align,
        *current_logical,
        out,
    );
    // `shape_runs_all` records whether the stretch ended at a hard break.
    *current_logical = ctx.last_logical;
    advance
}

/// Build an empty visual line carrying only a formula placement.
fn math_line(
    ctx: &Ctx,
    x: f32,
    y: f32,
    height: f32,
    placement: MathPlacement,
    logical: u32,
) -> Line {
    Line {
        y,
        height,
        x,
        block: ctx.block,
        fragments: Vec::new(),
        background: None,
        left_bars: Vec::new(),
        rule: false,
        marker: None,
        decorations: Vec::new(),
        details: None,
        image: None,
        maths: vec![placement],
        source_row: None,
        logical,
        soft_break: false,
        x_range: None,
        code_copy: None,
    }
}

/// Layout a display formula as a centred, standalone line.
fn layout_display_math(
    ctx: &mut Ctx,
    tex: &str,
    align: Align,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let base = ctx.theme.base_font_size;
    let (raster_w, raster_h, image) = match math::measure_math(ctx.fonts, tex, true, base) {
        Ok(measured) => {
            let (rw, rh) = (measured.raster_width, measured.raster_height);
            match web_math_image(ctx, tex, true, base, rw, rh, area.width, ctx.theme.text) {
                Some(image) => (rw, rh, image),
                None => match math::render_math(
                    ctx.fonts,
                    ctx.media.as_ref().map(|media| &media.images),
                    tex,
                    true,
                    ctx.theme.dark,
                    base,
                    ctx.theme.text,
                ) {
                    Ok(rendered) => (
                        rendered.raster_width().round().max(1.0) as u32,
                        rendered.raster_height().round().max(1.0) as u32,
                        rendered.image,
                    ),
                    Err(_) => return math_text_fallback(ctx, tex, area, out, base),
                },
            }
        }
        Err(_) => {
            // M-2: the Pure Rust parser cannot handle this TeX. While the
            // WebView is available, still ask KaTeX for a raster using a
            // text-width estimate; only fall back to raw TeX when KaTeX is
            // unavailable or has already failed for this key.
            let (rw, rh) = estimate_math_raster(tex, base, area.width, true);
            match web_math_image(ctx, tex, true, base, rw, rh, area.width, ctx.theme.text) {
                Some(image) => (rw, rh, image),
                None => return math_text_fallback(ctx, tex, area, out, base),
            }
        }
    };
    let width = raster_w as f32;
    let height = raster_h as f32;
    let remaining = (area.width - width).max(0.0);
    let offset = match align {
        Align::Right => remaining,
        Align::Left => 0.0,
        _ => remaining * 0.5,
    };
    let line = math_line(
        ctx,
        area.x,
        area.y,
        height,
        MathPlacement {
            x: area.x + offset,
            y: 0.0,
            w: width,
            h: height,
            image: Some(image),
            tex: tex.to_owned(),
            display: true,
        },
        0,
    );
    push_line(out, line, &ctx.y_range);
    height
}

/// Raw-TeX fallback shown when neither engine can render a formula.
fn math_text_fallback(ctx: &mut Ctx, tex: &str, area: Area, out: &mut Vec<Line>, base: f32) -> f32 {
    let runs = vec![Run {
        text: format!("${tex}$"),
        style: TextStyle {
            code: true,
            ..TextStyle::default()
        },
        link: None,
    }];
    shape_runs(ctx, &runs, area, TextSpec::new(base, ctx.theme.text), out)
}

/// Rough reserved box for a formula the Pure Rust parser rejects. The exact
/// value only needs to be stable per `(tex, font size, width)` so the KaTeX
/// cache key and the layout box agree across frames.
fn estimate_math_raster(tex: &str, base: f32, area_width: f32, display: bool) -> (u32, u32) {
    let count = tex.chars().count().min(4096) as f32;
    let per_char = if display { 0.62 } else { 0.56 };
    let max_width = if area_width.is_finite() {
        area_width.max(base * 4.0).min(4096.0)
    } else {
        (base * 40.0).min(4096.0)
    };
    let width = (count * base * per_char)
        .clamp(base * 2.0, max_width)
        .ceil()
        .max(1.0);
    let height = (base * if display { 2.4 } else { 1.8 })
        .ceil()
        .clamp(1.0, 4096.0);
    (width as u32, height as u32)
}

/// Prefer the raster produced by the bundled KaTeX engine inside the shared
/// WebView, queueing a render request when it is not cached yet.
///
/// Returns the cached KaTeX raster when the LRU already holds it. In that case
/// the caller must *not* rasterize the Pure Rust fallback (the 10 MB LRU would
/// otherwise hold both copies and evict itself). `None` means "no WebView
/// raster yet": use the Pure Rust render, unless the request was not even
/// queued (web unavailable / previously failed) — the caller still falls back
/// safely.
#[allow(clippy::too_many_arguments)]
fn web_math_image(
    ctx: &mut Ctx,
    tex: &str,
    display: bool,
    font_px: f32,
    reserved_w: u32,
    reserved_h: u32,
    max_width: f32,
    color: Color,
) -> Option<Arc<DecodedImage>> {
    let shared = ctx.media.as_ref().map(|media| &media.images)?;
    if shared.web_unavailable() {
        return None;
    }
    let key = math::web_math_key(
        tex,
        display,
        font_px,
        reserved_w,
        reserved_h,
        ctx.theme.dark,
    );
    if let Some(image) = shared.cached_math(&key) {
        return Some(image);
    }
    if shared.math_web_failed(&key) {
        return None;
    }
    let max_width = if max_width.is_finite() {
        max_width.max(1.0)
    } else {
        1.0
    };
    let font_px = if font_px.is_finite() {
        font_px.clamp(1.0, 512.0)
    } else {
        1.0
    };
    ctx.math_requests.push(MathRequest {
        key,
        tex: tex.to_owned(),
        display,
        font_px,
        max_width,
        width: reserved_w,
        height: reserved_h,
        color,
        dark: ctx.theme.dark,
    });
    None
}

/// Layout a Mermaid diagram as a centred, standalone block.
///
/// Parsing/layout and the Pure Rust fallback raster are synchronous (cheap and
/// deterministic), so the block height is final on the first frame. A request
/// for the bundled mermaid.js engine (OS WebView → SVG) is queued as well; when
/// that SVG raster lands in the shared LRU under [`mermaid::svg_mermaid_key`]
/// the next frame uses it, keeping the reserved box exactly.
fn layout_mermaid(
    ctx: &mut Ctx,
    block_id: usize,
    source: &str,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let base = ctx.theme.base_font_size;
    let shared = ctx.media.as_ref().map(|media| &media.images);
    let mut image = None;
    let (width, height) = match mermaid::measure_mermaid(ctx.fonts, source, base, area.width) {
        Ok(measured) => {
            let raster_width = measured.raster_width;
            let raster_height = measured.raster_height;
            let key = mermaid::svg_mermaid_key(source, raster_width, raster_height, ctx.theme.dark);
            if let Some(cached) = shared.and_then(|images| images.cached_mermaid(&key)) {
                // C-5: the mermaid.js raster wins; skip the Pure Rust raster
                // (and its LRU insertion) entirely.
                image = Some(cached);
            } else {
                match mermaid::render_mermaid(
                    ctx.fonts, shared, source, ctx.theme, base, area.width,
                ) {
                    Ok(rendered) => {
                        image = Some(rendered.image);
                        if let Some(images) = shared {
                            if !images.web_unavailable() && !images.mermaid_web_failed(&key) {
                                ctx.mermaid_requests.push(MermaidRequest {
                                    key,
                                    source: source.to_owned(),
                                    width: raster_width,
                                    height: raster_height,
                                    dark: ctx.theme.dark,
                                });
                            }
                        }
                    }
                    Err(reason) => {
                        return mermaid_code_fallback(ctx, block_id, source, area, out, &reason)
                    }
                }
            }
            (raster_width as f32, raster_height as f32)
        }
        Err(reason) => {
            // M-2: the Pure Rust engine does not understand this diagram
            // (`gitGraph`, `mindmap`, …). While the WebView is available, ask
            // mermaid.js for it using a default reserved box instead of falling
            // back to a code block immediately.
            let default_width = area.width.clamp(160.0, 640.0).ceil().max(1.0);
            let default_height = 260.0f32;
            let raster_width = default_width as u32;
            let raster_height = default_height as u32;
            let key = mermaid::svg_mermaid_key(source, raster_width, raster_height, ctx.theme.dark);
            let Some(images) = shared else {
                return mermaid_code_fallback(ctx, block_id, source, area, out, &reason);
            };
            if let Some(cached) = images.cached_mermaid(&key) {
                image = Some(cached);
            } else if images.web_unavailable() || images.mermaid_web_failed(&key) {
                return mermaid_code_fallback(ctx, block_id, source, area, out, &reason);
            } else {
                ctx.mermaid_requests.push(MermaidRequest {
                    key,
                    source: source.to_owned(),
                    width: raster_width,
                    height: raster_height,
                    dark: ctx.theme.dark,
                });
            }
            (default_width, default_height)
        }
    };

    let offset = ((area.width - width) * 0.5).max(0.0);
    let line = Line {
        y: area.y,
        height,
        x: area.x,
        block: ctx.block,
        fragments: Vec::new(),
        background: None,
        left_bars: Vec::new(),
        rule: false,
        marker: None,
        decorations: Vec::new(),
        details: None,
        image: Some(ImagePlacement {
            x: area.x + offset,
            y: 0.0,
            w: width,
            h: height,
            image,
            alt: String::new(),
            state: ImageState::Ready,
        }),
        maths: Vec::new(),
        source_row: None,
        logical: ctx.take_logical(),
        soft_break: false,
        x_range: None,
        code_copy: None,
    };
    push_line(out, line, &ctx.y_range);
    height
}

/// Highlighted `mermaid` code block + one reason line, used when neither engine
/// can draw a diagram.
fn mermaid_code_fallback(
    ctx: &mut Ctx,
    block_id: usize,
    source: &str,
    area: Area,
    out: &mut Vec<Line>,
    reason: &str,
) -> f32 {
    let base = ctx.theme.base_font_size;
    let height = layout_code_block(ctx, block_id, source, "mermaid", None, area, out);
    let runs = vec![Run {
        text: format!("Mermaid: {reason}"),
        style: TextStyle::default(),
        link: None,
    }];
    let error_height = shape_runs(
        ctx,
        &runs,
        Area {
            x: area.x,
            y: area.y + height,
            width: area.width,
        },
        TextSpec::new((base * 0.9).max(8.0), ctx.theme.alert_caution),
        out,
    );
    height + error_height
}

/// Place an inline formula. Returns how much extra vertical space was used
/// beyond the already-laid text.
#[allow(clippy::too_many_arguments)]
fn layout_inline_math(
    ctx: &mut Ctx,
    tex: &str,
    tail: &[Inline],
    area: Area,
    spec: TextSpec,
    allow_attach: bool,
    logical: u32,
    out: &mut Vec<Line>,
) -> (f32, usize) {
    let pad = math::MATH_PAD;
    let (raster_w, raster_h, above, below, image) =
        match math::measure_math(ctx.fonts, tex, false, spec.font_size) {
            Ok(measured) => {
                let (rw, rh) = (measured.raster_width, measured.raster_height);
                match web_math_image(
                    ctx,
                    tex,
                    false,
                    spec.font_size,
                    rw,
                    rh,
                    area.width,
                    spec.color,
                ) {
                    Some(image) => (rw, rh, measured.height, measured.depth, image),
                    None => match math::render_math(
                        ctx.fonts,
                        ctx.media.as_ref().map(|media| &media.images),
                        tex,
                        false,
                        ctx.theme.dark,
                        spec.font_size,
                        spec.color,
                    ) {
                        Ok(rendered) => (
                            rendered.raster_width().round().max(1.0) as u32,
                            rendered.raster_height().round().max(1.0) as u32,
                            rendered.height,
                            rendered.depth,
                            rendered.image,
                        ),
                        Err(_) => {
                            let runs = vec![Run {
                                text: format!("${tex}$"),
                                style: TextStyle {
                                    code: true,
                                    ..TextStyle::default()
                                },
                                link: None,
                            }];
                            return (
                                shape_runs_with_logical(ctx, &runs, area, spec, logical, out),
                                0,
                            );
                        }
                    },
                }
            }
            Err(_) => {
                // M-2: unsupported by the Pure Rust parser; try KaTeX with an
                // estimated box and only show raw TeX if that fails too.
                let (rw, rh) = estimate_math_raster(tex, spec.font_size, area.width, false);
                match web_math_image(
                    ctx,
                    tex,
                    false,
                    spec.font_size,
                    rw,
                    rh,
                    area.width,
                    spec.color,
                ) {
                    Some(image) => (rw, rh, spec.font_size * 0.8, spec.font_size * 0.3, image),
                    None => {
                        let runs = vec![Run {
                            text: format!("${tex}$"),
                            style: TextStyle {
                                code: true,
                                ..TextStyle::default()
                            },
                            link: None,
                        }];
                        return (
                            shape_runs_with_logical(ctx, &runs, area, spec, logical, out),
                            0,
                        );
                    }
                }
            }
        };
    let width = raster_w as f32;
    let height = raster_h as f32;
    let gap = spec.font_size * 0.25;

    let mut placed = false;
    let mut line_index = 0usize;
    let mut baseline = area.y;
    let mut right = area.x;
    let mut bottom = area.y;

    if allow_attach {
        if let Some(index) = out.len().checked_sub(1) {
            let line = &out[index];
            if line.block == ctx.block
                && line.image.is_none()
                && (line.y + line.height - area.y).abs() < 1.0
            {
                let glyph_right = line
                    .fragments
                    .iter()
                    .flat_map(|fragment| fragment.glyphs.iter())
                    .map(|glyph| glyph.x as f32 + glyph.w)
                    .fold(line.x, f32::max);
                // M-7: consecutive formulas (`$a$$b$`) must not overlap; the
                // right edge has to include any formula already on the line.
                let math_right = line
                    .maths
                    .iter()
                    .map(|placement| placement.x + placement.w)
                    .fold(line.x, f32::max);
                let line_right = glyph_right.max(math_right);
                let line_baseline = line.y + line.height * 0.78;
                if line_right + gap + width <= area.x + area.width {
                    let math_x = line_right + gap;
                    let top = line_baseline - above - pad;
                    // M-7: a tall formula must grow the line downwards, not
                    // move its top into the previous line. Shift the existing
                    // content down so the formula's top starts at `line.y`.
                    let shift = (line.y - top).max(0.0);
                    let effective_baseline = line_baseline + shift;
                    let old_bottom = line.y + line.height + shift;
                    let new_bottom = old_bottom
                        .max(effective_baseline + below + pad)
                        .max(top + shift + height);
                    let line = &mut out[index];
                    if shift > 0.0 {
                        shift_line(line, 0.0, shift);
                    }
                    line.height = new_bottom - line.y;
                    line.maths.push(MathPlacement {
                        x: math_x,
                        y: top + shift - line.y,
                        w: width,
                        h: height,
                        image: Some(image.clone()),
                        tex: tex.to_owned(),
                        display: false,
                    });
                    placed = true;
                    line_index = index;
                    baseline = effective_baseline;
                    right = math_x + width;
                    bottom = new_bottom;
                }
            }
        }
    }

    if !placed {
        let before = out.len();
        let line = math_line(
            ctx,
            area.x,
            area.y,
            height,
            MathPlacement {
                x: area.x,
                y: 0.0,
                w: width,
                h: height,
                image: Some(image),
                tex: tex.to_owned(),
                display: false,
            },
            logical,
        );
        push_line(out, line, &ctx.y_range);
        if out.len() > before {
            placed = true;
            line_index = out.len() - 1;
        }
        baseline = area.y + pad + above;
        right = area.x + width;
        bottom = area.y + height;
    }

    // Continue the following text on the same line when it fits. This keeps
    // prose such as "日本語 $x$ 日本語" on one line instead of forcing every
    // post-formula run onto a new line.
    let mut consumed = 0usize;
    if placed && !tail.is_empty() {
        let remaining = area.x + area.width - (right + gap);
        if remaining > spec.font_size * 4.0 {
            let runs = flatten(tail);
            if !runs.is_empty() {
                let (mut lines, _) = shape_runs_all(
                    ctx,
                    &runs,
                    Area {
                        x: area.x,
                        y: out[line_index].y,
                        width: remaining,
                    },
                    spec,
                    Some(logical),
                );
                if lines.len() == 1 && !runs.iter().any(|run| run.text.contains('\n')) {
                    if let Some(mut tail_line) = lines.pop() {
                        let tail_baseline = tail_line.y + tail_line.height * 0.78;
                        shift_line(
                            &mut tail_line,
                            right + gap - area.x,
                            baseline - tail_baseline,
                        );
                        let line = &mut out[line_index];
                        let old_bottom = line.y + line.height;
                        line.fragments.extend(tail_line.fragments);
                        line.decorations.extend(tail_line.decorations);
                        let new_top = line.y.min(tail_line.y);
                        let new_bottom = old_bottom.max(tail_line.y + tail_line.height);
                        line.y = new_top;
                        line.height = new_bottom - new_top;
                        bottom = new_bottom;
                        consumed = tail.len();
                    }
                }
            }
        }
    }

    ((bottom - area.y).max(0.0), consumed)
}

/// Offset a laid-out line's glyphs and decorations in document space.
fn shift_line(line: &mut Line, dx: f32, dy: f32) {
    let dx = dx.round() as i32;
    let dy = dy.round() as i32;
    for fragment in &mut line.fragments {
        for glyph in &mut fragment.glyphs {
            glyph.x += dx;
            glyph.y += dy;
        }
    }
    for decoration in &mut line.decorations {
        decoration.x += dx as f32;
        decoration.y += dy as f32;
    }
    for placement in &mut line.maths {
        placement.x += dx as f32;
        placement.y += dy as f32;
    }
    if let Some(marker) = &mut line.marker {
        marker.x += dx as f32;
        for glyph in &mut marker.glyphs {
            glyph.x += dx;
            glyph.y += dy;
        }
    }
}

/// Shape runs and apply paragraph alignment (`<p align>`, `<center>`).
fn shape_runs_aligned(
    ctx: &mut Ctx,
    runs: &[Run],
    area: Area,
    spec: TextSpec,
    align: Align,
    fixed_logical: Option<u32>,
    out: &mut Vec<Line>,
) -> f32 {
    let (mut lines, total) = shape_runs_all(ctx, runs, area, spec, fixed_logical);
    if align != Align::None {
        for line in &mut lines {
            if let Some((left, right)) = line_content_bounds(line) {
                let remaining = (area.width - (right - left)).max(0.0);
                let offset = match align {
                    Align::Center => remaining * 0.5,
                    Align::Right => remaining,
                    _ => 0.0,
                };
                let target = area.x + offset;
                shift_line_x(line, (target - left).round());
            }
        }
    }
    for line in lines {
        push_line(out, line, &ctx.y_range);
    }
    total
}

/// Layout a `<details>` disclosure block.
fn layout_details(
    ctx: &mut Ctx,
    block_id: usize,
    summary: &[Inline],
    blocks: &[Block],
    open: bool,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let marker_text = if open { "\u{25be} " } else { "\u{25b8} " };
    let marker_len = marker_text.len();
    let mut runs = vec![Run {
        text: marker_text.to_owned(),
        style: TextStyle::default(),
        link: None,
    }];
    runs.extend(flatten(summary));
    let (mut lines, summary_height) = shape_runs_all(
        ctx,
        &runs,
        area,
        TextSpec::new(ctx.theme.base_font_size, ctx.theme.text),
        None,
    );
    let marker_color = ctx.theme.details_marker;
    // Only the leading marker glyphs of the first line carry the marker color:
    // the summary text itself must keep the normal text color even when it
    // starts with the same text on later wrapped lines.
    if let Some(line) = lines.first_mut() {
        line.details = Some(block_id);
        if let Some(fragment) = line.fragments.first_mut() {
            for glyph in &mut fragment.glyphs {
                if glyph.byte < marker_len {
                    glyph.color = marker_color;
                }
            }
        }
    }
    for line in lines.iter_mut().skip(1) {
        line.details = Some(block_id);
    }
    for line in lines {
        push_line(out, line, &ctx.y_range);
    }
    if !open {
        return summary_height;
    }
    let inner_width = (area.width - indent_step(ctx.theme)).max(1.0);
    let inner = layout_blocks(
        ctx,
        blocks,
        Area {
            x: area.x + indent_step(ctx.theme),
            y: area.y + summary_height,
            width: inner_width,
        },
        out,
    );
    summary_height + inner
}

/// Resolved layout information for one image.
struct ImageMetrics {
    width: f32,
    height: f32,
    state: ImageState,
    image: Option<Arc<DecodedImage>>,
    request: Option<ImageRequest>,
}

/// Resolve an image source to its final display size and cached pixels.
///
/// Header probing is synchronous (cheap); pixel decoding is requested through
/// the shared cache and performed on a worker thread by the app.
fn image_metrics(
    media: Option<&MediaContext>,
    url: &str,
    width_attr: Option<u32>,
    height_attr: Option<u32>,
    content_width: f32,
    request: bool,
) -> ImageMetrics {
    let content_width = content_width.max(1.0);
    let placeholder = |state: ImageState| ImageMetrics {
        width: content_width.clamp(1.0, DEFAULT_IMAGE_WIDTH),
        height: DEFAULT_IMAGE_HEIGHT,
        state,
        image: None,
        request: None,
    };
    let Some(media) = media else {
        return placeholder(ImageState::Unsupported);
    };
    let source = resolve_source(url, &media.base_dir);
    let natural = match &source {
        ImageSource::Local(_) => match media.images.probe(&source) {
            Ok((width, height)) => (width as f32, height as f32),
            Err(_) => {
                let mut metrics = placeholder(ImageState::Error);
                metrics.width = content_width.clamp(1.0, DEFAULT_IMAGE_WIDTH);
                metrics.height = DEFAULT_IMAGE_HEIGHT;
                return metrics;
            }
        },
        ImageSource::Remote(_) => {
            return ImageMetrics {
                width: content_width.clamp(1.0, 480.0),
                height: 200.0,
                state: ImageState::Remote,
                image: None,
                request: None,
            };
        }
        ImageSource::Data(_) => return placeholder(ImageState::Unsupported),
        ImageSource::Invalid => return placeholder(ImageState::Error),
    };

    let (mut width, mut height) = match (width_attr, height_attr) {
        (Some(width), Some(height)) => (width as f32, height as f32),
        (Some(width), None) => {
            let width = width as f32;
            (width, width * natural.1 / natural.0.max(1.0))
        }
        (None, Some(height)) => {
            let height = height as f32;
            (height * natural.0 / natural.1.max(1.0), height)
        }
        (None, None) => (natural.0, natural.1),
    };
    if width > content_width {
        let scale = content_width / width.max(1.0);
        width *= scale;
        height *= scale;
    }
    if height > MAX_IMAGE_HEIGHT {
        let scale = MAX_IMAGE_HEIGHT / height.max(1.0);
        width *= scale;
        height *= scale;
    }
    // Keep a single image comfortably inside the shared 10 MB budget
    // (~2.5 megapixels of RGBA data).
    const MAX_DISPLAY_PIXELS: f32 = 2_500_000.0;
    if width * height > MAX_DISPLAY_PIXELS {
        let scale = (MAX_DISPLAY_PIXELS / (width * height)).sqrt();
        width *= scale;
        height *= scale;
    }
    let width = width.round().clamp(1.0, 100_000.0);
    let height = height.round().clamp(1.0, 100_000.0);
    let key = match media.images.key_for(&source, width as u32, height as u32) {
        Ok(key) => key,
        Err(_) => {
            return ImageMetrics {
                width,
                height,
                state: ImageState::Error,
                image: None,
                request: None,
            };
        }
    };
    if let Some(image) = media.images.cached(&key) {
        return ImageMetrics {
            width,
            height,
            state: ImageState::Ready,
            image: Some(image),
            request: None,
        };
    }
    if media.images.failure(&key).is_some() {
        return ImageMetrics {
            width,
            height,
            state: ImageState::Error,
            image: None,
            request: None,
        };
    }
    let request = request
        .then(|| {
            media
                .images
                .request_decode(&source, width as u32, height as u32)
        })
        .flatten();
    ImageMetrics {
        width,
        height,
        state: ImageState::Loading,
        image: None,
        request,
    }
}

/// Reserve one visual line for a block-level image (placeholder or pixels).
#[allow(clippy::too_many_arguments)]
fn layout_image(
    ctx: &mut Ctx,
    url: &str,
    alt: &str,
    width_attr: Option<u32>,
    height_attr: Option<u32>,
    align: Align,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let metrics = image_metrics(ctx.media, url, width_attr, height_attr, area.width, true);
    if let Some(request) = metrics.request {
        ctx.image_requests.push(request);
    }
    // Honour `<p align>` / `<center>` for block images as well.
    let offset = match align {
        Align::Center => ((area.width - metrics.width) * 0.5).max(0.0),
        Align::Right => (area.width - metrics.width).max(0.0),
        _ => 0.0,
    };
    let image_x = area.x + offset;
    let line_height = metrics.height + IMAGE_PAD * 2.0;
    let mut fragments = Vec::new();
    if metrics.image.is_none() {
        let caption = image_caption(metrics.state, alt);
        if !caption.is_empty() {
            let runs = vec![Run {
                text: caption,
                style: TextStyle::default(),
                link: None,
            }];
            let (mut lines, _) = shape_runs_all(
                ctx,
                &runs,
                Area {
                    x: image_x + IMAGE_PAD,
                    y: area.y + IMAGE_PAD,
                    width: (metrics.width - IMAGE_PAD * 2.0).max(1.0),
                },
                TextSpec::new(ctx.theme.base_font_size * 0.9, ctx.theme.image_text),
                None,
            );
            if let Some(line) = lines.first_mut() {
                fragments = std::mem::take(&mut line.fragments);
            }
        }
    }
    let border = ctx.theme.image_border;
    let decorations = vec![
        Decoration::fill(image_x, 0.0, metrics.width, line_height, ctx.theme.image_bg),
        Decoration::fill(image_x, 0.0, metrics.width, 1.0, border),
        Decoration::fill(image_x, line_height - 1.0, metrics.width, 1.0, border),
        Decoration::fill(image_x, 0.0, 1.0, line_height, border),
        Decoration::fill(image_x + metrics.width - 1.0, 0.0, 1.0, line_height, border),
    ];
    let placement = ImagePlacement {
        x: image_x,
        y: IMAGE_PAD,
        w: metrics.width,
        h: metrics.height,
        image: metrics.image,
        alt: alt.to_owned(),
        state: metrics.state,
    };
    push_line(
        out,
        Line {
            y: area.y,
            height: line_height,
            x: image_x,
            block: ctx.block,
            fragments,
            background: None,
            left_bars: Vec::new(),
            rule: false,
            marker: None,
            decorations,
            details: None,
            image: Some(placement),
            maths: Vec::new(),
            source_row: None,
            logical: ctx.take_logical(),
            soft_break: false,
            x_range: None,
            code_copy: None,
        },
        &ctx.y_range,
    );
    line_height
}

fn image_caption(state: ImageState, alt: &str) -> String {
    let alt = truncate_text(alt, 200);
    let suffix = match state {
        ImageState::Loading => {
            return if alt.is_empty() {
                "画像を読み込み中…".to_owned()
            } else {
                alt
            };
        }
        ImageState::Ready => return alt,
        ImageState::Error => "画像を読み込めません",
        ImageState::Remote => "リモート画像は未対応",
        ImageState::Unsupported => "この画像形式は未対応",
    };
    if alt.is_empty() {
        suffix.to_owned()
    } else {
        format!("{alt}（{suffix}）")
    }
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (count, ch) in text.chars().enumerate() {
        if count >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Layout a list, virtualizing across items using height estimates.
fn layout_list(
    ctx: &mut Ctx,
    ordered: bool,
    start: u64,
    items: &[qmdv_core::doc::ListItem],
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let indent = indent_step(ctx.theme);
    let item_x = area.x + indent;
    let item_width = (area.width - indent).max(1.0);
    let overscan = overscan(ctx.theme);
    let mut cur_y = area.y;
    let mut number = start;
    for item in items {
        let known: f32 = item.blocks.iter().map(|b| ctx.cache.height(b.id)).sum();
        // Never `break`: remaining items still contribute their height.
        if cur_y + known < ctx.y_range.start - overscan || cur_y > ctx.y_range.end + overscan {
            cur_y += known;
            number += 1;
            continue;
        }
        let before = out.len();
        let h = layout_blocks(
            ctx,
            &item.blocks,
            Area {
                x: item_x,
                y: cur_y,
                width: item_width,
            },
            out,
        );
        // Attach the marker only when the item's *first* visual line was
        // emitted (it may be scrolled above the viewport while later lines
        // are still visible).
        let marker_text = marker_text(ordered, number, item.checked);
        let first_is_item_start = out
            .get(before)
            .is_some_and(|line| (line.y - cur_y).abs() < 0.5);
        if first_is_item_start {
            let marker_color = match item.checked {
                Some(true) => ctx.theme.task_checked,
                Some(false) => ctx.theme.task_unchecked,
                None => ctx.theme.marker,
            };
            let marker = Marker {
                text: marker_text.clone(),
                x: area.x,
                glyphs: shape_marker(
                    ctx,
                    &marker_text,
                    area.x,
                    cur_y,
                    TextSpec::new(ctx.theme.base_font_size, marker_color),
                ),
            };
            if let Some(first) = out.get_mut(before) {
                first.marker = Some(marker);
            }
        }
        cur_y += h;
        number += 1;
    }
    cur_y - area.y
}

/// Layout a block quote / GitHub alert, virtualizing across inner blocks.
fn layout_quote(
    ctx: &mut Ctx,
    kind: AlertKind,
    blocks: &[Block],
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let alert = kind.is_alert();
    let inner_x = area.x + indent_step(ctx.theme);
    let inner_width = (area.width - indent_step(ctx.theme)).max(1.0);
    let before = out.len();
    let mut content_y = area.y;

    if alert {
        let color = ctx.theme.alert_color(kind);
        let mut runs = Vec::new();
        push_run(
            &mut runs,
            alert_icon(kind),
            TextStyle {
                bold: true,
                ..TextStyle::default()
            },
            None,
        );
        push_run(&mut runs, "  ", TextStyle::default(), None);
        push_run(
            &mut runs,
            kind.label(),
            TextStyle {
                bold: true,
                ..TextStyle::default()
            },
            None,
        );
        let font_size = ctx.theme.base_font_size;
        content_y += shape_runs(
            ctx,
            &runs,
            Area {
                x: inner_x,
                y: content_y,
                width: inner_width,
            },
            TextSpec::new(font_size, color),
            out,
        );
    }

    let h = layout_blocks(
        ctx,
        blocks,
        Area {
            x: inner_x,
            y: content_y,
            width: inner_width,
        },
        out,
    );

    let bar = LeftBar {
        x: if alert {
            area.x.max(0.0)
        } else {
            (area.x + 8.0).max(0.0)
        },
        thickness: 4.0,
        color: ctx.theme.alert_color(kind),
    };
    // Muted quote text: recolor normal prose/headings/markers, but keep the
    // distinct link and inline-code colors readable inside quotes. Alerts use
    // the normal text color and only tint the background.
    let quote_text = ctx.theme.quote_text;
    let body = [ctx.theme.text, ctx.theme.heading, ctx.theme.marker];
    let alert_bg = alert.then(|| ctx.theme.alert_bg(kind));
    for line in &mut out[before..] {
        line.left_bars.push(bar);
        if let Some(bg) = alert_bg {
            line.decorations.insert(
                0,
                Decoration::fill(area.x, 0.0, area.width, line.height, bg),
            );
        }
        if alert {
            continue;
        }
        for fragment in &mut line.fragments {
            for glyph in &mut fragment.glyphs {
                if body.contains(&glyph.color) {
                    glyph.color = quote_text;
                }
            }
        }
        if let Some(marker) = &mut line.marker {
            for glyph in &mut marker.glyphs {
                if body.contains(&glyph.color) {
                    glyph.color = quote_text;
                }
            }
        }
    }
    content_y - area.y + h
}

fn alert_icon(kind: AlertKind) -> &'static str {
    match kind {
        AlertKind::Plain | AlertKind::Note => "\u{24d8}", // ⓘ
        AlertKind::Tip => "\u{2605}",                     // ★
        AlertKind::Important => "\u{2757}",               // ❗
        AlertKind::Warning => "\u{26a0}",                 // ⚠
        AlertKind::Caution => "\u{2716}",                 // ✖
    }
}

/// Layout a GFM table: measured column widths, per-cell wrapping, alignment,
/// header background and a GitHub-style cell grid.
fn layout_table(
    ctx: &mut Ctx,
    alignments: &[Align],
    header: &[Vec<Vec<Inline>>],
    rows: &[Vec<Vec<Inline>>],
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let font_size = ctx.theme.base_font_size;
    let line_height = ctx.theme.line_height_for(font_size);
    let pad_x = ctx.theme.table_pad_x();
    let pad_y = ctx.theme.table_pad_y();
    let cols = alignments
        .len()
        .max(header.iter().map(Vec::len).max().unwrap_or(0))
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if cols == 0 {
        return 0.0;
    }

    // Natural width = widest cell in the column + horizontal cell padding.
    // The minimum keeps header text and short body values (numbers, dates)
    // from wrapping when the table has to shrink.
    let mut natural = vec![0.0f32; cols];
    let mut minimums = vec![font_size * 1.5 + pad_x * 2.0; cols];
    for row in header.iter() {
        for (column, cell) in row.iter().enumerate().take(cols) {
            let runs = flatten(cell);
            let width = measure_runs_width(ctx, &runs, font_size) + pad_x * 2.0;
            natural[column] = natural[column].max(width);
            minimums[column] = minimums[column].max(width);
        }
    }
    let short_value = font_size * 6.0 + pad_x * 2.0;
    for row in rows.iter() {
        for (column, cell) in row.iter().enumerate().take(cols) {
            let runs = flatten(cell);
            let width = measure_runs_width(ctx, &runs, font_size) + pad_x * 2.0;
            natural[column] = natural[column].max(width);
            minimums[column] = minimums[column].max(width.min(short_value));
        }
    }
    let widths = table_column_widths_min(&natural, &minimums, area.width);
    let total_width: f32 = widths.iter().sum();
    let table_x = area.x;
    let border = ctx.theme.table_border;
    let header_bg = ctx.theme.table_header_bg;
    let mut column_x = Vec::with_capacity(cols + 1);
    {
        let mut x = table_x;
        column_x.push(x);
        for width in &widths {
            x += *width;
            column_x.push(x);
        }
    }

    let mut cur_y = area.y;
    for (row_index, row) in header.iter().chain(rows.iter()).enumerate() {
        let is_header = row_index < header.len();
        let row_start = cur_y;
        let mut content_height = 0.0f32;
        let mut shaped: Vec<(usize, Vec<Line>)> = Vec::with_capacity(cols);
        for column in 0..cols {
            let inner_width = (widths[column] - pad_x * 2.0).max(1.0);
            let Some(cell) = row.get(column) else {
                continue;
            };
            let mut runs = flatten(cell);
            if is_header {
                for run in &mut runs {
                    run.style.bold = true;
                }
            }
            if runs.is_empty() {
                continue;
            }
            let (mut lines, height) = shape_runs_all(
                ctx,
                &runs,
                Area {
                    x: 0.0,
                    y: row_start + pad_y,
                    width: inner_width,
                },
                TextSpec::new(font_size, ctx.theme.text),
                None,
            );
            let align = alignments.get(column).copied().unwrap_or(Align::None);
            for line in &mut lines {
                if let Some((left, right)) = line_content_bounds(line) {
                    let remaining = (inner_width - (right - left)).max(0.0);
                    let offset = match align {
                        Align::Center => remaining * 0.5,
                        Align::Right => remaining,
                        _ => 0.0,
                    };
                    let target = column_x[column] + pad_x + offset;
                    shift_line_x(line, (target - left).round());
                }
                // The cell's box is what hit testing / link clicks use when
                // several cell lines share the same Y band.
                line.x_range = Some((column_x[column], column_x[column] + widths[column]));
            }
            content_height = content_height.max(height);
            shaped.push((column, lines));
        }

        let row_height = content_height.max(line_height) + pad_y * 2.0;
        let row_bottom = row_start + row_height;
        let before = out.len();
        for (_, lines) in shaped {
            for line in lines {
                push_line(out, line, &ctx.y_range);
            }
        }
        let row_visible = row_bottom >= ctx.y_range.start && row_start <= ctx.y_range.end;
        if out.len() == before && row_visible {
            // Every cell is empty (or none of the shaped rows are visible but
            // the row itself is): keep a row carrier so the background, grid
            // and separator are still painted.
            out.push(Line {
                y: row_start,
                height: row_height,
                x: table_x,
                block: ctx.block,
                fragments: Vec::new(),
                background: None,
                left_bars: Vec::new(),
                rule: false,
                marker: None,
                decorations: Vec::new(),
                details: None,
                image: None,
                maths: Vec::new(),
                source_row: None,
                logical: 0,
                soft_break: false,
                x_range: None,
                code_copy: None,
            });
        }

        // Cell backgrounds and the grid. The first visible line of a row
        // carries the full-row band, vertical edges and (for the table's
        // leading edge) the top separator. The bottom separator is drawn
        // exactly once per row, at the row's real bottom, independent of which
        // column happened to produce the last visible line.
        let total = out.len();
        let visible = total - before;
        for (offset, line) in out[before..total].iter_mut().enumerate() {
            let row_offset = row_start - line.y;
            if is_header && offset == 0 {
                line.decorations.insert(
                    0,
                    Decoration::fill(table_x, row_offset, total_width, row_height, header_bg),
                );
            }
            if offset == 0 {
                for boundary in &column_x {
                    line.decorations.push(Decoration::fill(
                        *boundary, row_offset, 1.0, row_height, border,
                    ));
                }
                // Top separator: only the table's leading edge (each row's
                // bottom edge already separates it from the following row).
                if row_index == 0 {
                    line.decorations.push(Decoration::fill(
                        table_x,
                        row_offset,
                        total_width,
                        1.0,
                        border,
                    ));
                }
            }
            if offset + 1 == visible {
                line.decorations.push(Decoration::fill(
                    table_x,
                    row_bottom - line.y - 1.0,
                    total_width,
                    1.0,
                    border,
                ));
            }
        }

        cur_y = row_bottom;
    }

    cur_y - area.y
}

/// Pure column-width solver for tables.
///
/// `natural` are the content+padding widths, `available` the viewport width.
/// When everything fits the natural widths are kept (GitHub tables do not
/// stretch). Otherwise columns shrink proportionally with a `min` floor; if the
/// floor does not fit either, the result is scaled to the available width.
pub fn table_column_widths(natural: &[f32], available: f32, min: f32) -> Vec<f32> {
    let minimums = vec![min.max(1.0); natural.len()];
    table_column_widths_min(natural, &minimums, available)
}

/// Like [`table_column_widths`], with a per-column minimum width.
pub fn table_column_widths_min(natural: &[f32], minimums: &[f32], available: f32) -> Vec<f32> {
    let count = natural.len();
    if count == 0 {
        return Vec::new();
    }
    let natural: Vec<f32> = natural.iter().map(|w| w.max(0.0)).collect();
    let minimums: Vec<f32> = (0..count)
        .map(|i| minimums.get(i).copied().unwrap_or(1.0).max(0.0))
        .collect();
    let total: f32 = natural.iter().sum();
    let available = available.max(1.0);
    if total <= available {
        return natural;
    }
    let mut widths = vec![0.0f32; count];
    let mut free: Vec<usize> = (0..count).collect();
    loop {
        if free.is_empty() {
            break;
        }
        let free_total: f32 = free.iter().map(|&i| natural[i]).sum();
        let reserved: f32 = (0..count)
            .filter(|index| !free.contains(index))
            .map(|index| minimums[index])
            .sum();
        let budget = (available - reserved).max(0.0);
        if free_total <= 0.0 {
            let each = budget / free.len() as f32;
            for &index in &free {
                widths[index] = each.max(minimums[index]);
            }
            break;
        }
        let scale = budget / free_total;
        let small: Vec<usize> = free
            .iter()
            .copied()
            .filter(|&i| natural[i] * scale < minimums[i])
            .collect();
        if small.is_empty() {
            for &index in &free {
                widths[index] = natural[index] * scale;
            }
            break;
        }
        for &index in &small {
            widths[index] = minimums[index];
        }
        free.retain(|index| !small.contains(index));
    }
    for (index, width) in widths.iter_mut().enumerate() {
        *width = width.max(minimums[index]);
    }
    let sum: f32 = widths.iter().sum();
    if sum > available && sum > 0.0 {
        let scale = available / sum;
        for width in &mut widths {
            *width *= scale;
        }
    }
    widths
}

/// Horizontal extent of the glyphs on a shaped line (document coordinates).
fn line_content_bounds(line: &Line) -> Option<(f32, f32)> {
    let mut left = f32::INFINITY;
    let mut right = f32::NEG_INFINITY;
    for fragment in &line.fragments {
        for glyph in &fragment.glyphs {
            left = left.min(glyph.x as f32);
            right = right.max(glyph.x as f32 + glyph.w.max(1.0));
        }
    }
    (left.is_finite() && right.is_finite()).then_some((left, right))
}

/// Translate a shaped line horizontally (glyphs and decorations).
fn shift_line_x(line: &mut Line, dx: f32) {
    if dx == 0.0 {
        return;
    }
    let dx_int = dx.round() as i32;
    line.x += dx;
    for fragment in &mut line.fragments {
        for glyph in &mut fragment.glyphs {
            glyph.x += dx_int;
        }
    }
    for decoration in &mut line.decorations {
        decoration.x += dx;
    }
}

/// Measured width of styled runs without wrapping.
fn measure_runs_width(ctx: &mut Ctx, runs: &[Run], font_size: f32) -> f32 {
    if runs.is_empty() {
        return 0.0;
    }
    let metrics = Metrics::new(font_size, ctx.theme.line_height_for(font_size));
    let mut buffer = Buffer::new_empty(metrics);
    {
        let fs = ctx.fonts.font_system_mut();
        buffer.set_wrap(fs, Wrap::None);
        buffer.set_size(fs, None, None);
        let spans: Vec<(String, Attrs<'static>)> = runs
            .iter()
            .enumerate()
            .map(|(i, run)| {
                (
                    run.text.clone(),
                    attrs_for(run.style, ctx.theme.text, i + 1, ctx.theme, font_size, 0),
                )
            })
            .collect();
        buffer.set_rich_text(
            fs,
            spans
                .iter()
                .map(|(text, attrs)| (text.as_str(), attrs.clone())),
            &Attrs::new(),
            Shaping::Advanced,
            None,
        );
    }
    buffer
        .layout_runs()
        .map(|run| run.line_w)
        .fold(0.0f32, f32::max)
}

/// Layout a code block with a full-width background, a header row and no
/// wrapping.
///
/// The header shows the optional file name / language on the left and a
/// copy-icon button on the right. Only rows (and the header) intersecting the
/// viewport (plus one row of overscan) are shaped; the total height is the
/// header plus the line count times the fixed line height. When the
/// highlighter is loaded (it is prepared on a background thread), token colors
/// come from [`CodeBlockStyles`]; until then rows are drawn in the plain code
/// color.
#[allow(clippy::too_many_arguments)]
fn layout_code_block(
    ctx: &mut Ctx,
    block_id: usize,
    text: &str,
    lang: &str,
    filename: Option<&str>,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let font_size = ctx.theme.base_font_size;
    let line_height = ctx.theme.line_height_for(font_size);
    let line_count = code_line_count(text);
    let header_height = line_height;
    let total = header_height + line_height * line_count as f32;
    let code_top = area.y + header_height;

    // Visible row range (with one row of padding on each side), relative to the
    // code rows below the header.
    let first = ((ctx.y_range.start - code_top) / line_height)
        .floor()
        .max(0.0) as usize;
    let first = first.saturating_sub(1);
    let last =
        (((ctx.y_range.end - code_top) / line_height).ceil().max(0.0) as usize + 2).min(line_count);
    // The header follows the same one-row overscan as the code rows.
    let header_visible = area.y + header_height >= ctx.y_range.start - line_height
        && area.y <= ctx.y_range.end + line_height;
    if !header_visible && first >= last {
        return total;
    }

    if header_visible {
        let header_spec = TextSpec::new(font_size * 0.85, ctx.theme.code_line_number);
        let default_style = TextStyle::default();
        let bold_style = TextStyle {
            bold: true,
            ..TextStyle::default()
        };
        let mut runs = Vec::new();
        let filename = filename.filter(|name| !name.is_empty());
        match filename {
            Some(name) => {
                runs.push(Run {
                    text: name.to_owned(),
                    style: bold_style,
                    link: None,
                });
                if !lang.is_empty() {
                    runs.push(Run {
                        text: format!(" {lang}"),
                        style: default_style,
                        link: None,
                    });
                }
            }
            None if !lang.is_empty() => runs.push(Run {
                text: lang.to_owned(),
                style: default_style,
                link: None,
            }),
            None => runs.push(Run {
                text: "text".to_owned(),
                style: default_style,
                link: None,
            }),
        }
        // Icon-only copy button at the right end of the header. Reserve the
        // square before shaping the filename/language so long labels cannot
        // run underneath the icon.
        let padding = (8.0 * (font_size / 16.0).clamp(0.5, 4.0)).clamp(4.0, 32.0);
        let button_size = header_height.min(area.width.max(1.0));
        let copy_rect = crate::Rect::new(
            area.x + area.width - padding - button_size,
            area.y,
            button_size,
            header_height,
        );
        let (left_lines, _) = shape_runs_all(
            ctx,
            &runs,
            Area {
                x: area.x,
                y: area.y,
                width: (area.width - button_size - padding * 2.0).max(1.0),
            },
            header_spec,
            None,
        );
        let header_fragments = left_lines
            .into_iter()
            .next()
            .map(|line| line.fragments)
            .unwrap_or_default();

        let decorations = vec![Decoration::fill(
            area.x,
            header_height - 1.0,
            area.width,
            1.0,
            ctx.theme.table_border,
        )];
        // Header lines are pushed directly (not via `push_line`) so the same
        // one-row overscan as the code rows applies.
        out.push(Line {
            y: area.y,
            height: header_height,
            x: area.x,
            block: ctx.block,
            source_row: None,
            x_range: None,
            fragments: header_fragments,
            background: Some(ctx.theme.table_header_bg),
            left_bars: Vec::new(),
            rule: false,
            marker: None,
            decorations,
            details: None,
            image: None,
            maths: Vec::new(),
            code_copy: Some(CodeCopy {
                block: block_id,
                rect: copy_rect,
            }),
            logical: ctx.take_logical(),
            soft_break: false,
        });
    }

    if first >= last {
        return total;
    }

    let (source, job) = ctx
        .code_styles
        .highlight_for(block_id, text, lang, ctx.theme.dark);
    let span_rows = job
        .as_ref()
        .map(|job| job.spans_for_range(&source, first, last));

    for row in first..last {
        let display = source
            .display_line(row, TAB_WIDTH)
            .unwrap_or(std::borrow::Cow::Borrowed(""));
        let spans = span_rows
            .as_ref()
            .and_then(|rows| rows.get(row - first))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        shape_code_row(
            ctx.fonts,
            CodeRowSpec {
                text: &display,
                spans,
                x: area.x,
                top: code_top + row as f32 * line_height,
                width: area.width.max(1.0),
                font_size,
                font_weight: ctx.theme.font_weight,
                line_height,
                wrap: false,
                default_color: ctx.theme.code_text,
                block: ctx.block,
                row: Some(row),
                background: Some(ctx.theme.code_bg),
            },
            out,
        );
    }
    total
}

/// Number of visual lines in a code block (a trailing newline does not add an
/// extra line).
fn code_line_count(text: &str) -> usize {
    text.split_inclusive('\n').count().max(1)
}

/// Shape a sequence of styled runs (a paragraph/heading) into visual lines.
fn shape_runs(ctx: &mut Ctx, runs: &[Run], area: Area, spec: TextSpec, out: &mut Vec<Line>) -> f32 {
    let (lines, total) = shape_runs_all(ctx, runs, area, spec, None);
    for line in lines {
        push_line(out, line, &ctx.y_range);
    }
    total
}

/// Shape runs whose first hard-break segment belongs to an existing logical
/// group (a paragraph split around inline math).
fn shape_runs_with_logical(
    ctx: &mut Ctx,
    runs: &[Run],
    area: Area,
    spec: TextSpec,
    logical: u32,
    out: &mut Vec<Line>,
) -> f32 {
    let (lines, total) = shape_runs_all(ctx, runs, area, spec, Some(logical));
    for line in lines {
        push_line(out, line, &ctx.y_range);
    }
    total
}

/// Shape runs without the viewport filter (used by table cells, which are
/// placed afterwards) and return every produced line.
///
/// Explicit hard breaks (`  \n` / `<br>`, represented as `"\n"` runs) split the
/// input into separate logical groups so triple-click and copy keep the source
/// line break, while soft-wrapped rows of one paragraph share a group.
fn shape_runs_all(
    ctx: &mut Ctx,
    runs: &[Run],
    area: Area,
    spec: TextSpec,
    fixed_logical: Option<u32>,
) -> (Vec<Line>, f32) {
    let metrics = Metrics::new(spec.font_size, ctx.theme.line_height_for(spec.font_size));
    let segments = hard_break_segments(runs);
    let segment_count = segments.len();
    let mut lines = Vec::new();
    let mut total = 0.0;
    let mut first_segment = true;
    let mut last_logical: Option<u32> = None;
    for (segment_index, segment) in segments.iter().enumerate() {
        if segment.is_empty() {
            // A break at the very start/end of this stretch is only a line
            // separator; the caller's Y already points at the next line. Only
            // an interior empty segment is a real blank line.
            if segment_index > 0 && segment_index + 1 < segment_count {
                total += metrics.line_height;
            }
            last_logical = None;
            first_segment = false;
            continue;
        }
        // A caller that owns one logical unit of source text (a paragraph
        // interrupted by inline math) pins the first segment to its id; later
        // hard-break segments are separate lines of the same block and get
        // fresh ids so triple-click keeps the explicit break.
        let logical = if first_segment {
            first_segment = false;
            fixed_logical.unwrap_or_else(|| ctx.take_logical())
        } else {
            ctx.take_logical()
        };
        let segment_area = Area {
            x: area.x,
            y: area.y + total,
            width: area.width,
        };
        let (mut segment_lines, segment_height) =
            shape_segment(ctx, segment, segment_area, spec, metrics, logical);
        lines.append(&mut segment_lines);
        total += segment_height;
        last_logical = Some(logical);
    }
    ctx.last_logical = last_logical;
    (lines, total)
}

/// Split styled runs at explicit hard breaks into logical segments.
fn hard_break_segments(runs: &[Run]) -> Vec<Vec<Run>> {
    let mut segments: Vec<Vec<Run>> = vec![Vec::new()];
    for run in runs {
        let mut pieces = run.text.split('\n').peekable();
        while let Some(piece) = pieces.next() {
            if !piece.is_empty() {
                segments.last_mut().expect("segment").push(Run {
                    text: piece.to_owned(),
                    style: run.style,
                    link: run.link.clone(),
                });
            }
            if pieces.peek().is_some() {
                segments.push(Vec::new());
            }
        }
    }
    segments
}

/// Shape one hard-break-free segment into visual lines.
fn shape_segment(
    ctx: &mut Ctx,
    runs: &[Run],
    area: Area,
    spec: TextSpec,
    metrics: Metrics,
    logical: u32,
) -> (Vec<Line>, f32) {
    let mut spans = Vec::with_capacity(runs.len());
    for (i, run) in runs.iter().enumerate() {
        spans.push((
            run.text.clone(),
            attrs_for(
                run.style,
                spec.color,
                i + 1,
                ctx.theme,
                spec.font_size,
                spec.weight_delta,
            ),
        ));
    }
    let mut buffer = Buffer::new_empty(metrics);
    {
        let fs = ctx.fonts.font_system_mut();
        buffer.set_wrap(fs, Wrap::WordOrGlyph);
        buffer.set_size(fs, Some(area.width.max(1.0)), None);
        buffer.set_rich_text(
            fs,
            spans.iter().map(|(s, a)| (s.as_str(), a.clone())),
            &Attrs::new(),
            Shaping::Advanced,
            None,
        );
    }
    let mut lines = Vec::new();
    let mut total = 0.0;
    for run in buffer.layout_runs() {
        let line_top = area.y + run.line_top;
        // `LayoutRun::text` is the text of this visual line and glyph
        // start/end offsets are 0-based within it. Keep fragments line-local
        // so wrapped/multi-line runs never shift selection offsets.
        let line_text = run.text;
        let mut fragments: Vec<Fragment> = Vec::new();
        let mut current: Option<(usize, Vec<Glyph>)> = None;
        for glyph in run.glyphs {
            let run_id = glyph
                .metadata
                .saturating_sub(1)
                .min(runs.len().saturating_sub(1));
            let start = glyph.start.min(line_text.len());
            let end = glyph.end.max(glyph.start).min(line_text.len());
            let phys = glyph.physical((area.x, run.line_y + area.y), 1.0);
            let run_style = runs.get(run_id).map(|run| run.style).unwrap_or_default();
            let mut glyph_y = phys.y;
            if run_style.sup {
                glyph_y -= (spec.font_size * 0.32).round() as i32;
            } else if run_style.sub {
                glyph_y += (spec.font_size * 0.20).round() as i32;
            }
            let g = Glyph {
                cache_key: phys.cache_key,
                x: phys.x,
                y: glyph_y,
                color: glyph.color_opt.map(from_cosmic).unwrap_or(spec.color),
                w: glyph.w,
                font_size: glyph.font_size,
                strike: run_style.strike,
                byte: start,
                byte_end: end.max(start),
            };
            match &mut current {
                Some((id, glyphs)) if *id == run_id => glyphs.push(g),
                _ => {
                    if let Some((id, glyphs)) = current.take() {
                        if let Some(fragment) = line_fragment(runs, id, glyphs, line_text) {
                            fragments.push(fragment);
                        }
                    }
                    current = Some((run_id, vec![g]));
                }
            }
        }
        if let Some((id, glyphs)) = current.take() {
            if let Some(fragment) = line_fragment(runs, id, glyphs, line_text) {
                fragments.push(fragment);
            }
        }
        let decorations =
            inline_code_decorations(&fragments, run.line_height, spec.font_size, ctx.theme);
        // `run.text` is the original (unwrapped) line text and glyph offsets
        // index into it, so the bytes after the last glyph of this visual line
        // are exactly the whitespace consumed by the soft wrap (if any).
        let line_end = run
            .glyphs
            .iter()
            .map(|glyph| glyph.end.min(line_text.len()))
            .max()
            .unwrap_or(0);
        let soft_break = run
            .text
            .get(line_end..)
            .and_then(|rest| rest.chars().next())
            .is_some_and(char::is_whitespace);
        lines.push(Line {
            y: line_top,
            height: run.line_height,
            x: area.x,
            block: ctx.block,
            fragments,
            background: None,
            left_bars: Vec::new(),
            rule: false,
            marker: None,
            decorations,
            details: None,
            image: None,
            maths: Vec::new(),
            source_row: None,
            logical,
            soft_break,
            x_range: None,
            code_copy: None,
        });
        total += run.line_height;
    }
    (lines, total)
}

/// Rounded backgrounds behind inline `` `code` `` fragments on one line.
fn inline_code_decorations(
    fragments: &[Fragment],
    line_height: f32,
    font_size: f32,
    theme: &Theme,
) -> Vec<Decoration> {
    let mut decorations = Vec::new();
    let pad = (font_size * 0.12).max(1.0);
    for fragment in fragments {
        if (!fragment.style.code && !fragment.style.kbd) || fragment.glyphs.is_empty() {
            continue;
        }
        let left = fragment
            .glyphs
            .iter()
            .map(|glyph| glyph.x as f32)
            .fold(f32::INFINITY, f32::min);
        let right = fragment
            .glyphs
            .iter()
            .map(|glyph| glyph.x as f32 + glyph.w.max(1.0))
            .fold(f32::NEG_INFINITY, f32::max);
        if !left.is_finite() || !right.is_finite() || right <= left {
            continue;
        }
        let height = (font_size * 1.35).min(line_height).max(1.0);
        let y = (line_height - height) * 0.5;
        // Font sizes are physical pixels: allow the radius to grow on high DPI
        // instead of capping it at the 1× value.
        let radius = (font_size * 0.18).clamp(2.0, 24.0);
        if fragment.style.kbd {
            // Keycap: a 1px border ring behind a slightly lighter fill.
            decorations.push(Decoration::rounded(
                left - pad - 1.0,
                y - 1.0,
                (right - left) + pad * 2.0 + 2.0,
                height + 2.0,
                radius + 1.0,
                theme.kbd_border,
            ));
            decorations.push(Decoration::rounded(
                left - pad,
                y,
                (right - left) + pad * 2.0,
                height,
                radius,
                theme.kbd_bg,
            ));
        } else {
            decorations.push(Decoration::rounded(
                left - pad,
                y,
                (right - left) + pad * 2.0,
                height,
                radius,
                theme.inline_code_bg,
            ));
        }
    }
    decorations
}

/// Build a line-local fragment for one run, rebasing glyph offsets so they are
/// relative to [`Fragment::text`].
fn line_fragment(
    runs: &[Run],
    id: usize,
    mut glyphs: Vec<Glyph>,
    line_text: &str,
) -> Option<Fragment> {
    let first = glyphs.iter().map(|g| g.byte).min()?;
    let last = glyphs
        .iter()
        .map(|g| g.byte_end)
        .max()
        .unwrap_or(first)
        .max(first);
    let first = floor_boundary(line_text, first);
    let last = floor_boundary(line_text, last).max(first);
    for glyph in &mut glyphs {
        glyph.byte = glyph.byte.clamp(first, last) - first;
        glyph.byte_end = glyph.byte_end.clamp(first, last) - first;
    }
    let style = runs.get(id).map(|r| r.style).unwrap_or_default();
    let link = runs.get(id).and_then(|r| r.link.clone());
    Some(Fragment {
        text: line_text[first..last].to_owned(),
        byte_range: 0..(last - first),
        style,
        link,
        glyphs,
    })
}

fn floor_boundary(text: &str, mut byte: usize) -> usize {
    byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// Shape plain (unstyled) multi-line text (raw HTML / tables).
fn shape_plain_text(
    ctx: &mut Ctx,
    text: &str,
    area: Area,
    spec: TextSpec,
    out: &mut Vec<Line>,
) -> f32 {
    let runs = vec![Run {
        text: text.to_owned(),
        style: TextStyle::default(),
        link: None,
    }];
    shape_runs(ctx, &runs, area, spec, out)
}

/// Shape a single-run marker and return its glyphs.
fn shape_marker(ctx: &mut Ctx, text: &str, x: f32, y: f32, spec: TextSpec) -> Vec<Glyph> {
    let mut lines = Vec::new();
    let runs = vec![Run {
        text: text.to_owned(),
        style: TextStyle::default(),
        link: None,
    }];
    shape_runs(
        ctx,
        &runs,
        Area {
            x,
            y,
            width: 1_000_000.0,
        },
        spec,
        &mut lines,
    );
    lines
        .into_iter()
        .flat_map(|l| l.fragments)
        .flat_map(|f| f.glyphs)
        .collect()
}

/// Layout a nested block sequence, virtualizing using cached heights.
fn layout_blocks(ctx: &mut Ctx, blocks: &[Block], area: Area, out: &mut Vec<Line>) -> f32 {
    let overscan = overscan(ctx.theme);
    let mut cur_y = area.y;
    for block in blocks {
        let known = ctx.cache.height(block.id);
        // No early `break`; off-screen blocks only contribute their height.
        if cur_y + known < ctx.y_range.start - overscan || cur_y > ctx.y_range.end + overscan {
            cur_y += known;
            continue;
        }
        let h = layout_block(
            ctx,
            block,
            Area {
                x: area.x,
                y: cur_y,
                width: area.width,
            },
            out,
        );
        ctx.cache.set_measured(block.id, h);
        cur_y += h;
    }
    cur_y - area.y
}

/// Estimate a block's height without shaping (includes the block gap).
pub fn estimate_block_height(
    block: &Block,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
) -> f32 {
    let mut scratch = Vec::new();
    estimate_into(block, width, theme, media, &mut scratch)
}

/// Recursively compute estimates, storing each block's height by id.
fn estimate_into(
    block: &Block,
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
    estimates: &mut Vec<f32>,
) -> f32 {
    let content = match &block.kind {
        BlockKind::Heading { level, inlines, .. } => {
            let font_size = theme.heading_font_size(*level);
            estimate_lines(inline_units(inlines), width, font_size, theme)
        }
        BlockKind::Paragraph { inlines, .. } => estimate_paragraph(inlines, width, theme, media),
        BlockKind::List { items, .. } => {
            let item_width = (width - indent_step(theme)).max(1.0);
            items
                .iter()
                .flat_map(|i| &i.blocks)
                .map(|b| estimate_into(b, item_width, theme, media, estimates))
                .sum()
        }
        BlockKind::Quote { kind, blocks } => {
            let inner_width = (width - indent_step(theme)).max(1.0);
            let title = if kind.is_alert() {
                theme.line_height_for(theme.base_font_size)
            } else {
                0.0
            };
            title
                + blocks
                    .iter()
                    .map(|b| estimate_into(b, inner_width, theme, media, estimates))
                    .sum::<f32>()
        }
        BlockKind::Details {
            summary,
            blocks,
            open,
        } => {
            let summary_height =
                estimate_lines(inline_units(summary), width, theme.base_font_size, theme);
            if *open {
                let inner_width = (width - indent_step(theme)).max(1.0);
                summary_height
                    + blocks
                        .iter()
                        .map(|b| estimate_into(b, inner_width, theme, media, estimates))
                        .sum::<f32>()
            } else {
                summary_height
            }
        }
        BlockKind::CodeBlock { text, .. } => {
            // One extra line for the header row (file name / copy label).
            theme.line_height_for(theme.base_font_size) * (code_line_count(text) + 1) as f32
        }
        BlockKind::MathBlock { tex } => estimate_math_height(tex, theme),
        BlockKind::Mermaid { source } => estimate_mermaid_height(source, width, theme),
        BlockKind::Rule => theme.line_height_for(theme.base_font_size),
        BlockKind::RawHtml { text } => {
            theme.line_height_for(theme.base_font_size) * text.lines().count().max(1) as f32
        }
        BlockKind::Table { header, rows, .. } => {
            let line_height = theme.line_height_for(theme.base_font_size);
            let padding = theme.table_pad_x() * 2.0;
            let columns = header
                .iter()
                .map(Vec::len)
                .chain(rows.iter().map(Vec::len))
                .max()
                .unwrap_or(1)
                .max(1);
            let column_width = ((width - padding * columns as f32) / columns as f32).max(1.0);
            let char_width = (theme.base_font_size * 0.6).max(1.0);
            let mut total = 0.0;
            for row in header.iter().chain(rows.iter()) {
                let mut lines = 1.0f32;
                for cell in row {
                    let units = inline_units(cell) as f32;
                    lines = lines.max((units * char_width / column_width).ceil().max(1.0));
                }
                total += lines * line_height + theme.table_pad_y() * 2.0;
            }
            total
        }
    };
    let height = content + theme.block_gap;
    if estimates.len() <= block.id {
        estimates.resize(block.id + 1, 0.0);
    }
    estimates[block.id] = height;
    height
}

/// Estimated paragraph height, including block-level images.
fn estimate_paragraph(
    inlines: &[Inline],
    width: f32,
    theme: &Theme,
    media: Option<&MediaContext>,
) -> f32 {
    let mut text_units = 0usize;
    let mut image_height = 0.0f32;
    for inline in inlines {
        match inline {
            Inline::Image(image) => {
                let metrics =
                    image_metrics(media, &image.url, image.width, image.height, width, false);
                image_height += metrics.height + IMAGE_PAD * 2.0;
            }
            Inline::Math(math) if math.display => {
                image_height += estimate_math_height(&math.tex, theme);
            }
            other => text_units += inline_units(std::slice::from_ref(other)),
        }
    }
    let text_height = if text_units > 0 {
        estimate_lines(text_units, width, theme.base_font_size, theme)
    } else {
        0.0
    };
    (text_height + image_height).max(theme.line_height_for(theme.base_font_size))
}

fn estimate_lines(units: usize, width: f32, font_size: f32, theme: &Theme) -> f32 {
    let chars_per_line = (width / (font_size * 0.6)).max(1.0);
    let lines = (units as f32 / chars_per_line).ceil().max(1.0);
    lines * theme.line_height_for(font_size)
}

/// Cheap formula height estimate (no font shaping) used for off-screen blocks.
fn estimate_math_height(tex: &str, theme: &Theme) -> f32 {
    let base = theme.base_font_size;
    match qmdv_math::parse(tex) {
        Ok(expr) => {
            let boxed = qmdv_math::layout(&expr, &qmdv_math::ApproxMeasurer, base);
            (boxed.height + boxed.depth + 2.0).max(theme.line_height_for(base))
        }
        Err(_) => theme.line_height_for(base),
    }
}

/// Cheap Mermaid height estimate (parses + lays out with the deterministic
/// measurer; no rasterization) used for off-screen blocks.
fn estimate_mermaid_height(source: &str, width: f32, theme: &Theme) -> f32 {
    let base = theme.base_font_size;
    let line_height = theme.line_height_for(base);
    let Ok(diagram) = qmdv_mermaid::parse(source) else {
        return line_height * (source.lines().count().max(1) + 1) as f32;
    };
    let mut layout = qmdv_mermaid::layout_diagram(&diagram, &qmdv_mermaid::ApproxMeasurer, base);
    if width > 48.0 && layout.width > width {
        let scale = (width / layout.width).clamp(0.15, 1.0);
        qmdv_mermaid::scale_layout(&mut layout, scale);
    }
    if !layout.width.is_finite() || !layout.height.is_finite() {
        return line_height;
    }
    let height = (layout.height.ceil() + 4.0).max(line_height);
    if height > 4096.0 {
        return line_height * (source.lines().count().max(1) + 1) as f32;
    }
    height
}

fn attrs_for(
    style: TextStyle,
    color: Color,
    metadata: usize,
    theme: &Theme,
    font_size: f32,
    weight_delta: i16,
) -> Attrs<'static> {
    let color = if style.link {
        theme.link
    } else if style.kbd {
        theme.kbd_text
    } else if style.code {
        theme.inline_code_fg
    } else {
        color
    };
    let base_weight = i32::from(theme.font_weight) + i32::from(weight_delta);
    let weight = if style.bold {
        base_weight + i32::from(qmdv_core::settings::BOLD_WEIGHT_DELTA)
    } else {
        base_weight
    }
    .clamp(100, 900) as u16;
    let mut attrs = Attrs::new()
        .color(color.to_cosmic())
        .metadata(metadata)
        .weight(cosmic_text::Weight(weight));
    if style.code || style.kbd {
        attrs = attrs.family(Family::Monospace);
    }
    if style.italic {
        attrs = attrs.style(cosmic_text::Style::Italic);
    }
    if style.sup || style.sub {
        attrs = attrs.metrics(Metrics::new(
            (font_size * 0.72).max(1.0),
            theme.line_height_for(font_size),
        ));
    }
    attrs
}

fn from_cosmic(c: cosmic_text::Color) -> Color {
    Color::rgba(c.r(), c.g(), c.b(), c.a())
}

fn push_line(out: &mut Vec<Line>, line: Line, y_range: &Range<f32>) {
    if line.y + line.height >= y_range.start && line.y <= y_range.end {
        out.push(line);
    }
}

fn marker_text(ordered: bool, number: u64, checked: Option<bool>) -> String {
    match checked {
        Some(true) => "\u{2611}".to_owned(),  // ☑
        Some(false) => "\u{2610}".to_owned(), // ☐
        None if ordered => format!("{number}."),
        None => "\u{2022}".to_owned(),
    }
}

/// Flatten nested inline elements into styled text runs.
fn flatten(inlines: &[Inline]) -> Vec<Run> {
    let mut out = Vec::new();
    let mut style = TextStyle::default();
    let mut link: Option<String> = None;
    flatten_inlines(inlines, &mut out, &mut style, &mut link);
    out
}

fn flatten_inlines(
    inlines: &[Inline],
    out: &mut Vec<Run>,
    style: &mut TextStyle,
    link: &mut Option<String>,
) {
    for inline in inlines {
        match inline {
            Inline::Text(t) => push_run(out, t, *style, link.clone()),
            Inline::Code(t) => {
                let mut s = *style;
                s.code = true;
                push_run(out, t, s, link.clone());
            }
            Inline::Strong(children) => {
                let previous = style.bold;
                style.bold = true;
                flatten_inlines(children, out, style, link);
                style.bold = previous;
            }
            Inline::Emphasis(children) => {
                let previous = style.italic;
                style.italic = true;
                flatten_inlines(children, out, style, link);
                style.italic = previous;
            }
            Inline::Strikethrough(children) => {
                let previous = style.strike;
                style.strike = true;
                flatten_inlines(children, out, style, link);
                style.strike = previous;
            }
            Inline::Kbd(children) => {
                let previous = style.kbd;
                style.kbd = true;
                flatten_inlines(children, out, style, link);
                style.kbd = previous;
            }
            Inline::Superscript(children) => {
                let previous = style.sup;
                let previous_sub = style.sub;
                style.sup = true;
                style.sub = false;
                flatten_inlines(children, out, style, link);
                style.sup = previous;
                style.sub = previous_sub;
            }
            Inline::Subscript(children) => {
                let previous = style.sub;
                let previous_sup = style.sup;
                style.sub = true;
                style.sup = false;
                flatten_inlines(children, out, style, link);
                style.sub = previous;
                style.sup = previous_sup;
            }
            Inline::Link(link_inline) => {
                let previous = style.link;
                let previous_url = link.replace(link_inline.url.to_string());
                style.link = true;
                flatten_inlines(&link_inline.children, out, style, link);
                style.link = previous;
                *link = previous_url;
            }
            Inline::Image(image) => {
                push_run(out, &image.alt, *style, link.clone());
            }
            Inline::Math(math) => {
                push_run(out, &math.tex, *style, link.clone());
            }
            Inline::SoftBreak => push_run(out, " ", *style, link.clone()),
            Inline::HardBreak => push_run(out, "\n", *style, link.clone()),
            Inline::FootnoteReference(reference) => {
                let number = reference.number;
                let mut s = *style;
                s.link = true;
                let text = superscript_number(number);
                push_run(out, &text, s, Some(format!("#fn-{number}")));
            }
            Inline::RawHtml(t) => push_run(out, t, *style, link.clone()),
        }
    }
}

/// Unicode superscript digits for footnote reference markers.
fn superscript_number(number: usize) -> String {
    let mut out = String::new();
    for ch in number.to_string().chars() {
        let sup = match ch {
            '0' => '\u{2070}',
            '1' => '\u{00b9}',
            '2' => '\u{00b2}',
            '3' => '\u{00b3}',
            '4' => '\u{2074}',
            '5' => '\u{2075}',
            '6' => '\u{2076}',
            '7' => '\u{2077}',
            '8' => '\u{2078}',
            '9' => '\u{2079}',
            other => other,
        };
        out.push(sup);
    }
    out
}

fn push_run(out: &mut Vec<Run>, text: &str, style: TextStyle, link: Option<String>) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.style == style && last.link == link {
            last.text.push_str(text);
            return;
        }
    }
    out.push(Run {
        text: text.to_owned(),
        style,
        link,
    });
}

/// Approximate visual width of nested inline content without allocating.
/// ASCII counts as one column, everything else as two.
fn inline_units(inlines: &[Inline]) -> usize {
    let mut units = 0;
    for inline in inlines {
        match inline {
            Inline::Text(t) | Inline::Code(t) | Inline::RawHtml(t) => units += text_units(t),
            Inline::Strong(c)
            | Inline::Emphasis(c)
            | Inline::Strikethrough(c)
            | Inline::Kbd(c)
            | Inline::Superscript(c)
            | Inline::Subscript(c) => {
                units += inline_units(c);
            }
            Inline::Link(link) => units += inline_units(&link.children),
            Inline::Image(image) => units += text_units(&image.alt),
            Inline::Math(math) => units += text_units(&math.tex),
            Inline::FootnoteReference(reference) => {
                units += reference.number.to_string().chars().count();
            }
            Inline::SoftBreak | Inline::HardBreak => units += 1,
        }
    }
    units
}

fn text_units(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;

    fn fonts() -> Option<Fonts> {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        (!fonts.db().is_empty()).then_some(fonts)
    }

    #[test]
    fn long_list_height_is_stable_while_scrolling() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let mut md = String::new();
        for i in 0..300 {
            md.push_str(&format!("- item {i}\n"));
        }
        md.push_str("\nAfter the list.\n");
        let doc = Document::parse(&md);

        let mut cache = HeightCache::new();
        let first = layout_with_heights(
            &mut fonts,
            &doc,
            &mut cache,
            &mut CodeBlockStyles::default(),
            0.0..200.0,
            320.0,
            &theme,
            None,
        );
        let total_at_top = cache.total_height(&doc, 320.0, &theme, None);
        assert!(first.total > 0.0);

        // Scroll deep into the list: earlier code truncated the tail and the
        // cached height shrank, making `max_scroll` collapse.
        let deep_y = first.total * 0.9;
        let scrolled = layout_with_heights(
            &mut fonts,
            &doc,
            &mut cache,
            &mut CodeBlockStyles::default(),
            deep_y..(deep_y + 200.0),
            320.0,
            &theme,
            None,
        );
        assert!(!scrolled.lines.is_empty(), "expected visible list items");
        let total_scrolled = cache.total_height(&doc, 320.0, &theme, None);
        let delta = (total_scrolled - total_at_top).abs();
        assert!(
            delta <= total_at_top * 0.05,
            "total height drifted while scrolling: {total_at_top} -> {total_scrolled}"
        );

        // Scrolling back to the top must not shrink it either.
        let _ = layout_with_heights(
            &mut fonts,
            &doc,
            &mut cache,
            &mut CodeBlockStyles::default(),
            0.0..200.0,
            320.0,
            &theme,
            None,
        );
        let total_back = cache.total_height(&doc, 320.0, &theme, None);
        assert!((total_back - total_scrolled).abs() <= total_at_top * 0.05);
    }

    #[test]
    fn width_change_invalidates_heights() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(&"wrap me ".repeat(200));
        let mut cache = HeightCache::new();
        layout_with_heights(
            &mut fonts,
            &doc,
            &mut cache,
            &mut CodeBlockStyles::default(),
            0.0..200.0,
            320.0,
            &theme,
            None,
        );
        let narrow = cache.total_height(&doc, 320.0, &theme, None);
        // Force measurement at a different width; estimates must be rebuilt.
        let key_before = cache.key.clone();
        let _ = layout_with_heights(
            &mut fonts,
            &doc,
            &mut cache,
            &mut CodeBlockStyles::default(),
            0.0..200.0,
            900.0,
            &theme,
            None,
        );
        assert_ne!(cache.key, key_before);
        let wide = cache.total_height(&doc, 900.0, &theme, None);
        assert!(
            wide < narrow,
            "wider viewport should be shorter: {wide} vs {narrow}"
        );
    }

    #[test]
    fn code_block_virtualization_keeps_total_height() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let mut md = String::from("```\n");
        for i in 0..5000 {
            md.push_str(&format!("line {i}\n"));
        }
        md.push_str("```\n");
        let doc = Document::parse(&md);
        let line_height = theme.line_height_for(theme.base_font_size);
        let mut cache = HeightCache::new();
        let top = layout_with_heights(
            &mut fonts,
            &doc,
            &mut cache,
            &mut CodeBlockStyles::default(),
            0.0..300.0,
            400.0,
            &theme,
            None,
        );
        let expected = line_height * 5001.0 + theme.block_gap;
        assert!((top.total - expected).abs() < 1.0, "total {}", top.total);
        // The off-screen estimate matches the laid-out total (header included).
        let estimated = content_height(&doc, 400.0, &theme);
        assert!(
            (estimated - top.total).abs() < 1.0,
            "estimate {estimated} != laid-out {}",
            top.total
        );
        // Only a handful of rows should be shaped even for 5000 lines.
        assert!(top.lines.len() < 40, "shaped {} lines", top.lines.len());

        let mid = layout_with_heights(
            &mut fonts,
            &doc,
            &mut cache,
            &mut CodeBlockStyles::default(),
            expected / 2.0..(expected / 2.0 + 300.0),
            400.0,
            &theme,
            None,
        );
        assert!(!mid.lines.is_empty());
    }

    #[test]
    fn code_block_header_shows_filename_language_and_copy_target() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("```rust:src/main.rs\nfn main() {}\n```\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
        let header = lines
            .iter()
            .find(|line| line.code_copy.is_some())
            .expect("code block header");
        assert_eq!(header.background, Some(theme.table_header_bg));
        assert!(
            (header.height - theme.line_height_for(theme.base_font_size)).abs() < 0.01,
            "header height should be one line"
        );
        let text: String = header
            .fragments
            .iter()
            .map(|fragment| fragment.text.as_str())
            .collect();
        assert!(text.contains("src/main.rs"), "missing filename: {text:?}");
        assert!(text.contains("rust"), "missing language: {text:?}");
        assert!(
            !text.contains("コピー"),
            "the copy button must be icon-only: {text:?}"
        );

        let copy = header.code_copy.expect("copy target");
        assert!(
            (copy.rect.width - header.height).abs() < 0.01,
            "the copy button should be a square icon target"
        );
        assert!(copy.rect.y >= header.y);
        assert!(copy.rect.y + copy.rect.height <= header.y + header.height + 0.01);
        assert!(copy.rect.x >= header.x);
        assert!(copy.rect.x + copy.rect.width <= header.x + 600.0);

        // The target is hit-testable through the renderer snapshot.
        let mut renderer = crate::Renderer::new();
        let mut canvas = Canvas::new(600, 200);
        renderer.render(
            &mut fonts,
            crate::Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 600.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let x = copy.rect.x + copy.rect.width * 0.5;
        let y = copy.rect.y + copy.rect.height * 0.5;
        assert_eq!(renderer.code_copy_at(x, y), Some(copy.block));
        assert_eq!(renderer.code_copy_at(x, y + 200.0), None);
    }

    #[test]
    fn nested_quotes_accumulate_bars() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("> > deep\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 400.0, &theme);
        let quote_line = lines
            .iter()
            .find(|l| !l.fragments.is_empty())
            .expect("quote text line");
        assert_eq!(quote_line.left_bars.len(), 2);
    }

    #[test]
    fn quote_text_uses_the_muted_quote_color() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("> plain quote text\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 400.0, &theme);
        let glyphs = lines
            .iter()
            .flat_map(|line| &line.fragments)
            .flat_map(|fragment| &fragment.glyphs)
            .collect::<Vec<_>>();
        assert!(!glyphs.is_empty());
        assert!(glyphs.iter().all(|g| g.color == theme.quote_text));
        assert_ne!(theme.quote_text, theme.text);
    }

    #[test]
    fn lines_carry_their_top_level_block_id() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("# head\n\nbody\n\n- item\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..500.0, 400.0, &theme);
        assert!(!lines.is_empty());
        assert!(lines.iter().all(|line| line.block < doc.blocks.len()));
        // Nested list content shares the list's top-level id.
        let list_block = doc
            .blocks
            .iter()
            .position(|b| matches!(b.kind, qmdv_core::doc::BlockKind::List { .. }))
            .expect("list block");
        let list_line = lines
            .iter()
            .find(|line| {
                line.fragments
                    .iter()
                    .any(|fragment| fragment.text.contains("item"))
            })
            .expect("list line");
        assert_eq!(list_line.block, list_block);
    }

    #[test]
    fn estimates_are_consistent_with_layout() {
        let theme = Theme::light();
        let doc = Document::parse("# h\n\ntext\n\n- a\n- b\n\n> q\n\n```\nx\n```\n");
        let estimated = content_height(&doc, 400.0, &theme);
        assert!(estimated > 0.0);
        assert_eq!(
            estimate_all(&doc, content_width(400.0, &theme), &theme, None).len(),
            8
        );
    }

    #[test]
    fn code_block_rows_are_line_local_and_copy_correctly() {
        use crate::selection::{text_for, Selection, TextPos};

        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("```\nlet a = 1;\nlet b = 2;\nlet c = 3;\n```\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
        let expected = ["let a = 1;", "let b = 2;", "let c = 3;"];
        let code_lines: Vec<(usize, &Line)> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.fragments.iter().any(|f| f.style.code))
            .collect();
        assert_eq!(code_lines.len(), expected.len(), "unexpected row count");
        for (index, (line_index, line)) in code_lines.iter().enumerate() {
            let fragment = &line.fragments[0];
            assert_eq!(fragment.text, expected[index], "row {index} text");
            assert_eq!(fragment.byte_range, 0..expected[index].len());
            assert!(
                fragment
                    .glyphs
                    .iter()
                    .all(|g| g.byte <= g.byte_end && g.byte_end <= fragment.text.len()),
                "row {index} glyph bytes out of range"
            );
            let selection = Selection::new(
                TextPos {
                    line: *line_index,
                    frag: 0,
                    byte: 0,
                },
                TextPos {
                    line: *line_index,
                    frag: 0,
                    byte: fragment.text.len(),
                },
            );
            assert_eq!(text_for(&lines, &selection), expected[index]);
        }
    }

    #[test]
    fn markdown_code_block_uses_token_colors_when_loaded() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        // Force the lazy syntect resources to load (the app does this on a
        // background thread after the first frame).
        let _ = Highlighter::global();
        let theme = Theme::light();
        let doc = Document::parse("```rust\nfn main() { let s = \"hello\"; }\n```\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
        let colors: std::collections::HashSet<_> = lines
            .iter()
            .filter(|line| line.background.is_some())
            .flat_map(|line| &line.fragments)
            .flat_map(|fragment| &fragment.glyphs)
            .map(|glyph| (glyph.color.r, glyph.color.g, glyph.color.b))
            .collect();
        assert!(
            colors.len() > 1,
            "expected highlighted code-block tokens, got {colors:?}"
        );
    }

    #[test]
    fn markdown_code_block_with_unknown_language_gets_generic_colors() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let _ = Highlighter::global();
        let theme = Theme::light();
        let doc = Document::parse("```unknown-lang\nlet s = \"hello\"; // note\n```\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
        let colors: std::collections::HashSet<_> = lines
            .iter()
            .filter(|line| line.background.is_some())
            .flat_map(|line| &line.fragments)
            .flat_map(|fragment| &fragment.glyphs)
            .map(|glyph| (glyph.color.r, glyph.color.g, glyph.color.b))
            .collect();
        // GitHub generic palette: keyword / string / comment.
        assert!(
            colors.contains(&(0xd7, 0x3a, 0x49)),
            "keyword colour missing: {colors:?}"
        );
        assert!(
            colors.contains(&(0x03, 0x2f, 0x62)),
            "string colour missing: {colors:?}"
        );
        assert!(
            colors.contains(&(0x6a, 0x73, 0x7d)),
            "comment colour missing: {colors:?}"
        );
    }

    #[test]
    fn code_blocks_in_the_same_container_keep_distinct_highlight_sources() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        // Force the lazy syntect resources to load.
        let _ = Highlighter::global();
        let theme = Theme::light();
        let doc = Document::parse(
            "> ```rust\n> fn aaa() {}\n> ```\n>\n> ```rust\n> fn bbb() {}\n> ```\n",
        );
        let mut renderer = crate::Renderer::new();
        let mut canvas = Canvas::new(600, 400);
        // Two frames so the second one is served entirely from the cache.
        for frame in 0..2 {
            renderer.render(
                &mut fonts,
                crate::Frame {
                    doc: &doc,
                    scroll_y: 0.0,
                    width: 600.0,
                    height: 400.0,
                    canvas: &mut canvas.as_mut(),
                    theme: &theme,
                },
            );
            let text: String = renderer
                .snapshot()
                .expect("snapshot")
                .lines
                .iter()
                .map(|line| {
                    line.fragments
                        .iter()
                        .map(|fragment| fragment.text.as_str())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                text.contains("fn aaa() {}"),
                "frame {frame}: first code block missing: {text:?}"
            );
            assert!(
                text.contains("fn bbb() {}"),
                "frame {frame}: second code block reused the first one's cached text: {text:?}"
            );
        }
    }

    #[test]
    fn code_block_trailing_newline_adds_no_background_row() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("```\nalpha\nbeta\ngamma\n```\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
        let code_rows = lines
            .iter()
            .filter(|line| line.source_row.is_some())
            .count();
        assert_eq!(code_rows, 3, "trailing newline produced an extra row");
    }

    #[test]
    fn table_and_hard_break_rows_keep_line_local_offsets() {
        use crate::selection::{text_for, Selection, TextPos};

        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("| a | b |\n| - | - |\n| 1 | 2 |\n\nfirst line  \nsecond line\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);

        // Table cells are shaped as individual line-local fragments.
        let cell_line = lines
            .iter()
            .position(|line| {
                line.fragments.len() == 1
                    && line.fragments[0].text == "a"
                    && line.fragments[0].style.bold
            })
            .expect("table header cell");
        let header = &lines[cell_line].fragments[0];
        assert_eq!(header.byte_range, 0..header.text.len());
        assert!(header
            .glyphs
            .iter()
            .all(|g| g.byte_end <= header.text.len()));
        let body_line = lines
            .iter()
            .position(|line| line.fragments.len() == 1 && line.fragments[0].text == "2")
            .expect("table body cell");
        let body = &lines[body_line].fragments[0];
        assert_eq!(body.byte_range, 0..body.text.len());
        let query = qmdv_core::search::SearchQuery::new("2");
        let hits = qmdv_core::search::find_matches_in(&body.text, &query);
        assert_eq!(hits.len(), 1);
        assert_eq!(&body.text[hits[0].clone()], "2");
        assert!(body.glyphs.iter().any(|g| g.byte == hits[0].start));
        // Selection copying works per cell.
        let selection = Selection::new(
            TextPos {
                line: body_line,
                frag: 0,
                byte: 0,
            },
            TextPos {
                line: body_line,
                frag: 0,
                byte: body.text.len(),
            },
        );
        assert_eq!(text_for(&lines, &selection), "2");

        let first = lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.text == "first line"))
            .expect("hard-break first line");
        let second = lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.text == "second line"))
            .expect("hard-break second line");
        assert!(second > first);
        let last = &lines[second].fragments[0];
        assert_eq!(last.byte_range, 0..last.text.len());
        let query = qmdv_core::search::SearchQuery::new("second");
        let hits = qmdv_core::search::find_matches_in(&last.text, &query);
        assert_eq!(hits, vec![0..6]);
        assert!(last.glyphs.iter().any(|g| g.byte == 0));
        let selection = Selection::new(
            TextPos {
                line: first,
                frag: 0,
                byte: 0,
            },
            TextPos {
                line: second,
                frag: 0,
                byte: last.text.len(),
            },
        );
        assert_eq!(text_for(&lines, &selection), "first line\nsecond line");
    }

    #[test]
    fn wrapped_paragraph_fragments_are_line_local() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse(&"word ".repeat(120));
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 240.0, &theme);
        assert!(lines.len() > 2, "expected several wrapped lines");
        for line in &lines {
            for fragment in &line.fragments {
                assert!(
                    !fragment.text.contains('\n'),
                    "fragment spans multiple lines: {:?}",
                    fragment.text
                );
                assert_eq!(fragment.byte_range, 0..fragment.text.len());
                assert!(fragment
                    .glyphs
                    .iter()
                    .all(|g| g.byte_end <= fragment.text.len()));
            }
        }
    }

    #[test]
    fn inline_math_keeps_the_paragraph_in_one_logical_group() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("before $x$ after\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 500.0, &theme);
        let paragraph: Vec<&Line> = lines
            .iter()
            .filter(|line| !line.fragments.is_empty() || !line.maths.is_empty())
            .collect();
        assert!(!paragraph.is_empty(), "paragraph laid out no lines");
        let logical = paragraph[0].logical;
        assert_ne!(logical, 0, "paragraph must carry a logical group");
        assert!(
            paragraph.iter().all(|line| line.logical == logical),
            "inline math split the paragraph: {:?}",
            paragraph
                .iter()
                .map(|line| line.logical)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn hard_break_ends_the_logical_group_before_inline_math() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("line1  \n$x$ line2\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 300.0, &theme);
        let logical_of = |needle: &str| {
            lines
                .iter()
                .find(|line| line.fragments.iter().any(|f| f.text.contains(needle)))
                .map(|line| line.logical)
                .unwrap_or_else(|| panic!("no line contains {needle:?}"))
        };
        let line1 = logical_of("line1");
        let line2 = logical_of("line2");
        assert_ne!(
            line1, line2,
            "content after a hard break must start a new logical group"
        );
    }

    #[test]
    fn inline_math_after_a_hard_break_keeps_that_lines_group() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("line1  \nline2 $x$ after\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 110.0, &theme);
        let logical_of = |needle: &str| {
            lines
                .iter()
                .find(|line| line.fragments.iter().any(|f| f.text.contains(needle)))
                .map(|line| line.logical)
                .unwrap_or_else(|| panic!("no line contains {needle:?}"))
        };
        let line1 = logical_of("line1");
        let line2 = logical_of("line2");
        let after = logical_of("after");
        assert_ne!(line1, line2, "hard break must split the group");
        assert_eq!(
            line2, after,
            "inline math must not split the second source line's group"
        );
    }

    #[test]
    fn hard_break_after_inline_math_is_not_swallowed() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("before $x$  \nbar\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 400.0, &theme);
        let logical_of = |needle: &str| {
            lines
                .iter()
                .find(|line| line.fragments.iter().any(|f| f.text.contains(needle)))
                .map(|line| line.logical)
                .unwrap_or_else(|| panic!("no line contains {needle:?}"))
        };
        assert_ne!(
            logical_of("before"),
            logical_of("bar"),
            "the hard break after $x$ must start a new logical group"
        );
    }

    #[test]
    fn trailing_hard_break_after_inline_math_keeps_two_math_groups() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("before $x$ foo  \n$y$\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 120.0, &theme);
        let maths: Vec<&Line> = lines.iter().filter(|line| !line.maths.is_empty()).collect();
        assert_eq!(maths.len(), 2, "both formulas must be laid out");
        assert_ne!(
            maths[0].logical, maths[1].logical,
            "the hard break must separate the two formula groups"
        );
    }

    #[test]
    fn image_breaks_the_logical_group() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("before ![alt](missing.png) after\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 300.0, &theme);
        let logical_of = |needle: &str| {
            lines
                .iter()
                .find(|line| line.fragments.iter().any(|f| f.text.contains(needle)))
                .map(|line| line.logical)
                .unwrap_or_else(|| panic!("no line contains {needle:?}"))
        };
        assert_ne!(
            logical_of("before"),
            logical_of("after"),
            "an image is its own logical unit, so the text must not be joined"
        );
    }

    #[test]
    fn inline_math_hard_break_does_not_add_a_blank_line() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let line_height = theme.line_height_for(theme.base_font_size);
        let doc = Document::parse("before $x$  \nbar\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 400.0, &theme);
        let find = |needle: &str| {
            lines
                .iter()
                .find(|line| line.fragments.iter().any(|f| f.text.contains(needle)))
                .unwrap_or_else(|| panic!("no line contains {needle:?}"))
        };
        let math_line = lines
            .iter()
            .find(|line| !line.maths.is_empty())
            .expect("math line");
        let bar = find("bar");
        let gap = bar.y - math_line.y;
        assert!(
            gap < line_height * 1.5,
            "a single hard break must not add a blank line (gap {gap} vs {line_height})"
        );
    }

    #[test]
    fn multiple_inline_maths_keep_one_logical_group_when_wrapped() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("before $x$ middle $y$ after\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 90.0, &theme);
        let paragraph: Vec<&Line> = lines
            .iter()
            .filter(|line| !line.fragments.is_empty() || !line.maths.is_empty())
            .collect();
        assert!(paragraph.len() > 1, "expected the paragraph to wrap");
        let logical = paragraph[0].logical;
        assert_ne!(logical, 0);
        assert!(
            paragraph.iter().all(|line| line.logical == logical),
            "a second inline formula split the paragraph: {:?}",
            paragraph
                .iter()
                .map(|line| line.logical)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn nesting_indent_follows_the_physical_font_size() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let doc = Document::parse("- item\n  - nested\n");
        let mut normal = Theme::light();
        let mut doubled = Theme::light();
        // Isolate the nesting indent from the (separately tested) page margin.
        normal.margin = 0.0;
        doubled.margin = 0.0;
        doubled.base_font_size *= 2.0;

        assert!((indent_step(&normal) - INDENT_STEP).abs() < 0.01);
        assert!((indent_step(&doubled) - INDENT_STEP * 2.0).abs() < 0.01);

        let base_x = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &normal)
            .iter()
            .find(|line| line.marker.is_some())
            .map(|line| line.x)
            .expect("list item");
        let dpi_x = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &doubled)
            .iter()
            .find(|line| line.marker.is_some())
            .map(|line| line.x)
            .expect("list item at 2x");
        assert!(base_x > 0.0, "list items are indented: {base_x}");
        assert!(
            (dpi_x / base_x - 2.0).abs() < 0.01,
            "indent must double with the DPI: {base_x} -> {dpi_x}"
        );
        // The nested item adds one more (scaled) step, so markers stay clear of
        // the body text at 2x.
        let nested_dpi = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &doubled)
            .iter()
            .filter(|line| line.marker.is_some())
            .map(|line| line.x)
            .next_back()
            .expect("nested item");
        assert!(nested_dpi >= dpi_x + INDENT_STEP * 2.0 - 0.01);
    }

    // --- Phase 3b: tables, task lists, alerts, links, footnotes, code bg ---

    #[test]
    fn table_column_widths_fit_shrink_and_respect_the_minimum() {
        // Fits: natural widths are kept.
        assert_eq!(
            table_column_widths(&[80.0, 120.0], 400.0, 30.0),
            vec![80.0, 120.0]
        );
        // Shrinks proportionally and fills the available width.
        let widths = table_column_widths(&[300.0, 300.0], 400.0, 20.0);
        assert!((widths.iter().sum::<f32>() - 400.0).abs() < 0.5);
        assert!((widths[0] - widths[1]).abs() < 0.5);
        // Narrow columns are clamped to the minimum; the wide one absorbs it.
        let widths = table_column_widths(&[1000.0, 10.0], 400.0, 40.0);
        assert!(widths[1] >= 40.0);
        assert!(widths[0] > widths[1]);
        assert!(widths.iter().sum::<f32>() <= 400.5);
        // Min widths that do not fit are scaled down instead of overflowing.
        let widths = table_column_widths(&[100.0, 100.0, 100.0], 120.0, 60.0);
        assert!((widths.iter().sum::<f32>() - 120.0).abs() < 0.5);
        assert!(table_column_widths(&[], 100.0, 10.0).is_empty());
    }

    #[test]
    fn per_column_minimums_keep_short_cells_from_wrapping() {
        let widths = table_column_widths_min(&[600.0, 10.0], &[80.0, 50.0], 300.0);
        assert!(widths[1] >= 49.99, "minimum not respected: {widths:?}");
        assert!(widths[0] >= 79.99);
        assert!((widths.iter().sum::<f32>() - 300.0).abs() < 0.5);
    }

    fn glyph_bounds(line: &Line) -> (f32, f32) {
        let mut left = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        for fragment in &line.fragments {
            for glyph in &fragment.glyphs {
                left = left.min(glyph.x as f32);
                right = right.max(glyph.x as f32 + glyph.w.max(1.0));
            }
        }
        (left, right)
    }

    /// Table column boundaries, recovered from the 1px vertical grid fills.
    fn table_boundaries(lines: &[Line]) -> Vec<f32> {
        let mut boundaries: Vec<f32> = lines
            .iter()
            .flat_map(|line| &line.decorations)
            .filter(|decoration| decoration.w <= 1.5 && decoration.h > 3.0)
            .map(|decoration| decoration.x)
            .collect();
        boundaries.sort_by(|a, b| a.partial_cmp(b).unwrap());
        boundaries.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        boundaries
    }

    #[test]
    fn table_cells_are_aligned_per_column() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("| L | C | R |\n| :-- | :-: | --: |\n| aaa | bbb | ccc |\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
        let find = |text: &str| {
            lines
                .iter()
                .position(|line| line.fragments.iter().any(|f| f.text == text))
                .unwrap_or_else(|| panic!("cell {text:?}"))
        };
        let a = &lines[find("aaa")];
        let b = &lines[find("bbb")];
        let c = &lines[find("ccc")];
        let (a_left, _) = glyph_bounds(a);
        let (b_left, b_right) = glyph_bounds(b);
        let (c_left, c_right) = glyph_bounds(c);
        assert!(a_left < b_left && b_left < c_left, "column order");

        let boundaries = table_boundaries(&lines);
        assert!(
            boundaries.len() >= 4,
            "expected a 3-column grid: {boundaries:?}"
        );
        let table_left = boundaries[0];
        let table_right = *boundaries.last().unwrap();
        let pad = theme.table_pad_x();
        // Left-aligned first column hugs the left padding.
        assert!((a_left - (table_left + pad)).abs() <= 1.5);
        // Right-aligned last column hugs the right padding.
        assert!((c_right - (table_right - pad)).abs() <= 1.5);
        // Centered middle column is centered between its two boundaries.
        let middle = (b_left + b_right) * 0.5;
        let column_center = (boundaries[1] + boundaries[2]) * 0.5;
        assert!((middle - column_center).abs() <= 1.5);
        assert!(!a.fragments[0].style.bold);
    }

    #[test]
    fn narrow_table_cells_wrap_and_raise_the_row_height() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let text = "one two three four five six seven eight nine ten";
        let doc = Document::parse(&format!(
            "| header | other |\n| - | - |\n| {text} | short |\n"
        ));
        let lines = layout_lines(&mut fonts, &doc, 0.0..1200.0, 220.0, &theme);
        // The long cell is split into several visual lines in its column.
        let cell_rows = lines
            .iter()
            .filter(|line| {
                line.fragments
                    .iter()
                    .all(|f| f.text.split_whitespace().all(|w| text.contains(w)))
                    && line.fragments.iter().any(|f| !f.text.is_empty())
            })
            .count();
        assert!(cell_rows > 3, "expected the long cell to wrap: {cell_rows}");
        let header_line = lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.text == "header"))
            .expect("header");
        assert!(header_line.fragments[0].style.bold);
    }

    #[test]
    fn task_list_checkboxes_are_drawn_as_markers_only() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("- [x] done\n- [ ] todo\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 400.0, &theme);
        let checked = lines
            .iter()
            .find(|line| {
                line.marker
                    .as_ref()
                    .is_some_and(|m| m.text.starts_with('\u{2611}'))
            })
            .expect("checked checkbox");
        let unchecked = lines
            .iter()
            .find(|line| {
                line.marker
                    .as_ref()
                    .is_some_and(|m| m.text.starts_with('\u{2610}'))
            })
            .expect("unchecked checkbox");
        let checked_marker = checked.marker.as_ref().unwrap();
        assert!(checked_marker
            .glyphs
            .iter()
            .all(|glyph| glyph.color == theme.task_checked));
        let unchecked_marker = unchecked.marker.as_ref().unwrap();
        assert!(unchecked_marker
            .glyphs
            .iter()
            .all(|glyph| glyph.color == theme.task_unchecked));
        // The marker text is not part of the selectable fragments.
        for line in &lines {
            for fragment in &line.fragments {
                assert!(!fragment.text.contains("[x]"));
                assert!(!fragment.text.contains("[ ]"));
            }
        }
        let text = lines
            .iter()
            .flat_map(|line| &line.fragments)
            .map(|fragment| fragment.text.as_str())
            .collect::<String>();
        assert!(text.contains("done"));
        assert!(text.contains("todo"));
    }

    #[test]
    fn alerts_render_a_colored_title_and_background() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let md = "> [!NOTE]\n> note body\n\n> [!TIP]\n> tip body\n\n> [!IMPORTANT]\n> important body\n\n\
                  > [!WARNING]\n> warning body\n\n> [!CAUTION]\n> caution body\n";
        let doc = Document::parse(md);
        let lines = layout_lines(&mut fonts, &doc, 0.0..2000.0, 600.0, &theme);
        for (label, kind, body) in [
            ("NOTE", AlertKind::Note, "note body"),
            ("TIP", AlertKind::Tip, "tip body"),
            ("IMPORTANT", AlertKind::Important, "important body"),
            ("WARNING", AlertKind::Warning, "warning body"),
            ("CAUTION", AlertKind::Caution, "caution body"),
        ] {
            let title = lines
                .iter()
                .find(|line| {
                    line.fragments
                        .iter()
                        .any(|fragment| fragment.text.contains(label))
                })
                .unwrap_or_else(|| panic!("missing {label} title"));
            let title_glyphs: Vec<_> = title
                .fragments
                .iter()
                .flat_map(|fragment| &fragment.glyphs)
                .collect();
            assert!(title_glyphs
                .iter()
                .any(|glyph| glyph.color == theme.alert_color(kind)));
            let body_line = lines
                .iter()
                .find(|line| {
                    line.fragments
                        .iter()
                        .any(|fragment| fragment.text.contains(body))
                })
                .unwrap_or_else(|| panic!("missing {label} body"));
            assert!(body_line
                .decorations
                .iter()
                .any(|decoration| decoration.color == theme.alert_bg(kind)));
            assert!(body_line
                .left_bars
                .iter()
                .any(|bar| bar.color == theme.alert_color(kind)));
        }
    }

    #[test]
    fn inline_code_gets_a_rounded_background() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("before `code` after\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 500.0, &theme);
        let line = lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.style.code))
            .expect("code fragment");
        let code = line
            .fragments
            .iter()
            .find(|f| f.style.code)
            .expect("code fragment");
        assert_eq!(code.text, "code");
        let background = line
            .decorations
            .iter()
            .find(|decoration| decoration.color == theme.inline_code_bg)
            .expect("inline code background");
        assert!(background.radius > 0.0);
        let (left, right) = glyph_bounds(line);
        // The box spans the code run, with a little horizontal padding.
        let code_left = code.glyphs.first().unwrap().x as f32;
        let code_right = code
            .glyphs
            .last()
            .map(|g| g.x as f32 + g.w)
            .unwrap_or(code_left);
        assert!(background.x <= code_left);
        assert!(background.x + background.w >= code_right);
        assert!(left <= code_left && right >= code_right);
    }

    #[test]
    fn link_fragments_carry_their_destination() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("see [the docs](https://example.com/a) now\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 600.0, &theme);
        let line = lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.link.is_some()))
            .expect("link line");
        let fragment = line
            .fragments
            .iter()
            .find(|f| f.link.is_some())
            .expect("link fragment");
        assert_eq!(fragment.link.as_deref(), Some("https://example.com/a"));
        let glyph = fragment.glyphs.first().expect("glyph");
        let hit =
            crate::selection::link_at(&lines, glyph.x as f32 + 1.0, line.y + line.height * 0.5);
        assert_eq!(hit, Some("https://example.com/a"));
        // A point on plain text is not a link.
        let plain = lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.text.contains("see")))
            .expect("plain text line");
        assert!(crate::selection::link_at(&lines, 1.0, plain.y + 1.0).is_none());
    }

    #[test]
    fn footnote_references_are_superscript_and_definitions_are_appended() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("body[^a]\n\n[^a]: the note text\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..1200.0, 600.0, &theme);
        let reference = lines
            .iter()
            .flat_map(|line| &line.fragments)
            .find(|fragment| fragment.text.contains('\u{00b9}'))
            .expect("superscript reference");
        assert_eq!(reference.link.as_deref(), Some("#fn-1"));
        let glyph = reference.glyphs.first().expect("reference glyph");
        assert_eq!(glyph.color, theme.link);
        let heading = lines
            .iter()
            .flat_map(|line| &line.fragments)
            .any(|fragment| fragment.text == "脚注");
        assert!(heading, "missing footnote section heading");
        let definition = lines
            .iter()
            .flat_map(|line| &line.fragments)
            .any(|fragment| fragment.text.contains("the note text"));
        assert!(definition, "missing footnote definition body");
        let marker = lines
            .iter()
            .filter_map(|line| line.marker.as_ref())
            .any(|marker| marker.text == "1.");
        assert!(marker, "missing definition number");
    }

    // --- Phase 3b-2: details, kbd/sup/sub and images -------------------

    #[test]
    fn closed_details_hides_its_body_until_opened() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let md = "<details>\n<summary>More</summary>\n\nhidden body text\n\n</details>\n";
        let mut doc = Document::parse(md);
        let mut cache = HeightCache::new();
        let closed = layout_with_heights(
            &mut fonts,
            &doc,
            &mut cache,
            &mut CodeBlockStyles::default(),
            0.0..2000.0,
            600.0,
            &theme,
            None,
        );
        assert!(
            closed
                .lines
                .iter()
                .flat_map(|line| &line.fragments)
                .any(|fragment| fragment.text.contains("More")),
            "missing summary"
        );
        assert!(
            !closed
                .lines
                .iter()
                .flat_map(|line| &line.fragments)
                .any(|fragment| fragment.text.contains("hidden body")),
            "closed details laid out its body"
        );
        let summary_line = closed
            .lines
            .iter()
            .find(|line| line.details.is_some())
            .expect("clickable summary");
        assert_eq!(summary_line.details, Some(doc.blocks[0].id));

        let id = doc.blocks[0].id;
        assert_eq!(doc.toggle_details(id), Some(true));
        let mut open_cache = HeightCache::new();
        let open = layout_with_heights(
            &mut fonts,
            &doc,
            &mut open_cache,
            &mut CodeBlockStyles::default(),
            0.0..2000.0,
            600.0,
            &theme,
            None,
        );
        assert!(open
            .lines
            .iter()
            .flat_map(|line| &line.fragments)
            .any(|fragment| fragment.text.contains("hidden body")));
        assert!(open.total > closed.total);
    }

    #[test]
    fn kbd_sup_sub_and_br_styles_are_applied() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("a <kbd>Ctrl</kbd> E<sup>2</sup> H<sub>2</sub>O<br>next\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
        let kbd = lines
            .iter()
            .flat_map(|line| &line.fragments)
            .find(|fragment| fragment.text.contains("Ctrl"))
            .expect("kbd fragment");
        assert!(kbd.style.kbd);
        assert_eq!(kbd.glyphs[0].color, theme.kbd_text);
        let kbd_line = lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.style.kbd))
            .expect("kbd line");
        assert!(kbd_line
            .decorations
            .iter()
            .any(|decoration| decoration.color == theme.kbd_bg));
        let sup = lines
            .iter()
            .flat_map(|line| &line.fragments)
            .find(|fragment| fragment.text == "2" && fragment.style.sup)
            .expect("superscript fragment");
        let sub = lines
            .iter()
            .flat_map(|line| &line.fragments)
            .find(|fragment| fragment.text == "2" && fragment.style.sub)
            .expect("subscript fragment");
        // Scaled glyphs sit above/below the baseline of the surrounding text.
        let normal = lines
            .iter()
            .flat_map(|line| &line.fragments)
            .find(|fragment| fragment.text.contains("H"))
            .and_then(|fragment| fragment.glyphs.first())
            .expect("normal glyph");
        assert!(sup.glyphs[0].y < normal.y);
        assert!(sub.glyphs[0].y > normal.y);
        assert!(
            lines
                .iter()
                .filter(|line| !line.fragments.is_empty())
                .count()
                >= 2,
            "hard break did not start a new line"
        );
    }

    #[test]
    fn images_reserve_their_final_size_and_decode_asynchronously() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let dir = std::env::temp_dir().join(format!(
            "qmdv-image-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("pic.png");
        let mut buffer = image::RgbaImage::new(8, 4);
        for pixel in buffer.pixels_mut() {
            *pixel = image::Rgba([255, 0, 0, 255]);
        }
        image::DynamicImage::ImageRgba8(buffer)
            .save(&path)
            .expect("write png");

        let shared = crate::SharedImages::new(crate::DEFAULT_IMAGE_CACHE_BYTES);
        let media = MediaContext::new(dir.clone(), shared.clone());
        let doc = Document::parse("![red](pic.png)\n");
        let mut renderer = crate::Renderer::new();
        renderer.set_media(Some(media));
        let mut canvas = Canvas::new(400, 300);
        renderer.render(
            &mut fonts,
            crate::Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 400.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let snapshot = renderer.snapshot().expect("snapshot");
        let placement = snapshot
            .lines
            .iter()
            .find_map(|line| line.image.as_ref())
            .expect("image placement");
        assert_eq!(placement.state, ImageState::Loading);
        assert!((placement.w - 8.0).abs() < 0.5);
        assert!((placement.h - 4.0).abs() < 0.5);
        let requests = renderer.take_image_requests();
        assert_eq!(requests.len(), 1, "decode was not requested");
        let decoded = crate::media::decode_image(&requests[0]).expect("decode");
        shared.finish(requests[0].key.clone(), Ok(decoded));

        renderer.render(
            &mut fonts,
            crate::Frame {
                doc: &doc,
                scroll_y: 0.0,
                width: 400.0,
                height: 300.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
        );
        let placement = renderer
            .snapshot()
            .expect("snapshot")
            .lines
            .iter()
            .find_map(|line| line.image.clone())
            .expect("image placement");
        assert_eq!(placement.state, ImageState::Ready);
        assert_eq!(placement.image.as_ref().map(|image| image.width()), Some(8));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn image_placeholder_height_matches_the_measured_total() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("![missing alt](no-such-image.png)\n");
        let layout = layout_lines(&mut fonts, &doc, 0.0..600.0, 400.0, &theme);
        let image_line = layout
            .iter()
            .find(|line| line.image.is_some())
            .expect("image line");
        let placement = image_line.image.as_ref().unwrap();
        assert!(matches!(
            placement.state,
            ImageState::Error | ImageState::Unsupported
        ));
        assert!(image_line.height >= placement.h);
        assert!(image_line
            .fragments
            .iter()
            .any(|f| f.text.contains("no-such-image")
                || f.text.contains("missing alt")
                || f.text.contains("画像")));
        let estimated = content_height(&doc, 400.0, &theme);
        let layout_total: f32 = layout.iter().map(|line| line.height).sum();
        assert!(
            (estimated - layout_total).abs() < theme.block_gap + 1.0,
            "estimate {estimated} vs layout {layout_total}"
        );
    }

    /// Count the horizontal 1px grid lines (the table's top + per-row bottom
    /// separators) in a laid-out table.
    fn horizontal_table_lines(lines: &[Line]) -> Vec<f32> {
        let mut y: Vec<f32> = lines
            .iter()
            .flat_map(|line| {
                line.decorations
                    .iter()
                    .filter(|decoration| decoration.h <= 1.5 && decoration.w > 40.0)
                    .map(move |decoration| line.y + decoration.y)
            })
            .collect();
        y.sort_by(|a, b| a.partial_cmp(b).unwrap());
        y.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        y
    }

    #[test]
    fn every_table_row_draws_its_bottom_border() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        // A row whose columns wrap differently must still produce one bottom
        // separator per row: the shortest column no longer ends at row_bottom.
        let doc = Document::parse(
            "| a | b |\n| - | - |\n| one | short |\n| this cell has enough words to wrap into several visual lines | x |\n",
        );
        let lines = layout_lines(&mut fonts, &doc, 0.0..2000.0, 220.0, &theme);
        let separators = horizontal_table_lines(&lines);
        // Top edge + one bottom edge for each of the three rows.
        assert_eq!(
            separators.len(),
            4,
            "expected 4 horizontal rules, got {separators:?}"
        );
    }

    #[test]
    fn fully_empty_table_rows_keep_their_band_and_separator() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("| a | b |\n| - | - |\n|  |  |\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
        // The empty body row still contributes a line (with the grid/bottom
        // separator) between the header and the table's bottom edge.
        let separators = horizontal_table_lines(&lines);
        assert!(separators.len() >= 3, "empty row dropped: {separators:?}");
        assert!(
            lines.iter().any(|line| line.x_range.is_none()
                && line.fragments.is_empty()
                && !line.decorations.is_empty()),
            "empty row carrier missing"
        );
    }

    #[test]
    fn block_images_honour_the_paragraph_alignment() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let left = layout_lines(
            &mut fonts,
            &Document::parse("![alt](x.png)\n"),
            0.0..600.0,
            600.0,
            &theme,
        );
        let left_x = left
            .iter()
            .find_map(|line| line.image.as_ref().map(|p| p.x))
            .expect("image");
        assert!((left_x - theme.margin).abs() < 0.5);

        let centered = layout_lines(
            &mut fonts,
            &Document::parse("<p align=\"center\">![alt](x.png)</p>\n"),
            0.0..600.0,
            600.0,
            &theme,
        );
        let placement = centered
            .iter()
            .find_map(|line| line.image.clone())
            .expect("centered image");
        assert!(
            placement.x > left_x + 40.0,
            "centered image not shifted: {} vs {}",
            placement.x,
            left_x
        );
        let content_width = 600.0 - theme.margin * 2.0;
        let expected = theme.margin + (content_width - placement.w) * 0.5;
        assert!((placement.x - expected).abs() < 1.5);
    }

    #[test]
    fn nested_sup_and_sub_restore_both_flags() {
        let doc = Document::parse("<sup>a<sub>b</sub>c</sup>\n");
        let BlockKind::Paragraph { inlines, .. } = &doc.blocks[0].kind else {
            panic!("expected paragraph");
        };
        let runs = flatten(inlines);
        let style_of = |needle: &str| {
            runs.iter()
                .find(|run| run.text.contains(needle))
                .map(|run| run.style)
                .expect("run")
        };
        assert!(style_of("a").sup && !style_of("a").sub);
        assert!(style_of("b").sub && !style_of("b").sup);
        // The outer <sup> is restored after the nested <sub> closes.
        assert!(style_of("c").sup && !style_of("c").sub);
    }
}
