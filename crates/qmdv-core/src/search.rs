//! Window-independent document search.
//!
//! Search operates on a plain-text projection of a [`Document`] so that the
//! same offsets can later be mapped to laid-out fragments for highlighting.
//! All functions here are pure and headlessly testable.
//!
//! The case-folded (Unicode lowercase) copy of a document is computed once,
//! when the [`TextIndex`] is built, and reused for every query. ASCII text
//! never stores a folded copy or a byte mapping: it is matched in place. Text
//! whose lowercase form changes byte lengths (e.g. `İ` -> `i` + combining dot)
//! keeps a compact `u32` source-offset table; everything else uses an identity
//! mapping. Per-fragment highlighting therefore never folds a whole document.

use std::ops::Range;
use std::sync::Arc;

use crate::doc::{Block, BlockKind, Document, Inline};

/// Compiled regex size budget (2 MiB) to keep memory bounded on hostile patterns.
const MAX_REGEX_SIZE_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound on regex matches returned for a single query.
pub const MAX_REGEX_MATCHES: usize = 100_000;

/// Options controlling how [`TextIndex::search_with_options`] and
/// [`find_matches_with_options`] match a query.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchOptions {
    /// When `true`, match character case exactly. When `false` (default),
    /// matching is Unicode case-insensitive.
    pub case_sensitive: bool,
    /// When `true`, accept a match only when the characters immediately before
    /// and after it are not word characters (`ch.is_alphanumeric() || ch == '_'`).
    /// Text start and end count as boundaries.
    pub whole_word: bool,
    /// When `true`, compile the query as a regular expression using the
    /// linear-time `regex` crate.
    pub regex: bool,
}

/// A search query together with its pre-folded (Unicode lowercase) form.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    raw: String,
    folded: String,
}

impl SearchQuery {
    pub fn new(raw: impl Into<String>) -> Self {
        let raw = raw.into();
        let folded = raw.to_lowercase();
        Self { raw, folded }
    }

    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Lowercase form used for matching. Computed once when the query changes.
    pub fn folded(&self) -> &str {
        &self.folded
    }

    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    /// Append one typed character, extending the folded form without a
    /// per-character heap allocation.
    pub fn push(&mut self, ch: char) {
        self.raw.push(ch);
        for lower in ch.to_lowercase() {
            self.folded.push(lower);
        }
    }

    /// Remove the last character (Unicode aware).
    pub fn pop(&mut self) {
        if self.raw.pop().is_some() {
            // Queries are tiny; recomputing keeps expansions such as `İ`
            // correct without tracking per-character fold boundaries.
            self.folded = self.raw.to_lowercase();
        }
    }
}

/// A searchable plain-text projection of a document plus the byte spans of
/// each top-level block (parallel to `Document::blocks`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextIndex {
    /// Searchable text. Shared with the tab's source for chunked Markdown so
    /// opening search never copies an 8 MiB document.
    pub text: Arc<str>,
    /// Byte span of every top-level block inside [`TextIndex::text`].
    pub block_spans: Vec<Range<usize>>,
    /// True when [`TextIndex::text`] is pure ASCII (case-insensitive matching
    /// happens in place, with no folded copy or offset table).
    ascii: bool,
    /// Match byte-for-byte without a folded copy (very large shared sources).
    plain: bool,
    /// Folded copy, present only when it differs from [`TextIndex::text`].
    folded: Option<String>,
    /// Source byte offset for every byte of the folded text. Present only when
    /// folding changes byte lengths (so an identity mapping would be wrong).
    origin: Option<Vec<u32>>,
}

impl TextIndex {
    /// Build an index from plain text (no block spans). Useful for tests and
    /// for callers that only need search over a string.
    pub fn from_text(text: &str) -> Self {
        Self::from_shared(Arc::from(text))
    }

    /// Build an index that reuses an existing shared source string.
    ///
    /// Chunked Markdown passes its `Arc<str>` here, so the search index holds
    /// the same allocation instead of duplicating a multi-megabyte document.
    pub fn from_shared(text: Arc<str>) -> Self {
        let mut index = TextIndex {
            text,
            ..TextIndex::default()
        };
        if !index.text.is_empty() {
            index.block_spans.push(0..index.text.len());
        }
        index.rebuild_fold();
        index
    }

