//! `pulldown-cmark` streaming parser that builds [`Document`] and source-span maps.

use std::collections::HashMap;
use std::ops::Range;

use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::html::{self, DetailsStart, HtmlBlock, InlineKind, MAX_HTML_DEPTH};

use super::source_map::{code_span_inner_range, math_span_inner_range, trim_trailing_newlines};
use super::task_toggle::task_marker_middle_byte;
use super::types::{
    AlertKind, Align, Block, BlockKind, Document, Footnote, FootnoteRefInline, ImageInline, Inline,
    LinkInline, ListItem, MathInline, OutlineItem, SourceSpan, SourceSpanMap,
};

/// Parse Markdown with an HTML nesting depth and an inherited paragraph alignment.
pub(super) fn parse_document(
    markdown: &str,
    depth: u8,
    align: Align,
    base_offset: Option<usize>,
) -> Document {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_GFM);
    options.insert(Options::ENABLE_MATH);

    let starts = line_starts(markdown);
    let mut parser = ParserState::new(
        markdown.as_bytes(),
        base_offset,
        &starts,
        markdown.len(),
        depth,
        align,
    );

    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        parser.feed(event, range);
    }
    parser.finish()
}

/// Parse a code-fence info string into its language and optional file name.
///
/// Supported forms (quotes may be single or double):
///
/// * `rust` -> `("rust", None)`
/// * `rust:src/main.rs` -> `("rust", Some("src/main.rs"))`
/// * `:Makefile` -> `("", Some("Makefile"))`
/// * `ts title="app.ts"` / `filename=` / `file=` / `name=` -> `("ts", Some("app.ts"))`
/// * `js [config.js]` / `[Makefile]` -> language + bracketed file name
///
/// An indented code block has no info string and is handled by the caller as
/// `("", None)`.
pub(crate) fn parse_code_fence_info(info: &str) -> (String, Option<String>) {
    let mut lang = String::new();
    let mut filename: Option<String> = None;
    for token in split_fence_info(info) {
        if token.is_empty() {
            continue;
        }
        // `[Makefile]` / `[config.js]`
        if token.len() >= 2 && token.starts_with('[') && token.ends_with(']') {
            if filename.is_none() {
                filename = non_empty(strip_fence_quotes(&token[1..token.len() - 1]));
            }
            continue;
        }
        // `title="app.ts"` / `filename=…` / `file=…` / `name=…`
        if let Some(equal) = token.find('=') {
            let key = token[..equal].trim().to_ascii_lowercase();
            if filename.is_none() && matches!(key.as_str(), "title" | "filename" | "file" | "name")
            {
                filename = non_empty(strip_fence_quotes(token[equal + 1..].trim()));
            }
            continue;
        }
        // `rust:src/main.rs` / `:Makefile`
        if let Some(colon) = token.find(':') {
            let before = token[..colon].trim();
            if lang.is_empty() && !before.is_empty() {
                lang = before.to_owned();
            }
            if filename.is_none() {
                filename = non_empty(strip_fence_quotes(token[colon + 1..].trim()));
            }
            continue;
        }
        if lang.is_empty() {
            lang = token;
        }
    }
    (lang, filename)
}

/// Split a fence info string on whitespace, keeping quoted runs together.
fn split_fence_info(info: &str) -> Vec<String> {
    fn flush(current: &mut String, tokens: &mut Vec<String>) {
        if !current.is_empty() {
            tokens.push(std::mem::take(current));
        }
    }
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in info.chars() {
        match quote {
            Some(open) => {
                current.push(ch);
                if ch == open {
                    quote = None;
                }
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                current.push(ch);
            }
            None if ch.is_whitespace() => flush(&mut current, &mut tokens),
            None => current.push(ch),
        }
    }
    flush(&mut current, &mut tokens);
    tokens
}

/// Remove one pair of matching single or double quotes.
fn strip_fence_quotes(value: &str) -> &str {
    let value = value.trim();
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return &value[1..value.len() - 1];
        }
    }
    value
}

fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_owned())
    }
}

/// Compute byte offsets at which each 1-based line starts (the first entry is
/// always `0`).
fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// 1-based line number of a byte offset.
fn line_of(starts: &[usize], offset: usize) -> usize {
    starts.partition_point(|&s| s <= offset).max(1)
}

// ---------------------------------------------------------------------------
// Streaming parser
// ---------------------------------------------------------------------------

/// A block currently receiving inline content.
struct Leaf {
    kind: LeafKind,
    inlines: Vec<Inline>,
    /// Raw text accumulator (code blocks and HTML blocks).
    text: String,
    start_line: usize,
    start_offset: usize,
    /// Inherited paragraph alignment.
    align: Align,
    map: SourceSpanMap,
}

enum LeafKind {
    Paragraph,
    Heading {
        level: u8,
        id: Option<String>,
    },
    TableCell,
    CodeBlock {
        lang: String,
        filename: Option<String>,
    },
    HtmlBlock,
}

/// A container block being collected.
enum Frame {
    Quote {
        kind: AlertKind,
        blocks: Vec<Block>,
        start_line: usize,
        start_offset: usize,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
        start_line: usize,
        start_offset: usize,
    },
    Item {
        blocks: Vec<Block>,
        checked: Option<bool>,
        task_offset: Option<usize>,
        start_offset: usize,
    },
    Table {
        alignments: Vec<Align>,
        header: Vec<Vec<Vec<Inline>>>,
        rows: Vec<Vec<Vec<Inline>>>,
        in_head: bool,
        start_line: usize,
        start_offset: usize,
        map: SourceSpanMap,
        cells_in_row: usize,
    },
    Footnote {
        name: String,
        blocks: Vec<Block>,
    },
    /// An open `<details>` block collecting Markdown until `</details>`.
    Details {
        summary: Vec<Inline>,
        blocks: Vec<Block>,
        open: bool,
        start_line: usize,
        start_offset: usize,
    },
}

/// A nested inline element being collected.
enum InlineBuilder {
    Strong {
        children: Vec<Inline>,
        source_start: usize,
        plain_start: usize,
    },
    Emphasis {
        children: Vec<Inline>,
        source_start: usize,
        plain_start: usize,
    },
    Strikethrough {
        children: Vec<Inline>,
        source_start: usize,
        plain_start: usize,
    },
    Link {
        url: String,
        title: String,
        children: Vec<Inline>,
        source_start: usize,
        plain_start: usize,
    },
    Image {
        url: String,
        title: String,
        children: Vec<Inline>,
        source_start: usize,
        plain_start: usize,
    },
    /// An inline HTML element (`<b>`, `<kbd>`, `<sup>`, `<a href>`, …).
    Html {
        kind: InlineKind,
        url: Option<String>,
        children: Vec<Inline>,
        source_start: usize,
        plain_start: usize,
    },
}

struct ParserState<'a> {
    /// Source bytes of this parse pass (used to validate task marker offsets).
    source: &'a [u8],
    /// Byte offset of this parse input inside the original document source.
    /// `None` for recursively re-parsed HTML/Markdown fragments whose text is
    /// not a verbatim slice of the original source.
    base_offset: Option<usize>,
    line_starts: &'a [usize],
    text_len: usize,
    next_id: usize,
    root: Vec<Block>,
    stack: Vec<Frame>,
    leaf: Option<Leaf>,
    inline_stack: Vec<InlineBuilder>,
    /// Footnote name (lower-cased) -> number, assigned in reference order.
    footnote_numbers: HashMap<String, usize>,
    next_footnote: usize,
    footnotes: Vec<Footnote>,
    /// HTML nesting depth (0 for the top-level document).
    depth: u8,
    /// Inherited paragraph alignments from `<div align>` / `<center>` wrappers.
    align_stack: Vec<Align>,
    /// Lower-cased name of a hidden inline tag whose content must be skipped.
    hidden_inline: Option<String>,
    block_source_ranges: Vec<Range<usize>>,
    block_source_maps: Vec<SourceSpanMap>,
}

