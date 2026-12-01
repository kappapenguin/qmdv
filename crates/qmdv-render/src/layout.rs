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
use qmdv_core::doc::{Block, BlockKind, Document, Inline};
use qmdv_core::lines::LineSource;
use qmdv_highlight::{HighlightJob, Highlighter};

use crate::code::{shape_code_row, CodeRowSpec, TAB_WIDTH};
use crate::fonts::Fonts;
use crate::theme::{Color, Theme};

/// Horizontal indent applied per list/quote nesting level.
const INDENT_STEP: f32 = 24.0;
/// Vertical overscan (extra margin) applied around the viewport.
const OVERSCAN_LINES: f32 = 2.0;
/// Largest Markdown code block that is prepared for highlighting. Bigger
/// blocks stay plain rather than walking megabytes on the UI thread.
const MAX_HIGHLIGHTED_BLOCK_BYTES: usize = 2 * 1024 * 1024;
/// Code blocks above this size keep only checkpoints and highlight the visible
/// rows on demand instead of storing every line's spans.
const MAX_FULL_BLOCK_BYTES: usize = 256 * 1024;

/// Style flags of a text fragment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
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
    pub glyphs: Vec<Glyph>,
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
    pub fragments: Vec<Fragment>,
    /// Full-width background (code blocks).
    pub background: Option<Color>,
    /// Quote bars, outermost first (nested quotes add more).
    pub left_bars: Vec<LeftBar>,
    /// Draw a horizontal rule through this line.
    pub rule: bool,
    pub marker: Option<Marker>,
}

/// An internal styled text run (post-flatten).
struct Run {
    text: String,
    style: TextStyle,
}

/// Layout parameters that invalidate cached measurements when they change.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutKey {
    pub width: f32,
    pub base_font_size: f32,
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
    pub fn prepare(&mut self, doc: &Document, width: f32, theme: &Theme) {
        let key = LayoutKey::new(width, theme);
        if self.key.as_ref() == Some(&key) && self.slots == block_slot_count(doc) && self.slots > 0
        {
            return;
        }
        self.key = Some(key);
        self.total = None;
        self.estimates = estimate_all(doc, content_width(width, theme), theme);
        self.slots = block_slot_count(doc);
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
    pub fn total_height(&mut self, doc: &Document, width: f32, theme: &Theme) -> f32 {
        self.prepare(doc, width, theme);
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
    dark: bool,
    source: Arc<LineSource>,
    job: Option<Arc<HighlightJob>>,
    attempted: bool,
}

impl CodeBlockStyles {
    /// Drop all cached block highlighting (new document / font reset).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn highlight_for(
        &mut self,
        block: usize,
        text: &str,
        lang: &str,
        dark: bool,
    ) -> (Arc<LineSource>, Option<Arc<HighlightJob>>) {
        let stale_source = self
            .entries
            .get(&block)
            .map_or(true, |entry| entry.text_len != text.len());
        if stale_source {
            self.entries.insert(
                block,
                CachedBlock {
                    lang: lang.to_owned(),
                    text_len: text.len(),
                    dark,
                    source: Arc::new(LineSource::from_text(text)),
                    job: None,
                    attempted: false,
                },
            );
        }
        let entry = self.entries.get_mut(&block).expect("inserted above");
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
    /// Ordinal (index into `Document::blocks`) of the top-level block, shared
    /// by every nested line (for search highlighting).
    block: usize,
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
}

/// Result of one layout pass.
pub(crate) struct LayoutOutput {
    pub lines: Vec<Line>,
    pub total: f32,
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
    )
    .lines
}

/// Total estimated height of the document at the given viewport width
/// (suitable for scroll clamping when no measurements exist yet).
pub fn content_height(doc: &Document, width: f32, theme: &Theme) -> f32 {
    let content_width = content_width(width, theme);
    doc.blocks
        .iter()
        .map(|b| estimate_block_height(b, content_width, theme))
        .sum()
}

