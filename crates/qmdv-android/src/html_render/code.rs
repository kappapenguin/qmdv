//! Syntax highlight style interning and East Asian Width cell alignment.

use std::collections::HashMap;
use std::fmt::Write as _;

use qmdv_highlight::{HighlightStyle, LineHighlighter, StyledSpan};

use super::{decimal_digits, push_escaped_budgeted};

const HIGHLIGHT_OPEN_PREFIX: &str = "<span class=\"hl-";
const HIGHLIGHT_OPEN_SUFFIX: &str = "\">";
const SPAN_CLOSE: &str = "</span>";

/// Hard page-level cap on emitted fixed-cell spans (`qmdv-cw1` / `qmdv-cw2`).
///
/// Large Japanese text/code would otherwise emit one wrapper `<span>` per
/// character (hundreds of thousands of DOM nodes / WebView OOM); once the cap
/// is reached the remaining content falls back to plain escaped text.
pub const MAX_CELL_ALIGN_SPANS: usize = 8_192;

/// Up to this size, mixed CJK+ASCII code keeps cell-width alignment.
const MAX_MIXED_CELL_ALIGN_BYTES: usize = 16 * 1024;

/// Append one line of a highlight job as escaped, coloured spans.
///
/// Both palette highlighters must be advanced in source order: this is the
/// single forward pass that replaces the per-line checkpoint re-parsing of
/// `HighlightJob::spans_for_line`. The light and dark spans cover the same
/// source text, so they can be paired into one class that resolves per theme.
pub(super) fn push_highlighted_line(
    out: &mut String,
    display: &str,
    light: &mut LineHighlighter<'_>,
    dark: &mut LineHighlighter<'_>,
    styles: &mut StyleRegistry,
    cell_align: &mut CellAlignment<'_>,
    remaining: &mut usize,
) -> bool {
    let light_spans = light.highlight_line(display);
    let dark_spans = dark.highlight_line(display);
    push_spans(
        out,
        display,
        &light_spans,
        &dark_spans,
        styles,
        cell_align,
        remaining,
    )
}

/// Emit one highlighted span, returning `false` when the budget ran out.
/// The closing tag is always emitted so the markup stays balanced.
fn push_highlighted_span(
    out: &mut String,
    class: usize,
    text: &str,
    cell_align: &mut CellAlignment<'_>,
    remaining: &mut usize,
) -> bool {
    let open_len =
        HIGHLIGHT_OPEN_PREFIX.len() + decimal_digits(class) + HIGHLIGHT_OPEN_SUFFIX.len();
    let wrapper = open_len + SPAN_CLOSE.len();
    if wrapper > *remaining {
        return false;
    }
    // Reserve the closing tag before the content can spend the budget.
    *remaining -= SPAN_CLOSE.len();
    write!(out, "{HIGHLIGHT_OPEN_PREFIX}{class}{HIGHLIGHT_OPEN_SUFFIX}").ok();
    *remaining -= open_len;
    let complete = push_cell_aligned(out, text, cell_align, remaining);
    out.push_str(SPAN_CLOSE);
    complete
}

fn push_spans(
    out: &mut String,
    line: &str,
    light_spans: &[StyledSpan],
    dark_spans: &[StyledSpan],
    styles: &mut StyleRegistry,
    cell_align: &mut CellAlignment<'_>,
    remaining: &mut usize,
) -> bool {
    if light_spans.is_empty() && dark_spans.is_empty() {
        return push_cell_aligned(out, line, cell_align, remaining);
    }

    // Fast path: both themes produced the same token boundaries (the usual
    // case for plain text and for most syntect languages), so the pair can be
    // emitted without allocating a boundary list.
    let same_ranges = light_spans.len() == dark_spans.len()
        && light_spans
            .iter()
            .zip(dark_spans)
            .all(|(light, dark)| light.range == dark.range);
    if same_ranges {
        push_spans_same_ranges(
            out,
            line,
            light_spans,
            dark_spans,
            styles,
            cell_align,
            remaining,
        )
    } else {
        push_spans_mixed_ranges(
            out,
            line,
            light_spans,
            dark_spans,
            styles,
            cell_align,
            remaining,
        )
    }
}

fn push_spans_same_ranges(
    out: &mut String,
    line: &str,
    light_spans: &[StyledSpan],
    dark_spans: &[StyledSpan],
    styles: &mut StyleRegistry,
    cell_align: &mut CellAlignment<'_>,
    remaining: &mut usize,
) -> bool {
    let mut covered = 0usize;
    for (light, dark) in light_spans.iter().zip(dark_spans) {
        let start = snap_boundary(line, light.range.start);
        let end = snap_boundary(line, light.range.end);
        if start > covered {
            if !push_cell_aligned(out, &line[covered..start], cell_align, remaining) {
                return false;
            }
            covered = start;
        }
        if end <= covered {
            continue;
        }
        let start = covered.max(start);
        let class = styles.class_for(light.style, dark.style);
        if !push_highlighted_span(out, class, &line[start..end], cell_align, remaining) {
            return false;
        }
        covered = end;
    }
    if covered < line.len() {
        return push_cell_aligned(out, &line[covered..], cell_align, remaining);
    }
    true
}

