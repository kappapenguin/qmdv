//! Text selection mapping: device-space hit testing and byte-range extraction
//! from laid-out lines.
//!
//! Selection positions are expressed as (visual line, fragment, byte) indices
//! into the lines of one layout snapshot. Glyphs carry the byte ranges of
//! their source characters (see [`crate::Glyph`]), so a selection can be
//! converted back to text without re-parsing the Markdown source.

use std::ops::Range;

use qmdv_core::search::{SearchOptions, SearchQuery};

use crate::layout::{Fragment, Line};

/// A caret position inside a laid-out line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    /// Index into the layout's visual lines.
    pub line: usize,
    /// Index into `Line::fragments`.
    pub frag: usize,
    /// Byte offset inside `Fragment::text` (always a char boundary).
    pub byte: usize,
}

/// A selection between two caret positions (`anchor` = drag start).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: TextPos,
    pub focus: TextPos,
}

impl Selection {
    pub fn new(anchor: TextPos, focus: TextPos) -> Self {
        Self { anchor, focus }
    }

    /// Start/end caret positions in document order.
    pub fn ordered(&self) -> (TextPos, TextPos) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }
}

/// The search match currently selected by the match cursor.
///
/// `line` is the projected text line (inside the top-level block) that contains
/// the match and `range` is the match's byte range within `line`. Layout lines
/// carry their top-level block index so only the matching block is considered;
/// code rows additionally carry their logical row (`line_index`) so the same
/// text on another row is never highlighted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentMatch<'a> {
    pub block: usize,
    /// 0-based index of `line` inside the block's projected text.
    pub line_index: Option<usize>,
    pub line: &'a str,
    pub range: Range<usize>,
}

/// Optional decorations passed to a render pass.
#[derive(Debug, Clone, Default)]
pub struct Highlights<'a> {
    /// User text selection (semi-transparent highlight).
    pub selection: Option<Selection>,
    /// Search query; all matches obeying [`Highlights::search_options`] are
    /// highlighted.
    pub query: Option<&'a SearchQuery>,
    /// Matching options (`case_sensitive`, `whole_word`, `regex`).
    pub search_options: SearchOptions,
    /// The match the search cursor is on, drawn with a stronger color.
    pub current: Option<CurrentMatch<'a>>,
    /// Scroll-stable selection in document coordinates (anchor, focus).
    ///
    /// The renderer resolves this against the lines laid out for the current
    /// frame, so a selection survives scrolling, re-layout and virtualisation.
    /// When present it takes precedence over [`Highlights::selection`].
    pub selection_doc: Option<((f32, f32), (f32, f32))>,
}

/// Index of the line under document-space `(x, y)`.
///
/// Tables place one `Line` per cell at the same Y band, so the Y axis alone is
/// not enough: when a line carries an [`Line::x_range`] (a table cell box), the
/// point must fall inside it. Otherwise the closest cell horizontally wins, then
/// the first line in the band, then the usual vertical clamp.
fn line_at(lines: &[Line], x: f32, y: f32) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let mut fallback: Option<usize> = None;
    let mut nearest: Option<(usize, f32)> = None;
    for (index, line) in lines.iter().enumerate() {
        if y < line.y || y >= line.y + line.height {
            continue;
        }
        fallback.get_or_insert(index);
        let Some((left, right)) = line.x_range else {
            continue;
        };
        if x >= left && x < right {
            return Some(index);
        }
        let distance = if x < left { left - x } else { x - right };
        if nearest.is_none_or(|(_, best)| distance < best) {
            nearest = Some((index, distance));
        }
    }
    if let Some((index, _)) = nearest {
        return Some(index);
    }
    if fallback.is_some() {
        return fallback;
    }
    // Points past the end clamp to the last line.
    Some(
        lines
            .iter()
            .position(|line| y < line.y + line.height)
            .unwrap_or(lines.len() - 1),
    )
}

/// Find the caret position closest to document-space `(x, y)`.
///
/// `lines` are in document coordinates; callers translate device coordinates
/// with the renderer snapshot origin and scroll offset.
pub fn hit_test(lines: &[Line], x: f32, y: f32) -> Option<TextPos> {
    let line_index = line_at(lines, x, y)?;
    let line = &lines[line_index];
    if line.fragments.is_empty() {
        return Some(TextPos {
            line: line_index,
            frag: 0,
            byte: 0,
        });
    }

    let mut frag_index = line.fragments.len() - 1;
    for (index, fragment) in line.fragments.iter().enumerate() {
        let Some(first) = fragment.glyphs.first() else {
            continue;
        };
        let right = fragment
            .glyphs
            .last()
            .map(|g| g.x as f32 + g.w.max(1.0))
            .unwrap_or(first.x as f32);
        if x < first.x as f32 || x <= right {
            frag_index = index;
            break;
        }
    }
    let fragment = &line.fragments[frag_index];
    let byte = snap_boundary(&fragment.text, byte_at_x(fragment, x));
    Some(TextPos {
        line: line_index,
        frag: frag_index,
        byte,
    })
}