/// Lay out visible blocks, updating the height cache.
pub(crate) fn layout_with_heights(
    fonts: &mut Fonts,
    doc: &Document,
    cache: &mut HeightCache,
    code_styles: &mut CodeBlockStyles,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
) -> LayoutOutput {
    cache.prepare(doc, width, theme);
    let content_width = content_width(width, theme);
    let overscan = overscan(theme);
    let mut out = Vec::new();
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
                block: top_index,
            };
            layout_block(&mut ctx, block, area, &mut out)
        };
        cache.set_measured(block.id, real_h);
        y += real_h;
    }
    let total = y;
    cache.total = Some(total);
    LayoutOutput { lines: out, total }
}

/// Estimate the height of every block in the document (cheap, no shaping).
fn estimate_all(doc: &Document, content_width: f32, theme: &Theme) -> Vec<f32> {
    let mut estimates = Vec::new();
    for block in &doc.blocks {
        estimate_into(block, content_width, theme, &mut estimates);
    }
    estimates
}

/// Total number of blocks (including nested ones). Block ids are dense, so
/// this also equals `max_id + 1`.
fn block_slot_count(doc: &Document) -> usize {
    fn count(block: &Block) -> usize {
        let children = match &block.kind {
            BlockKind::List { items, .. } => items
                .iter()
                .map(|item| item.blocks.iter().map(count).sum::<usize>())
                .sum(),
            BlockKind::Quote { blocks, .. } => blocks.iter().map(count).sum(),
            _ => 0,
        };
        1 + children
    }
    doc.blocks.iter().map(count).sum()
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
                TextSpec {
                    font_size,
                    color: ctx.theme.heading,
                },
                out,
            )
        }
        BlockKind::Paragraph { inlines } => shape_runs(
            ctx,
            &flatten(inlines),
            area,
            TextSpec {
                font_size: ctx.theme.base_font_size,
                color: ctx.theme.text,
            },
            out,
        ),
        BlockKind::List {
            ordered,
            start,
            items,
        } => layout_list(ctx, *ordered, *start, items, area, out),
        BlockKind::Quote { blocks, .. } => layout_quote(ctx, blocks, area, out),
        BlockKind::CodeBlock { text, lang } => layout_code_block(ctx, text, lang, area, out),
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
                },
                &ctx.y_range,
            );
            height
        }
        BlockKind::RawHtml { text } => shape_plain_text(
            ctx,
            text,
            area,
            TextSpec {
                font_size: ctx.theme.base_font_size,
                color: ctx.theme.text,
            },
            out,
        ),
        BlockKind::Table { header, rows, .. } => {
            // MVP: render table rows as pipe-separated text (alignment in Phase 3).
            let text = header
                .iter()
                .chain(rows.iter())
                .map(|row| table_row_text(row))
                .collect::<Vec<_>>()
                .join("\n");
            shape_plain_text(
                ctx,
                &text,
                area,
                TextSpec {
                    font_size: ctx.theme.base_font_size,
                    color: ctx.theme.text,
                },
                out,
            )
        }
    };
    content + ctx.theme.block_gap
}

