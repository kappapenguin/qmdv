//! Mapping between rendered plain-text selections and original Markdown source bytes.

use std::ops::Range;

use super::types::{Document, SourceSpan, SourceSpanMap};

impl Document {
    /// Original Markdown source byte range for the block with `block_id`, or
    /// `None` if the block is synthetic / unmapped.
    pub fn block_source_range(&self, block_id: usize) -> Option<Range<usize>> {
        self.block_source_ranges
            .get(block_id)
            .filter(|range| !range.is_empty())
            .cloned()
    }

    /// Per-block plain-text-to-source span map for `block_id`.
    pub fn block_source_map(&self, block_id: usize) -> Option<&SourceSpanMap> {
        self.block_source_maps.get(block_id)
    }

    /// Inline formatting source ranges recorded for `block_id`.
    pub fn inline_source_ranges(&self, block_id: usize) -> &[SourceSpan] {
        self.block_source_maps
            .get(block_id)
            .map_or(&[], SourceSpanMap::inline_spans)
    }

    /// Verbatim Markdown source slice for `block_id`, with safe UTF-8 bounds checking.
    pub fn block_source_slice<'a>(&self, source: &'a str, block_id: usize) -> Option<&'a str> {
        let range = self.block_source_range(block_id)?;
        source.get(range)
    }

    /// Resolve a plain-text selection `(start_block, start_plain)..(end_block, end_plain)`
    /// to a byte range in the parsed Markdown source.
    ///
    /// When selection starts at plain offset 0 of a block and extends to the
    /// end of that block (or into a later block), the block's Markdown syntax
    /// prefix (`## `, `- [ ] `, `> `, fences, …) is included.
    pub fn source_byte_range_for_text_span(
        &self,
        start_block: usize,
        start_plain: usize,
        end_block: usize,
        end_plain: usize,
    ) -> Option<Range<usize>> {
        if start_block > end_block || (start_block == end_block && start_plain > end_plain) {
            return None;
        }
        let start_range = self.block_source_range(start_block)?;
        let end_range = self.block_source_range(end_block)?;
        let start_map = self.block_source_maps.get(start_block)?;
        let end_map = self.block_source_maps.get(end_block)?;

        let multi_block = end_block > start_block;
        let covers_start_block = multi_block || end_plain >= start_map.plain_len;
        let covers_end_block = multi_block || start_plain == 0;

        let start_sel_end = if multi_block { usize::MAX } else { end_plain };
        let end_sel_start = if multi_block { 0 } else { start_plain };

        let start_byte =
            start_map.resolve_start(&start_range, start_plain, start_sel_end, covers_start_block);
        let end_byte = end_map.resolve_end(&end_range, end_sel_start, end_plain, covers_end_block);
        if start_byte > end_byte {
            return None;
        }
        Some(start_byte..end_byte)
    }

    /// Slice the original Markdown source corresponding to a plain-text selection.
    ///
    /// Guarantees `start <= end <= source.len()` and valid UTF-8 character
    /// boundaries, returning `None` for unmapped or invalid selections.
    pub fn source_slice_for_text_span<'a>(
        &self,
        source: &'a str,
        start_block: usize,
        start_plain: usize,
        end_block: usize,
        end_plain: usize,
    ) -> Option<&'a str> {
        self.source_slice_for_text_span_with_offset(
            source,
            0,
            start_block,
            start_plain,
            end_block,
            end_plain,
        )
    }

    /// Like [`Document::source_slice_for_text_span`], shifting the resolved
    /// byte range by `base_offset` for chunked Markdown sections.
    pub fn source_slice_for_text_span_with_offset<'a>(
        &self,
        source: &'a str,
        base_offset: usize,
        start_block: usize,
        start_plain: usize,
        end_block: usize,
        end_plain: usize,
    ) -> Option<&'a str> {
        let range =
            self.source_byte_range_for_text_span(start_block, start_plain, end_block, end_plain)?;
        let start = base_offset.checked_add(range.start)?;
        let end = base_offset.checked_add(range.end)?;
        if start > source.len() || end > source.len() {
            return None;
        }
        let start = floor_char_boundary(source, start);
        let end = ceil_char_boundary(source, end);
        if start > end {
            return None;
        }
        source.get(start..end)
    }
}

