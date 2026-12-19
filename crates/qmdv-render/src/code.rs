//! Code-file layout: virtualized logical lines, a fixed line-number gutter,
//! soft wrapping and horizontal scrolling.
//!
//! Layout is line-based and virtual: only rows intersecting the viewport (plus
//! a few overscan rows) are shaped. Per-line heights are cached for the current
//! width/wrap/font combination so scrolling a 100k-line file only touches the
//! visible rows after the first pass.
//!
//! Byte positions are always relative to the *tab-expanded logical line* (the
//! same text [`qmdv_highlight::HighlightJob`] tokenizes), so token spans,
//! shaped glyphs, selection and copy all agree. Tab bytes therefore copy as
//! spaces, which is the expected read-only viewer behaviour.

use std::borrow::Cow;
use std::ops::Range;

use cosmic_text::{Attrs, Buffer, Family, Metrics, Shaping, Wrap};
use qmdv_core::lines::LineSource;
pub use qmdv_core::lines::{TAB_WIDTH, char_cell_width};
use qmdv_highlight::{HighlightJob, HighlightStyle, StyledSpan};

use crate::canvas::CanvasMut;
use crate::fonts::Fonts;
use crate::layout::{Fragment, Glyph, Line, TextStyle};
use crate::theme::{Color, Theme};
use crate::ui::{UiText, draw_text};
use crate::{Rect, Viewport, fill_area};

/// Horizontal padding around gutter numbers.
const GUTTER_PADDING: f32 = 8.0;
/// Gap between the gutter and the start of the code text.
const GUTTER_GAP: f32 = 10.0;
/// Extra rows measured above/below the viewport while scrolling.
const OVERSCAN_LINES: f32 = 3.0;
/// Guard against pathological single-line minified files.
const MAX_WRAP_ROWS: usize = 10_000;
/// Unwrapped lines wider than this are shaped only inside the horizontal
/// viewport window; normal lines keep the full-line shaping path.
const MAX_FULL_SHAPE_CELLS: usize = 512;
/// Extra columns shaped on each side of an unwrapped viewport window.
const H_VIEWPORT_OVERSCAN_COLS: usize = 32;
/// Approximate advance width of a monospace glyph as a fraction of the size.
const MONO_ADVANCE: f32 = 0.6;

/// Code view state that belongs to one tab.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CodeView {
    /// Soft-wrap long logical lines (default off: horizontal scroll).
    pub wrap: bool,
    /// Horizontal scroll offset in logical pixels (used when `wrap == false`).
    pub h_scroll: f32,
    /// Tab stop width in columns (presets: 2 / 4 / 8).
    pub tab_width: usize,
}

impl Default for CodeView {
    fn default() -> Self {
        Self {
            wrap: false,
            h_scroll: 0.0,
            tab_width: TAB_WIDTH,
        }
    }
}

/// Cell advance of `ch` when placed at display column `col` (tabs stop at
/// multiples of [`TAB_WIDTH`]).
#[inline]
fn cell_advance(ch: char, col: usize) -> usize {
    if ch == '\t' {
        TAB_WIDTH - (col % TAB_WIDTH)
    } else {
        char_cell_width(ch)
    }
}

/// Streaming cursor over the cell grid of a shaped row.
///
/// Glyphs arrive in increasing byte order, so each column lookup only advances
/// a `chars()` iterator instead of materializing a per-character table for the
/// whole line (which would be O(line bytes) memory on every frame).
struct CellCursor<'a> {
    text: &'a str,
    byte: usize,
    col: usize,
}

impl<'a> CellCursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            byte: 0,
            col: 0,
        }
    }

    /// Cell column at byte offset `byte` (clamped to the text bounds).
    fn col_at(&mut self, byte: usize) -> usize {
        let byte = byte.min(self.text.len());
        if byte < self.byte {
            *self = Self::new(self.text);
        }
        while self.byte < byte {
            let Some(ch) = self.text[self.byte..].chars().next() else {
                break;
            };
            self.byte += ch.len_utf8();
            self.col += cell_advance(ch, self.col);
        }
        self.col
    }
}

/// One visual (possibly wrapped) segment of a logical code row.
#[derive(Debug, Clone, Copy)]
struct RowSegment {
    /// Byte end of this visual row (exclusive).
    end: usize,
    /// Starting cell column of this row within the logical line.
    start_col: usize,
}

/// Visual wrapped-row boundaries of `text`, capped at [`MAX_WRAP_ROWS`].
///
/// Height capping: the final row absorbs the rest of the line so shaped row
/// counts always match `CodeMetrics::prepare` / `wrapped_rows_raw`.
fn row_segments_raw(text: &str, max_cells: usize) -> Vec<RowSegment> {
    let max_cells = max_cells.max(1);
    let mut segments = Vec::new();
    let mut seg_col = 0usize;
    let mut local = 0usize;
    let mut col = 0usize;
    for (start, ch) in text.char_indices() {
        let cells = cell_advance(ch, col);
        let char_col = col;
        col += cells;
        if cells == 0 {
            continue;
        }
        if local > 0 && local + cells > max_cells {
            if segments.len() + 1 >= MAX_WRAP_ROWS {
                // Cap at MAX_WRAP_ROWS rows: the final row keeps at most one
                // wrapped row of cells instead of absorbing the whole line.
                segments.push(RowSegment {
                    end: start,
                    start_col: seg_col,
                });
                return segments;
            }
            segments.push(RowSegment {
                end: start,
                start_col: seg_col,
            });
            seg_col = char_col;
            local = 0;
        }
        local += cells;
    }
    segments.push(RowSegment {
        end: text.len(),
        start_col: seg_col,
    });
    segments
}

/// Visual row count of `text` when wrapped at `max_cells` cells (capped at
/// [`MAX_WRAP_ROWS`]), streaming over characters without allocating.
fn wrapped_rows_raw(text: &str, max_cells: usize) -> usize {
    let max_cells = max_cells.max(1);
    let mut rows = 1usize;
    let mut local = 0usize;
    let mut col = 0usize;
    for ch in text.chars() {
        let cells = cell_advance(ch, col);
        col += cells;
        if cells == 0 {
            continue;
        }
        if local > 0 && local + cells > max_cells {
            rows += 1;
            if rows >= MAX_WRAP_ROWS {
                return MAX_WRAP_ROWS;
            }
            local = 0;
        }
        local += cells;
    }
    rows
}

/// Byte offset just past visual row `target_row` (0-based) of `text`.
fn row_end_byte(text: &str, max_cells: usize, target_row: usize) -> usize {
    let max_cells = max_cells.max(1);
    let mut row_index = 0usize;
    let mut local = 0usize;
    let mut col = 0usize;
    for (start, ch) in text.char_indices() {
        let cells = cell_advance(ch, col);
        col += cells;
        if cells == 0 {
            continue;
        }
        if local > 0 && local + cells > max_cells {
            if row_index == target_row {
                return start;
            }
            row_index += 1;
            local = 0;
            if row_index >= MAX_WRAP_ROWS {
                // The capped final row ends at the first overflowing character
                // instead of absorbing the remainder of a huge line.
                return start;
            }
        }
        local += cells;
    }
    text.len()
}

/// Total cell width of one logical code row (tabs expanded to 4-cell stops).
pub(crate) fn code_line_cells(text: &str) -> usize {
    let mut col = 0usize;
    for ch in text.chars() {
        col += cell_advance(ch, col);
    }
    col
}

/// Half-open horizontal column window `(start, end)` for an unwrapped row drawn
/// at `h_scroll` inside `viewport_width`, padded by [`H_VIEWPORT_OVERSCAN_COLS`]
/// on both sides. Returns `None` when the geometry is not finite.
pub(crate) fn column_window(
    h_scroll: f32,
    viewport_width: f32,
    cell_w: f32,
) -> Option<(usize, usize)> {
    if !h_scroll.is_finite() || !viewport_width.is_finite() || !cell_w.is_finite() || cell_w <= 0.0
    {
        return None;
    }
    let scroll = h_scroll.max(0.0);
    let start = ((scroll / cell_w).floor() as usize).saturating_sub(H_VIEWPORT_OVERSCAN_COLS);
    let visible_end = ((scroll + viewport_width.max(0.0)) / cell_w).ceil() as usize;
    let end = visible_end
        .saturating_add(H_VIEWPORT_OVERSCAN_COLS)
        .max(start.saturating_add(1));
    Some((start, end))
}

/// Whether the line exceeds `limit` cells (short-circuits early so huge lines
/// are rejected after the first few hundred characters).
fn cells_exceed(text: &str, limit: usize) -> bool {
    let mut col = 0usize;
    for ch in text.chars() {
        col += cell_advance(ch, col);
        if col > limit {
            return true;
        }
    }
    false
}

