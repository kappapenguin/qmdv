//! Line-based access to UTF-8 text.
//!
//! [`LineSource`] keeps the raw text plus an index of line-start byte
//! offsets. It is intended for huge files: only the requested line range is
//! copied out, and no per-line `String` allocations are made up front.

use std::borrow::Cow;
use std::ops::Range;

/// UTF-8 BOM (byte order mark) that may prefix a file.
const BOM: &str = "\u{feff}";
/// The same BOM as raw bytes (cheaper to strip before decoding).
const BOM_BYTES: &[u8] = b"\xEF\xBB\xBF";

/// Tab stop width used by the code viewer and Markdown code blocks.
pub const TAB_WIDTH: usize = 4;

/// Number of terminal cells occupied by `ch`: 0 (combining / zero-width),
/// 1 (ASCII, box drawing, block elements, geometric shapes, arrows, Latin
/// symbols such as `×`) or 2 (fullwidth / wide CJK).
///
/// This is the single source of truth for the cell grid shared by tab
/// expansion, glyph placement, wrapping, horizontal scroll width and
/// selection, so ambiguous-width box-drawing characters cannot drift away
/// from the ASCII columns next to them.
pub fn char_cell_width(ch: char) -> usize {
    if ch == '\t' {
        return TAB_WIDTH;
    }
    let code = ch as u32;
    // Zero-width: combining marks, variation selectors, format controls.
    if matches!(
        code,
        0x0000..=0x001F
            | 0x007F..=0x009F
            | 0x00AD
            | 0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
            | 0xE0100..=0xE01EF
    ) {
        return 0;
    }
    if code <= 0x7F {
        return 1;
    }
    // Ambiguous-width symbols that must stay on a single cell so figures and
    // diagrams line up with ASCII: box drawing, block elements, geometric
    // shapes (▶ ▼ …), arrows (→ …) and Latin-1 symbols (× …).
    if matches!(
        code,
        0x00A1..=0x00FF
            | 0x2190..=0x21FF
            | 0x2500..=0x257F
            | 0x2580..=0x259F
            | 0x25A0..=0x25FF
    ) {
        return 1;
    }
    // Fullwidth / wide (East Asian Wide & Fullwidth) ranges.
    let wide = matches!(
        code,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3100..=0x312F
            | 0x3130..=0x318F
            | 0x31A0..=0x31BF
            | 0x31F0..=0x31FF
            | 0x3200..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA000..=0xA4CF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1B000..=0x1B2FF
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    );
    if wide { 2 } else { 1 }
}

/// Expand tab characters to spaces using `tab_width`-column tab stops.
///
/// The common case (no tabs) borrows the input without allocating. Column
/// counting uses [`char_cell_width`] so the expanded text matches the code
/// viewer's cell grid (wide CJK counts as two cells; box drawing and other
/// ambiguous-width symbols count as one).
pub fn expand_tabs(text: &str, tab_width: usize) -> Cow<'_, str> {
    if !text.contains('\t') {
        return Cow::Borrowed(text);
    }
    let tab_width = tab_width.max(1);
    let mut out = String::with_capacity(text.len() + tab_width);
    let mut column = 0usize;
    for ch in text.chars() {
        if ch == '\t' {
            let spaces = tab_width - (column % tab_width);
            for _ in 0..spaces {
                out.push(' ');
            }
            column += spaces;
        } else {
            out.push(ch);
            column += char_cell_width(ch);
        }
    }
    Cow::Owned(out)
}

/// Decode an owned byte buffer as UTF-8 text, stripping a leading BOM.
///
/// Invalid sequences are replaced lossily. Unlike building a [`LineSource`]
/// just to call [`LineSource::into_text`], this does not index the lines, so a
/// caller that only needs the text never pays for a line index it discards.
pub fn decode_utf8(mut bytes: Vec<u8>) -> String {
    if bytes.starts_with(BOM_BYTES) {
        bytes.drain(..BOM_BYTES.len());
    }
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => String::from_utf8_lossy(&err.into_bytes()).into_owned(),
    }
}

