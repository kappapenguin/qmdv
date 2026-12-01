//! Line-based access to UTF-8 text.
//!
//! [`LineSource`] keeps the raw text plus an index of line-start byte
//! offsets. It is intended for huge files: only the requested line range is
//! copied out, and no per-line `String` allocations are made up front.

use std::ops::Range;

/// UTF-8 BOM (byte order mark) that may prefix a file.
const BOM: &str = "\u{feff}";

/// A UTF-8 text blob with a precomputed line index.
///
/// Lines are split on `\n`. A trailing `\r` (from `\r\n` line endings) is
/// stripped when a line is returned. The empty trailing line after a final
/// newline is *not* represented as an extra line.
#[derive(Debug, Clone, Default)]
pub struct LineSource {
    text: String,
    /// Byte offset of the start of every line (0-based, 0..len).
    line_starts: Vec<usize>,
}

impl LineSource {
    /// Build a [`LineSource`] from raw bytes, decoding as UTF-8 and stripping
    /// a leading BOM. Invalid UTF-8 sequences are replaced lossily.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut text = String::from_utf8_lossy(bytes).into_owned();
        if text.starts_with(BOM) {
            text.drain(..BOM.len());
        }
        Self::from_string(text)
    }

    /// Build a [`LineSource`] from an already-decoded string, stripping a
    /// leading BOM if present.
    pub fn from_text(text: &str) -> Self {
        let text = text.strip_prefix(BOM).unwrap_or(text).to_owned();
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

    /// Number of lines. A trailing newline does not create an extra line.
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Return the 0-based line at `index` (without its line terminator), or
    /// `None` if out of range.
    pub fn line(&self, index: usize) -> Option<&str> {
        self.line_byte_range(index)
            .map(|range| strip_cr(&self.text[range]))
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
        let end = if self.text.as_bytes().get(end.wrapping_sub(1)) == Some(&b'\r') {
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
}

fn strip_cr(s: &str) -> &str {
    s.strip_suffix('\r').unwrap_or(s)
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
    fn strips_bom() {
        let ls = LineSource::from_bytes("\u{feff}# title\nbody".as_bytes());
        assert_eq!(ls.line(0), Some("# title"));
        assert!(!ls.text().starts_with('\u{feff}'));
    }

    #[test]
    fn line_range_slices() {
        let ls = LineSource::from_text("aa\nbb\ncc");
        assert_eq!(ls.lines(0, 2), Some("aa\nbb"));
        assert_eq!(ls.lines(1, 3), Some("bb\ncc"));
        assert_eq!(ls.lines(0, 3), Some("aa\nbb\ncc"));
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