impl<'a> ParserState<'a> {
    fn new(
        source: &'a [u8],
        base_offset: Option<usize>,
        line_starts: &'a [usize],
        text_len: usize,
        depth: u8,
        align: Align,
    ) -> Self {
        Self {
            source,
            base_offset,
            line_starts,
            text_len,
            next_id: 0,
            root: Vec::new(),
            stack: Vec::new(),
            leaf: None,
            inline_stack: Vec::new(),
            footnote_numbers: HashMap::new(),
            next_footnote: 0,
            footnotes: Vec::new(),
            depth,
            align_stack: vec![align],
            hidden_inline: None,
            block_source_ranges: Vec::new(),
            block_source_maps: Vec::new(),
        }
    }

    fn feed(&mut self, event: Event<'_>, range: Range<usize>) {
        let start = range.start;
        let end_exclusive = range.end;
        match event {
            Event::Start(tag) => self.start(tag, start),
            // The end offset points *past* the element; pass the inclusive
            // line offset and the exclusive source range end.
            Event::End(tag) => self.end(tag, end_exclusive.saturating_sub(1), end_exclusive),
            Event::Text(s) => self.feed_text(&s, range),
            Event::Code(s) => {
                if self.hidden_inline.is_none() {
                    let inner = code_span_inner_range(self.source, range.clone());
                    self.record_leaf_span(s.len(), inner, range);
                    self.push_inline(Inline::Code(s.into_string().into_boxed_str()), start);
                }
            }
            Event::Html(s) => {
                if matches!(
                    self.leaf.as_ref().map(|l| &l.kind),
                    Some(LeafKind::HtmlBlock)
                ) {
                    self.append_leaf_text(&s, range);
                } else {
                    self.feed_inline_html(&s, start);
                }
            }
            Event::InlineHtml(s) => self.feed_inline_html(&s, start),
            Event::SoftBreak => self.feed_break(Inline::SoftBreak, range),
            Event::HardBreak => self.feed_break(Inline::HardBreak, range),
            Event::Rule => self.feed_rule(range),
            Event::TaskListMarker(checked) => self.feed_task_marker(checked, range),
            Event::FootnoteReference(s) => self.feed_footnote_ref(s.into_string(), range),
            Event::InlineMath(s) => self.feed_math(false, s.into_string(), range),
            Event::DisplayMath(s) => self.feed_math(true, s.into_string(), range),
        }
    }

    fn feed_text(&mut self, s: &str, range: Range<usize>) {
        if matches!(
            self.leaf.as_ref().map(|l| &l.kind),
            Some(LeafKind::CodeBlock { .. })
        ) {
            self.append_leaf_text(s, range);
        } else if self.hidden_inline.is_none() {
            let start = range.start;
            self.record_leaf_span(s.len(), range.clone(), range);
            self.push_inline(Inline::Text(s.to_owned().into_boxed_str()), start);
        }
    }

    fn feed_break(&mut self, inline: Inline, range: Range<usize>) {
        if self.hidden_inline.is_none() {
            let start = range.start;
            self.record_leaf_span(1, range.clone(), range);
            self.push_inline(inline, start);
        }
    }

    fn feed_rule(&mut self, range: Range<usize>) {
        let line = line_of(self.line_starts, range.start);
        let id = self.take_id();
        let block = Block::new(id, BlockKind::Rule, line, line);
        self.record_block_source(id, range, SourceSpanMap::default());
        self.push_block(block);
    }

    fn feed_task_marker(&mut self, checked: bool, range: Range<usize>) {
        let inner = task_marker_middle_byte(self.source, range, checked);
        let task_offset =
            inner.and_then(|offset| self.base_offset.and_then(|base| base.checked_add(offset)));
        if let Some(Frame::Item {
            checked: slot,
            task_offset: offset_slot,
            ..
        }) = self.stack.last_mut()
        {
            *slot = Some(checked);
            *offset_slot = task_offset;
        }
    }

    fn feed_footnote_ref(&mut self, name: String, range: Range<usize>) {
        let key = name.to_lowercase();
        let number = match self.footnote_numbers.get(&key) {
            Some(number) => *number,
            None => {
                self.next_footnote += 1;
                let number = self.next_footnote;
                self.footnote_numbers.insert(key, number);
                number
            }
        };
        let start = range.start;
        self.record_leaf_span(number.to_string().len(), range.clone(), range);
        self.push_inline(
            Inline::FootnoteReference(Box::new(FootnoteRefInline {
                name: name.into_boxed_str(),
                number,
            })),
            start,
        );
    }

    fn feed_math(&mut self, display: bool, tex: String, range: Range<usize>) {
        if self.hidden_inline.is_none() {
            let start = range.start;
            let inner = math_span_inner_range(self.source, range.clone());
            self.record_leaf_span(tex.len(), inner, range);
            self.push_inline(
                Inline::Math(Box::new(MathInline {
                    display,
                    tex: tex.into_boxed_str(),
                })),
                start,
            );
        }
    }

    fn take_id(&mut self) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn record_block_source(&mut self, id: usize, range: Range<usize>, mut map: SourceSpanMap) {
        if id >= self.block_source_ranges.len() {
            self.block_source_ranges.resize(id + 1, 0..0);
        }
        if id >= self.block_source_maps.len() {
            self.block_source_maps
                .resize_with(id + 1, SourceSpanMap::default);
        }
        if let Some(base) = self.base_offset {
            let trimmed = trim_trailing_newlines(self.source, range);
            let start = base.saturating_add(trimmed.start);
            let end = base.saturating_add(trimmed.end).max(start);
            self.block_source_ranges[id] = start..end;
        } else {
            self.block_source_ranges[id] = 0..0;
            map = SourceSpanMap::default();
        }
        self.block_source_maps[id] = map;
    }

    fn record_leaf_span(&mut self, plain_len: usize, inner: Range<usize>, outer: Range<usize>) {
        if plain_len == 0 {
            return;
        }
        let Some(base) = self.base_offset else {
            return;
        };
        self.ensure_leaf(outer.start);
        let Some(leaf) = self.leaf.as_mut() else {
            return;
        };
        let plain_start = leaf.map.plain_len;
        let plain_end = plain_start + plain_len;
        leaf.map.plain_len = plain_end;
        let inner_start = base.saturating_add(inner.start);
        let inner_end = base.saturating_add(inner.end).max(inner_start);
        let outer_start = base.saturating_add(outer.start);
        let outer_end = base.saturating_add(outer.end).max(outer_start);
        leaf.map.spans.push(SourceSpan {
            plain: plain_start..plain_end,
            source: inner_start..inner_end,
            outer_source: outer_start..outer_end,
        });
    }

    fn append_leaf_text(&mut self, s: &str, range: Range<usize>) {
        if let Some(leaf) = self.leaf.as_mut() {
            let plain_start = leaf.map.plain_len;
            leaf.text.push_str(s);
            let plain_end = plain_start + s.len();
            leaf.map.plain_len = plain_end;
            if let Some(base) = self.base_offset {
                if !s.is_empty() {
                    let start = base.saturating_add(range.start);
                    let end = base.saturating_add(range.end).max(start);
                    leaf.map.spans.push(SourceSpan {
                        plain: plain_start..plain_end,
                        source: start..end,
                        outer_source: start..end,
                    });
                }
            }
        }
    }