fn byte_at_x(fragment: &Fragment, x: f32) -> usize {
    if fragment.glyphs.is_empty() {
        return fragment.byte_range.start.min(fragment.text.len());
    }
    let first = &fragment.glyphs[0];
    if x <= first.x as f32 {
        return first.byte.min(fragment.text.len());
    }
    for glyph in &fragment.glyphs {
        let left = glyph.x as f32;
        let right = left + glyph.w.max(1.0);
        if x < right {
            let mid = left + (right - left) * 0.5;
            return if x < mid { glyph.byte } else { glyph.byte_end };
        }
    }
    fragment.byte_range.end.min(fragment.text.len())
}

fn snap_boundary(text: &str, mut byte: usize) -> usize {
    byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// Destination URL of the link fragment under document-space `(x, y)`.
pub fn link_at(lines: &[Line], x: f32, y: f32) -> Option<&str> {
    let line_index = line_at(lines, x, y)?;
    let line = &lines[line_index];
    for fragment in &line.fragments {
        let Some(url) = fragment.link.as_deref() else {
            continue;
        };
        let Some(first) = fragment.glyphs.first() else {
            continue;
        };
        let right = fragment
            .glyphs
            .last()
            .map(|g| g.x as f32 + g.w.max(1.0))
            .unwrap_or(first.x as f32);
        if x >= first.x as f32 - 1.0 && x <= right + 1.0 {
            return Some(url);
        }
    }
    None
}

/// Byte span selected inside `fragment` at `line` / `frag`, or `None`.
///
/// The span is clamped to the fragment's [`Fragment::byte_range`].
pub fn selection_span(
    fragment: &Fragment,
    line: usize,
    frag: usize,
    selection: &Selection,
) -> Option<(usize, usize)> {
    let (start, end) = selection.ordered();
    let key = (line, frag);
    let start_key = (start.line, start.frag);
    let end_key = (end.line, end.frag);
    if key < start_key || key > end_key {
        return None;
    }
    let mut from = if key == start_key { start.byte } else { 0 };
    let mut to = if key == end_key {
        end.byte
    } else {
        fragment.text.len()
    };
    from = from.max(fragment.byte_range.start);
    to = to.min(fragment.byte_range.end);
    if to <= from { None } else { Some((from, to)) }
}

/// Extract the selected text from a layout snapshot.
pub fn text_for(lines: &[Line], selection: &Selection) -> String {
    let (start, end) = selection.ordered();
    if start.line >= lines.len() {
        return String::new();
    }
    let last_line = end.line.min(lines.len() - 1);
    let mut out = String::new();
    let mut previous: Option<&Line> = None;
    for (line_index, line) in lines
        .iter()
        .enumerate()
        .take(last_line + 1)
        .skip(start.line)
    {
        if let Some(prev) = previous {
            // Soft-wrapped rows of one logical line join without a line break.
            // The layout recorded whether the wrap consumed a space, so only
            // word wraps restore it: `"Hello," + " world"` but `"https://…"`
            // split mid-word stays contiguous.
            let continuation =
                prev.block == line.block && prev.logical != 0 && prev.logical == line.logical;
            if continuation {
                if prev.soft_break && !out.chars().next_back().is_some_and(char::is_whitespace) {
                    out.push(' ');
                }
            } else {
                out.push('\n');
            }
        }
        previous = Some(line);
        if line.fragments.is_empty() {
            continue;
        }
        let first_frag = if line_index == start.line {
            start.frag.min(line.fragments.len() - 1)
        } else {
            0
        };
        let last_frag = if line_index == end.line {
            end.frag.min(line.fragments.len() - 1)
        } else {
            line.fragments.len() - 1
        };
        for (frag_index, fragment) in line
            .fragments
            .iter()
            .enumerate()
            .take(last_frag + 1)
            .skip(first_frag)
        {
            let from = if line_index == start.line && frag_index == start.frag {
                start.byte
            } else {
                fragment.byte_range.start
            }
            .max(fragment.byte_range.start);
            let to = if line_index == end.line && frag_index == end.frag {
                end.byte
            } else {
                fragment.byte_range.end
            }
            .min(fragment.byte_range.end)
            .min(fragment.text.len());
            let from = snap_boundary(&fragment.text, from);
            let to = snap_boundary(&fragment.text, to);
            if to > from {
                out.push_str(&fragment.text[from..to]);
            }
        }
    }
    out
}

/// Document-space caret position (`x`, line centre `y`) of a [`TextPos`].
pub fn caret_point(lines: &[Line], pos: TextPos) -> Option<(f32, f32)> {
    let line = lines.get(pos.line)?;
    let y = line.y + line.height * 0.5;
    let Some(fragment) = line.fragments.get(pos.frag) else {
        return Some((line.x, y));
    };
    let Some(first) = fragment.glyphs.first() else {
        return Some((line.x, y));
    };
    let mut x = first.x as f32;
    for glyph in &fragment.glyphs {
        if pos.byte <= glyph.byte || pos.byte < glyph.byte_end {
            x = glyph.x as f32;
            break;
        }
        x = glyph.x as f32 + glyph.w.max(1.0);
    }
    Some((x, y))
}

/// Character class used for double-click word selection.
fn char_class(c: char) -> u8 {
    if c.is_alphanumeric() || c == '_' {
        1
    } else if c.is_whitespace() {
        2
    } else {
        3
    }
}

/// Expand `byte` to the surrounding word (or whitespace / punctuation run).
///
/// CJK characters are `is_alphanumeric`, so a run of Japanese/Chinese text is
/// selected as one word, matching common browser behaviour.
pub fn word_bounds(text: &str, byte: usize) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    let mut byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    let (probe_start, ch) = if byte < text.len() {
        match text[byte..].chars().next() {
            Some(ch) => (byte, ch),
            None => return (0, 0),
        }
    } else {
        match text.char_indices().next_back() {
            Some((index, ch)) => (index, ch),
            None => return (0, 0),
        }
    };
    let class = char_class(ch);
    let mut start = probe_start;
    for (index, c) in text[..probe_start].char_indices().rev() {
        if char_class(c) == class {
            start = index;
        } else {
            break;
        }
    }
    let mut end = probe_start + ch.len_utf8();
    while end < text.len() {
        let Some(c) = text[end..].chars().next() else {
            break;
        };
        if char_class(c) != class {
            break;
        }
        end += c.len_utf8();
    }
    (start, end)
}