/// Byte range and starting cell column of the characters overlapping the
/// half-open column window `[window_start, window_end)`.
fn column_slice(text: &str, window_start: usize, window_end: usize) -> (usize, usize, usize) {
    if window_end <= window_start {
        return (text.len(), text.len(), 0);
    }
    let bytes = text.as_bytes();
    let mut byte = 0usize;
    let mut col = 0usize;
    let mut start: Option<(usize, usize)> = None;
    while byte < bytes.len() {
        if col >= window_end {
            break;
        }
        let lead = bytes[byte];
        // Fast path for printable ASCII (the common case for huge minified
        // lines): one byte = one cell, without UTF-8 / cell-width dispatch.
        let (ch_len, cells) = if lead < 0x80 {
            let cells = if lead == b'\t' {
                TAB_WIDTH - (col % TAB_WIDTH)
            } else if (0x20..0x7F).contains(&lead) {
                1
            } else {
                0
            };
            (1, cells)
        } else {
            let ch = text[byte..].chars().next().unwrap_or('\u{FFFD}');
            (ch.len_utf8(), cell_advance(ch, col))
        };
        let next_col = col + cells;
        if start.is_none() && (next_col > window_start || (byte == 0 && window_start == 0)) {
            start = Some((byte, col));
        }
        col = next_col;
        byte += ch_len;
    }
    let end_byte = if col >= window_end { byte } else { bytes.len() };
    match start {
        Some((start_byte, start_col)) => (start_byte, end_byte.max(start_byte), start_col),
        None => (text.len(), text.len(), 0),
    }
}

/// Number of visual rows a logical code row occupies when wrapped at
/// `max_cells` cells.
///
/// Tabs are expanded at the same tab stops as [`LineSource::display_line`]
/// before wrapping, so the spaces of a tab may wrap individually exactly like
/// the rendered display row.
pub(crate) fn wrapped_row_count(text: &str, max_cells: usize) -> usize {
    let expanded = qmdv_core::lines::expand_tabs(text, TAB_WIDTH);
    wrapped_rows_raw(&expanded, max_cells)
}

/// Whether `ch` is a box-drawing / block-element glyph that should be placed
/// flush against its cell edge so adjacent lines connect without seams.
fn is_box_glyph(ch: char) -> bool {
    matches!(ch as u32, 0x2500..=0x259F)
}

/// Width reserved for line numbers at `font_size`.
pub(crate) fn gutter_width(line_count: usize, font_size: f32) -> f32 {
    let digits = line_count.max(1).ilog10() as f32 + 1.0;
    let digits = digits.max(2.0);
    (GUTTER_PADDING * 2.0 + digits * font_size * MONO_ADVANCE).max(28.0)
}

pub(crate) fn text_width(width: f32, gutter: f32) -> f32 {
    (width - gutter - GUTTER_GAP).max(1.0)
}

/// One rendered gutter number (wrapped continuation rows have none).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GutterEntry {
    /// Document Y of the first visual row of the logical line.
    pub y: f32,
    /// 1-based line number.
    pub number: usize,
}

/// Cache key for per-logical-line heights.
#[derive(Debug, Clone, PartialEq)]
struct CodeMetricKey {
    width: f32,
    base_font_size: f32,
    font_weight: u16,
    line_height_factor: f32,
    wrap: bool,
    tab_width: usize,
    line_count: usize,
    cell_w_bits: u32,
}

/// Per-logical-line visual heights for the current layout key.
#[derive(Debug, Default)]
pub(crate) struct CodeMetrics {
    key: Option<CodeMetricKey>,
    heights: Vec<f32>,
    total: f32,
    max_line_width: f32,
}

impl CodeMetrics {
    pub(crate) fn clear(&mut self) {
        self.key = None;
        self.heights.clear();
        self.total = 0.0;
        self.max_line_width = 0.0;
    }

    /// Whether any layout has been prepared yet.
    pub(crate) fn is_prepared(&self) -> bool {
        self.key.is_some()
    }

    /// Recompute estimates when the width/wrap/font/tab_width changed,
    /// otherwise keep measured heights.
    pub(crate) fn prepare_with_tab_width(
        &mut self,
        source: &LineSource,
        width: f32,
        theme: &Theme,
        wrap: bool,
        cell_w: f32,
        tab_width: usize,
    ) {
        let tab_width = qmdv_core::settings::sanitize_tab_width(tab_width);
        let cell_w = if cell_w.is_finite() && cell_w > 0.0 {
            cell_w
        } else {
            theme.base_font_size * MONO_ADVANCE
        };
        let key = CodeMetricKey {
            width,
            base_font_size: theme.base_font_size,
            font_weight: theme.font_weight,
            line_height_factor: theme.line_height_factor,
            wrap,
            tab_width,
            line_count: source.line_count(),
            cell_w_bits: cell_w.to_bits(),
        };
        if self.key.as_ref() == Some(&key) && self.heights.len() == key.line_count {
            return;
        }
        self.key = Some(key);
        let font_size = theme.base_font_size;
        let line_height = theme.line_height_for(font_size);
        let max_cells = ((width / cell_w).floor() as usize).max(1);
        self.heights.clear();
        self.heights.reserve(source.line_count());
        self.total = 0.0;
        self.max_line_width = 0.0;
        for index in 0..source.line_count() {
            let display: Cow<'_, str> = source
                .display_line(index, tab_width)
                .unwrap_or(Cow::Borrowed(""));
            let cells = code_line_cells(&display);
            let line_width = cells as f32 * cell_w;
            self.max_line_width = self.max_line_width.max(line_width);
            let rows = if wrap {
                wrapped_rows_raw(&display, max_cells).clamp(1, MAX_WRAP_ROWS)
            } else {
                1
            };
            let height = rows as f32 * line_height;
            self.heights.push(height);
            self.total += height;
        }
    }

    pub(crate) fn total(&self) -> f32 {
        self.total
    }

    /// Document Y of the top of logical line `line` (estimated for unmeasured
    /// rows; used to scroll a search result into view).
    pub(crate) fn top_of(&self, line: usize) -> f32 {
        self.heights
            .iter()
            .take(line)
            .copied()
            .sum::<f32>()
            .max(0.0)
    }

    fn max_h_scroll(&self, width: f32) -> f32 {
        (self.max_line_width - width).max(0.0)
    }
}

/// Result of one code layout pass.
pub(crate) struct CodeLayoutOutput {
    pub lines: Vec<Line>,
    pub total: f32,
    pub gutter_width: f32,
    pub gutter: Vec<GutterEntry>,
    pub max_h_scroll: f32,
}

/// Lay out the visible logical lines of a code file.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_code(
    fonts: &mut Fonts,
    source: &LineSource,
    job: Option<&HighlightJob>,
    view: CodeView,
    metrics: &mut CodeMetrics,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
) -> CodeLayoutOutput {
    layout_code_inner(
        fonts, source, job, view, metrics, y_range, width, theme, false,
    )
}

/// Like [`layout_code`], for full-document copy: shapes every line whole
/// (ignoring horizontal scroll and the viewport column window) so copied text
/// never drops characters from long unwrapped lines.
#[allow(clippy::too_many_arguments)]
pub(crate) fn layout_code_full(
    fonts: &mut Fonts,
    source: &LineSource,
    job: Option<&HighlightJob>,
    view: CodeView,
    metrics: &mut CodeMetrics,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
) -> CodeLayoutOutput {
    layout_code_inner(
        fonts, source, job, view, metrics, y_range, width, theme, true,
    )
}