    /// Like [`TextIndex::from_shared`], but never allocates a folded copy or
    /// offset table.
    ///
    /// Used for multi-megabyte chunked sources: the folded copy can cost more
    /// than the source itself for CJK text. Matching is case-sensitive then
    /// (ASCII sources keep the usual case-insensitive path).
    pub fn from_shared_plain(text: Arc<str>) -> Self {
        let mut index = TextIndex {
            text,
            plain: true,
            ..TextIndex::default()
        };
        index.ascii = index.text.is_ascii();
        // ASCII text already matches in place (case-insensitively); `plain` is
        // only the low-memory fallback for non-ASCII sources.
        index.plain = !index.ascii;
        if !index.text.is_empty() {
            index.block_spans.push(0..index.text.len());
        }
        index
    }

    /// Index of the top-level block containing `offset`, if any.
    pub fn block_at(&self, offset: usize) -> Option<usize> {
        // `block_spans` is sorted by start offset and non-overlapping, so the
        // candidate is the last span that starts at or before `offset`.
        let index = self
            .block_spans
            .partition_point(|span| span.start <= offset)
            .checked_sub(1)?;
        let span = self.block_spans.get(index)?;
        // The last block also owns the final offset (e.g. the trailing
        // newline), while a gap between blocks has no owner.
        if offset <= span.end {
            Some(index)
        } else {
            None
        }
    }

    /// All occurrences of `query` in the original text, non-overlapping.
    ///
    /// Uses the precomputed folded copy and never allocates a full-document
    /// lowercase string or offset table per call. Delegates to
    /// [`TextIndex::search_with_options`] with [`SearchOptions::default`].
    pub fn find_matches(&self, query: &SearchQuery) -> Vec<Range<usize>> {
        self.search_with_options(query, SearchOptions::default())
            .unwrap_or_default()
    }

    /// All non-overlapping occurrences of `query` matching `options`.
    ///
    /// Returns `Err(String)` when `options.regex` is `true` and the query is
    /// not a valid regular expression (or exceeds the compiled size limit).
    /// Zero-length regex matches are skipped without looping.
    pub fn search_with_options(
        &self,
        query: &SearchQuery,
        options: SearchOptions,
    ) -> Result<Vec<Range<usize>>, String> {
        if query.is_empty() || self.text.is_empty() {
            return Ok(Vec::new());
        }
        if options.regex {
            return find_regex_matches(&self.text, query.as_str(), options);
        }
        let mut matches = if options.case_sensitive {
            let raw = query.as_str();
            if raw.is_empty() {
                return Ok(Vec::new());
            }
            self.text
                .match_indices(raw)
                .map(|(start, found)| start..start + found.len())
                .collect()
        } else {
            let needle = query.folded();
            if needle.is_empty() {
                return Ok(Vec::new());
            }
            if self.plain {
                let raw = query.as_str();
                if raw.is_empty() {
                    return Ok(Vec::new());
                }
                // ASCII needles can be scanned case-insensitively in place without
                // folding the whole (non-ASCII) source. This keeps the results in
                // sync with the renderer, which always highlights ignoring case.
                if raw.is_ascii() {
                    find_ascii_ci(&self.text, raw)
                } else {
                    self.text
                        .match_indices(raw)
                        .map(|(start, found)| start..start + found.len())
                        .collect()
                }
            } else if self.ascii {
                if !needle.is_ascii() {
                    return Ok(Vec::new());
                }
                find_ascii_ci(&self.text, needle)
            } else {
                let haystack = self.folded.as_deref().unwrap_or(&self.text);
                match_folded(self.text.len(), haystack, self.origin.as_deref(), needle)
            }
        };
        if options.whole_word {
            matches.retain(|range| is_word_boundary_match(&self.text, range.start, range.end));
        }
        Ok(matches)
    }

    /// Bytes retained for the precomputed fold (0 for ASCII text).
    pub fn retained_fold_bytes(&self) -> usize {
        self.folded.as_ref().map_or(0, String::len)
            + self
                .origin
                .as_ref()
                .map_or(0, |origin| origin.len() * std::mem::size_of::<u32>())
    }