/// Slow path: the themes merged different runs. Split at every boundary so
/// each character range has one light and one dark style.
fn push_spans_mixed_ranges(
    out: &mut String,
    line: &str,
    light_spans: &[StyledSpan],
    dark_spans: &[StyledSpan],
    styles: &mut StyleRegistry,
    cell_align: &mut CellAlignment<'_>,
    remaining: &mut usize,
) -> bool {
    let mut boundaries = Vec::with_capacity(light_spans.len() * 2 + dark_spans.len() * 2 + 2);
    boundaries.push(0);
    boundaries.push(line.len());
    for span in light_spans.iter().chain(dark_spans) {
        boundaries.push(snap_boundary(line, span.range.start));
        boundaries.push(snap_boundary(line, span.range.end));
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    for pair in boundaries.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        match (style_at(light_spans, start), style_at(dark_spans, start)) {
            (None, None) => {
                if !push_cell_aligned(out, &line[start..end], cell_align, remaining) {
                    return false;
                }
            }
            (light, dark) => {
                // A gap in one theme only (rare) borrows the other palette's
                // style so the text still gets a class.
                let pair = match (light, dark) {
                    (Some(light), Some(dark)) => (light, dark),
                    (Some(style), None) | (None, Some(style)) => (style, style),
                    (None, None) => unreachable!(),
                };
                let class = styles.class_for(pair.0, pair.1);
                if !push_highlighted_span(out, class, &line[start..end], cell_align, remaining) {
                    return false;
                }
            }
        }
    }
    true
}

/// Style covering `offset`, or `None` when the offset falls in an unstyled gap
/// (the generic tokenizer deliberately leaves punctuation uncoloured).
fn style_at(spans: &[StyledSpan], offset: usize) -> Option<HighlightStyle> {
    spans
        .iter()
        .find(|span| span.range.start <= offset && offset < span.range.end)
        .map(|span| span.style)
}

/// Clamp `byte` to `line` and snap it down to a character boundary.
fn snap_boundary(line: &str, mut byte: usize) -> usize {
    byte = byte.min(line.len());
    while byte > 0 && !line.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// A highlight style reduced to a hashable key (`fg` plus font flags).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct StyleKey {
    fg: u32,
    flags: u8,
}

impl StyleKey {
    fn from_style(style: HighlightStyle) -> Self {
        let fg =
            (u32::from(style.fg.r) << 16) | (u32::from(style.fg.g) << 8) | u32::from(style.fg.b);
        let mut flags = 0;
        if style.bold {
            flags |= 1;
        }
        if style.italic {
            flags |= 2;
        }
        if style.underline {
            flags |= 4;
        }
        Self { fg, flags }
    }

    fn push_css(self, out: &mut String) {
        write!(out, "color:#{:06x}", self.fg).ok();
        if self.flags & 1 != 0 {
            out.push_str(";font-weight:bold");
        }
        if self.flags & 2 != 0 {
            out.push_str(";font-style:italic");
        }
        if self.flags & 4 != 0 {
            out.push_str(";text-decoration:underline");
        }
    }
}

/// Interns `(light, dark)` style pairs into `hl-N` classes for one page.
///
/// The emitted CSS is keyed on `html[data-theme]`, so switching between light,
/// dark and AMOLED only changes the theme attribute: the WebView never has to
/// re-render the HTML.
#[derive(Debug, Default)]
pub(super) struct StyleRegistry {
    classes: HashMap<(StyleKey, StyleKey), usize>,
    pairs: Vec<(StyleKey, StyleKey)>,
}

impl StyleRegistry {
    fn class_for(&mut self, light: HighlightStyle, dark: HighlightStyle) -> usize {
        let key = (StyleKey::from_style(light), StyleKey::from_style(dark));
        if let Some(&index) = self.classes.get(&key) {
            return index;
        }
        let index = self.pairs.len();
        self.classes.insert(key, index);
        self.pairs.push(key);
        index
    }

    pub(super) fn css(&self) -> String {
        if self.pairs.is_empty() {
            return String::new();
        }
        let mut css = String::with_capacity(self.pairs.len() * 200 + 16);
        for (index, (light, dark)) in self.pairs.iter().enumerate() {
            write!(css, "html[data-theme=\"light\"] .hl-{index}{{").ok();
            light.push_css(&mut css);
            css.push_str("}\n");
            // AMOLED reuses the dark token palette; only the surfaces change.
            for theme in ["dark", "amoled"] {
                write!(css, "html[data-theme=\"{theme}\"] .hl-{index}{{").ok();
                dark.push_css(&mut css);
                css.push_str("}\n");
            }
        }
        css
    }
}