/// Word (or whitespace / punctuation run) under a caret position.
pub fn word_at(lines: &[Line], pos: TextPos) -> Option<(TextPos, TextPos)> {
    let fragment = lines.get(pos.line)?.fragments.get(pos.frag)?;
    let (start, end) = word_bounds(&fragment.text, pos.byte);
    if start == end {
        return None;
    }
    Some((
        TextPos {
            line: pos.line,
            frag: pos.frag,
            byte: start,
        },
        TextPos {
            line: pos.line,
            frag: pos.frag,
            byte: end,
        },
    ))
}

/// Whole logical line under a click (triple-click selection).
///
/// Visual rows that share a [`Line::logical`] group (a soft-wrapped paragraph,
/// list item, table cell or one code line) are selected together, so the
/// selection follows the original text rather than the display rows. Lines
/// with no group (`logical == 0`) select only themselves.
pub fn line_range(lines: &[Line], line_index: usize) -> Option<(TextPos, TextPos)> {
    let line = lines.get(line_index)?;
    let (first_line, last_line) = logical_bounds(lines, line_index, line);
    let start_index = (first_line..=last_line).find(|&index| {
        lines[index]
            .fragments
            .iter()
            .any(|fragment| !fragment.text.is_empty())
    })?;
    let end_index = (first_line..=last_line).rev().find(|&index| {
        lines[index]
            .fragments
            .iter()
            .any(|fragment| !fragment.text.is_empty())
    })?;
    let start_frag = lines[start_index]
        .fragments
        .iter()
        .position(|fragment| !fragment.text.is_empty())?;
    let end_frag = lines[end_index]
        .fragments
        .iter()
        .rposition(|fragment| !fragment.text.is_empty())?;
    Some((
        TextPos {
            line: start_index,
            frag: start_frag,
            byte: 0,
        },
        TextPos {
            line: end_index,
            frag: end_frag,
            byte: lines[end_index].fragments[end_frag].text.len(),
        },
    ))
}

/// Contiguous visual rows that belong to the same logical group as `line`.
fn logical_bounds(lines: &[Line], index: usize, line: &Line) -> (usize, usize) {
    if line.logical == 0 {
        return (index, index);
    }
    let key = (line.block, line.logical);
    let mut first = index;
    while first > 0 {
        let previous = &lines[first - 1];
        if previous.block == key.0 && previous.logical == key.1 {
            first -= 1;
        } else {
            break;
        }
    }
    let mut last = index;
    while last + 1 < lines.len() {
        let next = &lines[last + 1];
        if next.block == key.0 && next.logical == key.1 {
            last += 1;
        } else {
            break;
        }
    }
    (first, last)
}