/// A UTF-8 text blob with a precomputed line index.
///
/// Lines are split on `\n`. A trailing `\r` (from `\r\n` line endings) is
/// stripped when a line is returned. The empty trailing line after a final
/// newline is *not* represented as an extra line.
#[derive(Debug, Clone)]
pub struct LineSource {
    text: String,
    /// Byte offset of the start of every line (0-based, 0..len).
    line_starts: Vec<usize>,
}

impl Default for LineSource {
    fn default() -> Self {
        Self::from_string(String::new())
    }
}

impl LineSource {
    /// Build a [`LineSource`] from raw bytes, decoding as UTF-8 and stripping
    /// a leading BOM. Invalid UTF-8 sequences are replaced lossily.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        // Strip the BOM *before* decoding so no extra copy / `drain` is needed.
        let bytes = bytes.strip_prefix(BOM_BYTES).unwrap_or(bytes);
        match std::str::from_utf8(bytes) {
            Ok(text) => Self::from_string(text.to_owned()),
            Err(_) => Self::from_string(String::from_utf8_lossy(bytes).into_owned()),
        }
    }

    /// Build a [`LineSource`] from an owned byte vector without re-allocating
    /// valid UTF-8 input (the common `fs::read` → parse path).
    pub fn from_bytes_owned(mut bytes: Vec<u8>) -> Self {
        if bytes.starts_with(BOM_BYTES) {
            // `drain` on the leading 3 bytes is a memmove of the remainder; it
            // avoids a second full buffer allocation.
            bytes.drain(..BOM_BYTES.len());
        }
        match String::from_utf8(bytes) {
            Ok(text) => Self::from_string(text),
            Err(err) => {
                let bytes = err.into_bytes();
                Self::from_string(String::from_utf8_lossy(&bytes).into_owned())
            }
        }
    }

    /// Build a [`LineSource`] from an already-decoded string, stripping a
    /// leading BOM if present.
    pub fn from_text(text: &str) -> Self {
        let text = text.strip_prefix(BOM).unwrap_or(text);
        Self::from_string(text.to_owned())
    }

    /// Build a [`LineSource`] from an owned string without copying it.
    ///
    /// This is the no-copy path for `fs::read` → decode → code viewer.
    pub fn from_owned_string(mut text: String) -> Self {
        if text.starts_with(BOM) {
            text.drain(..BOM.len());
        }
        Self::from_string(text)
    }

    fn from_string(text: String) -> Self {
        let mut line_starts = Vec::with_capacity(text.len() / 40 + 1);
        line_starts.push(0);
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        // A trailing newline does not create an additional empty line.
        if text.ends_with('\n') {
            line_starts.pop();
        }
        Self { text, line_starts }
    }

    /// The full text (BOM already stripped).
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Consume the source and return the owned text (no copy).
    pub fn into_text(self) -> String {
        self.text
    }

    /// Number of lines. A trailing newline does not create an extra line.
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Return the 0-based line at `index` (without its line terminator), or
    /// `None` if out of range.
    pub fn line(&self, index: usize) -> Option<&str> {
        // `line_byte_range` already excludes the line terminator (and the
        // `\r` of a CRLF pair).
        self.line_byte_range(index).map(|range| &self.text[range])
    }

    /// Byte range (start, end) of the content of the 0-based line `index`,
    /// excluding the `\n` and a trailing `\r`.
    pub fn line_byte_range(&self, index: usize) -> Option<Range<usize>> {
        let start = *self.line_starts.get(index)?;
        let end = if index + 1 < self.line_starts.len() {
            self.line_starts[index + 1] - 1 // exclude '\n'
        } else {
            self.text.len() - usize::from(self.text.ends_with('\n'))
        };
        // Explicit bounds check (instead of `wrapping_sub`) so an empty line at
        // offset 0 cannot underflow.
        let end = if end > start && self.text.as_bytes().get(end - 1) == Some(&b'\r') {
            end - 1
        } else {
            end
        };
        Some(start..end)
    }

    /// Return the raw byte span covering lines `[start, end)`, including the
    /// internal `\n` line separators (but excluding the trailing terminator of
    /// the last line). Useful for handing a contiguous region to downstream
    /// parsers.
    pub fn lines(&self, start: usize, end: usize) -> Option<&str> {
        if start >= end || end > self.line_count() {
            return None;
        }
        let first = self.line_byte_range(start)?.start;
        let last = self.line_byte_range(end - 1)?.end;
        Some(&self.text[first..last])
    }

    /// 1-based line number of the byte `offset`. Returns 1 when `offset` is
    /// before the first line.
    pub fn line_of_offset(&self, offset: usize) -> usize {
        let offset = offset.min(self.text.len());
        self.line_starts.partition_point(|&s| s <= offset)
    }

    /// The 0-based line `index` with tabs expanded at `tab_width` columns.
    ///
    /// Code layout and syntax highlighting both work on this display form so
    /// byte offsets stay consistent between shaped glyphs and token spans.
    pub fn display_line(&self, index: usize, tab_width: usize) -> Option<Cow<'_, str>> {
        self.line(index).map(|line| expand_tabs(line, tab_width))
    }
}