    fn set_leading_prefix(&mut self, block: &Block, start_offset: usize) {
        let Some(base) = self.base_offset else {
            return;
        };
        let prefix = base.saturating_add(start_offset);
        fn apply(maps: &mut [SourceSpanMap], block: &Block, prefix: usize) {
            if let Some(map) = maps.get_mut(block.id) {
                map.prefix_start = Some(map.prefix_start.map_or(prefix, |p| p.min(prefix)));
            }
            match &block.kind {
                BlockKind::List { items, .. } => {
                    if let Some(first_item) = items.first() {
                        if let Some(first_block) = first_item.blocks.first() {
                            apply(maps, first_block, prefix);
                        }
                    }
                }
                BlockKind::Quote { blocks, .. } => {
                    if let Some(first_block) = blocks.first() {
                        apply(maps, first_block, prefix);
                    }
                }
                _ => {}
            }
        }
        apply(&mut self.block_source_maps, block, prefix);
    }

    fn start(&mut self, tag: Tag<'_>, offset: usize) {
        match tag {
            Tag::Paragraph => self.open_leaf(LeafKind::Paragraph, offset),
            Tag::Heading { level, id, .. } => self.open_leaf(
                LeafKind::Heading {
                    level: level as u8,
                    id: id.map(|s| s.into_string()),
                },
                offset,
            ),
            Tag::CodeBlock(kind) => {
                let (lang, filename) = match kind {
                    CodeBlockKind::Indented => (String::new(), None),
                    CodeBlockKind::Fenced(info) => parse_code_fence_info(&info),
                };
                self.open_leaf(LeafKind::CodeBlock { lang, filename }, offset);
            }
            Tag::HtmlBlock => self.open_leaf(LeafKind::HtmlBlock, offset),
            Tag::BlockQuote(kind) => self.push_container_frame(
                offset,
                Frame::Quote {
                    kind: alert_kind(kind),
                    blocks: Vec::new(),
                    start_line: line_of(self.line_starts, offset),
                    start_offset: offset,
                },
            ),
            Tag::List(number) => self.push_container_frame(
                offset,
                Frame::List {
                    ordered: number.is_some(),
                    start: number.unwrap_or(1),
                    items: Vec::new(),
                    start_line: line_of(self.line_starts, offset),
                    start_offset: offset,
                },
            ),
            Tag::Item => self.push_container_frame(
                offset,
                Frame::Item {
                    blocks: Vec::new(),
                    checked: None,
                    task_offset: None,
                    start_offset: offset,
                },
            ),
            Tag::Table(alignments) => self.push_container_frame(
                offset,
                Frame::Table {
                    alignments: alignments.into_iter().map(align_from).collect(),
                    header: Vec::new(),
                    rows: Vec::new(),
                    in_head: false,
                    start_line: line_of(self.line_starts, offset),
                    start_offset: offset,
                    map: SourceSpanMap::default(),
                    cells_in_row: 0,
                },
            ),
            Tag::TableHead => self.start_table_head(offset),
            Tag::TableRow => self.start_table_row(offset),
            Tag::TableCell => self.open_leaf(LeafKind::TableCell, offset),
            Tag::Emphasis => self.start_inline(offset, |source_start, plain_start| {
                InlineBuilder::Emphasis {
                    children: Vec::new(),
                    source_start,
                    plain_start,
                }
            }),
            Tag::Strong => {
                self.start_inline(offset, |source_start, plain_start| InlineBuilder::Strong {
                    children: Vec::new(),
                    source_start,
                    plain_start,
                })
            }
            Tag::Strikethrough => self.start_inline(offset, |source_start, plain_start| {
                InlineBuilder::Strikethrough {
                    children: Vec::new(),
                    source_start,
                    plain_start,
                }
            }),
            Tag::Link {
                dest_url, title, ..
            } => self.start_inline(offset, |source_start, plain_start| InlineBuilder::Link {
                url: dest_url.into_string(),
                title: title.into_string(),
                children: Vec::new(),
                source_start,
                plain_start,
            }),
            Tag::Image {
                dest_url, title, ..
            } => self.start_inline(offset, |source_start, plain_start| InlineBuilder::Image {
                url: dest_url.into_string(),
                title: title.into_string(),
                children: Vec::new(),
                source_start,
                plain_start,
            }),
            Tag::FootnoteDefinition(name) => self.push_container_frame(
                offset,
                Frame::Footnote {
                    name: name.into_string(),
                    blocks: Vec::new(),
                },
            ),
            // Definition lists / metadata blocks are not enabled; ignore.
            Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::MetadataBlock(_)
            | Tag::Superscript
            | Tag::Subscript => {}
        }
    }

    fn push_container_frame(&mut self, offset: usize, frame: Frame) {
        self.close_leaf(offset, offset);
        self.stack.push(frame);
    }

    fn start_inline(&mut self, offset: usize, make: impl FnOnce(usize, usize) -> InlineBuilder) {
        self.ensure_leaf(offset);
        let plain_start = self.leaf.as_ref().map_or(0, |l| l.map.plain_len);
        self.inline_stack.push(make(offset, plain_start));
    }

    fn start_table_head(&mut self, offset: usize) {
        self.close_leaf(offset, offset);
        if let Some(Frame::Table {
            header,
            in_head,
            cells_in_row,
            ..
        }) = self.stack.last_mut()
        {
            header.push(Vec::new());
            *in_head = true;
            *cells_in_row = 0;
        }
    }

    fn start_table_row(&mut self, offset: usize) {
        self.close_leaf(offset, offset);
        if let Some(Frame::Table {
            rows,
            in_head,
            header,
            cells_in_row,
            ..
        }) = self.stack.last_mut()
        {
            if *in_head {
                // Some parser versions wrap the header cells in a
                // `TableRow`; reuse the row created by `TableHead`.
                if header.is_empty() {
                    header.push(Vec::new());
                }
            } else {
                rows.push(Vec::new());
            }
            *cells_in_row = 0;
        }
    }

    fn end(&mut self, tag: TagEnd, offset: usize, end_exclusive: usize) {
        match tag {
            TagEnd::Paragraph
            | TagEnd::Heading(_)
            | TagEnd::CodeBlock
            | TagEnd::HtmlBlock
            | TagEnd::TableCell => {
                self.close_leaf(offset, end_exclusive);
            }
            TagEnd::BlockQuote(_) => self.end_quote(offset, end_exclusive),
            TagEnd::List(_) => self.end_list(offset, end_exclusive),
            TagEnd::Item => self.end_item(offset, end_exclusive),
            TagEnd::Table => self.end_table(offset, end_exclusive),
            TagEnd::TableHead => self.end_table_head(),
            TagEnd::TableRow => self.end_table_row(),
            TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Link
            | TagEnd::Image => self.close_inline(offset, end_exclusive),
            TagEnd::FootnoteDefinition => self.end_footnote(offset, end_exclusive),
            TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
            | TagEnd::MetadataBlock(_)
            | TagEnd::Superscript
            | TagEnd::Subscript => {}
        }
    }

    fn end_quote(&mut self, offset: usize, end_exclusive: usize) {
        self.close_leaf(offset, end_exclusive);
        self.close_unclosed_details(offset, end_exclusive);
        if let Some(frame) = self.pop_frame("BlockQuote", |f| matches!(f, Frame::Quote { .. })) {
            self.finish_frame(
                frame,
                line_of(self.line_starts, offset),
                end_exclusive,
                true,
            );
        }
    }

    fn end_list(&mut self, offset: usize, end_exclusive: usize) {
        self.close_leaf(offset, end_exclusive);
        self.close_unclosed_details(offset, end_exclusive);
        if let Some(frame) = self.pop_frame("List", |f| matches!(f, Frame::List { .. })) {
            self.finish_frame(
                frame,
                line_of(self.line_starts, offset),
                end_exclusive,
                true,
            );
        }
    }