/// Resolve a scroll-stable document selection against the visible lines.
///
/// The layout snapshot is virtualized, so one or both endpoints may be outside
/// the visible slice. A fully off-screen selection returns `None` (no phantom
/// highlight). A partially visible selection is clamped: an off-screen start
/// becomes the first visible line start and an off-screen end becomes the last
/// visible line end.
pub fn resolve_doc_selection(
    lines: &[Line],
    anchor: (f32, f32),
    focus: (f32, f32),
) -> Option<Selection> {
    let first = lines.first()?;
    let last = lines.last()?;
    let top = first.y;
    let bottom = last.y + last.height;
    let anchor_first = (anchor.1, anchor.0) <= (focus.1, focus.0);
    let (start_point, end_point) = if anchor_first {
        (anchor, focus)
    } else {
        (focus, anchor)
    };
    // Both endpoints above the viewport, or both below it.
    if end_point.1 < top || start_point.1 >= bottom {
        return None;
    }
    let start = if start_point.1 < top {
        TextPos {
            line: 0,
            frag: 0,
            byte: 0,
        }
    } else {
        hit_test(lines, start_point.0, start_point.1)?
    };
    let end = if end_point.1 >= bottom {
        let line = lines.len() - 1;
        let frag = last.fragments.len().saturating_sub(1);
        let byte = last
            .fragments
            .get(frag)
            .map(|fragment| fragment.text.len())
            .unwrap_or(0);
        TextPos { line, frag, byte }
    } else {
        hit_test(lines, end_point.0, end_point.1)?
    };
    let ordered = Selection::new(start, end);
    Some(if anchor_first {
        ordered
    } else {
        Selection::new(end, start)
    })
}

/// Continuous horizontal span of the selection on one line.
///
/// Drawing one rectangle per line (instead of one per glyph) avoids the thin
/// seams / stray vertical lines that per-glyph fills produce at fractional
/// glyph positions.
pub fn selection_line_span(
    line: &Line,
    line_index: usize,
    selection: &Selection,
) -> Option<(f32, f32)> {
    let mut left = f32::INFINITY;
    let mut right = f32::NEG_INFINITY;
    for (frag_index, fragment) in line.fragments.iter().enumerate() {
        let Some((from, to)) = selection_span(fragment, line_index, frag_index, selection) else {
            continue;
        };
        for glyph in &fragment.glyphs {
            if glyph.byte < to && glyph.byte_end > from {
                left = left.min(glyph.x as f32);
                right = right.max((glyph.x as f32 + glyph.w).ceil());
            }
        }
    }
    (right > left).then_some((left, right))
}

/// A selection covering every line of the snapshot.
pub fn select_all(lines: &[Line]) -> Option<Selection> {
    lines.first()?;
    let last = lines.last()?;
    let last_frag = last.fragments.len().saturating_sub(1);
    let last_byte = last
        .fragments
        .get(last_frag)
        .map(|f| f.text.len())
        .unwrap_or(0);
    Some(Selection {
        anchor: TextPos {
            line: 0,
            frag: 0,
            byte: 0,
        },
        focus: TextPos {
            line: lines.len() - 1,
            frag: last_frag,
            byte: last_byte,
        },
    })
}