#[allow(clippy::too_many_arguments)]
fn layout_code_inner(
    fonts: &mut Fonts,
    source: &LineSource,
    job: Option<&HighlightJob>,
    view: CodeView,
    metrics: &mut CodeMetrics,
    y_range: Range<f32>,
    width: f32,
    theme: &Theme,
    full_copy: bool,
) -> CodeLayoutOutput {
    let font_size = theme.base_font_size;
    let line_height = theme.line_height_for(font_size);
    let gutter = gutter_width(source.line_count(), font_size);
    let text_width = text_width(width, gutter);
    let measured = fonts.mono_cell_width(font_size);
    let cell_w = if measured.is_finite() && measured > 0.0 {
        measured
    } else {
        font_size * MONO_ADVANCE
    };
    let tab_width = qmdv_core::settings::sanitize_tab_width(view.tab_width);
    metrics.prepare_with_tab_width(source, text_width, theme, view.wrap, cell_w, tab_width);
    let col_window = if view.wrap || full_copy {
        None
    } else {
        let max_h_scroll = metrics.max_h_scroll(text_width);
        let scroll_x = if view.h_scroll.is_finite() {
            view.h_scroll.clamp(0.0, max_h_scroll)
        } else {
            0.0
        };
        column_window(scroll_x, text_width, cell_w)
    };

    let overscan = line_height * OVERSCAN_LINES;
    let mut visible: Vec<(usize, f32)> = Vec::new();
    let mut y = 0.0;
    for index in 0..source.line_count() {
        let height = metrics.heights.get(index).copied().unwrap_or(line_height);
        if y + height >= y_range.start - overscan && y <= y_range.end + overscan {
            visible.push((index, y));
        }
        y += height;
    }

    let mut lines = Vec::new();
    let mut gutter_entries = Vec::with_capacity(visible.len());
    if let (Some(first), Some(last)) = (visible.first(), visible.last()) {
        let first_index = first.0;
        let last_index = last.0;
        // One job query per visible range: full jobs slice, checkpointed jobs
        // resume from the nearest checkpoint once instead of per row.
        let span_rows = job.map(|job| job.spans_for_range(source, first_index, last_index + 1));
        let mut cursor_y = first.1;
        for (index, _) in &visible {
            let index = *index;
            let display = source
                .display_line(index, tab_width)
                .unwrap_or(Cow::Borrowed(""));
            let spans: &[StyledSpan] = span_rows
                .as_ref()
                .and_then(|rows| rows.get(index.saturating_sub(first_index)))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            // Cull wrapped sub-rows of a huge single line against the visible
            // Y window instead of shaping tens of thousands of off-screen rows.
            let row_window = view.wrap.then(|| {
                visible_row_window(
                    cursor_y,
                    line_height,
                    y_range.start - overscan,
                    y_range.end + overscan,
                )
            });
            let measured = shape_code_row(
                fonts,
                CodeRowSpec {
                    text: &display,
                    spans,
                    x: 0.0,
                    top: cursor_y,
                    width: text_width,
                    font_size,
                    font_weight: theme.font_weight,
                    line_height,
                    wrap: view.wrap,
                    default_color: theme.code_text,
                    block: 0,
                    h_region: None,
                    row: Some(index),
                    background: None,
                    row_window,
                    col_window,
                },
                &mut lines,
            );
            gutter_entries.push(GutterEntry {
                y: cursor_y,
                number: index + 1,
            });
            if let Some(slot) = metrics.heights.get_mut(index) {
                let old = *slot;
                if (measured - old).abs() > 0.01 {
                    metrics.total += measured - old;
                    *slot = measured;
                }
            }
            cursor_y += measured;
        }
    }

    CodeLayoutOutput {
        lines,
        total: metrics.total,
        gutter_width: gutter,
        gutter: gutter_entries,
        // Wrapped lines never scroll horizontally.
        max_h_scroll: if view.wrap {
            0.0
        } else {
            metrics.max_h_scroll(text_width)
        },
    }
}

/// One code row to shape (shared by the code view and Markdown code blocks).
pub(crate) struct CodeRowSpec<'a> {
    pub text: &'a str,
    pub spans: &'a [StyledSpan],
    pub x: f32,
    pub top: f32,
    pub width: f32,
    pub font_size: f32,
    /// Base weight for plain code text (highlight-bold adds 300).
    pub font_weight: u16,
    pub line_height: f32,
    pub wrap: bool,
    pub default_color: Color,
    pub block: usize,
    /// Horizontal scroll region id when this row belongs to a scrollable
    /// Markdown code block (`None` for code tabs and wrapped blocks).
    pub h_region: Option<usize>,
    /// Logical source row (0-based) inside the block, for the current-match
    /// highlight.
    pub row: Option<usize>,
    pub background: Option<Color>,
    /// Half-open range of wrapped sub-rows to shape when only part of a
    /// wrapped logical line intersects the viewport (absolute row indices
    /// within the logical line).
    pub row_window: Option<Range<usize>>,
    /// Half-open horizontal column window `(start, end)` for unwrapped rows.
    /// Only used for lines wider than [`MAX_FULL_SHAPE_CELLS`]; normal lines are
    /// always shaped whole.
    pub col_window: Option<(usize, usize)>,
}

/// Half-open range of visual rows of a line starting at `line_top` that
/// intersect `[visible_top, visible_bottom]`.
pub(crate) fn visible_row_window(
    line_top: f32,
    line_height: f32,
    visible_top: f32,
    visible_bottom: f32,
) -> Range<usize> {
    let line_height = line_height.max(1.0);
    let start = ((visible_top - line_top) / line_height).floor().max(0.0);
    let end = ((visible_bottom - line_top) / line_height).ceil().max(0.0) + 1.0;
    let start = (start as usize).min(usize::MAX - 1);
    let end = if end.is_finite() && end < usize::MAX as f32 {
        end as usize
    } else {
        usize::MAX
    };
    start..end.max(start.saturating_add(1))
}

fn slice_spans(spans: &[StyledSpan], start: usize, end: usize) -> Vec<StyledSpan> {
    spans
        .iter()
        .filter_map(|span| {
            let clipped_start = span.range.start.max(start);
            let clipped_end = span.range.end.min(end);
            (clipped_start < clipped_end).then(|| StyledSpan {
                range: (clipped_start - start)..(clipped_end - start),
                style: span.style,
            })
        })
        .collect()
}

#[derive(Debug, Clone, Copy)]
struct RowRunStyle {
    color: Color,
    bold: bool,
    italic: bool,
}

fn from_cosmic(color: cosmic_text::Color) -> Color {
    Color::rgba(color.r(), color.g(), color.b(), color.a())
}

fn highlight_color(style: HighlightStyle) -> Color {
    Color::rgb(style.fg.r, style.fg.g, style.fg.b)
}

fn attrs_for_style(
    style: HighlightStyle,
    metadata: usize,
    base_weight: u16,
) -> (Attrs<'static>, RowRunStyle) {
    let color = highlight_color(style);
    let weight = if style.bold {
        u32::from(base_weight) + u32::from(qmdv_core::settings::BOLD_WEIGHT_DELTA)
    } else {
        u32::from(base_weight)
    }
    .min(900) as u16;
    let mut attrs = Attrs::new()
        .family(Family::Monospace)
        .color(color.to_cosmic())
        .metadata(metadata)
        .weight(cosmic_text::Weight(weight));
    if style.italic {
        attrs = attrs.style(cosmic_text::Style::Italic);
    }
    (
        attrs,
        RowRunStyle {
            color,
            bold: style.bold,
            italic: style.italic,
        },
    )
}

fn plain_attrs(color: Color, metadata: usize, base_weight: u16) -> (Attrs<'static>, RowRunStyle) {
    (
        Attrs::new()
            .family(Family::Monospace)
            .color(color.to_cosmic())
            .metadata(metadata)
            .weight(cosmic_text::Weight(base_weight.clamp(100, 900))),
        RowRunStyle {
            color,
            bold: false,
            italic: false,
        },
    )
}