#[cfg(test)]
mod tests {
    use super::LineSource;

    #[test]
    fn splits_lines_and_strips_crlf() {
        let ls = LineSource::from_text("hello\r\nworld\n第三行");
        assert_eq!(ls.line_count(), 3);
        assert_eq!(ls.line(0), Some("hello"));
        assert_eq!(ls.line(1), Some("world"));
        assert_eq!(ls.line(2), Some("第三行"));
    }

    #[test]
    fn trailing_newline_does_not_add_line() {
        let ls = LineSource::from_text("a\nb\n");
        assert_eq!(ls.line_count(), 2);
        assert_eq!(ls.line(0), Some("a"));
        assert_eq!(ls.line(1), Some("b"));
    }

    #[test]
    fn empty_and_single_line() {
        let ls = LineSource::from_text("");
        assert_eq!(ls.line_count(), 1);
        assert_eq!(ls.line(0), Some(""));

        let ls = LineSource::from_text("only");
        assert_eq!(ls.line_count(), 1);
        assert_eq!(ls.line(0), Some("only"));
    }

    #[test]
    fn default_matches_empty_string() {
        let empty = LineSource::default();
        assert_eq!(empty.line_count(), 1);
        assert_eq!(empty.text(), "");
        assert_eq!(empty.line(0), Some(""));
        assert_eq!(empty.line(1), None);
        assert_eq!(empty.lines(0, 1), Some(""));
    }

    #[test]
    fn strips_bom() {
        let ls = LineSource::from_bytes("\u{feff}# title\nbody".as_bytes());
        assert_eq!(ls.line(0), Some("# title"));
        assert!(!ls.text().starts_with('\u{feff}'));
    }

    #[test]
    fn strips_bom_from_owned_bytes() {
        let ls = LineSource::from_bytes_owned("\u{feff}a\nb".as_bytes().to_vec());
        assert_eq!(ls.line_count(), 2);
        assert_eq!(ls.line(0), Some("a"));
        assert_eq!(ls.into_text(), "a\nb");
    }

    #[test]
    fn invalid_utf8_is_replaced() {
        let ls = LineSource::from_bytes(b"ok\n\xff\xfe\nend");
        assert_eq!(ls.line_count(), 3);
        assert_eq!(ls.line(0), Some("ok"));
        assert_eq!(ls.line(1), Some("\u{fffd}\u{fffd}"));
        assert_eq!(ls.line(2), Some("end"));
        assert!(std::str::from_utf8(ls.text().as_bytes()).is_ok());

        let ls = LineSource::from_bytes_owned(b"bad \xff".to_vec());
        assert!(ls.line(0).unwrap().starts_with("bad "));
    }

    #[test]
    fn empty_crlf_lines() {
        let ls = LineSource::from_text("\r\n\r\nx\r\n");
        assert_eq!(ls.line_count(), 3);
        assert_eq!(ls.line(0), Some(""));
        assert_eq!(ls.line(1), Some(""));
        assert_eq!(ls.line(2), Some("x"));
    }

