//! Text selection mapping: device-space hit testing and byte-range extraction
//! from laid-out lines.
//!
//! Selection positions are expressed as (visual line, fragment, byte) indices
//! into the lines of one layout snapshot. Glyphs carry the byte ranges of
//! their source characters (see [`crate::Glyph`]), so a selection can be
//! converted back to text without re-parsing the Markdown source.

use std::ops::Range;

use qmdv_core::search::SearchQuery;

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
    /// Search query; all case-insensitive matches are highlighted. The folded
    /// form lives in [`SearchQuery`], so per-fragment highlighting does not
    /// lowercase the query again.
    pub query: Option<&'a SearchQuery>,
    /// The match the search cursor is on, drawn with a stronger color.
    pub current: Option<CurrentMatch<'a>>,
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
        if nearest.map_or(true, |(_, best)| distance < best) {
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
    if to <= from {
        None
    } else {
        Some((from, to))
    }
}

/// Extract the selected text from a layout snapshot.
pub fn text_for(lines: &[Line], selection: &Selection) -> String {
    let (start, end) = selection.ordered();
    if start.line >= lines.len() {
        return String::new();
    }
    let last_line = end.line.min(lines.len() - 1);
    let mut out = String::new();
    for (line_index, line) in lines
        .iter()
        .enumerate()
        .take(last_line + 1)
        .skip(start.line)
    {
        if line_index > start.line {
            out.push('\n');
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::layout_lines;
    use crate::theme::Theme;
    use crate::Fonts;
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