    fn end_item(&mut self, offset: usize, end_exclusive: usize) {
        self.close_leaf(offset, end_exclusive);
        self.close_unclosed_details(offset, end_exclusive);
        if let Some(frame) = self.pop_frame("Item", |f| matches!(f, Frame::Item { .. })) {
            self.finish_frame(
                frame,
                line_of(self.line_starts, offset),
                end_exclusive,
                true,
            );
        }
    }

    fn end_table(&mut self, offset: usize, end_exclusive: usize) {
        self.close_leaf(offset, end_exclusive);
        self.close_unclosed_details(offset, end_exclusive);
        if let Some(frame) = self.pop_frame("Table", |f| matches!(f, Frame::Table { .. })) {
            self.finish_frame(
                frame,
                line_of(self.line_starts, offset),
                end_exclusive,
                true,
            );
        }
    }

    fn end_table_head(&mut self) {
        if let Some(Frame::Table {
            in_head,
            map,
            cells_in_row,
            ..
        }) = self.stack.last_mut()
        {
            if *cells_in_row > 0 {
                map.plain_len += 1;
            }
            *in_head = false;
        }
    }

    fn end_table_row(&mut self) {
        if let Some(Frame::Table {
            in_head,
            map,
            cells_in_row,
            ..
        }) = self.stack.last_mut()
        {
            if !*in_head && *cells_in_row > 0 {
                map.plain_len += 1;
            }
        }
    }

    fn end_footnote(&mut self, offset: usize, end_exclusive: usize) {
        self.close_leaf(offset, end_exclusive);
        self.close_unclosed_details(offset, end_exclusive);
        if let Some(frame) = self.pop_frame("FootnoteDefinition", |f| {
            matches!(f, Frame::Footnote { .. })
        }) {
            self.finish_frame(
                frame,
                line_of(self.line_starts, offset),
                end_exclusive,
                true,
            );
        }
    }

    /// Open a leaf block, replacing any previous (unclosed) leaf.
    fn open_leaf(&mut self, kind: LeafKind, offset: usize) {
        self.leaf = Some(Leaf {
            kind,
            inlines: Vec::new(),
            text: String::new(),
            start_line: line_of(self.line_starts, offset),
            start_offset: offset,
            align: self.current_align(),
            map: SourceSpanMap::default(),
        });
    }

    fn current_align(&self) -> Align {
        self.align_stack.last().copied().unwrap_or(Align::None)
    }

    /// Make sure a leaf exists before pushing inline content. Tight list items
    /// omit the `Paragraph` wrapper in some cases, and inline tags can open
    /// before any text event; synthesize a paragraph in both cases.
    fn ensure_leaf(&mut self, offset: usize) {
        if self.leaf.is_none() {
            self.open_leaf(LeafKind::Paragraph, offset);
        }
    }

    /// Close `<details>` frames left open above the current container.
    ///
    /// Markdown content inside a quote / list item / footnote definition can
    /// contain an unterminated `<details>` (the raw HTML block has no matching
    /// close tag anywhere). The parser keeps a `Frame::Details` on the stack
    /// until `</details>` arrives, which would otherwise sit above the enclosing
    /// container when its `TagEnd` fires. Closing it here keeps the stack
    /// balanced and keeps the collected content in the outer block.
    fn close_unclosed_details(&mut self, offset: usize, end_exclusive: usize) {
        let end_line = line_of(self.line_starts, offset);
        while matches!(self.stack.last(), Some(Frame::Details { .. })) {
            let Some(Frame::Details {
                summary,
                blocks,
                open,
                start_line,
                start_offset,
            }) = self.stack.pop()
            else {
                break;
            };
            self.push_details_block(
                summary,
                blocks,
                open,
                start_line,
                end_line,
                start_offset..end_exclusive,
            );
        }
    }

    fn push_details_block(
        &mut self,
        summary: Vec<Inline>,
        blocks: Vec<Block>,
        open: bool,
        start_line: usize,
        end_line: usize,
        range: Range<usize>,
    ) {
        let id = self.take_id();
        let block = Block::new(
            id,
            BlockKind::Details {
                summary,
                blocks,
                open,
            },
            start_line,
            end_line,
        );
        self.record_block_source(id, range, SourceSpanMap::default());
        self.push_block(block);
    }

    /// Pop the top frame when it matches `pred`.
    ///
    /// `pulldown-cmark` emits balanced start/end tags, so a mismatch means a
    /// bug (or a future parser change); rather than panicking in release builds
    /// we leave the stack untouched, assert in debug builds and let the caller
    /// bail out safely.
    fn pop_frame(&mut self, label: &str, pred: impl Fn(&Frame) -> bool) -> Option<Frame> {
        match self.stack.last() {
            Some(frame) if pred(frame) => self.stack.pop(),
            _ => {
                debug_assert!(false, "unbalanced {label} frame");
                None
            }
        }
    }

    fn close_leaf(&mut self, offset: usize, end_exclusive: usize) {
        // Inline HTML/Markdown left open inside a paragraph, heading or table
        // cell must not swallow the following blocks. Close it here so a
        // `<b>foo` in one paragraph cannot keep `bar` of the next block inside
        // the same inline element (the text is kept in both cases).
        while let Some(builder) = self.inline_stack.pop() {
            self.finish_builder(builder, offset, end_exclusive);
        }
        let Some(leaf) = self.leaf.take() else {
            return;
        };
        let end_line = line_of(self.line_starts, offset);
        let leaf_range = leaf.start_offset..end_exclusive;
        if matches!(&leaf.kind, LeafKind::HtmlBlock) {
            self.finish_html_block(leaf.text, leaf.start_line, end_line, leaf_range);
            return;
        }
        if matches!(&leaf.kind, LeafKind::TableCell) {
            self.close_table_cell(leaf.inlines, leaf.map);
            return;
        }
        let kind = match leaf.kind {
            LeafKind::Paragraph => BlockKind::Paragraph {
                inlines: leaf.inlines,
                align: leaf.align,
            },
            LeafKind::Heading { level, id } => {
                let slug = id.unwrap_or_else(|| slugify(&flatten_text(&leaf.inlines)));
                BlockKind::Heading {
                    level,
                    inlines: leaf.inlines,
                    slug,
                }
            }
            LeafKind::CodeBlock { lang, filename } => code_block_kind(lang, filename, leaf.text),
            LeafKind::HtmlBlock | LeafKind::TableCell => unreachable!("handled above"),
        };
        let id = self.take_id();
        let block = Block::new(id, kind, leaf.start_line, end_line);
        self.record_block_source(id, leaf_range, leaf.map);
        self.push_block(block);
    }

    fn close_table_cell(&mut self, inlines: Vec<Inline>, leaf_map: SourceSpanMap) {
        let Some(Frame::Table {
            header,
            rows,
            in_head,
            map,
            cells_in_row,
            ..
        }) = self.stack.last_mut()
        else {
            return;
        };
        if *cells_in_row > 0 {
            map.plain_len += 3; // " | " separator in text projection
        }
        let offset_base = map.plain_len;
        for mut span in leaf_map.spans {
            span.plain.start += offset_base;
            span.plain.end += offset_base;
            map.spans.push(span);
        }
        for mut span in leaf_map.inline_spans {
            span.plain.start += offset_base;
            span.plain.end += offset_base;
            map.inline_spans.push(span);
        }
        map.plain_len += leaf_map.plain_len;
        *cells_in_row += 1;
        let target = if *in_head {
            header.last_mut()
        } else {
            rows.last_mut()
        };
        if let Some(row) = target {
            row.push(inlines);
        }
    }

