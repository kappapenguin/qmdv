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
use qmdv_highlight::{HighlightJob, HighlightStyle, StyledSpan};

use crate::canvas::CanvasMut;
use crate::fonts::Fonts;
use crate::layout::{Fragment, Glyph, Line, TextStyle};
use crate::theme::{Color, Theme};
use crate::ui::{draw_text, UiText};
use crate::{fill_area, Rect, Viewport};

/// Tab width used for display and highlighting (must match the app/highlighter).
pub const TAB_WIDTH: usize = 4;

/// Horizontal padding around gutter numbers.
const GUTTER_PADDING: f32 = 8.0;
/// Gap between the gutter and the start of the code text.
const GUTTER_GAP: f32 = 10.0;
/// Extra rows measured above/below the viewport while scrolling.
const OVERSCAN_LINES: f32 = 3.0;
/// Guard against pathological single-line minified files.
const MAX_WRAP_ROWS: f32 = 10_000.0;
/// Approximate advance width of a monospace glyph as a fraction of the size.
const MONO_ADVANCE: f32 = 0.6;

/// Code view state that belongs to one tab.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CodeView {
    /// Soft-wrap long logical lines (default on).
    pub wrap: bool,
    /// Horizontal scroll offset in logical pixels (used when `wrap == false`).
    pub h_scroll: f32,
}