    fn rebuild_fold(&mut self) {
        self.ascii = self.text.is_ascii();
        self.folded = None;
        self.origin = None;
        if self.ascii || self.text.is_empty() {
            return;
        }
        let (folded, origin) = fold_owned(&self.text);
        self.folded = folded;
        self.origin = origin;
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
    let mut text = String::new();
    for block in &doc.blocks {
        let start = text.len();
        append_block_text(block, &mut text);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        index.block_spans.push(start..text.len());
    }
    index.text = Arc::from(text);
    index.rebuild_fold();
    index
}

fn append_block_text(block: &Block, out: &mut String) {
    match &block.kind {
        BlockKind::Heading { inlines, .. } | BlockKind::Paragraph { inlines, .. } => {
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
        BlockKind::MathBlock { tex } => {
            out.push_str(tex);
            out.push('\n');
        }
        BlockKind::Mermaid { source } => {
            out.push_str(source);
            out.push('\n');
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
        BlockKind::Details {
            summary, blocks, ..
        } => {
            append_inline_text(summary, out);
            out.push('\n');
            for child in blocks {
                append_block_text(child, out);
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
            | Inline::Strikethrough(children)
            | Inline::Kbd(children)
            | Inline::Superscript(children)
            | Inline::Subscript(children) => append_inline_text(children, out),
            Inline::Link(link) => append_inline_text(&link.children, out),
            Inline::Image(image) => out.push_str(&image.alt),
            Inline::Math(math) => out.push_str(&math.tex),
            Inline::FootnoteReference(reference) => {
                out.push_str(&reference.number.to_string());
            }
            Inline::SoftBreak | Inline::HardBreak => out.push(' '),
        }
    }
}

/// Find all case-insensitive (Unicode lowercase) occurrences of `needle` in
/// `haystack`, returning byte ranges into the original text.
///
/// Empty needles never match. Matches do not overlap. This is a convenience
/// wrapper around [`find_matches_in`]; per-frame highlighting should reuse a
/// [`SearchQuery`] and call [`find_matches_in`] instead.
pub fn find_matches(haystack: &str, needle: &str) -> Vec<Range<usize>> {
    let query = SearchQuery::new(needle);
    find_matches_in(haystack, &query)
}

/// Like [`find_matches`], but with an already folded query.
///
/// Intended for per-fragment highlighting: the query is folded once per input
/// event, and only the (small) visible fragment text is folded here.
pub fn find_matches_in(haystack: &str, query: &SearchQuery) -> Vec<Range<usize>> {
    find_matches_with_options(haystack, query, SearchOptions::default()).unwrap_or_default()
}

/// Like [`find_matches_in`], applying [`SearchOptions`].
pub fn find_matches_with_options(
    haystack: &str,
    query: &SearchQuery,
    options: SearchOptions,
) -> Result<Vec<Range<usize>>, String> {
    if query.is_empty() || haystack.is_empty() {
        return Ok(Vec::new());
    }
    if options.regex {
        return find_regex_matches(haystack, query.as_str(), options);
    }
    let mut matches = if options.case_sensitive {
        let raw = query.as_str();
        if raw.is_empty() {
            return Ok(Vec::new());
        }
        haystack
            .match_indices(raw)
            .map(|(start, found)| start..start + found.len())
            .collect()
    } else {
        let needle = query.folded();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        if haystack.is_ascii() {
            if !needle.is_ascii() {
                return Ok(Vec::new());
            }
            find_ascii_ci(haystack, needle)
        } else {
            let (folded, origin) = fold_owned(haystack);
            let folded = folded.as_deref().unwrap_or(haystack);
            match_folded(haystack.len(), folded, origin.as_deref(), needle)
        }
    };
    if options.whole_word {
        matches.retain(|range| is_word_boundary_match(haystack, range.start, range.end));
    }
    Ok(matches)
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn is_word_boundary_match(text: &str, start: usize, end: usize) -> bool {
    let before_ok = text
        .get(..start)
        .and_then(|prefix| prefix.chars().next_back())
        .is_none_or(|ch| !is_word_char(ch));
    let after_ok = text
        .get(end..)
        .and_then(|suffix| suffix.chars().next())
        .is_none_or(|ch| !is_word_char(ch));
    before_ok && after_ok
}

fn find_regex_matches(
    text: &str,
    pattern: &str,
    options: SearchOptions,
) -> Result<Vec<Range<usize>>, String> {
    let re = regex::RegexBuilder::new(pattern)
        .case_insensitive(!options.case_sensitive)
        .size_limit(MAX_REGEX_SIZE_BYTES)
        .build()
        .map_err(|err| err.to_string())?;
    let mut matches = Vec::new();
    let mut cursor = 0usize;
    while cursor <= text.len() {
        let Some(found) = re.find_at(text, cursor) else {
            break;
        };
        if found.end() == found.start() {
            if found.end() >= text.len() {
                break;
            }
            let step = text[found.end()..].chars().next().map_or(1, char::len_utf8);
            cursor = found.end() + step;
            continue;
        }
        if !options.whole_word || is_word_boundary_match(text, found.start(), found.end()) {
            matches.push(found.start()..found.end());
            if matches.len() >= MAX_REGEX_MATCHES {
                break;
            }
        }
        cursor = found.end();
    }
    Ok(matches)
}

/// ASCII-only case-insensitive search over bytes without allocating.
///
/// `needle` must be ASCII. `haystack` may be any UTF-8 string: an ASCII byte
/// never occurs inside a multi-byte sequence, so byte matches always fall on
/// character boundaries.
fn find_ascii_ci(haystack: &str, needle: &str) -> Vec<Range<usize>> {
    debug_assert!(needle.is_ascii());
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() || needle.len() > haystack.len() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    let mut start = 0;
    while start + needle.len() <= haystack.len() {
        let candidate = &haystack[start..start + needle.len()];
        if candidate.eq_ignore_ascii_case(needle) {
            matches.push(start..start + needle.len());
            start += needle.len();
        } else {
            start += 1;
        }
    }
    matches
}

/// Fold `text` into lowercase, returning the folded copy (only when it differs
/// from `text`) and the source-offset table (only when byte lengths change).
fn fold_owned(text: &str) -> (Option<String>, Option<Vec<u32>>) {
    let mut folded = String::with_capacity(text.len());
    let mut buffer = [0u8; 4];
    for ch in text.chars() {
        for lower in ch.to_lowercase() {
            folded.push_str(lower.encode_utf8(&mut buffer));
        }
    }
    if folded == text {
        return (None, None);
    }
    if folded.len() == text.len() {
        // Every source character keeps its byte width, so folded byte `i`
        // still maps to source byte `i`.
        return (Some(folded), None);
    }
    let mut origin = Vec::with_capacity(folded.len() + 1);
    for (offset, ch) in text.char_indices() {
        let mut width = 0usize;
        for lower in ch.to_lowercase() {
            width += lower.len_utf8();
        }
        origin.extend(std::iter::repeat_n(offset as u32, width));
    }
    origin.push(text.len() as u32);
    (Some(folded), Some(origin))
}

/// Match an already-folded `haystack` and map hits back to original offsets.
fn match_folded(
    text_len: usize,
    haystack: &str,
    origin: Option<&[u32]>,
    needle: &str,
) -> Vec<Range<usize>> {
    let mut matches = Vec::new();
    for (start, _) in haystack.match_indices(needle) {
        let end = start + needle.len();
        let (start_orig, end_orig) = match origin {
            None => (start, end),
            Some(origin) => {
                let start_orig = origin.get(start).copied().unwrap_or(text_len as u32) as usize;
                let end_orig = origin.get(end).copied().unwrap_or(text_len as u32) as usize;
                (start_orig, end_orig)
            }
        };
        if end_orig > start_orig {
            matches.push(start_orig..end_orig);
        }
    }
    matches
}

/// Incremental search state: query, matches and the current match cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchState {
    query: SearchQuery,
    matches: Vec<Range<usize>>,
    current: Option<usize>,
}

impl SearchState {
    pub fn query(&self) -> &str {
        self.query.as_str()
    }

    /// Folded query, reusable by the renderer for per-fragment highlights.
    pub fn query_ref(&self) -> &SearchQuery {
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

    /// Replace the query and recompute matches against `index`.
    pub fn set_query(&mut self, query: impl Into<String>, index: &TextIndex) {
        self.query = SearchQuery::new(query);
        self.refresh(index);
    }

    /// Append one typed character.
    pub fn push_char(&mut self, ch: char, index: &TextIndex) {
        self.query.push(ch);
        self.refresh(index);
    }

    /// Remove the last character (Unicode aware).
    pub fn backspace(&mut self, index: &TextIndex) {
        self.query.pop();
        self.refresh(index);
    }

    /// Clear the query and all matches.
    pub fn clear(&mut self) {
        self.query = SearchQuery::default();
        self.matches.clear();
        self.current = None;
    }

    /// Recompute matches for the current query after the document changed.
    /// The folded document text itself lives in the (rebuilt) `index`.
    pub fn reindex(&mut self, index: &TextIndex) {
        self.refresh(index);
    }

    /// Drop matches after the indexed document was released, keeping the
    /// query. The next [`SearchState::reindex`] (or `F3`) rebuilds them.
    pub fn invalidate(&mut self) {
        self.matches.clear();
        self.current = None;
    }

    fn refresh(&mut self, index: &TextIndex) {
        self.matches = index.find_matches(&self.query);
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

    fn index_of(text: &str) -> TextIndex {
        TextIndex::from_text(text)
    }

    #[test]
    fn plain_shared_index_matches_without_folding() {
        let source: Arc<str> = Arc::from("日本語 Alpha ALPHA テスト");
        let index = TextIndex::from_shared_plain(source.clone());
        assert_eq!(index.text.as_ptr(), source.as_ptr());
        assert_eq!(index.retained_fold_bytes(), 0);
        let query = SearchQuery::new("日本語");
        assert_eq!(index.find_matches(&query), vec![0..9]);
        // ASCII queries are matched case-insensitively in place even when the
        // haystack is non-ASCII, matching the renderer's highlighting.
        assert_eq!(
            index.find_matches(&SearchQuery::new("alpha")),
            vec![10..15, 16..21]
        );
        let ascii = TextIndex::from_shared_plain(Arc::from("Alpha alpha"));
        assert!(ascii.ascii);
        assert_eq!(
            ascii.find_matches(&SearchQuery::new("alpha")),
            vec![0..5, 6..11]
        );
    }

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
    fn unicode_lowercase_expansion_maps_to_whole_source_chars() {
        // `İ`.to_lowercase() is `i` + U+0307, which changes byte lengths.
        let text = "İstanbul İİ";
        let matches = find_matches(text, "İ");
        assert_eq!(matches.len(), 3);
        assert_eq!(&text[matches[0].clone()], "İ");
        assert_eq!(matches[0], 0..2);
        // A bare `i` must not split an expanded character.
        assert!(find_matches("İ", "i").is_empty());
    }

    #[test]
    fn index_matches_unicode_without_reallocating_per_byte() {
        let text = "前 日本語 後";
        let index = index_of(text);
        let query = SearchQuery::new("日本語");
        let matches = index.find_matches(&query);
        assert_eq!(matches.len(), 1);
        assert_eq!(&text[matches[0].clone()], "日本語");
    }

    #[test]
    fn ascii_index_keeps_no_folded_copy() {
        let text = "a".repeat(5 * 1024 * 1024);
        let index = index_of(&text);
        assert_eq!(index.retained_fold_bytes(), 0);
        let needle = "aaa";
        assert_eq!(
            index.find_matches(&SearchQuery::new(needle)).len(),
            5 * 1024 * 1024 / needle.len()
        );
    }

    #[test]
    fn same_width_fold_needs_no_offset_table() {
        // `Ä` -> `ä` keeps the 2-byte width, so no u32 table is retained.
        let index = index_of("ÄBC");
        assert_eq!(index.retained_fold_bytes(), 4);
        assert_eq!(index.find_matches(&SearchQuery::new("äbc")).len(), 1);
    }

    #[test]
    fn search_state_cycles_through_matches() {
        let text = "a b a b a";
        let index = index_of(text);
        let mut state = SearchState::default();
        state.set_query("a", &index);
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
        let index = index_of("abc abc");
        let mut state = SearchState::default();
        state.set_query("zzz", &index);
        assert!(state.matches().is_empty());
        assert_eq!(state.status(), "見つかりません");
        assert!(state.next_match().is_none());
        state.backspace(&index);
        assert_eq!(state.query(), "zz");
        assert_eq!(state.status(), "見つかりません");
    }

    #[test]
    fn invalidate_keeps_query_but_drops_matches() {
        let index = index_of("a b a");
        let mut state = SearchState::default();
        state.set_query("a", &index);
        assert_eq!(state.matches().len(), 2);
        state.invalidate();
        assert_eq!(state.query(), "a");
        assert!(state.matches().is_empty());
        assert_eq!(state.status(), "見つかりません");
        state.reindex(&index);
        assert_eq!(state.matches().len(), 2);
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

    #[test]
    fn search_with_options_case_sensitive() {
        let text = "Hello hello HELLO";
        let index = index_of(text);
        let opts = SearchOptions {
            case_sensitive: true,
            ..SearchOptions::default()
        };
        let hits = index
            .search_with_options(&SearchQuery::new("hello"), opts)
            .expect("search");
        assert_eq!(hits, vec![6..11]);
        assert_eq!(
            find_matches_with_options(text, &SearchQuery::new("HELLO"), opts).unwrap(),
            vec![12..17]
        );
    }

    #[test]
    fn search_with_options_whole_word_ascii_and_japanese() {
        let text = "cat concat _cat cat_ (cat) 「cat」 あいうcatえお cat。";
        let index = index_of(text);
        let opts = SearchOptions {
            whole_word: true,
            ..SearchOptions::default()
        };
        let hits = index
            .search_with_options(&SearchQuery::new("cat"), opts)
            .expect("search");
        let found: Vec<&str> = hits.iter().map(|r| &text[r.clone()]).collect();
        // Hits: leading `cat`, `(cat)`, `「cat」`, trailing `cat。`.
        // Rejected: `concat`, `_cat`, `cat_`, `あいうcatえお`.
        assert_eq!(found, vec!["cat", "cat", "cat", "cat"]);
        assert_eq!(hits.len(), 4);
    }

    #[test]
    fn search_with_options_regex_and_combinations() {
        let text = "foo1 foo23 bar Foo9 cat catalog dog";
        let index = index_of(text);

        let regex_ci = SearchOptions {
            regex: true,
            ..SearchOptions::default()
        };
        let hits = index
            .search_with_options(&SearchQuery::new(r"foo\d+"), regex_ci)
            .expect("regex ci");
        let words: Vec<&str> = hits.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(words, vec!["foo1", "foo23", "Foo9"]);

        let regex_cs = SearchOptions {
            case_sensitive: true,
            regex: true,
            ..SearchOptions::default()
        };
        let hits = index
            .search_with_options(&SearchQuery::new(r"foo\d+"), regex_cs)
            .expect("regex cs");
        let words: Vec<&str> = hits.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(words, vec!["foo1", "foo23"]);

        let regex_ww = SearchOptions {
            whole_word: true,
            regex: true,
            ..SearchOptions::default()
        };
        let hits = index
            .search_with_options(&SearchQuery::new("(cat|dog)"), regex_ww)
            .expect("regex whole word");
        let words: Vec<&str> = hits.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(words, vec!["cat", "dog"]);
    }

    #[test]
    fn search_with_options_handles_zero_length_and_invalid_regex() {
        let text = "baaac 日本語";
        let index = index_of(text);
        let opts = SearchOptions {
            regex: true,
            ..SearchOptions::default()
        };
        // `a*` matches zero-length positions everywhere; must not hang and must
        // skip empty matches while still returning "aaa".
        let hits = index
            .search_with_options(&SearchQuery::new("a*"), opts)
            .expect("a*");
        assert_eq!(hits, vec![1..4]);

        // Anchors alone produce only zero-length matches.
        assert!(
            index
                .search_with_options(&SearchQuery::new("^"), opts)
                .expect("^")
                .is_empty()
        );
        assert!(
            index
                .search_with_options(&SearchQuery::new("$"), opts)
                .expect("$")
                .is_empty()
        );

        // Invalid regex returns Err without panicking.
        assert!(
            index
                .search_with_options(&SearchQuery::new("["), opts)
                .is_err()
        );
        assert!(find_matches_with_options(text, &SearchQuery::new("(abc"), opts).is_err());
    }
}