    fn close_inline(&mut self, offset: usize, end_exclusive: usize) {
        let Some(builder) = self.inline_stack.pop() else {
            return;
        };
        self.finish_builder(builder, offset, end_exclusive);
    }

    fn finish_builder(&mut self, builder: InlineBuilder, offset: usize, end_exclusive: usize) {
        let (source_start, plain_start) = builder.spans();
        if let Some(base) = self.base_offset {
            if let Some(leaf) = self.leaf.as_mut() {
                let plain_end = leaf.map.plain_len;
                if plain_end > plain_start && end_exclusive > source_start {
                    let outer_start = base.saturating_add(source_start);
                    let outer_end = base.saturating_add(end_exclusive).max(outer_start);
                    leaf.map.inline_spans.push(SourceSpan {
                        plain: plain_start..plain_end,
                        source: outer_start..outer_end,
                        outer_source: outer_start..outer_end,
                    });
                }
            }
        }
        let inline = builder.into_inline();
        self.push_inline(inline, offset);
    }

    /// Close the innermost inline element of `kind`, auto-closing any nested
    /// HTML elements that were left open. Never panics on mismatched tags.
    fn close_html_inline(&mut self, kind: InlineKind, offset: usize) {
        let Some(position) = self.inline_stack.iter().rposition(
            |builder| matches!(builder, InlineBuilder::Html { kind: open, .. } if *open == kind),
        ) else {
            return;
        };
        while self.inline_stack.len() > position + 1 {
            let builder = self.inline_stack.pop().expect("stack non-empty");
            self.finish_builder(builder, offset, offset);
        }
        let builder = self.inline_stack.pop().expect("matching builder");
        self.finish_builder(builder, offset, offset);
    }

    /// Feed raw inline HTML (`<b>`, `<kbd>`, `<img>`, `<br>`, …) into the
    /// inline builder stack.
    fn feed_inline_html(&mut self, source: &str, offset: usize) {
        let tokens = html::tokenize(source);
        let mut index = 0usize;
        while index < tokens.len() {
            // Still inside `<script>`/`<style>`/…: skip until its close tag.
            if let Some(hidden) = self.hidden_inline.clone() {
                match find_close_tag(&tokens[index..], &hidden) {
                    Some(position) => {
                        self.hidden_inline = None;
                        index += position + 1;
                        continue;
                    }
                    None => return,
                }
            }
            let token = &tokens[index];
            index += 1;
            match token.kind {
                html::TokenKind::Text => {
                    if !token.raw.is_empty() {
                        self.push_inline(
                            Inline::Text(token.raw.to_owned().into_boxed_str()),
                            offset,
                        );
                    }
                }
                html::TokenKind::Open(name) => {
                    if !self.handle_open_html_tag(name, token, &tokens, &mut index, offset) {
                        return;
                    }
                }
                html::TokenKind::Close(name) => match html::inline_kind(name) {
                    Some(kind) => self.close_html_inline(kind, offset),
                    None => self
                        .push_inline(Inline::Text(token.raw.to_owned().into_boxed_str()), offset),
                },
            }
        }
    }

    /// Handle one opening inline HTML tag. Returns `false` when the rest of
    /// the token run is inside an unclosed hidden tag.
    fn handle_open_html_tag(
        &mut self,
        name: &str,
        token: &html::Token<'_>,
        tokens: &[html::Token<'_>],
        index: &mut usize,
        offset: usize,
    ) -> bool {
        if html::is_hidden_tag(name) {
            // Void tags (`<meta>`, `<link>`, `<base>`, `<embed>`) and
            // self-closing tags have no content to hide.
            if token.self_closing || html::is_void_tag(name) {
                return true;
            }
            // Hide only the content up to the matching close tag, then resume
            // with whatever follows (`<script>x</script>y` keeps `y`).
            match find_close_tag(&tokens[*index..], name) {
                Some(position) => *index += position + 1,
                None => {
                    self.hidden_inline = Some(name.to_ascii_lowercase());
                    return false;
                }
            }
            return true;
        }
        if name.eq_ignore_ascii_case("br") {
            self.push_inline(Inline::HardBreak, offset);
            return true;
        }
        if name.eq_ignore_ascii_case("img") {
            self.push_html_image(token, offset);
            return true;
        }
        match html::inline_kind(name) {
            Some(kind) => {
                let url = (kind == InlineKind::Link)
                    .then(|| token.attr("href"))
                    .flatten()
                    .map(html::decode_entities);
                self.start_inline(offset, |source_start, plain_start| InlineBuilder::Html {
                    kind,
                    url,
                    children: Vec::new(),
                    source_start,
                    plain_start,
                });
            }
            // Unknown tags stay visible as text rather than being silently dropped.
            None => self.push_inline(Inline::Text(token.raw.to_owned().into_boxed_str()), offset),
        }
        true
    }

    fn push_html_image(&mut self, token: &html::Token<'_>, offset: usize) {
        if let Some(inline) = image_inline(token) {
            self.push_inline(inline, offset);
        }
    }

    /// Handle one raw HTML block (`HtmlBlock` leaf).
    fn finish_html_block(
        &mut self,
        text: String,
        start_line: usize,
        end_line: usize,
        range: Range<usize>,
    ) {
        match html::classify_block(&text) {
            HtmlBlock::Hidden => self.finish_hidden_html_block(&text, start_line, end_line),
            HtmlBlock::Details(start) => {
                self.finish_details_html_block(start, start_line, end_line, range);
            }
            HtmlBlock::DetailsClose => self.finish_details_close(end_line, range.end),
            HtmlBlock::Heading { level, inner } => {
                let inlines = self.parse_inline_fragment(&inner);
                let slug = slugify(&flatten_text(&inlines));
                let id = self.take_id();
                let block = Block::new(
                    id,
                    BlockKind::Heading {
                        level,
                        inlines,
                        slug,
                    },
                    start_line,
                    end_line,
                );
                self.record_block_source(id, range, SourceSpanMap::default());
                self.push_block(block);
            }
            HtmlBlock::Rule => {
                let id = self.take_id();
                let block = Block::new(id, BlockKind::Rule, start_line, start_line);
                self.record_block_source(id, range, SourceSpanMap::default());
                self.push_block(block);
            }
            HtmlBlock::Wrapper {
                align,
                inner,
                complete,
            } => {
                if !complete {
                    self.align_stack.push(align);
                }
                // Every re-parse of HTML content must consume one level of the
                // depth budget; otherwise deep `<div>`/`<center>` nesting would
                // recurse without bound.
                let blocks = self.import_markdown(&inner, self.depth.saturating_add(1), align);
                for block in blocks {
                    self.push_block(block);
                }
            }
            HtmlBlock::AlignClose => {
                if self.align_stack.len() > 1 {
                    self.align_stack.pop();
                }
            }
            HtmlBlock::Raw => self.finish_raw_html_block(text, start_line, end_line, range),
        }
    }

    fn finish_hidden_html_block(&mut self, text: &str, start_line: usize, end_line: usize) {
        // The hidden element's own content is dropped, but text after its
        // closing tag in the same raw block stays visible (`<script>x</script>y`).
        let Some(rest) = html::hidden_block_remainder(text) else {
            return;
        };
        let inlines = self.parse_inline_fragment(&rest);
        if inlines.is_empty() {
            return;
        }
        let id = self.take_id();
        let block = Block::new(
            id,
            BlockKind::Paragraph {
                inlines,
                align: self.current_align(),
            },
            start_line,
            end_line,
        );
        self.record_block_source(id, 0..0, SourceSpanMap::default());
        self.push_block(block);
    }

    fn finish_details_html_block(
        &mut self,
        start: DetailsStart,
        start_line: usize,
        end_line: usize,
        range: Range<usize>,
    ) {
        let DetailsStart {
            open,
            summary,
            complete,
            inner,
            ..
        } = start;
        let summary = self.parse_inline_fragment(&summary);
        let blocks = self.import_markdown(&inner, self.depth.saturating_add(1), Align::None);
        if complete {
            self.push_details_block(summary, blocks, open, start_line, end_line, range);
        } else {
            self.stack.push(Frame::Details {
                summary,
                blocks,
                open,
                start_line,
                start_offset: range.start,
            });
        }
    }

    fn finish_details_close(&mut self, end_line: usize, end_exclusive: usize) {
        // Only close an actually open `<details>`. A stray `</details>` (e.g.
        // inside a quote or list item) must not pop the enclosing container frame.
        if !matches!(self.stack.last(), Some(Frame::Details { .. })) {
            return;
        }
        if let Some(Frame::Details {
            summary,
            blocks,
            open,
            start_line,
            start_offset,
        }) = self.stack.pop()
        {
            self.push_details_block(
                summary,
                blocks,
                open,
                start_line,
                end_line,
                start_offset..end_exclusive,
            );
        }
    }

    fn finish_raw_html_block(
        &mut self,
        text: String,
        start_line: usize,
        end_line: usize,
        range: Range<usize>,
    ) {
        // A standalone `<img>` is too common to leave as text: parse it back
        // through the inline HTML path so the image renders.
        let trimmed = text.trim_start();
        if trimmed
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<img"))
        {
            let tokens = html::tokenize(&text);
            let image = tokens.iter().find_map(|token| {
                matches!(token.kind, html::TokenKind::Open(name) if name.eq_ignore_ascii_case("img"))
                    .then(|| image_inline(token))
                    .flatten()
            });
            if let Some(inline) = image {
                let id = self.take_id();
                let block = Block::new(
                    id,
                    BlockKind::Paragraph {
                        inlines: vec![inline],
                        align: self.current_align(),
                    },
                    start_line,
                    end_line,
                );
                self.record_block_source(id, range, SourceSpanMap::default());
                self.push_block(block);
                return;
            }
        }
        let id = self.take_id();
        let block = Block::new(id, BlockKind::RawHtml { text }, start_line, end_line);
        self.record_block_source(id, range, SourceSpanMap::default());
        self.push_block(block);
    }

    /// Parse inline-ish HTML/Markdown (summary text, `<p>` content) into the
    /// flattened inline representation.
    fn parse_inline_fragment(&mut self, text: &str) -> Vec<Inline> {
        if text.trim().is_empty() {
            return Vec::new();
        }
        if self.depth >= MAX_HTML_DEPTH {
            return vec![Inline::Text(html::decode_entities(text).into_boxed_str())];
        }
        let document = Document::parse_inner(
            text,
            self.depth.saturating_add(1),
            self.current_align(),
            None,
        );
        for block in document.blocks {
            match block.kind {
                BlockKind::Heading { inlines, .. } | BlockKind::Paragraph { inlines, .. } => {
                    return inlines;
                }
                BlockKind::RawHtml { text } if !text.trim().is_empty() => {
                    return vec![Inline::Text(text.into_boxed_str())];
                }
                _ => {}
            }
        }
        vec![Inline::Text(html::decode_entities(text).into_boxed_str())]
    }

    /// Parse nested Markdown and renumber its block ids so they stay unique and
    /// dense within the outer document (the height cache is keyed by id).
    fn import_markdown(&mut self, markdown: &str, depth: u8, align: Align) -> Vec<Block> {
        if depth > MAX_HTML_DEPTH || markdown.trim().is_empty() {
            return Vec::new();
        }
        let mut blocks = Document::parse_inner(markdown, depth, align, None).blocks;
        self.renumber(&mut blocks);
        blocks
    }

    fn renumber(&mut self, blocks: &mut [Block]) {
        for block in blocks {
            block.id = self.take_id();
            self.record_block_source(block.id, 0..0, SourceSpanMap::default());
            match &mut block.kind {
                BlockKind::List { items, .. } => {
                    for item in items {
                        self.renumber(&mut item.blocks);
                    }
                }
                BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                    self.renumber(blocks);
                }
                _ => {}
            }
        }
    }