fn table_row_text(row: &[Vec<Inline>]) -> String {
    row.iter()
        .map(|cell| inline_text(cell))
        .collect::<Vec<_>>()
        .join(" | ")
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
    let item_x = area.x + INDENT_STEP;
    let item_width = (area.width - INDENT_STEP).max(1.0);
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
            let marker = Marker {
                text: marker_text.clone(),
                x: area.x,
                glyphs: shape_marker(
                    ctx,
                    &marker_text,
                    area.x,
                    cur_y,
                    TextSpec {
                        font_size: ctx.theme.base_font_size,
                        color: ctx.theme.marker,
                    },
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

/// Layout a block quote, virtualizing across inner blocks.
fn layout_quote(ctx: &mut Ctx, blocks: &[Block], area: Area, out: &mut Vec<Line>) -> f32 {
    let inner_x = area.x + INDENT_STEP;
    let inner_width = (area.width - INDENT_STEP).max(1.0);
    let before = out.len();
    let h = layout_blocks(
        ctx,
        blocks,
        Area {
            x: inner_x,
            y: area.y,
            width: inner_width,
        },
        out,
    );
    let bar = LeftBar {
        x: (area.x + 8.0).max(0.0),
        thickness: 4.0,
        color: ctx.theme.quote_bar,
    };
    // Muted quote text: recolor normal prose/headings/markers, but keep the
    // distinct link and inline-code colors readable inside quotes.
    let quote_text = ctx.theme.quote_text;
    let body = [ctx.theme.text, ctx.theme.heading, ctx.theme.marker];
    for line in &mut out[before..] {
        line.left_bars.push(bar);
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
    h
}

/// Layout a code block with a full-width background and no wrapping.
///
/// Only rows intersecting the viewport are shaped; the total height is the
/// line count times the fixed line height. When the highlighter is loaded (it
/// is prepared on a background thread), token colors come from
/// [`CodeBlockStyles`]; until then rows are drawn in the plain code color.
fn layout_code_block(
    ctx: &mut Ctx,
    text: &str,
    lang: &str,
    area: Area,
    out: &mut Vec<Line>,
) -> f32 {
    let font_size = ctx.theme.base_font_size;
    let line_height = ctx.theme.line_height_for(font_size);
    let line_count = code_line_count(text);
    let total = line_height * line_count as f32;

    // Visible row range (with one row of padding on each side).
    let first = ((ctx.y_range.start - area.y) / line_height)
        .floor()
        .max(0.0) as usize;
    let first = first.saturating_sub(1);
    let last =
        (((ctx.y_range.end - area.y) / line_height).ceil().max(0.0) as usize + 2).min(line_count);
    if first >= last {
        return total;
    }

    let (source, job) = ctx
        .code_styles
        .highlight_for(ctx.block, text, lang, ctx.theme.dark);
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
                top: area.y + row as f32 * line_height,
                width: area.width.max(1.0),
                font_size,
                line_height,
                wrap: false,
                default_color: ctx.theme.code_text,
                block: ctx.block,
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
    let metrics = Metrics::new(spec.font_size, ctx.theme.line_height_for(spec.font_size));
    let mut spans = Vec::with_capacity(runs.len());
    for (i, run) in runs.iter().enumerate() {
        spans.push((
            run.text.clone(),
            attrs_for(run.style, spec.color, i + 1, ctx.theme),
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
            let g = Glyph {
                cache_key: phys.cache_key,
                x: phys.x,
                y: phys.y,
                color: glyph.color_opt.map(from_cosmic).unwrap_or(spec.color),
                w: glyph.w,
                font_size: glyph.font_size,
                strike: runs[run_id].style.strike,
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
        push_line(
            out,
            Line {
                y: line_top,
                height: run.line_height,
                x: area.x,
                block: ctx.block,
                fragments,
                background: None,
                left_bars: Vec::new(),
                rule: false,
                marker: None,
            },
            &ctx.y_range,
        );
        total += run.line_height;
    }
    total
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
    Some(Fragment {
        text: line_text[first..last].to_owned(),
        byte_range: 0..(last - first),
        style,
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
    }];
    shape_runs(ctx, &runs, area, spec, out)
}

/// Shape a single-run marker and return its glyphs.
fn shape_marker(ctx: &mut Ctx, text: &str, x: f32, y: f32, spec: TextSpec) -> Vec<Glyph> {
    let mut lines = Vec::new();
    let runs = vec![Run {
        text: text.to_owned(),
        style: TextStyle::default(),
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
fn estimate_block_height(block: &Block, width: f32, theme: &Theme) -> f32 {
    let mut scratch = Vec::new();
    estimate_into(block, width, theme, &mut scratch)
}

/// Recursively compute estimates, storing each block's height by id.
fn estimate_into(block: &Block, width: f32, theme: &Theme, estimates: &mut Vec<f32>) -> f32 {
    let content = match &block.kind {
        BlockKind::Heading { level, inlines, .. } => {
            let font_size = theme.heading_font_size(*level);
            estimate_lines(inline_units(inlines), width, font_size, theme)
        }
        BlockKind::Paragraph { inlines } => {
            estimate_lines(inline_units(inlines), width, theme.base_font_size, theme)
        }
        BlockKind::List { items, .. } => {
            let item_width = (width - INDENT_STEP).max(1.0);
            items
                .iter()
                .flat_map(|i| &i.blocks)
                .map(|b| estimate_into(b, item_width, theme, estimates))
                .sum()
        }
        BlockKind::Quote { blocks, .. } => {
            let inner_width = (width - INDENT_STEP).max(1.0);
            blocks
                .iter()
                .map(|b| estimate_into(b, inner_width, theme, estimates))
                .sum()
        }
        BlockKind::CodeBlock { text, .. } => {
            theme.line_height_for(theme.base_font_size) * code_line_count(text) as f32
        }
        BlockKind::Rule => theme.line_height_for(theme.base_font_size),
        BlockKind::RawHtml { text } => {
            theme.line_height_for(theme.base_font_size) * text.lines().count().max(1) as f32
        }
        BlockKind::Table { header, rows, .. } => {
            theme.line_height_for(theme.base_font_size) * (header.len() + rows.len()).max(1) as f32
        }
    };
    let height = content + theme.block_gap;
    if estimates.len() <= block.id {
        estimates.resize(block.id + 1, 0.0);
    }
    estimates[block.id] = height;
    height
}

fn estimate_lines(units: usize, width: f32, font_size: f32, theme: &Theme) -> f32 {
    let chars_per_line = (width / (font_size * 0.6)).max(1.0);
    let lines = (units as f32 / chars_per_line).ceil().max(1.0);
    lines * theme.line_height_for(font_size)
}

fn attrs_for(style: TextStyle, color: Color, metadata: usize, theme: &Theme) -> Attrs<'static> {
    let color = if style.link {
        theme.link
    } else if style.code {
        theme.code_text
    } else {
        color
    };
    let mut attrs = Attrs::new().color(color.to_cosmic()).metadata(metadata);
    if style.code {
        attrs = attrs.family(Family::Monospace);
    }
    if style.bold {
        attrs = attrs.weight(cosmic_text::Weight::BOLD);
    }
    if style.italic {
        attrs = attrs.style(cosmic_text::Style::Italic);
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
        Some(true) => "[x]".to_owned(),
        Some(false) => "[ ]".to_owned(),
        None if ordered => format!("{number}."),
        None => "\u{2022}".to_owned(),
    }
}

/// Flatten nested inline elements into styled text runs.
fn flatten(inlines: &[Inline]) -> Vec<Run> {
    let mut out = Vec::new();
    let mut style = TextStyle::default();
    flatten_inlines(inlines, &mut out, &mut style);
    out
}

fn flatten_inlines(inlines: &[Inline], out: &mut Vec<Run>, style: &mut TextStyle) {
    for inline in inlines {
        match inline {
            Inline::Text(t) => push_run(out, t, *style),
            Inline::Code(t) => {
                let mut s = *style;
                s.code = true;
                push_run(out, t, s);
            }
            Inline::Strong(children) => {
                let previous = style.bold;
                style.bold = true;
                flatten_inlines(children, out, style);
                style.bold = previous;
            }
            Inline::Emphasis(children) => {
                let previous = style.italic;
                style.italic = true;
                flatten_inlines(children, out, style);
                style.italic = previous;
            }
            Inline::Strikethrough(children) => {
                let previous = style.strike;
                style.strike = true;
                flatten_inlines(children, out, style);
                style.strike = previous;
            }
            Inline::Link { children, .. } => {
                let previous = style.link;
                style.link = true;
                flatten_inlines(children, out, style);
                style.link = previous;
            }
            Inline::Image { alt, .. } => push_run(out, alt, *style),
            Inline::SoftBreak => push_run(out, " ", *style),
            Inline::HardBreak => push_run(out, "\n", *style),
            Inline::RawHtml(t) => push_run(out, t, *style),
        }
    }
}

fn push_run(out: &mut Vec<Run>, text: &str, style: TextStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if last.style == style {
            last.text.push_str(text);
            return;
        }
    }
    out.push(Run {
        text: text.to_owned(),
        style,
    });
}

/// Visible text of a nested inline sequence (used for table cells).
fn inline_text(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            Inline::Text(t) | Inline::Code(t) | Inline::RawHtml(t) => out.push_str(t),
            Inline::Strong(c) | Inline::Emphasis(c) | Inline::Strikethrough(c) => {
                out.push_str(&inline_text(c));
            }
            Inline::Link { children, .. } => out.push_str(&inline_text(children)),
            Inline::Image { alt, .. } => out.push_str(alt),
            Inline::SoftBreak | Inline::HardBreak => out.push(' '),
        }
    }
    out
}

/// Approximate visual width of nested inline content without allocating.
/// ASCII counts as one column, everything else as two.
fn inline_units(inlines: &[Inline]) -> usize {
    let mut units = 0;
    for inline in inlines {
        match inline {
            Inline::Text(t) | Inline::Code(t) | Inline::RawHtml(t) => units += text_units(t),
            Inline::Strong(c) | Inline::Emphasis(c) | Inline::Strikethrough(c) => {
                units += inline_units(c);
            }
            Inline::Link { children, .. } => units += inline_units(children),
            Inline::Image { alt, .. } => units += text_units(alt),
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
        );
        let total_at_top = cache.total_height(&doc, 320.0, &theme);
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
        );
        assert!(!scrolled.lines.is_empty(), "expected visible list items");
        let total_scrolled = cache.total_height(&doc, 320.0, &theme);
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
        );
        let total_back = cache.total_height(&doc, 320.0, &theme);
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
        );
        let narrow = cache.total_height(&doc, 320.0, &theme);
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
        );
        assert_ne!(cache.key, key_before);
        let wide = cache.total_height(&doc, 900.0, &theme);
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
        );
        let expected = line_height * 5000.0 + theme.block_gap;
        assert!((top.total - expected).abs() < 1.0, "total {}", top.total);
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
        );
        assert!(!mid.lines.is_empty());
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
            estimate_all(&doc, content_width(400.0, &theme), &theme).len(),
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
    fn code_block_trailing_newline_adds_no_background_row() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let doc = Document::parse("```\nalpha\nbeta\ngamma\n```\n");
        let lines = layout_lines(&mut fonts, &doc, 0.0..600.0, 600.0, &theme);
        let code_rows = lines
            .iter()
            .filter(|line| line.background.is_some())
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

        let table_line = lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.text == "a | b"))
            .expect("table header row");
        let header = &lines[table_line].fragments[0];
        assert_eq!(header.byte_range, 0..header.text.len());
        assert!(header
            .glyphs
            .iter()
            .all(|g| g.byte_end <= header.text.len()));
        let body_line = lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.text == "1 | 2"))
            .expect("table body row");
        let body = &lines[body_line].fragments[0];
        assert_eq!(body.byte_range, 0..body.text.len());
        let query = qmdv_core::search::SearchQuery::new("2");
        let hits = qmdv_core::search::find_matches_in(&body.text, &query);
        assert_eq!(hits.len(), 1);
        assert_eq!(&body.text[hits[0].clone()], "2");
        assert!(body.glyphs.iter().any(|g| g.byte == hits[0].start));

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
}