fn snap_boundary(text: &str, mut byte: usize) -> usize {
    byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

fn make_fragment(
    line_text: &str,
    id: usize,
    styles: &[RowRunStyle],
    mut glyphs: Vec<Glyph>,
) -> Option<Fragment> {
    let first = glyphs.iter().map(|g| g.byte).min()?;
    let last = glyphs
        .iter()
        .map(|g| g.byte_end)
        .max()
        .unwrap_or(first)
        .max(first);
    let first = snap_boundary(line_text, first);
    let last = snap_boundary(line_text, last).max(first);
    for glyph in &mut glyphs {
        glyph.byte = glyph.byte.clamp(first, last) - first;
        glyph.byte_end = glyph.byte_end.clamp(first, last) - first;
    }
    let style = styles.get(id).copied().unwrap_or(RowRunStyle {
        color: Color::rgb(0, 0, 0),
        bold: false,
        italic: false,
    });
    Some(Fragment {
        text: line_text[first..last].to_owned(),
        byte_range: 0..(last - first),
        style: TextStyle {
            bold: style.bold,
            italic: style.italic,
            strike: false,
            code: true,
            link: false,
            ..TextStyle::default()
        },
        link: None,
        glyphs,
        source_span: None,
    })
}

/// Shape one tab-expanded code line into one or more visual lines.
///
/// Returns the measured height (visual row count × `line_height`). Empty lines
/// still produce one row so the gutter and selection stay aligned.
pub(crate) fn shape_code_row(fonts: &mut Fonts, spec: CodeRowSpec<'_>, out: &mut Vec<Line>) -> f32 {
    let metrics = Metrics::new(spec.font_size, spec.line_height);
    let mut buffer = Buffer::new_empty(metrics);

    let measured = fonts.mono_cell_width(spec.font_size);
    let cell_w = if measured.is_finite() && measured > 0.0 {
        measured
    } else {
        spec.font_size * MONO_ADVANCE
    };
    let max_cells = spec
        .wrap
        .then(|| ((spec.width / cell_w).floor() as usize).max(1));
    let total_rows = match max_cells {
        Some(max_cells) => wrapped_rows_raw(spec.text, max_cells),
        None => 1,
    };
    let height = total_rows as f32 * spec.line_height;
    let (row_start, row_end) = match (&spec.row_window, spec.wrap) {
        (Some(window), true) => {
            let start = window.start.min(total_rows);
            let end = window.end.min(total_rows).max(start);
            (start, end)
        }
        _ => (0, total_rows),
    };
    if row_start >= row_end {
        return height;
    }
    let full_wrap_slice = row_start == 0 && row_end == total_rows;
    let mut col_offset = 0usize;
    let (slice_start, slice_end) = if spec.wrap {
        if full_wrap_slice {
            let end = if total_rows >= MAX_WRAP_ROWS {
                // A capped huge line ends after the final bounded row instead
                // of passing the whole remainder to cosmic-text.
                row_end_byte(spec.text, max_cells.unwrap_or(1), total_rows - 1)
            } else {
                spec.text.len()
            };
            (0, end)
        } else {
            let max_cells = max_cells.unwrap_or(1);
            let slice_start = if row_start == 0 {
                0
            } else {
                row_end_byte(spec.text, max_cells, row_start - 1)
            };
            let slice_end = if row_end == total_rows && total_rows < MAX_WRAP_ROWS {
                spec.text.len()
            } else {
                row_end_byte(spec.text, max_cells, row_end - 1)
            };
            (slice_start, slice_end)
        }
    } else if let Some((window_start, window_end)) = spec
        .col_window
        .filter(|_| spec.text.len() > MAX_FULL_SHAPE_CELLS)
        .filter(|_| cells_exceed(spec.text, MAX_FULL_SHAPE_CELLS))
    {
        // Huge unwrapped line: shape only the visible horizontal window so a
        // multi-megabyte minified line never reaches cosmic-text in full.
        let (start, end, start_col) = column_slice(spec.text, window_start, window_end);
        col_offset = start_col;
        (start, end)
    } else {
        (0, spec.text.len())
    };
    let full_slice = col_offset == 0 && slice_start == 0 && slice_end == spec.text.len();
    let text = &spec.text[slice_start..slice_end];
    let sliced_spans;
    let row_spans: &[StyledSpan] = if full_slice {
        spec.spans
    } else {
        sliced_spans = slice_spans(spec.spans, slice_start, slice_end);
        &sliced_spans
    };
    let segments = match max_cells {
        None => vec![RowSegment {
            end: text.len(),
            start_col: 0,
        }],
        Some(max_cells) => {
            let mut segments = row_segments_raw(text, max_cells);
            if !full_wrap_slice {
                // Keep only the requested visual rows; the bounded final
                // segment never absorbs an unbounded remainder.
                let desired = row_end - row_start;
                if segments.len() > desired {
                    segments.truncate(desired);
                }
            }
            segments
        }
    };

    let mut spans: Vec<(&str, Attrs<'static>)> = Vec::new();
    let mut styles: Vec<RowRunStyle> = Vec::new();
    let mut covered = 0usize;

    fn push_piece<'a>(
        spans: &mut Vec<(&'a str, Attrs<'static>)>,
        styles: &mut Vec<RowRunStyle>,
        text: &'a str,
        attrs: Attrs<'static>,
        style: RowRunStyle,
    ) {
        if text.is_empty() {
            return;
        }
        spans.push((text, attrs));
        styles.push(style);
    }

    for span in row_spans {
        let start = snap_boundary(text, span.range.start.max(covered));
        let end = snap_boundary(text, span.range.end.max(start));
        if start > covered {
            let (attrs, style) = plain_attrs(spec.default_color, spans.len() + 1, spec.font_weight);
            push_piece(&mut spans, &mut styles, &text[covered..start], attrs, style);
        }
        if end > start {
            let (attrs, style) = attrs_for_style(span.style, spans.len() + 1, spec.font_weight);
            push_piece(&mut spans, &mut styles, &text[start..end], attrs, style);
        }
        covered = covered.max(end);
    }
    if covered < text.len() {
        let (attrs, style) = plain_attrs(spec.default_color, spans.len() + 1, spec.font_weight);
        push_piece(&mut spans, &mut styles, &text[covered..], attrs, style);
    }
    if spans.is_empty() {
        let (attrs, style) = plain_attrs(spec.default_color, 1, spec.font_weight);
        push_piece(&mut spans, &mut styles, text, attrs, style);
    }

    {
        let font_system = fonts.font_system_mut();
        buffer.set_wrap(font_system, Wrap::None);
        buffer.set_size(font_system, None, None);
        buffer.set_rich_text(
            font_system,
            spans.iter().map(|(text, attrs)| (*text, attrs.clone())),
            &Attrs::new(),
            Shaping::Advanced,
            None,
        );
    }

    let base_x = spec.x.round() as i32;
    let text_len = text.len();
    let mut cursor = CellCursor::new(text);
    let mut row_fragments: Vec<Vec<Fragment>> = vec![Vec::new(); segments.len()];
    // `(visual row, token style id, glyphs)` of the fragment being collected.
    let mut current: Option<(usize, usize, Vec<Glyph>)> = None;

    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let id = glyph
                .metadata
                .saturating_sub(1)
                .min(styles.len().saturating_sub(1));
            let start = glyph.start.min(text_len);
            let end = glyph.end.max(glyph.start).min(text_len);
            let col = cursor.col_at(start);
            let end_col = cursor.col_at(end);
            let cells = end_col.saturating_sub(col);
            let segment_index = segments
                .iter()
                .position(|segment| start < segment.end)
                .unwrap_or(segments.len() - 1);
            let segment = segments[segment_index];
            let local_col = col.saturating_sub(segment.start_col);
            let logical_col = col_offset + local_col;
            let cell_x = base_x + (logical_col as f32 * cell_w).round() as i32;
            let slot_w = cells.max(1) as f32 * cell_w;
            let first_char = text
                .get(start..end)
                .and_then(|cluster| cluster.chars().next())
                .unwrap_or(' ');
            // ASCII / box-drawing glyphs that already fill the cell stay flush;
            // wider CJK clusters are centered inside their 2-cell slot.
            let flush =
                cells == 0 || is_box_glyph(first_char) || (glyph.w - slot_w).abs() <= cell_w * 0.15;
            let offset = if flush { 0.0 } else { (slot_w - glyph.w) * 0.5 };
            let absolute_row = row_start + segment_index;
            let y_base = spec.top + absolute_row as f32 * spec.line_height + run.line_y;
            // `LayoutGlyph::physical` adds the cosmic-text layout `glyph.x`
            // internally; subtract it so only our cell-grid origin remains.
            let phys = glyph.physical((cell_x as f32 + offset - glyph.x, y_base), 1.0);
            let fallback = styles.get(id).copied().unwrap_or(RowRunStyle {
                color: spec.default_color,
                bold: false,
                italic: false,
            });
            let g = Glyph {
                cache_key: phys.cache_key,
                x: cell_x,
                x_offset: phys.x - cell_x,
                y: phys.y,
                color: glyph.color_opt.map(from_cosmic).unwrap_or(fallback.color),
                w: if cells == 0 { glyph.w } else { slot_w },
                font_size: glyph.font_size,
                strike: false,
                byte: start,
                byte_end: end.max(start),
            };
            match &mut current {
                Some((row, current_id, glyphs)) if *row == segment_index && *current_id == id => {
                    glyphs.push(g);
                }
                _ => {
                    if let Some((row, current_id, glyphs)) = current.take() {
                        if let Some(fragment) = make_fragment(text, current_id, &styles, glyphs) {
                            row_fragments[row].push(fragment);
                        }
                    }
                    current = Some((segment_index, id, vec![g]));
                }
            }
        }
    }
    if let Some((row, id, glyphs)) = current.take() {
        if let Some(fragment) = make_fragment(text, id, &styles, glyphs) {
            row_fragments[row].push(fragment);
        }
    }

    for (index, fragments) in row_fragments.into_iter().enumerate() {
        let absolute_row = row_start + index;
        out.push(Line {
            y: spec.top + absolute_row as f32 * spec.line_height,
            height: spec.line_height,
            x: spec.x,
            block: spec.block,
            fragments,
            background: spec.background,
            left_bars: Vec::new(),
            rule: false,
            marker: None,
            decorations: Vec::new(),
            details: None,
            image: None,
            maths: Vec::new(),
            source_row: spec.row,
            logical: spec.row.map(|row| row as u32 + 1).unwrap_or(0),
            soft_break: false,
            x_range: None,
            h_region: spec.h_region,
            code_copy: None,
        });
    }
    height
}

/// Draw the fixed line-number gutter and its separator.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_code_gutter(
    fonts: &mut Fonts,
    canvas: &mut CanvasMut<'_>,
    gutter: &[GutterEntry],
    theme: &Theme,
    font_size: f32,
    gutter_width: f32,
    origin: (f32, f32),
    scroll_y: f32,
    clip: Rect,
    line_height: f32,
) {
    // Gutter background and separator stay fixed while the text scrolls
    // horizontally.
    fill_area(
        canvas,
        origin.0,
        clip.y,
        gutter_width,
        clip.height,
        theme.code_bg,
    );
    fill_area(
        canvas,
        origin.0 + gutter_width - 1.0,
        clip.y,
        1.0,
        clip.height,
        theme.rule,
    );

    let advance = font_size * MONO_ADVANCE;
    let text_height = font_size * 1.3;
    let numbers_clip = Rect::new(origin.0, clip.y, gutter_width, clip.height);
    for entry in gutter {
        let top = origin.1 + entry.y - scroll_y;
        if top + line_height < clip.y || top > clip.y + clip.height {
            continue;
        }
        let text = entry.number.to_string();
        let width = text.len() as f32 * advance;
        let x = origin.0 + gutter_width - GUTTER_PADDING - width;
        let y = top + (line_height - text_height) * 0.5;
        draw_text(
            fonts,
            canvas,
            UiText {
                text: &text,
                x,
                y,
                font_size,
                color: theme.code_line_number,
                clip: numbers_clip,
            },
        );
    }
}