    fn push_inline(&mut self, inline: Inline, offset: usize) {
        if let Some(builder) = self.inline_stack.last_mut() {
            builder.children_mut().push(inline);
        } else {
            self.ensure_leaf(offset);
            if let Some(leaf) = self.leaf.as_mut() {
                leaf.inlines.push(inline);
            }
        }
    }

    fn push_block(&mut self, block: Block) {
        match self.stack.last_mut() {
            Some(Frame::Quote { blocks, .. })
            | Some(Frame::Item { blocks, .. })
            | Some(Frame::Footnote { blocks, .. })
            | Some(Frame::Details { blocks, .. }) => blocks.push(block),
            Some(_) => {} // Table / List frames do not directly hold blocks.
            None => self.root.push(block),
        }
    }

    fn finish(mut self) -> Document {
        // Byte offset of the last character (not `line_starts.len()`, which is
        // a count and unrelated to the file length).
        let end = self.text_len.saturating_sub(1);
        let end_exclusive = self.text_len;
        // Unclosed inline HTML is auto-closed so its text is not lost.
        while let Some(builder) = self.inline_stack.pop() {
            self.finish_builder(builder, end, end_exclusive);
        }
        self.close_leaf(end, end_exclusive);
        // Unwind any container frames that are still open (an unterminated
        // `<details>`, or a document that ends inside a quote/list/footnote) so
        // the collected content always ends up in the document.
        self.flush_unclosed_frames(end, end_exclusive);
        debug_assert!(self.inline_stack.is_empty());
        debug_assert!(self.leaf.is_none());
        debug_assert!(self.stack.is_empty());
        finish_document(
            std::mem::take(&mut self.root),
            std::mem::take(&mut self.footnotes),
            &self.footnote_numbers,
            &mut self.next_footnote,
            &mut self.next_id,
            std::mem::take(&mut self.block_source_ranges),
            std::mem::take(&mut self.block_source_maps),
        )
    }

    /// Pop every remaining container frame, innermost first, turning it into a
    /// block pushed into its parent.
    fn flush_unclosed_frames(&mut self, offset: usize, end_exclusive: usize) {
        let end_line = line_of(self.line_starts, offset);
        while let Some(frame) = self.stack.pop() {
            self.finish_frame(frame, end_line, end_exclusive, false);
        }
    }

    fn finish_frame(
        &mut self,
        frame: Frame,
        end_line: usize,
        end_exclusive: usize,
        assert_item_in_list: bool,
    ) {
        match frame {
            Frame::Details {
                summary,
                blocks,
                open,
                start_line,
                start_offset,
            } => self.push_details_block(
                summary,
                blocks,
                open,
                start_line,
                end_line,
                start_offset..end_exclusive,
            ),
            Frame::Quote {
                kind,
                blocks,
                start_line,
                start_offset,
            } => {
                let id = self.take_id();
                let block = Block::new(id, BlockKind::Quote { kind, blocks }, start_line, end_line);
                self.record_block_source(id, start_offset..end_exclusive, SourceSpanMap::default());
                self.set_leading_prefix(&block, start_offset);
                self.push_block(block);
            }
            Frame::List {
                ordered,
                start,
                items,
                start_line,
                start_offset,
            } => {
                let id = self.take_id();
                let block = Block::new(
                    id,
                    BlockKind::List {
                        ordered,
                        start,
                        items,
                    },
                    start_line,
                    end_line,
                );
                self.record_block_source(id, start_offset..end_exclusive, SourceSpanMap::default());
                self.push_block(block);
            }
            Frame::Item {
                blocks,
                checked,
                task_offset,
                start_offset,
            } => {
                if let Some(first_block) = blocks.first() {
                    self.set_leading_prefix(first_block, start_offset);
                }
                let item = ListItem {
                    blocks,
                    checked,
                    task_offset,
                };
                if let Some(Frame::List { items, .. }) = self.stack.last_mut() {
                    items.push(item);
                } else {
                    // Not inside a list (malformed nesting): keep the item's
                    // content instead of dropping it.
                    debug_assert!(!assert_item_in_list, "Item outside List");
                    for block in item.blocks {
                        self.push_block(block);
                    }
                }
            }
            Frame::Table {
                alignments,
                header,
                rows,
                start_line,
                start_offset,
                map,
                ..
            } => {
                let id = self.take_id();
                let block = Block::new(
                    id,
                    BlockKind::Table {
                        alignments,
                        header,
                        rows,
                    },
                    start_line,
                    end_line,
                );
                self.record_block_source(id, start_offset..end_exclusive, map);
                self.push_block(block);
            }
            Frame::Footnote { name, blocks } => {
                self.footnotes.push(Footnote {
                    name,
                    number: 0, // assigned in `finish_document`
                    blocks,
                });
            }
        }
    }
}