/// Whether `cp` occupies two cells in an East Asian monospace grid.
///
/// Covers the East Asian Wide / Fullwidth blocks that appear in mixed
/// Japanese + box-drawing / arrow diagrams without pulling in a Unicode table
/// crate (the Android binary stays small and dependency-free).
fn is_east_asian_wide(cp: u32) -> bool {
    matches!(
        cp,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA000..=0xA4CF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1B000..=0x1B2FF
            | 0x1F200..=0x1F251
            | 0x1F300..=0x1F64F
            | 0x1F900..=0x1F9FF
            | 0x20000..=0x3FFFD
    )
}

/// Monospace cell width for a non-ASCII character: 2 for East Asian wide /
/// fullwidth (Hiragana, Katakana, CJK, fullwidth punctuation), 1 for
/// box-drawing / block / geometric / arrow / Latin-1 symbols, 0 for combining
/// and zero-width format characters.
fn wide_cell_width(ch: char) -> u8 {
    let cp = ch as u32;
    if cp < 0x80 {
        return 1;
    }
    if matches!(
        cp,
        0x0300..=0x036F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xE0100..=0xE01EF
    ) {
        return 0;
    }
    if is_east_asian_wide(cp) { 2 } else { 1 }
}

/// Whether `ch` is box-drawing, block, geometric or arrow AA artwork whose
/// alignment depends on fixed-cell widths.
fn is_alignment_sensitive_char(ch: char) -> bool {
    matches!(ch as u32, 0x2500..=0x25FF | 0x2190..=0x21FF)
}

/// Whether a code block / file should use fixed-cell spans at all.
///
/// Enabled when the content contains alignment-sensitive AA characters
/// (box-drawing / block / geometric / arrows) or is a short mixed CJK+ASCII
/// snippet where grid alignment matters. Huge plain Japanese text stays plain
/// escaped HTML.
pub(super) fn wants_cell_alignment(text: &str) -> bool {
    let mut has_ascii = false;
    let mut has_non_ascii = false;
    for ch in text.chars() {
        if is_alignment_sensitive_char(ch) {
            return true;
        }
        if ch.is_ascii() {
            if !ch.is_ascii_control() && ch != ' ' {
                has_ascii = true;
            }
        } else {
            has_non_ascii = true;
        }
    }
    has_ascii && has_non_ascii && text.len() <= MAX_MIXED_CELL_ALIGN_BYTES
}

/// Per-page cell-alignment state shared across all code blocks / lines.
pub(super) struct CellAlignment<'a> {
    enabled: bool,
    used: &'a mut usize,
}

impl<'a> CellAlignment<'a> {
    pub(super) fn new(enabled: bool, used: &'a mut usize) -> Self {
        Self {
            enabled: enabled && *used < MAX_CELL_ALIGN_SPANS,
            used,
        }
    }
}

/// Append one code line with fixed-cell spans for non-ASCII characters.
///
/// Pure ASCII stays exactly as-is (escaped, no wrapper spans). Non-ASCII
/// characters are wrapped in a fixed-width inline-block (`1ch` or `2ch`,
/// centred) only when the block is alignment-sensitive and the page's
/// [`MAX_CELL_ALIGN_SPANS`] budget still has room; after that every call
/// degrades gracefully to plain `push_escaped`.
pub(super) fn push_cell_aligned(
    out: &mut String,
    text: &str,
    align: &mut CellAlignment<'_>,
    budget: &mut usize,
) -> bool {
    if !align.enabled || text.is_ascii() {
        return push_escaped_budgeted(out, text, budget);
    }
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        if ch.is_ascii() {
            continue;
        }
        let width = wide_cell_width(ch);
        if width == 0 {
            continue;
        }
        if *align.used >= MAX_CELL_ALIGN_SPANS {
            align.enabled = false;
            return push_escaped_budgeted(out, &text[start..], budget);
        }
        if start < index && !push_escaped_budgeted(out, &text[start..index], budget) {
            return false;
        }
        let tag = if width == 2 {
            "<span class=\"qmdv-cw2\">"
        } else {
            "<span class=\"qmdv-cw1\">"
        };
        // Non-ASCII characters are never HTML-escaped, so the payload is
        // exactly `len_utf8` bytes; reserve open + payload + close up front.
        let needed = tag.len() + ch.len_utf8() + SPAN_CLOSE.len();
        if needed > *budget {
            return false;
        }
        out.push_str(tag);
        out.push(ch);
        out.push_str(SPAN_CLOSE);
        *budget -= needed;
        *align.used += 1;
        start = index + ch.len_utf8();
    }
    if start < text.len() {
        return push_escaped_budgeted(out, &text[start..], budget);
    }
    true
}