impl Default for CodeView {
    fn default() -> Self {
        Self {
            wrap: true,
            h_scroll: 0.0,
        }
    }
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

fn char_columns(ch: char) -> f32 {
    if ch.is_ascii() {
        1.0
    } else {
        2.0
    }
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

    /// Recompute estimates when the width/wrap/font changed, otherwise keep
    /// measured heights.
    pub(crate) fn prepare(&mut self, source: &LineSource, width: f32, theme: &Theme, wrap: bool) {
        let key = CodeMetricKey {
            width,
            base_font_size: theme.base_font_size,
            font_weight: theme.font_weight,
            line_height_factor: theme.line_height_factor,
            wrap,
            tab_width: TAB_WIDTH,
            line_count: source.line_count(),
        };
        if self.key.as_ref() == Some(&key) && self.heights.len() == key.line_count {
            return;
        }
        self.key = Some(key);
        let font_size = theme.base_font_size;
        let line_height = theme.line_height_for(font_size);
        let advance = font_size * MONO_ADVANCE;
        self.heights.clear();
        self.heights.reserve(source.line_count());
        self.total = 0.0;
        self.max_line_width = 0.0;
        for index in 0..source.line_count() {
            let display: Cow<'_, str> = source
                .display_line(index, TAB_WIDTH)
                .unwrap_or(Cow::Borrowed(""));
            let columns: f32 = display.chars().map(char_columns).sum();
            let line_width = columns * advance;
            self.max_line_width = self.max_line_width.max(line_width);
            let height = if wrap {
                (line_width / width).ceil().clamp(1.0, MAX_WRAP_ROWS) * line_height
            } else {
                line_height
            };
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
    let font_size = theme.base_font_size;
    let line_height = theme.line_height_for(font_size);
    let gutter = gutter_width(source.line_count(), font_size);
    let text_width = text_width(width, gutter);
    metrics.prepare(source, text_width, theme, view.wrap);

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
                .display_line(index, TAB_WIDTH)
                .unwrap_or(Cow::Borrowed(""));
            let spans: &[StyledSpan] = span_rows
                .as_ref()
                .and_then(|rows| rows.get(index.saturating_sub(first_index)))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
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
                    row: Some(index),
                    background: None,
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
    /// Logical source row (0-based) inside the block, for the current-match
    /// highlight.
    pub row: Option<usize>,
    pub background: Option<Color>,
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
    })
}

/// Shape one tab-expanded code line into one or more visual lines.
///
/// Returns the measured height (visual row count × `line_height`). Empty lines
/// still produce one row so the gutter and selection stay aligned.
pub(crate) fn shape_code_row(fonts: &mut Fonts, spec: CodeRowSpec<'_>, out: &mut Vec<Line>) -> f32 {
    let metrics = Metrics::new(spec.font_size, spec.line_height);
    let mut buffer = Buffer::new_empty(metrics);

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

    for span in spec.spans {
        let start = snap_boundary(spec.text, span.range.start.max(covered));
        let end = snap_boundary(spec.text, span.range.end.max(start));
        if start > covered {
            let (attrs, style) = plain_attrs(spec.default_color, spans.len() + 1, spec.font_weight);
            push_piece(
                &mut spans,
                &mut styles,
                &spec.text[covered..start],
                attrs,
                style,
            );
        }
        if end > start {
            let (attrs, style) = attrs_for_style(span.style, spans.len() + 1, spec.font_weight);
            push_piece(
                &mut spans,
                &mut styles,
                &spec.text[start..end],
                attrs,
                style,
            );
        }
        covered = covered.max(end);
    }
    if covered < spec.text.len() {
        let (attrs, style) = plain_attrs(spec.default_color, spans.len() + 1, spec.font_weight);
        push_piece(&mut spans, &mut styles, &spec.text[covered..], attrs, style);
    }
    if spans.is_empty() {
        let (attrs, style) = plain_attrs(spec.default_color, 1, spec.font_weight);
        push_piece(&mut spans, &mut styles, spec.text, attrs, style);
    }

    {
        let font_system = fonts.font_system_mut();
        buffer.set_wrap(
            font_system,
            if spec.wrap { Wrap::Glyph } else { Wrap::None },
        );
        buffer.set_size(
            font_system,
            if spec.wrap {
                Some(spec.width.max(1.0))
            } else {
                None
            },
            None,
        );
        buffer.set_rich_text(
            font_system,
            spans.iter().map(|(text, attrs)| (*text, attrs.clone())),
            &Attrs::new(),
            Shaping::Advanced,
            None,
        );
    }

    let mut rows = 0usize;
    for run in buffer.layout_runs() {
        rows += 1;
        let line_text = run.text;
        let mut fragments: Vec<Fragment> = Vec::new();
        let mut current: Option<(usize, Vec<Glyph>)> = None;
        for glyph in run.glyphs {
            let id = glyph
                .metadata
                .saturating_sub(1)
                .min(styles.len().saturating_sub(1));
            let start = glyph.start.min(line_text.len());
            let end = glyph.end.max(glyph.start).min(line_text.len());
            let phys = glyph.physical((spec.x, spec.top + run.line_y), 1.0);
            let fallback = styles.get(id).copied().unwrap_or(RowRunStyle {
                color: spec.default_color,
                bold: false,
                italic: false,
            });
            let g = Glyph {
                cache_key: phys.cache_key,
                x: phys.x,
                y: phys.y,
                color: glyph.color_opt.map(from_cosmic).unwrap_or(fallback.color),
                w: glyph.w,
                font_size: glyph.font_size,
                strike: false,
                byte: start,
                byte_end: end.max(start),
            };
            match &mut current {
                Some((current_id, glyphs)) if *current_id == id => glyphs.push(g),
                _ => {
                    if let Some((current_id, glyphs)) = current.take() {
                        if let Some(fragment) =
                            make_fragment(line_text, current_id, &styles, glyphs)
                        {
                            fragments.push(fragment);
                        }
                    }
                    current = Some((id, vec![g]));
                }
            }
        }
        if let Some((id, glyphs)) = current.take() {
            if let Some(fragment) = make_fragment(line_text, id, &styles, glyphs) {
                fragments.push(fragment);
            }
        }
        out.push(Line {
            y: spec.top + run.line_top,
            height: run.line_height,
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
            code_copy: None,
        });
    }

    if rows == 0 {
        // cosmic-text may emit no run for an empty buffer; keep one row.
        out.push(Line {
            y: spec.top,
            height: spec.line_height,
            x: spec.x,
            block: spec.block,
            fragments: Vec::new(),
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
            code_copy: None,
        });
        rows = 1;
    }
    rows as f32 * spec.line_height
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
    use crate::canvas::Canvas;
    use crate::selection::{text_for, Selection, TextPos};
    use crate::Renderer;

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
        assert!(fragment
            .glyphs
            .iter()
            .all(|g| g.byte_end <= fragment.text.len()));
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
        assert!(renderer
            .position_at(result.gutter_width * 0.5, 8.0)
            .is_none());
        assert!(renderer
            .position_at(result.gutter_width + 4.0, 8.0)
            .is_some());
    }
}