fn code_block_kind(lang: String, filename: Option<String>, text: String) -> BlockKind {
    if lang.eq_ignore_ascii_case("math") || lang.eq_ignore_ascii_case("latex") {
        BlockKind::MathBlock { tex: text }
    } else if lang.eq_ignore_ascii_case("mermaid") {
        BlockKind::Mermaid { source: text }
    } else {
        BlockKind::CodeBlock {
            lang,
            filename,
            text,
        }
    }
}

fn find_close_tag(tokens: &[html::Token<'_>], name: &str) -> Option<usize> {
    tokens.iter().position(|token| {
        matches!(token.kind, html::TokenKind::Close(close) if close.eq_ignore_ascii_case(name))
    })
}

fn finish_document(
    mut root: Vec<Block>,
    mut footnotes: Vec<Footnote>,
    footnote_numbers: &HashMap<String, usize>,
    next_footnote: &mut usize,
    next_id: &mut usize,
    mut block_source_ranges: Vec<Range<usize>>,
    mut block_source_maps: Vec<SourceSpanMap>,
) -> Document {
    let mut used_slugs = HashMap::new();
    dedupe_slugs(&mut root, &mut used_slugs);

    let footnote_targets = append_footnote_section(
        &mut root,
        &mut footnotes,
        footnote_numbers,
        next_footnote,
        next_id,
        &mut used_slugs,
    );

    if block_source_ranges.len() < *next_id {
        block_source_ranges.resize(*next_id, 0..0);
    }
    if block_source_maps.len() < *next_id {
        block_source_maps.resize_with(*next_id, SourceSpanMap::default);
    }
    for map in &mut block_source_maps {
        map.compact();
    }
    block_source_ranges.shrink_to_fit();
    block_source_maps.shrink_to_fit();

    // Drop the over-allocation left behind by the incremental builders
    // (`Vec` doubles its capacity; the AST is immutable afterwards).
    // The footnote definitions stay in `Document::footnotes` *and* are cloned
    // into the appended section above, so both copies need compacting.
    for def in footnotes.iter_mut() {
        compact_blocks(&mut def.blocks);
    }
    footnotes.shrink_to_fit();
    compact_blocks(&mut root);

    let outline = build_outline(&root);
    let block_count = count_blocks(&root);
    let has_code = has_code_blocks(&root);

    Document {
        blocks: root,
        footnotes,
        footnote_targets,
        outline,
        block_count,
        has_code,
        block_source_ranges,
        block_source_maps,
    }
}

fn append_footnote_section(
    root: &mut Vec<Block>,
    footnotes: &mut [Footnote],
    footnote_numbers: &HashMap<String, usize>,
    next_footnote: &mut usize,
    next_id: &mut usize,
    used_slugs: &mut HashMap<String, usize>,
) -> Vec<(usize, usize)> {
    for def in footnotes.iter_mut() {
        match footnote_numbers.get(&def.name.to_lowercase()) {
            Some(number) => def.number = *number,
            None => {
                *next_footnote += 1;
                def.number = *next_footnote;
            }
        }
    }
    footnotes.sort_by_key(|def| def.number);

    let mut footnote_targets = Vec::new();
    if footnotes.is_empty() {
        return footnote_targets;
    }
    let slug = dedupe_slug("脚注", used_slugs);
    root.push(Block::new(
        *next_id,
        BlockKind::Heading {
            level: 2,
            inlines: vec![Inline::Text("脚注".into())],
            slug,
        },
        0,
        0,
    ));
    *next_id += 1;
    for def in footnotes.iter() {
        let index = root.len();
        root.push(Block::new(
            *next_id,
            BlockKind::List {
                ordered: true,
                start: def.number as u64,
                items: vec![ListItem {
                    blocks: def.blocks.clone(),
                    checked: None,
                    task_offset: None,
                }],
            },
            0,
            0,
        ));
        *next_id += 1;
        footnote_targets.push((def.number, index));
    }
    footnote_targets
}

fn build_outline(root: &[Block]) -> Vec<OutlineItem> {
    let mut outline = Vec::new();
    for (index, block) in root.iter().enumerate() {
        if let BlockKind::Heading {
            level,
            inlines,
            slug,
        } = &block.kind
        {
            outline.push(OutlineItem {
                level: *level,
                text: flatten_text(inlines),
                slug: slug.clone(),
                block: index,
            });
        }
    }
    outline.shrink_to_fit();
    outline
}

/// Whether any block (at any nesting depth) is a code block.
fn has_code_blocks(blocks: &[Block]) -> bool {
    for block in blocks {
        match &block.kind {
            BlockKind::CodeBlock { .. } => return true,
            BlockKind::List { items, .. } => {
                if items.iter().any(|item| has_code_blocks(&item.blocks)) {
                    return true;
                }
            }
            BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. }
                if has_code_blocks(blocks) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Recursively drop `Vec` capacity slack so a parsed document holds only the
/// memory it actually needs. The AST is immutable after [`Document::parse`],
/// so this is the last chance to release the incremental builders' headroom.
fn compact_blocks(blocks: &mut Vec<Block>) {
    for block in blocks.iter_mut() {
        match &mut block.kind {
            BlockKind::Heading { inlines, .. } => compact_inlines(inlines),
            BlockKind::Paragraph { inlines, .. } => compact_inlines(inlines),
            BlockKind::List { items, .. } => {
                for item in items.iter_mut() {
                    compact_blocks(&mut item.blocks);
                }
                items.shrink_to_fit();
            }
            BlockKind::Quote { blocks, .. } => compact_blocks(blocks),
            BlockKind::Details {
                summary, blocks, ..
            } => {
                compact_inlines(summary);
                compact_blocks(blocks);
            }
            BlockKind::Table {
                alignments,
                header,
                rows,
            } => {
                alignments.shrink_to_fit();
                for row in header.iter_mut().chain(rows.iter_mut()) {
                    for cell in row.iter_mut() {
                        compact_inlines(cell);
                    }
                    row.shrink_to_fit();
                }
                header.shrink_to_fit();
                rows.shrink_to_fit();
            }
            BlockKind::CodeBlock { text, .. } => text.shrink_to_fit(),
            BlockKind::MathBlock { tex } => tex.shrink_to_fit(),
            BlockKind::Mermaid { source } => source.shrink_to_fit(),
            BlockKind::RawHtml { text } => text.shrink_to_fit(),
            BlockKind::Rule => {}
        }
    }
    blocks.shrink_to_fit();
}

fn compact_inlines(inlines: &mut Vec<Inline>) {
    // Heap payloads are exact-sized (`Box<str>` / `Box<[Inline]>`) and were
    // created through `into_boxed_str` / `into_boxed_slice`, so only the
    // owning `Vec` of a heading / paragraph / table cell can still have
    // capacity slack.
    inlines.shrink_to_fit();
}

/// Recursively count every block (including nested list/quote/details
/// children; table cells are *not* blocks).
fn count_blocks(blocks: &[Block]) -> usize {
    let mut total = 0;
    for block in blocks {
        total += 1;
        match &block.kind {
            BlockKind::List { items, .. } => {
                for item in items {
                    total += count_blocks(&item.blocks);
                }
            }
            BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                total += count_blocks(blocks);
            }
            _ => {}
        }
    }
    total
}

/// GitHub-style unique anchor slug: the first occurrence keeps its slug and
/// later duplicates become `slug-1`, `slug-2`, …
///
/// `used` remembers the last tried suffix per base slug, so a document with
/// thousands of identical headings stays O(n) instead of rescanning suffixes.
pub(crate) fn dedupe_slug(base: &str, used: &mut HashMap<String, usize>) -> String {
    if !used.contains_key(base) {
        used.insert(base.to_owned(), 0);
        return base.to_owned();
    }
    let mut counter = *used.get(base).expect("present");
    loop {
        counter += 1;
        let candidate = format!("{base}-{counter}");
        if !used.contains_key(&candidate) {
            used.insert(base.to_owned(), counter);
            used.insert(candidate.clone(), 0);
            return candidate;
        }
    }
}

fn dedupe_slugs(blocks: &mut [Block], used: &mut HashMap<String, usize>) {
    for block in blocks {
        match &mut block.kind {
            BlockKind::Heading { slug, .. } => {
                let base = slug.clone();
                *slug = dedupe_slug(&base, used);
            }
            BlockKind::List { items, .. } => {
                for item in items {
                    dedupe_slugs(&mut item.blocks, used);
                }
            }
            BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                dedupe_slugs(blocks, used);
            }
            _ => {}
        }
    }
}

impl InlineBuilder {
    fn spans(&self) -> (usize, usize) {
        match self {
            InlineBuilder::Strong {
                source_start,
                plain_start,
                ..
            }
            | InlineBuilder::Emphasis {
                source_start,
                plain_start,
                ..
            }
            | InlineBuilder::Strikethrough {
                source_start,
                plain_start,
                ..
            }
            | InlineBuilder::Link {
                source_start,
                plain_start,
                ..
            }
            | InlineBuilder::Image {
                source_start,
                plain_start,
                ..
            }
            | InlineBuilder::Html {
                source_start,
                plain_start,
                ..
            } => (*source_start, *plain_start),
        }
    }

    fn children_mut(&mut self) -> &mut Vec<Inline> {
        match self {
            InlineBuilder::Strong { children, .. }
            | InlineBuilder::Emphasis { children, .. }
            | InlineBuilder::Strikethrough { children, .. }
            | InlineBuilder::Link { children, .. }
            | InlineBuilder::Image { children, .. }
            | InlineBuilder::Html { children, .. } => children,
        }
    }

    fn into_inline(self) -> Inline {
        match self {
            InlineBuilder::Strong { children, .. } => Inline::Strong(children.into_boxed_slice()),
            InlineBuilder::Emphasis { children, .. } => {
                Inline::Emphasis(children.into_boxed_slice())
            }
            InlineBuilder::Strikethrough { children, .. } => {
                Inline::Strikethrough(children.into_boxed_slice())
            }
            InlineBuilder::Link {
                url,
                title,
                children,
                ..
            } => Inline::Link(Box::new(LinkInline {
                url: url.into_boxed_str(),
                title: title.into_boxed_str(),
                children: children.into_boxed_slice(),
            })),
            InlineBuilder::Image {
                url,
                title,
                children,
                ..
            } => Inline::Image(Box::new(ImageInline {
                alt: flatten_text(&children).into_boxed_str(),
                url: url.into_boxed_str(),
                title: title.into_boxed_str(),
                width: None,
                height: None,
            })),
            InlineBuilder::Html {
                kind,
                url,
                children,
                ..
            } => match kind {
                InlineKind::Bold => Inline::Strong(children.into_boxed_slice()),
                InlineKind::Italic => Inline::Emphasis(children.into_boxed_slice()),
                InlineKind::Strike => Inline::Strikethrough(children.into_boxed_slice()),
                InlineKind::Code => Inline::Code(flatten_text(&children).into_boxed_str()),
                InlineKind::Kbd => Inline::Kbd(children.into_boxed_slice()),
                InlineKind::Sup => Inline::Superscript(children.into_boxed_slice()),
                InlineKind::Sub => Inline::Subscript(children.into_boxed_slice()),
                InlineKind::Link => Inline::Link(Box::new(LinkInline {
                    url: url.unwrap_or_default().into_boxed_str(),
                    title: "".into(),
                    children: children.into_boxed_slice(),
                })),
            },
        }
    }
}

fn align_from(a: pulldown_cmark::Alignment) -> Align {
    match a {
        pulldown_cmark::Alignment::None => Align::None,
        pulldown_cmark::Alignment::Left => Align::Left,
        pulldown_cmark::Alignment::Center => Align::Center,
        pulldown_cmark::Alignment::Right => Align::Right,
    }
}

fn alert_kind(kind: Option<BlockQuoteKind>) -> AlertKind {
    match kind {
        None => AlertKind::Plain,
        Some(BlockQuoteKind::Note) => AlertKind::Note,
        Some(BlockQuoteKind::Tip) => AlertKind::Tip,
        Some(BlockQuoteKind::Important) => AlertKind::Important,
        Some(BlockQuoteKind::Warning) => AlertKind::Warning,
        Some(BlockQuoteKind::Caution) => AlertKind::Caution,
    }
}

/// GitHub-style heading anchor slug.
pub(crate) fn slugify(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        } else if ch.is_whitespace() {
            out.push('-');
        }
    }
    out
}