/// Extract `(start_block, start_plain, end_block, end_plain)` from a selection
/// across laid-out Markdown lines whose fragments carry [`Fragment::source_span`].
///
/// Returns `None` if no fragment inside the selection carries a source mapping.
pub fn markdown_source_span(
    lines: &[Line],
    selection: &Selection,
) -> Option<(usize, usize, usize, usize)> {
    let (start, end) = selection.ordered();
    if start == end {
        return None;
    }
    let mut first: Option<(usize, usize)> = None;
    let mut last: Option<(usize, usize)> = None;

    for (line_idx, line) in lines.iter().enumerate() {
        if line_idx < start.line || line_idx > end.line {
            continue;
        }
        for (frag_idx, frag) in line.fragments.iter().enumerate() {
            if line_idx == start.line && frag_idx < start.frag {
                continue;
            }
            if line_idx == end.line && frag_idx > end.frag {
                continue;
            }
            let Some((block_id, ref plain_range)) = frag.source_span else {
                continue;
            };
            let frag_start = frag.byte_range.start;
            let frag_end = frag.byte_range.end;
            let sel_start = if line_idx == start.line && frag_idx == start.frag {
                start.byte.clamp(frag_start, frag_end)
            } else {
                frag_start
            };
            let sel_end = if line_idx == end.line && frag_idx == end.frag {
                end.byte.clamp(frag_start, frag_end)
            } else {
                frag_end
            };
            if sel_start >= sel_end {
                continue;
            }
            let rel_start = sel_start - frag_start;
            let rel_end = sel_end - frag_start;
            let plain_len = plain_range.end.saturating_sub(plain_range.start);
            let p_start = plain_range.start + rel_start.min(plain_len);
            let p_end = plain_range.start + rel_end.min(plain_len);
            if first.is_none() {
                first = Some((block_id, p_start));
            }
            last = Some((block_id, p_end));
        }
    }

    let (start_block, start_plain) = first?;
    let (end_block, end_plain) = last?;
    if start_block > end_block || (start_block == end_block && start_plain >= end_plain) {
        return None;
    }
    Some((start_block, start_plain, end_block, end_plain))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fonts;
    use crate::layout::layout_lines;
    use crate::theme::Theme;
    use qmdv_core::doc::Document;

    fn fonts() -> Option<Fonts> {
        let mut fonts = Fonts::new();
        fonts.load_system_fonts();
        (!fonts.db().is_empty()).then_some(fonts)
    }

    fn lines_for(text: &str) -> Option<(Fonts, Vec<Line>)> {
        let mut fonts = fonts()?;
        let theme = Theme::light();
        let doc = Document::parse(text);
        let lines = layout_lines(&mut fonts, &doc, 0.0..400.0, 400.0, &theme);
        Some((fonts, lines))
    }

    fn lines_for_width(text: &str, width: f32) -> Option<(Fonts, Vec<Line>)> {
        let mut fonts = fonts()?;
        let theme = Theme::light();
        let doc = Document::parse(text);
        let lines = layout_lines(&mut fonts, &doc, 0.0..10000.0, width, &theme);
        Some((fonts, lines))
    }

    #[test]
    fn hit_test_and_text_for_map_back_to_words() {
        let Some((_fonts, lines)) = lines_for("hello world\n") else {
            return;
        };
        let line = lines
            .iter()
            .position(|l| l.fragments.iter().any(|f| f.text.contains("hello")))
            .expect("text line");
        let fragment = &lines[line].fragments[0];
        assert!(fragment.text.contains("hello"));
        let word = fragment.text.find("world").expect("world");
        let target = fragment
            .glyphs
            .iter()
            .find(|g| g.byte == word)
            .expect("glyph at word start");
        let pos =
            hit_test(&lines, target.x as f32 + 1.0, lines[line].y + 2.0).expect("hit position");
        assert_eq!(pos.line, line);
        assert_eq!(pos.byte, word);

        let selection = Selection::new(
            TextPos {
                line,
                frag: 0,
                byte: word,
            },
            TextPos {
                line,
                frag: 0,
                byte: fragment.text.len(),
            },
        );
        assert_eq!(text_for(&lines, &selection), "world");
    }

    #[test]
    fn reversed_selection_is_normalized() {
        let Some((_fonts, lines)) = lines_for("alpha beta\n") else {
            return;
        };
        let line = lines
            .iter()
            .position(|l| l.fragments.iter().any(|f| f.text.contains("alpha")))
            .expect("text line");
        let fragment = &lines[line].fragments[0];
        let beta_start = fragment.text.find(' ').expect("space") + 1;
        let selection = Selection::new(
            TextPos {
                line,
                frag: 0,
                byte: fragment.text.len(),
            },
            TextPos {
                line,
                frag: 0,
                byte: beta_start,
            },
        );
        assert_eq!(text_for(&lines, &selection), "beta");
    }

    #[test]
    fn selection_span_is_clamped_to_fragment_byte_range() {
        let Some((_fonts, lines)) = lines_for("clamp me\n") else {
            return;
        };
        let line = &lines[0];
        let fragment = &line.fragments[0];
        let selection = Selection::new(
            TextPos {
                line: 0,
                frag: 0,
                byte: 0,
            },
            TextPos {
                line: 0,
                frag: 0,
                byte: fragment.text.len(),
            },
        );
        let (from, to) = selection_span(fragment, 0, 0, &selection).expect("span");
        assert_eq!(from, fragment.byte_range.start);
        assert_eq!(to, fragment.byte_range.end);
    }

    #[test]
    fn select_all_covers_multiple_paragraphs() {
        let Some((_fonts, lines)) = lines_for("first paragraph\n\nsecond paragraph\n") else {
            return;
        };
        let selection = select_all(&lines).expect("selection");
        let text = text_for(&lines, &selection);
        assert!(text.contains("first paragraph"));
        assert!(text.contains("second paragraph"));
        assert!(text.contains('\n'));
    }

    #[test]
    fn hit_test_outside_lines_returns_none() {
        assert!(hit_test(&[], 0.0, 0.0).is_none());
    }

    /// Minimal selectable line for the logical-grouping tests (no shaping).
    fn plain_line(
        block: usize,
        logical: u32,
        source_row: Option<usize>,
        y: f32,
        text: &str,
    ) -> Line {
        Line {
            y,
            height: 10.0,
            x: 0.0,
            block,
            source_row,
            logical,
            soft_break: false,
            x_range: None,
            h_region: None,
            fragments: vec![Fragment {
                text: text.to_owned(),
                byte_range: 0..text.len(),
                style: Default::default(),
                link: None,
                glyphs: Vec::new(),
                source_span: None,
            }],
            background: None,
            left_bars: Vec::new(),
            rule: false,
            marker: None,
            decorations: Vec::new(),
            details: None,
            image: None,
            maths: Vec::new(),
            code_copy: None,
        }
    }

    #[test]
    fn triple_click_groups_soft_wrapped_rows_of_one_paragraph() {
        // One Latin paragraph wrapped over two display rows; the wrap space is
        // restored so the copied text matches the original sentence.
        let mut lines = [
            plain_line(0, 1, None, 0.0, "alpha"),
            plain_line(0, 1, None, 10.0, "beta"),
        ];
        lines[0].soft_break = true;
        let (start, end) = line_range(&lines, 1).expect("range");
        assert_eq!(start.line, 0);
        assert_eq!(end.line, 1);
        assert_eq!(text_for(&lines, &Selection::new(start, end)), "alpha beta");
    }

    #[test]
    fn soft_wrap_restores_space_after_punctuation() {
        // The wrap consumed the space after `,`; copy has to put it back.
        let mut lines = [
            plain_line(0, 1, None, 0.0, "Hello,"),
            plain_line(0, 1, None, 10.0, "world"),
        ];
        lines[0].soft_break = true;
        let (start, end) = line_range(&lines, 0).expect("range");
        assert_eq!(
            text_for(&lines, &Selection::new(start, end)),
            "Hello, world"
        );
    }

    #[test]
    fn mid_word_wrap_does_not_invent_a_space() {
        // A long URL has no whitespace at the wrap point, so the rows must join
        // without a bogus space even though the last character is a letter.
        let lines = [
            plain_line(0, 1, None, 0.0, "https://example.com/very"),
            plain_line(0, 1, None, 10.0, "long/path"),
        ];
        let (start, end) = line_range(&lines, 0).expect("range");
        assert_eq!(
            text_for(&lines, &Selection::new(start, end)),
            "https://example.com/verylong/path"
        );
    }

    #[test]
    fn soft_wrap_does_not_double_an_existing_space() {
        let mut lines = [
            plain_line(0, 1, None, 0.0, "Hello, "),
            plain_line(0, 1, None, 10.0, "world"),
        ];
        lines[0].soft_break = true;
        let (start, end) = line_range(&lines, 0).expect("range");
        assert_eq!(
            text_for(&lines, &Selection::new(start, end)),
            "Hello, world"
        );
    }

    #[test]
    fn shaped_prose_wrap_restores_the_space_it_consumed() {
        let Some((_fonts, lines)) = lines_for_width(
            "alpha, bravo, charlie, delta, echo, foxtrot, golf, hotel\n",
            120.0,
        ) else {
            return;
        };
        assert!(lines.len() > 1, "expected the paragraph to wrap");
        assert!(
            lines.iter().any(|line| line.soft_break),
            "a prose word wrap must record the consumed whitespace"
        );
        let (start, end) = line_range(&lines, 0).expect("range");
        assert_eq!(
            text_for(&lines, &Selection::new(start, end)),
            "alpha, bravo, charlie, delta, echo, foxtrot, golf, hotel"
        );
    }

    #[test]
    fn shaped_url_wrap_stays_contiguous() {
        let url = "https://example.com/a/very/long/path/that/must/not/gain/spaces";
        let Some((_fonts, lines)) = lines_for_width(url, 120.0) else {
            return;
        };
        assert!(lines.len() > 1, "expected the URL to wrap");
        assert!(
            lines.iter().all(|line| !line.soft_break),
            "a mid-word URL wrap must not record whitespace"
        );
        let (start, end) = line_range(&lines, 0).expect("range");
        assert_eq!(text_for(&lines, &Selection::new(start, end)), url);
    }

    #[test]
    fn triple_click_keeps_hard_break_lines_separate() {
        // A hard break starts a new logical group, so the newline is kept.
        let lines = [
            plain_line(0, 1, None, 0.0, "first line"),
            plain_line(0, 2, None, 10.0, "second line"),
        ];
        let (start, end) = line_range(&lines, 0).expect("range");
        assert_eq!(start.line, 0);
        assert_eq!(end.line, 0, "must not swallow the next hard-break line");
        let selection = Selection::new(
            start,
            TextPos {
                line: 1,
                frag: 0,
                byte: lines[1].fragments[0].text.len(),
            },
        );
        assert_eq!(text_for(&lines, &selection), "first line\nsecond line");
    }

    #[test]
    fn triple_click_selects_every_wrapped_row_of_one_code_line() {
        // Soft-wrapped code: same source row, so no newline or space is added.
        let lines = [
            plain_line(0, 1, Some(0), 0.0, "let value = "),
            plain_line(0, 1, Some(0), 10.0, "1234567890;"),
        ];
        let (start, end) = line_range(&lines, 0).expect("range");
        assert_eq!(end.line, 1);
        assert_eq!(
            text_for(&lines, &Selection::new(start, end)),
            "let value = 1234567890;"
        );
    }

    #[test]
    fn triple_click_does_not_merge_separate_list_items() {
        let lines = [
            plain_line(0, 1, None, 0.0, "item one"),
            plain_line(0, 2, None, 10.0, "item two"),
        ];
        let (start, end) = line_range(&lines, 0).expect("range");
        assert_eq!(end.line, 0);
        let selection = Selection::new(
            start,
            TextPos {
                line: 1,
                frag: 0,
                byte: lines[1].fragments[0].text.len(),
            },
        );
        assert_eq!(text_for(&lines, &selection), "item one\nitem two");
    }

    #[test]
    fn triple_click_on_ungrouped_line_selects_only_that_line() {
        let lines = [
            plain_line(0, 0, None, 0.0, "rule"),
            plain_line(0, 0, None, 10.0, "other"),
        ];
        let (start, end) = line_range(&lines, 0).expect("range");
        assert_eq!((start.line, end.line), (0, 0));
        assert_eq!(text_for(&lines, &Selection::new(start, end)), "rule");
    }

    #[test]
    fn word_bounds_handles_words_cjk_and_whitespace() {
        let text = "hello world 日本語 テスト";
        let world = text.find("world").expect("world");
        assert_eq!(word_bounds(text, world + 2), (world, world + 5));
        let cjk = text.find("日本語").expect("cjk");
        assert_eq!(word_bounds(text, cjk + 3), (cjk, cjk + "日本語".len()));
        let space = text.find(' ').expect("space");
        assert_eq!(word_bounds(text, space), (space, space + 1));
        assert_eq!(word_bounds("", 0), (0, 0));
        // A byte in the middle of a multi-byte character snaps back to it.
        assert_eq!(word_bounds(text, cjk + 1), (cjk, cjk + "日本語".len()));
    }

    #[test]
    fn word_at_and_caret_point_map_a_double_click() {
        let Some((_fonts, lines)) = lines_for("hello world\n") else {
            return;
        };
        let line_index = lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.text.contains("world")))
            .expect("line");
        let fragment = &lines[line_index].fragments[0];
        let world = fragment.text.find("world").expect("world");
        let glyph = fragment
            .glyphs
            .iter()
            .find(|glyph| glyph.byte == world)
            .expect("glyph");
        let pos = hit_test(
            &lines,
            glyph.x as f32 + glyph.w * 0.5,
            lines[line_index].y + 2.0,
        )
        .expect("hit");
        let (start, end) = word_at(&lines, pos).expect("word");
        assert_eq!(
            text_for(&lines, &Selection::new(start, end)),
            "world",
            "double-click word selection"
        );
        let (left, _) = caret_point(&lines, start).expect("caret start");
        let (right, _) = caret_point(&lines, end).expect("caret end");
        assert!(right > left, "caret points must span the word");
    }

    #[test]
    fn line_range_selects_every_fragment_on_the_line() {
        let Some((_fonts, lines)) = lines_for("**bold** and normal\n") else {
            return;
        };
        let line_index = lines
            .iter()
            .position(|line| !line.fragments.is_empty())
            .expect("line");
        let (start, end) = line_range(&lines, line_index).expect("line range");
        assert_eq!(
            text_for(&lines, &Selection::new(start, end)),
            "bold and normal"
        );
    }

    #[test]
    fn resolve_doc_selection_clamps_partial_and_drops_fully_offscreen() {
        let Some((_fonts, lines)) = lines_for("first line\n\nsecond line\n\nthird line\n") else {
            return;
        };
        let first = &lines[0];
        let last = lines.last().expect("last line");
        let top = first.y;
        let bottom = last.y + last.height;
        // Fully above / fully below: no phantom highlight.
        assert!(resolve_doc_selection(&lines, (0.0, top - 10.0), (0.0, top - 5.0)).is_none());
        assert!(resolve_doc_selection(&lines, (0.0, bottom + 5.0), (0.0, bottom + 10.0)).is_none());

        // Only the start is above: clamp to the first visible line start.
        let selection = resolve_doc_selection(
            &lines,
            (0.0, top - 10.0),
            (1000.0, last.y + last.height * 0.5),
        )
        .expect("partially visible");
        let text = text_for(&lines, &selection);
        assert!(text.starts_with("first line"), "{text:?}");
        assert!(text.contains("third line"), "{text:?}");

        // Both endpoints visible: resolve to the exact word.
        let word_line = lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.text.contains("second")))
            .expect("second line");
        let fragment = &lines[word_line].fragments[0];
        let second = fragment.text.find("second").expect("second");
        let glyph = fragment
            .glyphs
            .iter()
            .find(|glyph| glyph.byte == second)
            .expect("glyph");
        let y = lines[word_line].y + 2.0;
        let start = (glyph.x as f32, y);
        let end = (glyph.x as f32 + 200.0, y);
        let selection = resolve_doc_selection(&lines, start, end).expect("visible");
        assert!(text_for(&lines, &selection).starts_with("second"));
    }

    #[test]
    fn selection_line_span_is_one_continuous_interval() {
        let Some((_fonts, lines)) = lines_for("hello **bold** world\n") else {
            return;
        };
        let line_index = lines
            .iter()
            .position(|line| !line.fragments.is_empty())
            .expect("line");
        let last = lines[line_index].fragments.len() - 1;
        let selection = Selection::new(
            TextPos {
                line: line_index,
                frag: 0,
                byte: 0,
            },
            TextPos {
                line: line_index,
                frag: last,
                byte: lines[line_index].fragments[last].text.len(),
            },
        );
        let (left, right) =
            selection_line_span(&lines[line_index], line_index, &selection).expect("span");
        assert!(right > left + 1.0);
    }

    #[test]
    fn selecting_a_second_table_column_uses_the_cell_box() {
        let Some((_fonts, lines)) = lines_for("| a | b |\n| - | - |\n| left | right |\n") else {
            return;
        };
        let cell_line = lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.text == "right"))
            .expect("second-column cell");
        let line = &lines[cell_line];
        // The right column's hit box must contain the point even though the
        // first column's line shares the same Y band.
        let (left, right) = line.x_range.expect("table cell box");
        assert!(right > left);
        let x = (left + right) * 0.5;
        let pos = hit_test(&lines, x, line.y + 2.0).expect("hit");
        assert_eq!(pos.line, cell_line, "hit test picked another column");
        let fragment = &line.fragments[0];
        let selection = Selection::new(
            TextPos {
                line: cell_line,
                frag: 0,
                byte: 0,
            },
            TextPos {
                line: cell_line,
                frag: 0,
                byte: fragment.text.len(),
            },
        );
        assert_eq!(text_for(&lines, &selection), "right");

        // A point inside the first column still selects that column.
        let first = lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.text == "left"))
            .expect("first-column cell");
        let (first_left, first_right) = lines[first].x_range.expect("box");
        let pos = hit_test(
            &lines,
            (first_left + first_right) * 0.5,
            lines[first].y + 2.0,
        )
        .expect("hit");
        assert_eq!(pos.line, first);
    }

    #[test]
    fn links_in_the_second_table_column_resolve() {
        let Some((_fonts, lines)) =
            lines_for("| a | b |\n| - | - |\n| plain | [second](https://example.com/second) |\n")
        else {
            return;
        };
        let cell_line = lines
            .iter()
            .position(|line| line.fragments.iter().any(|f| f.link.is_some()))
            .expect("link cell");
        let line = &lines[cell_line];
        let fragment = line
            .fragments
            .iter()
            .find(|f| f.link.is_some())
            .expect("link fragment");
        let glyph = fragment.glyphs.first().expect("glyph");
        assert_eq!(
            link_at(&lines, glyph.x as f32 + 1.0, line.y + 2.0),
            Some("https://example.com/second")
        );
        // A point in the first column (same Y band) is not the link.
        let (left, _) = line.x_range.expect("box");
        assert_eq!(link_at(&lines, left - 30.0, line.y + 2.0), None);
    }
}