impl SourceSpanMap {
    pub(super) fn resolve_start(
        &self,
        block_range: &Range<usize>,
        sel_start: usize,
        sel_end: usize,
        use_prefix: bool,
    ) -> usize {
        if use_prefix && sel_start == 0 {
            return self.prefix_start.unwrap_or(block_range.start);
        }
        if self.spans.is_empty() {
            return block_range.start;
        }
        // Prefer the outermost enclosing inline element that starts at
        // `sel_start` and fits entirely inside the selection.
        if let Some(outer_start) = self
            .inline_spans
            .iter()
            .filter(|s| s.plain.start == sel_start && s.plain.end <= sel_end)
            .map(|s| s.outer_source.start)
            .min()
        {
            return outer_start;
        }
        // Leaf span covering `sel_start`.
        if let Some(span) = self
            .spans
            .iter()
            .find(|s| s.plain.start <= sel_start && sel_start < s.plain.end)
        {
            if sel_start == span.plain.start
                && sel_end >= span.plain.end
                && span.outer_source.start < span.source.start
            {
                return span.outer_source.start;
            }
            return interpolate_byte(&span.plain, &span.source, sel_start);
        }
        if let Some(span) = self.spans.iter().find(|s| s.plain.end == sel_start) {
            return span.source.end;
        }
        if let Some(span) = self.spans.iter().find(|s| s.plain.start > sel_start) {
            return span.outer_source.start;
        }
        block_range.start
    }

    pub(super) fn resolve_end(
        &self,
        block_range: &Range<usize>,
        sel_start: usize,
        sel_end: usize,
        use_block_end: bool,
    ) -> usize {
        if self.spans.is_empty() {
            return block_range.end;
        }
        if use_block_end && sel_end >= self.plain_len {
            return block_range.end;
        }
        // Prefer the outermost enclosing inline element that ends at `sel_end`
        // and fits entirely inside the selection.
        if let Some(outer_end) = self
            .inline_spans
            .iter()
            .filter(|s| s.plain.end == sel_end && s.plain.start >= sel_start)
            .map(|s| s.outer_source.end)
            .max()
        {
            return outer_end;
        }
        // Leaf span covering `sel_end`.
        if let Some(span) = self
            .spans
            .iter()
            .find(|s| s.plain.start < sel_end && sel_end <= s.plain.end)
        {
            if sel_end == span.plain.end
                && sel_start <= span.plain.start
                && span.outer_source.end > span.source.end
            {
                return span.outer_source.end;
            }
            return interpolate_byte(&span.plain, &span.source, sel_end);
        }
        if let Some(span) = self.spans.iter().find(|s| s.plain.start == sel_end) {
            return span.source.start;
        }
        if let Some(span) = self.spans.iter().rev().find(|s| s.plain.end < sel_end) {
            return span.outer_source.end;
        }
        block_range.end
    }

    pub(super) fn compact(&mut self) {
        self.spans.shrink_to_fit();
        self.inline_spans.shrink_to_fit();
    }
}

fn interpolate_byte(plain: &Range<usize>, source: &Range<usize>, pos: usize) -> usize {
    if pos <= plain.start {
        return source.start;
    }
    if pos >= plain.end {
        return source.end;
    }
    let plain_len = plain.end - plain.start;
    let source_len = source.end - source.start;
    if plain_len == 0 {
        return source.start;
    }
    if plain_len == source_len {
        return source.start + (pos - plain.start);
    }
    let rel = (pos - plain.start) as u128;
    let scaled = (rel * source_len as u128) / plain_len as u128;
    source.start.saturating_add(scaled as usize).min(source.end)
}

fn floor_char_boundary(s: &str, index: usize) -> usize {
    let mut i = index.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, index: usize) -> usize {
    let mut i = index.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

pub(super) fn trim_trailing_newlines(source: &[u8], range: Range<usize>) -> Range<usize> {
    let mut end = range.end.min(source.len());
    let start = range.start.min(end);
    while end > start && matches!(source.get(end - 1), Some(b'\n' | b'\r')) {
        end -= 1;
    }
    start..end
}

fn symmetric_delimiter_inner_range(
    source: &[u8],
    outer: Range<usize>,
    delimiter: u8,
) -> Option<Range<usize>> {
    let slice = source.get(outer.clone())?;
    let open = slice.iter().take_while(|&&b| b == delimiter).count();
    let close = slice.iter().rev().take_while(|&&b| b == delimiter).count();
    if open == 0 || open != close || open * 2 > slice.len() {
        return None;
    }
    Some((outer.start + open)..(outer.end - close))
}

pub(super) fn code_span_inner_range(source: &[u8], outer: Range<usize>) -> Range<usize> {
    let Some(range) = symmetric_delimiter_inner_range(source, outer.clone(), b'`') else {
        return outer;
    };
    let mut inner_start = range.start;
    let mut inner_end = range.end;
    let inner = &source[inner_start..inner_end];
    if inner.len() >= 2
        && inner[0] == b' '
        && inner[inner.len() - 1] == b' '
        && inner.iter().any(|&b| b != b' ')
    {
        inner_start += 1;
        inner_end -= 1;
    }
    inner_start..inner_end
}

pub(super) fn math_span_inner_range(source: &[u8], outer: Range<usize>) -> Range<usize> {
    symmetric_delimiter_inner_range(source, outer.clone(), b'$').unwrap_or(outer)
}
