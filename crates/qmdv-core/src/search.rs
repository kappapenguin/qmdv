//! Window-independent document search.
//!
//! Search operates on a plain-text projection of a [`Document`] so that the
//! same offsets can later be mapped to laid-out fragments for highlighting.
//! All functions here are pure and headlessly testable.

use std::ops::Range;

use crate::doc::{Block, BlockKind, Document, Inline};

/// A searchable plain-text projection of a document plus the byte spans of
/// each top-level block (parallel to `Document::blocks`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextIndex {
    pub text: String,
    /// Byte span of every top-level block inside [`TextIndex::text`].
    pub block_spans: Vec<Range<usize>>,
}

impl TextIndex {
    /// Index of the top-level block containing `offset`, if any.
    pub fn block_at(&self, offset: usize) -> Option<usize> {
        self.block_spans
            .iter()
            .position(|span| span.start <= offset && offset < span.end)
            .or_else(|| {
                // Matches at the very end of the text (e.g. the final newline)
                // still belong to the last block.
                self.block_spans
                    .iter()
                    .rposition(|span| span.start <= offset && offset <= span.end)
            })
    }
}

/// Build the plain-text projection of `doc`.
///
/// The projection mirrors the visible text of the renderer: headings and
/// paragraphs contribute their inline text, code blocks their raw text,
/// lists and quotes recurse into their children and tables use
/// `cell | cell` rows. A trailing newline separates top-level blocks.
pub fn text_index(doc: &Document) -> TextIndex {
    let mut index = TextIndex::default();
    for block in &doc.blocks {
        let start = index.text.len();
        append_block_text(block, &mut index.text);
        if !index.text.ends_with('\n') {
            index.text.push('\n');
        }
        index.block_spans.push(start..index.text.len());
    }
    index
}

fn append_block_text(block: &Block, out: &mut String) {
    match &block.kind {
        BlockKind::Heading { inlines, .. } | BlockKind::Paragraph { inlines } => {
            append_inline_text(inlines, out);
            out.push('\n');
        }
        BlockKind::List { items, .. } => {
            for item in items {
                for child in &item.blocks {
                    append_block_text(child, out);
                }
            }
        }
        BlockKind::Quote { blocks, .. } => {
            for child in blocks {
                append_block_text(child, out);
            }
        }
        BlockKind::CodeBlock { text, .. } => {
            out.push_str(text);
            if !text.is_empty() && !text.ends_with('\n') {
                out.push('\n');
            }
        }
        BlockKind::Rule => out.push('\n'),
        BlockKind::RawHtml { text } => {
            out.push_str(text);
            out.push('\n');
        }
        BlockKind::Table { header, rows, .. } => {
            for row in header.iter().chain(rows.iter()) {
                for (i, cell) in row.iter().enumerate() {
                    if i > 0 {
                        out.push_str(" | ");
                    }
                    append_inline_text(cell, out);
                }
                out.push('\n');
            }
        }
    }
}

fn append_inline_text(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text(text) | Inline::Code(text) | Inline::RawHtml(text) => out.push_str(text),
            Inline::Strong(children)
            | Inline::Emphasis(children)
            | Inline::Strikethrough(children) => append_inline_text(children, out),
            Inline::Link { children, .. } => append_inline_text(children, out),
            Inline::Image { alt, .. } => out.push_str(alt),
            Inline::SoftBreak | Inline::HardBreak => out.push(' '),
        }
    }
}

/// Find all case-insensitive (Unicode lowercase) occurrences of `needle` in
/// `haystack`, returning byte ranges into the original text.
///
/// Empty needles never match. Matches do not overlap.
pub fn find_matches(haystack: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() || haystack.is_empty() {
        return Vec::new();
    }
    let needle_lower = needle.to_lowercase();
    if needle_lower.is_empty() {
        return Vec::new();
    }

    // Lowercase the haystack while remembering which original byte each
    // lowercase byte came from. This keeps offsets correct for characters
    // whose lowercase form has a different byte length.
    let mut lower = String::with_capacity(haystack.len());
    let mut origin = Vec::with_capacity(haystack.len() + 1);
    for (offset, ch) in haystack.char_indices() {
        let mapped: String = ch.to_lowercase().collect();
        for _ in 0..mapped.len() {
            origin.push(offset);
        }
        lower.push_str(&mapped);
    }
    origin.push(haystack.len());

    let mut matches = Vec::new();
    for (start, _) in lower.match_indices(&needle_lower) {
        let end = start + needle_lower.len();
        let start_orig = origin[start];
        let end_orig = origin.get(end).copied().unwrap_or(haystack.len());
        if end_orig > start_orig {
            matches.push(start_orig..end_orig);
        }
    }
    matches
}

/// Incremental search state: query, matches and the current match cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchState {
    query: String,
    matches: Vec<Range<usize>>,
    current: Option<usize>,
}

impl SearchState {
    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn matches(&self) -> &[Range<usize>] {
        &self.matches
    }

    pub fn current_index(&self) -> Option<usize> {
        self.current
    }

    pub fn current_range(&self) -> Option<Range<usize>> {
        self.current.and_then(|i| self.matches.get(i).cloned())
    }