/// Convenience helper used by [`crate::Renderer`] before drawing text rows.
pub(crate) fn clip_for_gutter(clip: Rect, gutter_width: f32) -> Rect {
    Rect::new(
        clip.x + gutter_width,
        clip.y,
        (clip.width - gutter_width).max(1.0),
        clip.height,
    )
}

/// X origin of the code text (right of the fixed gutter + gap).
pub(crate) fn text_origin_x(origin_x: f32, gutter_width: f32) -> f32 {
    origin_x + gutter_width + GUTTER_GAP
}

/// The viewport used to draw code text: shifted by the horizontal scroll and
/// the (fixed) gutter + gap, clipped to the text area.
pub(crate) fn code_viewport(
    width: f32,
    height: f32,
    scroll_y: f32,
    origin: (f32, f32),
    gutter_width: f32,
    h_scroll: f32,
    clip: Rect,
) -> Viewport {
    Viewport::new(width, height, scroll_y)
        .with_origin(text_origin_x(origin.0, gutter_width) - h_scroll, origin.1)
        .with_clip(clip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Renderer;
    use crate::canvas::Canvas;
    use crate::selection::{Selection, TextPos, text_for};

    fn fonts() -> Option<Fonts> {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        (!fonts.db().is_empty()).then_some(fonts)
    }

    fn line_count(lines: &[Line]) -> usize {
        lines.len()
    }

    #[test]
    fn layout_has_line_numbers_and_line_local_text() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let source = LineSource::from_text("fn main() {\n    let x = 1;\n}\n");
        let mut metrics = CodeMetrics::default();
        let output = layout_code(
            &mut fonts,
            &source,
            None,
            CodeView::default(),
            &mut metrics,
            0.0..1000.0,
            600.0,
            &theme,
        );
        assert_eq!(output.gutter.len(), 3);
        assert_eq!(output.gutter[0].number, 1);
        assert_eq!(output.gutter[2].number, 3);
        assert!(output.gutter_width >= 28.0);
        let first = output
            .lines
            .iter()
            .find(|line| line.fragments.iter().any(|f| f.text.contains("fn main")))
            .expect("first line");
        let fragment = &first.fragments[0];
        assert_eq!(fragment.byte_range, 0..fragment.text.len());
        assert!(
            fragment
                .glyphs
                .iter()
                .all(|g| g.byte_end <= fragment.text.len())
        );
        assert!(fragment.style.code);
    }

    #[test]
    fn wrap_splits_a_long_logical_line_and_keeps_one_gutter_entry() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let source = LineSource::from_text(&"x".repeat(400));
        let mut metrics = CodeMetrics::default();
        let wrapped = layout_code(
            &mut fonts,
            &source,
            None,
            CodeView {
                wrap: true,
                h_scroll: 0.0,
                tab_width: TAB_WIDTH,
            },
            &mut metrics,
            0.0..2000.0,
            200.0,
            &theme,
        );
        assert!(line_count(&wrapped.lines) > 1, "long line should wrap");
        assert_eq!(wrapped.gutter.len(), 1);
        assert!(wrapped.max_h_scroll == 0.0);

        let mut metrics = CodeMetrics::default();
        let unwrapped = layout_code(
            &mut fonts,
            &source,
            None,
            CodeView {
                wrap: false,
                h_scroll: 0.0,
                tab_width: TAB_WIDTH,
            },
            &mut metrics,
            0.0..2000.0,
            200.0,
            &theme,
        );
        assert_eq!(line_count(&unwrapped.lines), 1);
        assert!(unwrapped.max_h_scroll > 0.0);
    }

    #[test]
    fn tabs_are_expanded_before_shaping() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let source = LineSource::from_text("\tlet x = 1;");
        let mut metrics = CodeMetrics::default();
        let output = layout_code(
            &mut fonts,
            &source,
            None,
            CodeView::default(),
            &mut metrics,
            0.0..200.0,
            600.0,
            &theme,
        );
        let line = &output.lines[0];
        let text: String = line.fragments.iter().map(|f| f.text.as_str()).collect();
        assert_eq!(text, "    let x = 1;");
    }

    #[test]
    fn blank_lines_keep_their_gutter_rows() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let source = LineSource::from_text("alpha\n\nbeta\n");
        let mut metrics = CodeMetrics::default();
        let output = layout_code(
            &mut fonts,
            &source,
            None,
            CodeView::default(),
            &mut metrics,
            0.0..500.0,
            400.0,
            &theme,
        );
        assert_eq!(output.gutter.len(), 3);
        assert_eq!(output.gutter[1].number, 2);
        assert_eq!(output.lines.len(), 3);
        assert!(output.lines[1].fragments.is_empty());
    }

    #[test]
    fn code_selection_copies_line_text() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let source = LineSource::from_text("alpha\nbeta\n");
        let mut metrics = CodeMetrics::default();
        let output = layout_code(
            &mut fonts,
            &source,
            None,
            CodeView::default(),
            &mut metrics,
            0.0..500.0,
            400.0,
            &theme,
        );
        let index = output
            .lines
            .iter()
            .position(|l| l.fragments.iter().any(|f| f.text == "beta"))
            .expect("beta line");
        let fragment = &output.lines[index].fragments[0];
        let selection = Selection::new(
            TextPos {
                line: index,
                frag: 0,
                byte: 0,
            },
            TextPos {
                line: index,
                frag: 0,
                byte: fragment.text.len(),
            },
        );
        assert_eq!(text_for(&output.lines, &selection), "beta");
    }

    #[test]
    fn large_file_layouts_only_visible_rows() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let mut text = String::new();
        for i in 0..20_000 {
            text.push_str(&format!("fn line_{i}() {{ let value = {i}; }}\n"));
        }
        let source = LineSource::from_text(&text);
        let mut metrics = CodeMetrics::default();
        let line_height = theme.line_height_for(theme.base_font_size);
        let output = layout_code(
            &mut fonts,
            &source,
            None,
            CodeView::default(),
            &mut metrics,
            0.0..600.0,
            800.0,
            &theme,
        );
        assert!(
            output.lines.len() < 80,
            "shaped {} rows",
            output.lines.len()
        );
        assert!(output.gutter.len() < 40);
        let expected = line_height * 20_000.0;
        assert!(
            (output.total - expected).abs() <= line_height,
            "total {} vs {}",
            output.total,
            expected
        );
    }

    #[test]
    fn scrolled_layout_starts_at_the_right_line() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let mut text = String::new();
        for i in 0..1000 {
            text.push_str(&format!("line {i}\n"));
        }
        let source = LineSource::from_text(&text);
        let mut metrics = CodeMetrics::default();
        let line_height = theme.line_height_for(theme.base_font_size);
        let top = line_height * 700.0;
        let output = layout_code(
            &mut fonts,
            &source,
            None,
            CodeView::default(),
            &mut metrics,
            top..(top + 300.0),
            600.0,
            &theme,
        );
        let first = output.lines.first().expect("visible lines");
        let first_number = output.gutter.first().expect("gutter").number;
        // Three overscan rows are measured above the viewport.
        assert!((695..=701).contains(&first_number), "{first_number}");
        let text: String = first.fragments.iter().map(|f| f.text.as_str()).collect();
        assert!(text.contains("line"));
        assert!(first.y >= top - line_height * 4.0);
    }

    #[test]
    fn highlighted_code_uses_multiple_token_colors() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let highlighter = qmdv_highlight::Highlighter::global();
        let syntax = highlighter.syntax_for_token("rust");
        let source = LineSource::from_text("fn main() { let s = \"hello\"; }");
        let job = highlighter.prepare(&source, syntax, false, true);
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(600, 200);
        renderer.render_code(
            &mut fonts,
            crate::CodeFrame {
                source: &source,
                job: Some(&job),
                wrap: true,
                h_scroll: 0.0,
                scroll_y: 0.0,
                width: 600.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, 0.0),
            Some(Rect::new(0.0, 0.0, 600.0, 200.0)),
            &crate::Highlights::default(),
        );
        let bg = theme.background;
        let drawn = canvas
            .pixels()
            .iter()
            .filter(|&&pixel| {
                let [r, g, b] = [
                    ((pixel >> 16) & 0xff) as u8,
                    ((pixel >> 8) & 0xff) as u8,
                    (pixel & 0xff) as u8,
                ];
                r != bg.r || g != bg.g || b != bg.b
            })
            .count();
        assert!(drawn > 0, "code view rendered no pixels");
        let snapshot = renderer.snapshot().expect("snapshot");
        let colors: std::collections::HashSet<_> = snapshot
            .lines
            .iter()
            .flat_map(|line| &line.fragments)
            .flat_map(|fragment| &fragment.glyphs)
            .map(|glyph| (glyph.color.r, glyph.color.g, glyph.color.b))
            .collect();
        assert!(
            colors.len() > 1,
            "expected highlighted tokens, got {colors:?}"
        );
    }

    #[test]
    fn gutter_click_is_not_selectable() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let source = LineSource::from_text("hello\nworld\n");
        let mut renderer = Renderer::new();
        let mut canvas = Canvas::new(400, 200);
        let result = renderer.render_code(
            &mut fonts,
            crate::CodeFrame {
                source: &source,
                job: None,
                wrap: true,
                h_scroll: 0.0,
                scroll_y: 0.0,
                width: 400.0,
                height: 200.0,
                canvas: &mut canvas.as_mut(),
                theme: &theme,
            },
            (0.0, 0.0),
            Some(Rect::new(0.0, 0.0, 400.0, 200.0)),
            &crate::Highlights::default(),
        );
        assert!(result.gutter_width > 0.0);
        assert!(
            renderer
                .position_at(result.gutter_width * 0.5, 8.0)
                .is_none()
        );
        assert!(
            renderer
                .position_at(result.gutter_width + 4.0, 8.0)
                .is_some()
        );
    }
    /// Exact box-drawing + Japanese diagram from `issue.md` (the broken AA
    /// sample). Two rows contain one extra/missing space relative to the
    /// box widths in the source, so the exact text is checked for grid
    /// snapping while `AA_DIAGRAM_ALIGNED` (same characters with the stray
    /// spaces normalized) proves right-edge borders share one X coordinate.
    const AA_DIAGRAM: &str = r#"┌────────────────────┐    HTTP (TCP 8080)     ┌──────────────────────────┐