/// Build an [`Inline::Image`] from an `<img>` token (shared by inline HTML and
/// standalone HTML blocks).
fn image_inline(token: &html::Token<'_>) -> Option<Inline> {
    let url = token.attr("src").map(html::decode_entities)?;
    let alt = token
        .attr("alt")
        .map(html::decode_entities)
        .unwrap_or_default();
    let width = token
        .attr("width")
        .and_then(html::parse_length)
        .map(|value| value.round().max(1.0) as u32);
    let height = token
        .attr("height")
        .and_then(html::parse_length)
        .map(|value| value.round().max(1.0) as u32);
    Some(Inline::Image(Box::new(ImageInline {
        url: url.into_boxed_str(),
        title: "".into(),
        alt: alt.into_boxed_str(),
        width,
        height,
    })))
}

/// Flatten nested inline elements into their visible text (used for image alt
/// text and heading slugs).
pub(super) fn flatten_text(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            Inline::Text(t) | Inline::Code(t) | Inline::RawHtml(t) => out.push_str(t),
            Inline::Strong(children)
            | Inline::Emphasis(children)
            | Inline::Strikethrough(children)
            | Inline::Kbd(children)
            | Inline::Superscript(children)
            | Inline::Subscript(children) => out.push_str(&flatten_text(children)),
            Inline::Link(link) => out.push_str(&flatten_text(&link.children)),
            Inline::Image(image) => out.push_str(&image.alt),
            Inline::Math(math) => out.push_str(&math.tex),
            Inline::FootnoteReference(reference) => out.push_str(&reference.number.to_string()),
            Inline::SoftBreak | Inline::HardBreak => out.push(' '),
        }
    }
    out
}