    #[test]
    fn double_cr_before_lf_strips_one() {
        // `\r\r\n` normalizes to one trailing `\r` of content (documented).
        let ls = LineSource::from_text("a\r\r\nb");
        assert_eq!(ls.line(0), Some("a\r"));
        assert_eq!(ls.line(1), Some("b"));
    }

    #[test]
    fn line_range_slices() {
        let ls = LineSource::from_text("aa\nbb\ncc");
        assert_eq!(ls.lines(0, 2), Some("aa\nbb"));
        assert_eq!(ls.lines(1, 3), Some("bb\ncc"));
        assert_eq!(ls.lines(0, 3), Some("aa\nbb\ncc"));
        assert_eq!(ls.lines(0, 0), None);
        assert_eq!(ls.lines(2, 4), None);
    }

    #[test]
    fn expand_tabs_uses_four_column_stops() {
        use super::expand_tabs;
        assert_eq!(expand_tabs("no tabs", 4), "no tabs");
        assert_eq!(expand_tabs("\tx", 4), "    x");
        assert_eq!(expand_tabs("a\tb", 4), "a   b");
        assert_eq!(expand_tabs("ab\tc", 4), "ab  c");
        assert_eq!(expand_tabs("abcd\te", 4), "abcd    e");
        assert_eq!(expand_tabs("\t\t", 4), "        ");
        assert_eq!(expand_tabs("日本\tx", 4), "日本    x");
        // Box drawing is one cell wide (East Asian ambiguous), not two: the
        // tab after "──" advances from column 2 to the next 4-column stop.
        assert_eq!(expand_tabs("──\tX", 4), "──  X");
        let ls = LineSource::from_text("a\tb\nc");
        assert_eq!(ls.display_line(0, 4).as_deref(), Some("a   b"));
        assert_eq!(ls.display_line(1, 4).as_deref(), Some("c"));
    }

    #[test]
    fn expand_tabs_supports_custom_presets() {
        use super::expand_tabs;
        assert_eq!(expand_tabs("\tx", 2), "  x");
        assert_eq!(expand_tabs("a\tb", 2), "a b");
        assert_eq!(expand_tabs("\tx", 8), "        x");
        assert_eq!(expand_tabs("ab\tc", 8), "ab      c");
        assert_eq!(expand_tabs("a\tb", 0), "a b");
        let ls = LineSource::from_text("\tindent");
        assert_eq!(ls.display_line(0, 2).as_deref(), Some("  indent"));
        assert_eq!(ls.display_line(0, 8).as_deref(), Some("        indent"));
    }

    #[test]
    fn char_cell_width_is_shared_with_tab_expansion() {
        use super::{char_cell_width, expand_tabs};
        assert_eq!(char_cell_width('─'), 1);
        assert_eq!(char_cell_width('日'), 2);
        assert_eq!(char_cell_width('\u{0301}'), 0);
        assert_eq!(char_cell_width('\t'), 4);
        let expanded = expand_tabs("──\tX", 4);
        let width: usize = expanded.chars().map(char_cell_width).sum();
        assert_eq!(width, 5, "expanded row {expanded:?} must be 5 cells");
    }

    #[test]
    fn decode_utf8_strips_bom_and_replaces_invalid_sequences() {
        use super::decode_utf8;
        assert_eq!(decode_utf8("\u{feff}a\nb".as_bytes().to_vec()), "a\nb");
        assert_eq!(decode_utf8(b"ok\xff".to_vec()), "ok\u{fffd}");
        assert_eq!(decode_utf8(Vec::new()), "");
    }

    #[test]
    fn line_of_offset() {
        let ls = LineSource::from_text("aa\nbbb\ncc");
        assert_eq!(ls.line_of_offset(0), 1);
        assert_eq!(ls.line_of_offset(2), 1);
        assert_eq!(ls.line_of_offset(3), 2);
        assert_eq!(ls.line_of_offset(6), 2);
        assert_eq!(ls.line_of_offset(7), 3);
    }
}