    /// Replace the query and recompute matches against `text`.
    pub fn set_query(&mut self, query: impl Into<String>, text: &str) {
        self.query = query.into();
        self.refresh(text);
    }

    /// Append one typed character.
    pub fn push_char(&mut self, ch: char, text: &str) {
        self.query.push(ch);
        self.refresh(text);
    }

    /// Remove the last character (Unicode aware).
    pub fn backspace(&mut self, text: &str) {
        self.query.pop();
        self.refresh(text);
    }

    /// Clear the query and all matches.
    pub fn clear(&mut self) {
        self.query.clear();
        self.matches.clear();
        self.current = None;
    }

    fn refresh(&mut self, text: &str) {
        self.matches = find_matches(text, &self.query);
        self.current = (!self.matches.is_empty()).then_some(0);
    }

    /// Advance to the next match, wrapping around. Returns its byte range.
    pub fn next_match(&mut self) -> Option<Range<usize>> {
        let len = self.matches.len();
        if len == 0 {
            return None;
        }
        let index = match self.current {
            Some(current) => (current + 1) % len,
            None => 0,
        };
        self.current = Some(index);
        self.matches.get(index).cloned()
    }

    /// Move to the previous match, wrapping around. Returns its byte range.
    pub fn prev_match(&mut self) -> Option<Range<usize>> {
        let len = self.matches.len();
        if len == 0 {
            return None;
        }
        let index = match self.current {
            Some(current) => (current + len - 1) % len,
            None => len - 1,
        };
        self.current = Some(index);
        self.matches.get(index).cloned()
    }

    /// Human-readable match counter (`3 / 27`, `見つかりません`, or empty).
    pub fn status(&self) -> String {
        if self.query.is_empty() {
            String::new()
        } else if self.matches.is_empty() {
            "見つかりません".to_owned()
        } else {
            let current = self.current.map(|i| i + 1).unwrap_or(0);
            format!("{current} / {}", self.matches.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_matches_is_case_insensitive_and_ordered() {
        let matches = find_matches("Hello hello HELLO", "hello");
        assert_eq!(matches.len(), 3);
        assert_eq!(&"Hello hello HELLO"[matches[0].clone()], "Hello");
        assert!(matches.windows(2).all(|w| w[0].start < w[1].start));
    }

    #[test]
    fn find_matches_handles_multibyte_text() {
        let text = "日本語のテキスト。日本語";
        let matches = find_matches(text, "日本語");
        assert_eq!(matches.len(), 2);
        assert_eq!(&text[matches[1].clone()], "日本語");
    }

    #[test]
    fn empty_query_and_needle_do_not_match() {
        assert!(find_matches("abc", "").is_empty());
        assert!(find_matches("", "a").is_empty());
        assert!(find_matches("", "").is_empty());
    }

    #[test]
    fn search_state_cycles_through_matches() {
        let text = "a b a b a";
        let mut state = SearchState::default();
        state.set_query("a", text);
        assert_eq!(state.matches().len(), 3);
        assert_eq!(state.current_index(), Some(0));
        assert_eq!(state.status(), "1 / 3");
        assert_eq!(state.next_match().map(|r| r.start), Some(4));
        assert_eq!(state.status(), "2 / 3");
        assert_eq!(state.next_match().map(|r| r.start), Some(8));
        assert_eq!(state.next_match().map(|r| r.start), Some(0));
        assert_eq!(state.prev_match().map(|r| r.start), Some(8));
    }

    #[test]
    fn search_state_reports_no_match() {
        let mut state = SearchState::default();
        state.set_query("zzz", "abc abc");
        assert!(state.matches().is_empty());
        assert_eq!(state.status(), "見つかりません");
        assert!(state.next_match().is_none());
        state.backspace("abc abc");
        assert_eq!(state.query(), "zz");
        assert_eq!(state.status(), "見つかりません");
    }

    #[test]
    fn text_index_records_top_level_block_spans() {
        let doc = Document::parse("# Title\n\nbody **bold**\n\n- one\n- two\n");
        let index = text_index(&doc);
        assert_eq!(index.block_spans.len(), doc.blocks.len());
        assert!(index.text.contains("Title"));
        assert!(index.text.contains("body bold"));
        assert!(index.text.contains("one"));
        assert!(index.text.contains("two"));
        for (i, span) in index.block_spans.iter().enumerate() {
            assert!(span.start <= span.end);
            assert!(span.end <= index.text.len());
            assert!(index.block_at(span.start).is_some());
            assert_eq!(index.block_at(span.start), Some(i));
        }
    }

    #[test]
    fn text_index_maps_offsets_inside_nested_blocks() {
        let doc = Document::parse("> quoted text\n\n| a | b |\n| - | - |\n| 1 | 2 |\n");
        let index = text_index(&doc);
        let quote = index.text.find("quoted").expect("quote text");
        assert_eq!(index.block_at(quote), Some(0));
        let cell = index.text.find("1 | 2").expect("table row");
        assert_eq!(index.block_at(cell), Some(1));
    }

    #[test]
    fn plain_text_includes_code_and_alts() {
        let doc = Document::parse("```\nlet x = 1;\n```\n\n![alt text](x.png)\n");
        let index = text_index(&doc);
        assert!(index.text.contains("let x = 1;"));
        assert!(index.text.contains("alt text"));
    }
}