│ Smartphone         │  ───────────────────▶  │ Router (IPv6 firewall)   │
│  - Browser         │                        │  TCP 8080 を ESP32 へ許可 │
│  - Cloudflare WARP │                        └────────────┬─────────────┘
│  - RustDesk app    │                                     │
└─────────┬──────────┘                                     ▼
          │ RustDesk (ID/relay)                  ┌──────────────────────┐
          │                                      │ ESP32 (STA, 2.4GHz)  │
          │                                      │  HTTP server :8080   │
          │                                      │  nonce + HMAC 検証   │
          │                                      └──────────┬───────────┘
          │                                                 │ UDP 9 broadcast
          │                                                 ▼ (magic packet ×3)
          │                                      ┌──────────────────────┐
          └─────────────────────────────────────▶│ 自宅 PC              │
                   RustDesk セッション            │  NIC WoL → 電源 ON   │
                                                 │  RustDesk (service)  │
                                                 └──────────────────────┘"#;

    const AA_DIAGRAM_ALIGNED: &str = r#"┌────────────────────┐    HTTP (TCP 8080)     ┌──────────────────────────┐
│ Smartphone         │  ───────────────────▶  │ Router (IPv6 firewall)   │
│  - Browser         │                        │ TCP 8080 を ESP32 へ許可 │
│  - Cloudflare WARP │                        └────────────┬─────────────┘
│  - RustDesk app    │                                     │
└─────────┬──────────┘                                     ▼
          │ RustDesk (ID/relay)                   ┌──────────────────────┐
          │                                       │ ESP32 (STA, 2.4GHz)  │
          │                                       │  HTTP server :8080   │
          │                                       │  nonce + HMAC 検証   │
          │                                       └──────────┬───────────┘
          │                                                  │ UDP 9 broadcast
          │                                                  ▼ (magic packet ×3)
          │                                       ┌──────────────────────┐
          └─────────────────────────────────────▶ │ 自宅 PC              │
                   RustDesk セッション            │  NIC WoL → 電源 ON   │
                                                  │  RustDesk (service)  │
                                                  └──────────────────────┘"#;

    fn shape_aa_lines(fonts: &mut Fonts, text: &str) -> Vec<Line> {
        let theme = Theme::light();
        let mut out = Vec::new();
        let line_height = theme.line_height_for(theme.base_font_size);
        for (row, line) in text.lines().enumerate() {
            shape_code_row(
                fonts,
                CodeRowSpec {
                    text: line,
                    spans: &[],
                    x: 0.0,
                    top: row as f32 * line_height,
                    width: 2000.0,
                    font_size: theme.base_font_size,
                    font_weight: theme.font_weight,
                    line_height,
                    wrap: false,
                    default_color: theme.code_text,
                    block: 0,
                    h_region: None,
                    row: Some(row),
                    background: None,
                    row_window: None,
                    col_window: None,
                },
                &mut out,
            );
        }
        out
    }

    /// Assert every shaped glyph sits inside its `char_cell_width` cell grid.
    fn assert_glyphs_on_cell_grid(lines: &[Line], source: &str, cell_w: f32) {
        let source_lines: Vec<&str> = source.lines().collect();
        assert_eq!(lines.len(), source_lines.len());
        for (row, line) in lines.iter().enumerate() {
            let text = source_lines[row];
            let mut byte_offset = 0usize;
            for fragment in &line.fragments {
                let frag_base = byte_offset;
                byte_offset += fragment.text.len();
                for glyph in &fragment.glyphs {
                    let global = (frag_base + glyph.byte).min(text.len());
                    let cells: usize = text[..global]
                        .chars()
                        .map(|ch| if ch == '\t' { 0 } else { char_cell_width(ch) })
                        .sum();
                    let expected = (cells as f32 * cell_w).round() as i32;
                    assert!(
                        (glyph.x - expected).abs() <= 1,
                        "row {row} glyph at col {cells}: x {} != grid {expected}",
                        glyph.x
                    );
                    let ch = text[..text.len()]
                        .get(global..)
                        .and_then(|rest| rest.chars().next())
                        .unwrap();
                    let cells_here = char_cell_width(ch);
                    if cells_here == 2 {
                        assert!(
                            (glyph.w - 2.0 * cell_w).abs() < 0.01,
                            "wide glyph {ch:?} width {} != 2 cells",
                            glyph.w
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn char_cell_width_classifies_widths_for_code_aa() {
        for ch in ['A', ' ', '0', '~'] {
            assert_eq!(char_cell_width(ch), 1, "ASCII {ch:?}");
        }
        // Box drawing, blocks, geometric shapes (▶ ▼), arrows (→) and Latin-1
        // symbols (×) stay single-cell so diagrams keep their ASCII columns.
        for ch in "─│┌┐└┘├┤┬┴┼═║╔╗█▓░▒■□▲▼▶◀→←↔×".chars()
        {
            assert_eq!(char_cell_width(ch), 1, "symbol {ch:?}");
        }
        // Wide / fullwidth CJK occupies two cells.
        for ch in "あア漢字自宅検証許可Ａ！가㐀豈￦".chars() {
            assert_eq!(char_cell_width(ch), 2, "wide {ch:?}");
        }
        // Halfwidth katakana stays one cell.
        assert_eq!(char_cell_width('ｱ'), 1);
        // Combining marks, variation selectors and zero-width controls vanish.
        for ch in ['\u{0301}', '\u{FE0F}', '\u{200B}', '\u{FEFF}', '\u{0007}'] {
            assert_eq!(char_cell_width(ch), 0, "zero-width {ch:?}");
        }
        // Tabs advance to 4-cell tab stops in the cell layout.
        assert_eq!(char_cell_width('\t'), 4);
        assert_eq!(code_line_cells("\tX"), 5);
        assert_eq!(code_line_cells("ab\tX"), 5);
        assert_eq!(code_line_cells("abcd\tX"), 9);
    }

    #[test]
    fn aa_diagram_glyphs_snap_to_the_cell_grid() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let cell_w = fonts.mono_cell_width(theme.base_font_size);
        let lines = shape_aa_lines(&mut fonts, AA_DIAGRAM);
        assert_glyphs_on_cell_grid(&lines, AA_DIAGRAM, cell_w);
        // Box-drawing glyphs fill exactly one cell (no gaps between ─ runs).
        let box_glyphs: Vec<&Glyph> = lines
            .iter()
            .flat_map(|line| &line.fragments)
            .flat_map(|fragment| {
                fragment
                    .text
                    .char_indices()
                    .filter(|(_, ch)| is_box_glyph(*ch))
                    .filter_map(move |(byte, _)| {
                        fragment.glyphs.iter().find(|glyph| glyph.byte == byte)
                    })
            })
            .collect();
        assert!(!box_glyphs.is_empty(), "expected box-drawing glyphs");
        assert!(
            box_glyphs
                .iter()
                .all(|glyph| (glyph.w - cell_w).abs() < 0.01)
        );
    }

    #[test]
    fn aa_diagram_right_box_borders_share_one_x_coordinate() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let cell_w = fonts.mono_cell_width(theme.base_font_size);
        let lines = shape_aa_lines(&mut fonts, AA_DIAGRAM_ALIGNED);
        assert_glyphs_on_cell_grid(&lines, AA_DIAGRAM_ALIGNED, cell_w);
        let mut xs = Vec::new();
        let mut physical_xs = Vec::new();
        for (row, line) in lines.iter().enumerate() {
            let text = AA_DIAGRAM_ALIGNED.lines().nth(row).unwrap();
            let mut byte_offset = 0usize;
            for fragment in &line.fragments {
                let frag_base = byte_offset;
                byte_offset += fragment.text.len();
                for glyph in &fragment.glyphs {
                    let global = (frag_base + glyph.byte).min(text.len());
                    let Some(ch) = text[global..].chars().next() else {
                        continue;
                    };
                    if !matches!(ch, '┐' | '│' | '┘') {
                        continue;
                    }
                    let col: usize = text[..global].chars().map(char_cell_width).sum();
                    // Right-side boxes end at column 73; connectors sit at
                    // column 59..61 and are not box borders.
                    if col >= 62 {
                        xs.push(glyph.x as f32);
                        physical_xs.push((glyph.x + glyph.x_offset) as f32);
                    }
                }
            }
        }
        assert!(
            xs.len() >= 14,
            "expected right-box border glyphs, got {xs:?}"
        );
        let first = xs[0];
        for x in &xs {
            assert!(
                (*x - first).abs() <= 0.5,
                "right box border X drifted: {xs:?}"
            );
        }
        // The shared X is the column-73 grid position (within 0.5 px).
        assert!(
            (first - 73.0 * cell_w).abs() <= 0.5,
            "border X {first} not on column 73 grid ({})",
            73.0 * cell_w
        );
        // Every row of the right boxes has its right edge at the same X.
        assert!(
            xs.iter().all(|x| (x - xs[0]).abs() <= 0.5),
            "right borders misaligned: {xs:?}"
        );
        let first_physical = physical_xs[0];
        assert!(
            physical_xs
                .iter()
                .all(|x| (*x - first_physical).abs() <= 0.5),
            "right borders misaligned physically: {physical_xs:?}"
        );
        assert!(
            (first_physical - 73.0 * cell_w).abs() <= 0.5,
            "physical border X {first_physical} not on column 73 grid ({})",
            73.0 * cell_w
        );
    }

    #[test]
    fn shaped_code_glyphs_step_by_one_cell_not_two() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let cell_w = fonts.mono_cell_width(theme.base_font_size);
        let mut out = Vec::new();
        let height = theme.line_height_for(theme.base_font_size);
        shape_code_row(
            &mut fonts,
            CodeRowSpec {
                text: "ABCD",
                spans: &[],
                x: 0.0,
                top: 0.0,
                width: 400.0,
                font_size: theme.base_font_size,
                font_weight: theme.font_weight,
                line_height: height,
                wrap: false,
                default_color: theme.code_text,
                block: 0,
                h_region: None,
                row: Some(0),
                background: None,
                row_window: None,
                col_window: None,
            },
            &mut out,
        );
        let glyphs: Vec<&Glyph> = out
            .iter()
            .flat_map(|line| &line.fragments)
            .flat_map(|fragment| &fragment.glyphs)
            .collect();
        assert_eq!(glyphs.len(), 4, "expected one glyph per ASCII char");
        // The physical X used by draw.rs is `x + x_offset`.
        let physical: Vec<f32> = glyphs
            .iter()
            .map(|glyph| (glyph.x + glyph.x_offset) as f32)
            .collect();
        for (index, pair) in physical.windows(2).enumerate() {
            let step = pair[1] - pair[0];
            assert!(
                (step - cell_w).abs() <= 1.0,
                "glyph {index}->{} step {step} != one cell {cell_w} (double offset?)",
                index + 1
            );
            assert!(
                (step - 2.0 * cell_w).abs() > 1.0,
                "glyph step {step} doubled the cell width {cell_w}"
            );
        }
        for (index, x) in physical.iter().enumerate() {
            let expected = (index as f32 * cell_w).round();
            assert!(
                (*x - expected).abs() <= 1.0,
                "glyph {index} physical x {x} != grid {expected}"
            );
        }
    }

    #[test]
    fn wrapped_rows_are_capped_and_windowed_to_visible_band() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let cell_w = fonts.mono_cell_width(theme.base_font_size);
        let line_height = theme.line_height_for(theme.base_font_size);
        let text = "x".repeat(10_050);
        let segments = row_segments_raw(&text, 1);
        assert_eq!(segments.len(), MAX_WRAP_ROWS);
        let source = LineSource::from_text(&text);
        let mut metrics = CodeMetrics::default();
        metrics.prepare_with_tab_width(&source, cell_w, &theme, true, cell_w, TAB_WIDTH);
        let prepared = metrics.heights[0];
        assert!((prepared - MAX_WRAP_ROWS as f32 * line_height).abs() < 0.01);

        let mut out = Vec::new();
        let height = shape_code_row(
            &mut fonts,
            CodeRowSpec {
                text: &text,
                spans: &[],
                x: 0.0,
                top: 0.0,
                width: cell_w,
                font_size: theme.base_font_size,
                font_weight: theme.font_weight,
                line_height,
                wrap: true,
                default_color: theme.code_text,
                block: 0,
                h_region: None,
                row: Some(0),
                background: None,
                row_window: Some(2..4),
                col_window: None,
            },
            &mut out,
        );
        assert_eq!(out.len(), 2, "only the requested row window is shaped");
        assert!(
            (height - prepared).abs() < 0.01,
            "shaped height {height} must match prepared {prepared}"
        );
        assert!((out[0].y - 2.0 * line_height).abs() < 0.01);
        assert!((out[1].y - 3.0 * line_height).abs() < 0.01);
    }

    #[test]
    fn large_lines_stream_cell_metrics_without_a_full_line_table() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let cell_w = fonts.mono_cell_width(theme.base_font_size);
        let line_height = theme.line_height_for(theme.base_font_size);
        // 2 MiB single line: measuring cells and wrapped rows must be a
        // streaming loop (no per-character Vec), and shaping a visible row
        // window must only touch the requested slice.
        let text = "a".repeat(2 * 1024 * 1024);
        assert_eq!(code_line_cells(&text), text.len());
        let max_cells = 80usize;
        assert_eq!(wrapped_rows_raw(&text, max_cells), MAX_WRAP_ROWS);
        assert_eq!(wrapped_row_count(&text, max_cells), MAX_WRAP_ROWS);

        let mut out = Vec::new();
        let height = shape_code_row(
            &mut fonts,
            CodeRowSpec {
                text: &text,
                spans: &[],
                x: 0.0,
                top: 0.0,
                width: max_cells as f32 * cell_w,
                font_size: theme.base_font_size,
                font_weight: theme.font_weight,
                line_height,
                wrap: true,
                default_color: theme.code_text,
                block: 0,
                h_region: None,
                row: Some(0),
                background: None,
                row_window: Some(3..5),
                col_window: None,
            },
            &mut out,
        );
        assert_eq!(out.len(), 2, "only the requested wrapped rows are shaped");
        assert!((out[0].y - 3.0 * line_height).abs() < 0.01);
        assert!((out[1].y - 4.0 * line_height).abs() < 0.01);
        assert!(
            (height - MAX_WRAP_ROWS as f32 * line_height).abs() < 0.01,
            "height {height} must match the capped wrapped row count"
        );
        // Tab-expanded wrapping matches the rendered display text.
        assert_eq!(wrapped_row_count("a\tb", 3), 2);
    }

    #[test]
    fn layout_code_culls_off_screen_wrapped_rows() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let line_height = theme.line_height_for(theme.base_font_size);
        let source = LineSource::from_text(&"x".repeat(20_000));
        let mut metrics = CodeMetrics::default();
        let output = layout_code(
            &mut fonts,
            &source,
            None,
            CodeView {
                wrap: true,
                h_scroll: 0.0,
                tab_width: TAB_WIDTH,
            },
            &mut metrics,
            0.0..100.0,
            200.0,
            &theme,
        );
        assert_eq!(output.gutter.len(), 1);
        assert!(output.total > line_height * 100.0, "long line must wrap");
        assert!(!output.lines.is_empty());
        assert!(
            output.lines.len() < 50,
            "only visible wrapped rows should be shaped, got {}",
            output.lines.len()
        );
        assert!(
            output
                .lines
                .iter()
                .all(|line| line.y <= 100.0 + line_height * 5.0)
        );
    }

    #[test]
    fn wrapped_code_rows_break_by_cell_width_without_overflow() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let cell_w = fonts.mono_cell_width(theme.base_font_size);
        let text = "┌──┐ 自宅 PC の nonce + HMAC 検証 ──▶ TCP 8080 を ESP32 へ許可 ────────×";
        let max_cells = 12usize;
        let width = max_cells as f32 * cell_w;
        let mut out = Vec::new();
        let height = shape_code_row(
            &mut fonts,
            CodeRowSpec {
                text,
                spans: &[],
                x: 0.0,
                top: 0.0,
                width,
                font_size: theme.base_font_size,
                font_weight: theme.font_weight,
                line_height: theme.line_height_for(theme.base_font_size),
                wrap: true,
                default_color: theme.code_text,
                block: 0,
                h_region: None,
                row: Some(0),
                background: None,
                row_window: None,
                col_window: None,
            },
            &mut out,
        );
        assert!(
            out.len() > 2,
            "expected several wrapped rows, got {}",
            out.len()
        );
        let line_height = theme.line_height_for(theme.base_font_size);
        assert!((height - out.len() as f32 * line_height).abs() < 0.01);
        let joined: String = out
            .iter()
            .flat_map(|line| &line.fragments)
            .map(|fragment| fragment.text.as_str())
            .collect();
        assert_eq!(joined, text, "wrapping must preserve every character");
        for (row, line) in out.iter().enumerate() {
            assert!((line.y - row as f32 * line_height).abs() < 0.01);
            for fragment in &line.fragments {
                for glyph in &fragment.glyphs {
                    let right = glyph.x as f32 + glyph.w;
                    assert!(
                        right <= width + 0.5,
                        "row {row} glyph overflows wrap width {width}: {right}"
                    );
                    assert!(
                        (glyph.x as f32 / cell_w - (glyph.x as f32 / cell_w).round()).abs() <= 0.51,
                        "glyph X {} is not on the cell grid",
                        glyph.x
                    );
                }
            }
        }
    }

    #[test]
    fn normal_unwrapped_lines_ignore_the_col_window() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let cell_w = fonts.mono_cell_width(theme.base_font_size);
        let line_height = theme.line_height_for(theme.base_font_size);
        let text = "0123456789abcdef".repeat(6);
        let mut out = Vec::new();
        shape_code_row(
            &mut fonts,
            CodeRowSpec {
                text: &text,
                spans: &[],
                x: 0.0,
                top: 0.0,
                width: 200.0,
                font_size: theme.base_font_size,
                font_weight: theme.font_weight,
                line_height,
                wrap: false,
                default_color: theme.code_text,
                block: 0,
                h_region: None,
                row: Some(0),
                background: None,
                row_window: None,
                col_window: Some((40, 50)),
            },
            &mut out,
        );
        let glyphs: Vec<&Glyph> = out[0]
            .fragments
            .iter()
            .flat_map(|fragment| &fragment.glyphs)
            .collect();
        assert_eq!(glyphs.len(), text.len(), "normal line must be shaped whole");
        assert_eq!(glyphs[0].x, 0);
        let expected_last = (((text.len() - 1) as f32) * cell_w).round() as i32;
        assert_eq!(glyphs[glyphs.len() - 1].x, expected_last);
    }

    #[test]
    fn huge_unwrapped_line_shapes_only_the_horizontal_window() {
        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let cell_w = fonts.mono_cell_width(theme.base_font_size);
        let line_height = theme.line_height_for(theme.base_font_size);
        let width = 400.0;
        // ~2 MiB single minified line with a 16-cell repeating pattern.
        let pattern = "0123456789abcdef";
        let repeats = (2 * 1024 * 1024) / pattern.len();
        let text = pattern.repeat(repeats);
        assert!(text.len() >= 2 * 1024 * 1024 - pattern.len());
        let highlight_color = Color::rgb(200, 10, 20);
        let spans = vec![StyledSpan {
            range: 0..text.len(),
            style: HighlightStyle {
                fg: qmdv_highlight::Rgb {
                    r: 200,
                    g: 10,
                    b: 20,
                },
                bold: true,
                italic: false,
                underline: false,
            },
        }];

        let shape_with_scroll = |fonts: &mut Fonts, h_scroll: f32| {
            let window = column_window(h_scroll, width, cell_w).expect("column window");
            let mut out = Vec::new();
            let started = std::time::Instant::now();
            shape_code_row(
                fonts,
                CodeRowSpec {
                    text: &text,
                    spans: &spans,
                    x: 0.0,
                    top: 0.0,
                    width,
                    font_size: theme.base_font_size,
                    font_weight: theme.font_weight,
                    line_height,
                    wrap: false,
                    default_color: theme.code_text,
                    block: 0,
                    h_region: None,
                    row: Some(0),
                    background: None,
                    row_window: None,
                    col_window: Some(window),
                },
                &mut out,
            );
            (out, window, started.elapsed().as_secs_f32())
        };

        let max_glyphs = (width / cell_w).ceil() as usize + 2 * 32 + 8;
        // At h_scroll = 0 the window starts at column 0.
        let (out, window, elapsed) = shape_with_scroll(&mut fonts, 0.0);
        assert_eq!(out.len(), 1);
        assert!(elapsed < 2.0, "h_scroll 0 shaping took {elapsed}s");
        assert_eq!(window.0, 0);
        let glyphs: Vec<&Glyph> = out[0]
            .fragments
            .iter()
            .flat_map(|fragment| &fragment.glyphs)
            .collect();
        assert!(!glyphs.is_empty());
        assert!(
            glyphs.len() <= max_glyphs,
            "h_scroll 0 shaped {} glyphs, expected at most {max_glyphs}",
            glyphs.len()
        );
        assert_eq!(glyphs[0].x, 0);
        for (index, glyph) in glyphs.iter().enumerate() {
            let expected_x = (index as f32 * cell_w).round() as i32;
            assert_eq!(glyph.x, expected_x, "h_scroll 0 glyph {index}");
            assert_eq!(glyph.color, highlight_color, "sliced span lost its style");
        }
        assert!(out[0].fragments.iter().all(|fragment| fragment.style.bold));

        // Deep scroll: glyph X still sits at its exact logical column position.
        let h_scroll = cell_w * 700_000.0;
        let (out, window, elapsed) = shape_with_scroll(&mut fonts, h_scroll);
        assert_eq!(out.len(), 1);
        assert!(elapsed < 2.0, "deep h_scroll shaping took {elapsed}s");
        assert!(window.0 > 600_000, "window did not scroll: {window:?}");
        let joined: String = out[0]
            .fragments
            .iter()
            .map(|fragment| fragment.text.as_str())
            .collect();
        let glyphs: Vec<&Glyph> = out[0]
            .fragments
            .iter()
            .flat_map(|fragment| &fragment.glyphs)
            .collect();
        assert!(!glyphs.is_empty());
        assert_eq!(joined.len(), glyphs.len());
        assert!(
            glyphs.len() <= (window.1 - window.0) + 8,
            "deep scroll shaped {} glyphs for window {window:?}",
            glyphs.len()
        );
        for (index, glyph) in glyphs.iter().enumerate() {
            let logical_col = window.0 + index;
            let expected_x = (logical_col as f32 * cell_w).round() as i32;
            assert_eq!(
                glyph.x, expected_x,
                "deep glyph {index} at logical column {logical_col}"
            );
            let expected_ch = pattern.as_bytes()[logical_col % pattern.len()] as char;
            assert_eq!(joined.as_bytes()[index] as char, expected_ch);
            assert_eq!(glyph.color, highlight_color, "sliced span lost its style");
        }
    }

    #[test]
    fn capped_final_wrapped_row_stays_bounded() {
        let max_cells = 80usize;
        let text = "x".repeat(2 * 1024 * 1024);
        let segments = row_segments_raw(&text, max_cells);
        assert_eq!(segments.len(), MAX_WRAP_ROWS);
        let last = segments[segments.len() - 1];
        let prev_end = segments[segments.len() - 2].end;
        assert!(
            last.end < text.len(),
            "capped final row absorbed the remainder of the line"
        );
        let last_cells = code_line_cells(&text[prev_end..last.end]);
        assert!(
            last_cells <= max_cells,
            "capped final row has {last_cells} cells, expected <= {max_cells}"
        );

        let Some(mut fonts) = fonts() else {
            return;
        };
        let theme = Theme::light();
        let line_height = theme.line_height_for(theme.base_font_size);
        let width = max_cells as f32 * fonts.mono_cell_width(theme.base_font_size);
        let mut out = Vec::new();
        let started = std::time::Instant::now();
        shape_code_row(
            &mut fonts,
            CodeRowSpec {
                text: &text,
                spans: &[],
                x: 0.0,
                top: 0.0,
                width,
                font_size: theme.base_font_size,
                font_weight: theme.font_weight,
                line_height,
                wrap: true,
                default_color: theme.code_text,
                block: 0,
                h_region: None,
                row: Some(0),
                background: None,
                row_window: Some((MAX_WRAP_ROWS - 1)..MAX_WRAP_ROWS),
                col_window: None,
            },
            &mut out,
        );
        assert!(
            started.elapsed().as_secs_f32() < 2.0,
            "shaping the capped final row was not bounded"
        );
        assert_eq!(out.len(), 1);
        let glyph_count: usize = out[0]
            .fragments
            .iter()
            .map(|fragment| fragment.glyphs.len())
            .sum();
        assert!(
            glyph_count <= max_cells,
            "capped final row shaped {glyph_count} glyphs, expected <= {max_cells}"
        );
    }
}
