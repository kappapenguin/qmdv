//! Markdown (GFM) document model built on top of `pulldown-cmark`.
//!
//! The model is a lightweight, owned AST that is intentionally easy to extend
//! in later phases (tables, math, mermaid, etc.). It records, for every block,
//! the 1-based source line range it came from and a stable, dense `id` that the
//! renderer uses as a height-cache key.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::html::{self, DetailsStart, HtmlBlock, InlineKind, MAX_HTML_DEPTH};

/// A parsed Markdown document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
    /// Footnote definitions in reference order.
    pub footnotes: Vec<Footnote>,
    /// `(number, top-level block index)` of each definition rendered at the end
    /// of [`Document::blocks`]; used to scroll a footnote reference to it.
    pub footnote_targets: Vec<(usize, usize)>,
    /// Top-level headings in document order, built once at parse time so the
    /// per-frame outline/heading queries never rescan (or clone) the AST.
    pub outline: Vec<OutlineItem>,
    /// Number of block slots (`Block` ids) in the whole tree. Kept as an O(1)
    /// cache key for the renderer's height cache.
    pub block_count: usize,
    /// Whether the document contains at least one fenced/indented code block
    /// that the renderer may want to syntax-highlight.
    pub has_code: bool,
}

/// A GFM footnote definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Footnote {
    pub name: String,
    /// 1-based number assigned in order of first reference.
    pub number: usize,
    pub blocks: Vec<Block>,
}

/// A heading extracted from the document, for the table of contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub level: u8,
    pub text: String,
    pub slug: String,
    /// Index into [`Document::blocks`].
    pub block: usize,
}

/// A block-level element together with its 1-based source line range
/// (inclusive on both ends).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Stable dense identifier assigned in parse order. Renderers may use it
    /// to index per-block caches.
    pub id: usize,
    pub kind: BlockKind,
    pub start_line: usize,
    pub end_line: usize,
}

impl Block {
    fn new(id: usize, kind: BlockKind, start_line: usize, end_line: usize) -> Self {
        Self {
            id,
            kind,
            start_line,
            end_line,
        }
    }
}

/// Block-level element kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    Heading {
        level: u8,
        inlines: Vec<Inline>,
        /// GitHub-style anchor slug (explicit `{#id}` when present).
        slug: String,
    },
    Paragraph {
        inlines: Vec<Inline>,
        /// Horizontal alignment (from `<p align>` / `<div align>` / `<center>`).
        align: Align,
    },
    /// A list. `ordered` is `true` for numbered lists; `start` is the number
    /// of the first item. Nesting is expressed by placing a
    /// [`BlockKind::List`] inside an item's `blocks`.
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Quote {
        kind: AlertKind,
        blocks: Vec<Block>,
    },
    CodeBlock {
        /// Language from the fence info string (empty when unspecified).
        lang: String,
        /// Optional file name from the fence info string
        /// (```` ```rust:src/main.rs ````, `title="…"`, `[Makefile]`, …).
        filename: Option<String>,
        text: String,
    },
    /// A display-math code fence (```` ```math ```` / ```` ```latex ````).
    MathBlock {
        tex: String,
    },
    /// A Mermaid diagram fence (```` ```mermaid ````). The source is rendered by
    /// `qmdv-render`; the raw text is also used for search projection.
    Mermaid {
        source: String,
    },
    Rule,
    /// Raw HTML kept as text (rendered verbatim later).
    RawHtml {
        text: String,
    },
    /// A GFM table (rendered in a later phase; the structure is preserved).
    Table {
        alignments: Vec<Align>,
        /// Header rows (GFM has a single one, but the shape is general).
        header: Vec<Vec<Vec<Inline>>>,
        rows: Vec<Vec<Vec<Inline>>>,
    },
    /// A `<details>` / `<summary>` disclosure block.
    Details {
        /// Summary line content (empty when the tag has no summary).
        summary: Vec<Inline>,
        /// Content revealed when the block is open.
        blocks: Vec<Block>,
        /// Whether the block starts open (`<details open>`).
        open: bool,
    },
}

/// A single list item (block-level content + optional task checkbox).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub blocks: Vec<Block>,
    pub checked: Option<bool>,
}

/// Table column alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

/// GitHub Alerts (`> [!NOTE]` …) block-quote flavor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlertKind {
    #[default]
    Plain,
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl AlertKind {
    /// Whether this quote is a GitHub alert.
    pub fn is_alert(self) -> bool {
        self != AlertKind::Plain
    }

    /// Upper-case title shown in the alert header (empty for plain quotes).
    pub fn label(self) -> &'static str {
        match self {
            AlertKind::Plain => "",
            AlertKind::Note => "NOTE",
            AlertKind::Tip => "TIP",
            AlertKind::Important => "IMPORTANT",
            AlertKind::Warning => "WARNING",
            AlertKind::Caution => "CAUTION",
        }
    }
}

/// Payload of [`Inline::Link`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkInline {
    pub url: Box<str>,
    pub title: Box<str>,
    pub children: Box<[Inline]>,
}

/// Payload of [`Inline::Image`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInline {
    pub url: Box<str>,
    pub title: Box<str>,
    pub alt: Box<str>,
    /// Explicit display width from HTML `<img width>` (CSS pixels).
    pub width: Option<u32>,
    /// Explicit display height from HTML `<img height>` (CSS pixels).
    pub height: Option<u32>,
}

/// Payload of [`Inline::Math`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MathInline {
    pub display: bool,
    /// Raw LaTeX source.
    pub tex: Box<str>,
}

/// Payload of [`Inline::FootnoteReference`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FootnoteRefInline {
    pub name: Box<str>,
    /// Assigned in first-reference order.
    pub number: usize,
}

/// Inline-level element kinds.
///
/// The enum is kept at 24 bytes (`size_of`) so a document's inline AST stays
/// small; every heap payload is boxed and children are stored as exact-sized
/// slices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(Box<str>),
    Strong(Box<[Inline]>),
    Emphasis(Box<[Inline]>),
    Strikethrough(Box<[Inline]>),
    Code(Box<str>),
    Link(Box<LinkInline>),
    Image(Box<ImageInline>),
    SoftBreak,
    HardBreak,
    /// `<kbd>…</kbd>` keycap.
    Kbd(Box<[Inline]>),
    /// `<sup>…</sup>`.
    Superscript(Box<[Inline]>),
    /// `<sub>…</sub>`.
    Subscript(Box<[Inline]>),
    /// Inline / display math (`$…$` or `$$…$$`). `tex` is the raw LaTeX.
    Math(Box<MathInline>),
    /// A `[^label]` reference. `number` is assigned in first-reference order.
    FootnoteReference(Box<FootnoteRefInline>),
    /// Raw inline HTML kept as text.
    RawHtml(Box<str>),
}

impl Document {
    /// Parse Markdown (GFM subset: tables, strikethrough, task lists, alerts)
    /// into a [`Document`].
    pub fn parse(markdown: &str) -> Document {
        Self::parse_inner(markdown, 0, Align::None)
    }

    /// Parse with an HTML nesting depth and an inherited paragraph alignment.
    ///
    /// HTML content (`<details>`, `<div align>`, …) is re-parsed through this
    /// entry point; `depth` is capped by `MAX_HTML_DEPTH` so hostile deeply
    /// nested documents cannot recurse without bound.
    pub(crate) fn parse_inner(markdown: &str, depth: u8, align: Align) -> Document {
        let mut options = Options::empty();
        options.insert(Options::ENABLE_TABLES);
        options.insert(Options::ENABLE_STRIKETHROUGH);
        options.insert(Options::ENABLE_TASKLISTS);
        options.insert(Options::ENABLE_FOOTNOTES);
        options.insert(Options::ENABLE_GFM);
        options.insert(Options::ENABLE_MATH);

        let line_starts = line_starts(markdown);
        let mut parser = ParserState::new(&line_starts, markdown.len(), depth, align);

        for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
            parser.feed(event, range);
        }
        parser.finish()
    }

    /// Number of top-level headings (cheap; no allocation).
    pub fn heading_count(&self) -> usize {
        self.outline.len()
    }

    /// Top-level headings in document order (table of contents).
    ///
    /// Synthetic footnote headings are included, so the outline also lists the
    /// appended definition section. The outline is cached at parse time, so
    /// this is a zero-allocation borrow.
    pub fn outline(&self) -> &[OutlineItem] {
        &self.outline
    }

    /// Top-level block index of the heading whose anchor is `fragment`.
    ///
    /// Accepts a leading `#` and compares both the raw slug and its
    /// GitHub-normalized form (case-insensitive).
    pub fn find_heading(&self, fragment: &str) -> Option<usize> {
        let fragment = fragment.trim_start_matches('#');
        if fragment.is_empty() {
            return None;
        }
        let normalized = slugify(fragment);
        let lower = fragment.to_lowercase();
        self.outline
            .iter()
            .find(|item| {
                item.slug == fragment
                    || item.slug == normalized
                    || item.slug.to_lowercase() == lower
            })
            .map(|item| item.block)
    }

    /// Number of block slots in the whole tree (O(1) cached).
    pub fn block_slot_count(&self) -> usize {
        self.block_count
    }

    /// Top-level block index of the definition for footnote `number`.
    pub fn footnote_index(&self, number: usize) -> Option<usize> {
        self.footnote_targets
            .iter()
            .find(|(n, _)| *n == number)
            .map(|(_, index)| *index)
    }

    /// Toggle a `<details>` block by its stable [`Block::id`].
    ///
    /// Returns the new open state, or `None` when no block has that id.
    pub fn toggle_details(&mut self, id: usize) -> Option<bool> {
        fn walk(blocks: &mut [Block], id: usize) -> Option<bool> {
            for block in blocks {
                if block.id == id {
                    if let BlockKind::Details { open, .. } = &mut block.kind {
                        *open = !*open;
                        return Some(*open);
                    }
                    return None;
                }
                let state = match &mut block.kind {
                    BlockKind::List { items, .. } => {
                        let mut found = None;
                        for item in items {
                            if let Some(state) = walk(&mut item.blocks, id) {
                                found = Some(state);
                                break;
                            }
                        }
                        found
                    }
                    BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                        walk(blocks, id)
                    }
                    _ => None,
                };
                if state.is_some() {
                    return state;
                }
            }
            None
        }
        walk(&mut self.blocks, id)
    }

    /// Source text of the code block with the given stable [`Block::id`].
    ///
    /// Nested blocks inside lists, quotes and `<details>` are searched too.
    pub fn code_block_text(&self, id: usize) -> Option<&str> {
        fn walk(blocks: &[Block], id: usize) -> Option<&str> {
            for block in blocks {
                if block.id == id {
                    if let BlockKind::CodeBlock { text, .. } = &block.kind {
                        return Some(text.as_str());
                    }
                }
                let nested = match &block.kind {
                    BlockKind::List { items, .. } => {
                        items.iter().find_map(|item| walk(&item.blocks, id))
                    }
                    BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                        walk(blocks, id)
                    }
                    _ => None,
                };
                if nested.is_some() {
                    return nested;
                }
            }
            None
        }
        walk(&self.blocks, id)
    }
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
    /// Inherited paragraph alignment.
    align: Align,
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
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
        start_line: usize,
    },
    Item {
        blocks: Vec<Block>,
        checked: Option<bool>,
    },
    Table {
        alignments: Vec<Align>,
        header: Vec<Vec<Vec<Inline>>>,
        rows: Vec<Vec<Vec<Inline>>>,
        in_head: bool,
        start_line: usize,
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
    },
}

/// A nested inline element being collected.
enum InlineBuilder {
    Strong {
        children: Vec<Inline>,
    },
    Emphasis {
        children: Vec<Inline>,
    },
    Strikethrough {
        children: Vec<Inline>,
    },
    Link {
        url: String,
        title: String,
        children: Vec<Inline>,
    },
    Image {
        url: String,
        title: String,
        children: Vec<Inline>,
    },
    /// An inline HTML element (`<b>`, `<kbd>`, `<sup>`, `<a href>`, …).
    Html {
        kind: InlineKind,
        url: Option<String>,
        children: Vec<Inline>,
    },
}

struct ParserState<'a> {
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
}

impl<'a> ParserState<'a> {
    fn new(line_starts: &'a [usize], text_len: usize, depth: u8, align: Align) -> Self {
        Self {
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
        }
    }

    fn feed(&mut self, event: Event<'_>, range: Range<usize>) {
        let start = range.start;
        match event {
            Event::Start(tag) => self.start(tag, start),
            // The end offset points *past* the element; use its last byte so
            // `end_line` is inclusive.
            Event::End(tag) => self.end(tag, range.end.saturating_sub(1)),
            Event::Text(s) => {
                if matches!(
                    self.leaf.as_ref().map(|l| &l.kind),
                    Some(LeafKind::CodeBlock { .. })
                ) {
                    self.append_leaf_text(&s);
                } else if self.hidden_inline.is_some() {
                    // Inside <script>/<style>/…: drop the content.
                } else {
                    self.push_inline(Inline::Text(s.into_string().into_boxed_str()), start);
                }
            }
            Event::Code(s) => {
                if self.hidden_inline.is_none() {
                    self.push_inline(Inline::Code(s.into_string().into_boxed_str()), start);
                }
            }
            Event::Html(s) => {
                if matches!(
                    self.leaf.as_ref().map(|l| &l.kind),
                    Some(LeafKind::HtmlBlock)
                ) {
                    self.append_leaf_text(&s);
                } else {
                    self.feed_inline_html(&s, start);
                }
            }
            Event::InlineHtml(s) => self.feed_inline_html(&s, start),
            Event::SoftBreak => {
                if self.hidden_inline.is_none() {
                    self.push_inline(Inline::SoftBreak, start);
                }
            }
            Event::HardBreak => {
                if self.hidden_inline.is_none() {
                    self.push_inline(Inline::HardBreak, start);
                }
            }
            Event::Rule => {
                let line = line_of(self.line_starts, start);
                let id = self.take_id();
                self.push_block(Block::new(id, BlockKind::Rule, line, line));
            }
            Event::TaskListMarker(checked) => {
                if let Some(Frame::Item { checked: slot, .. }) = self.stack.last_mut() {
                    *slot = Some(checked);
                }
            }
            // Not produced with the options we enable, but keep the text so no
            // content is ever silently dropped.
            Event::FootnoteReference(s) => {
                let name = s.into_string();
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
                self.push_inline(
                    Inline::FootnoteReference(Box::new(FootnoteRefInline {
                        name: name.into_boxed_str(),
                        number,
                    })),
                    start,
                );
            }
            Event::InlineMath(s) => {
                if self.hidden_inline.is_none() {
                    self.push_inline(
                        Inline::Math(Box::new(MathInline {
                            display: false,
                            tex: s.into_string().into_boxed_str(),
                        })),
                        start,
                    );
                }
            }
            Event::DisplayMath(s) => {
                if self.hidden_inline.is_none() {
                    self.push_inline(
                        Inline::Math(Box::new(MathInline {
                            display: true,
                            tex: s.into_string().into_boxed_str(),
                        })),
                        start,
                    );
                }
            }
        }
    }

    fn take_id(&mut self) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn append_leaf_text(&mut self, s: &str) {
        if let Some(leaf) = self.leaf.as_mut() {
            leaf.text.push_str(s);
        }
    }

    fn start(&mut self, tag: Tag<'_>, offset: usize) {
        match tag {
            Tag::Paragraph => self.open_leaf(LeafKind::Paragraph, offset),
            Tag::Heading { level, id, .. } => {
                self.open_leaf(
                    LeafKind::Heading {
                        level: level as u8,
                        id: id.map(|s| s.into_string()),
                    },
                    offset,
                );
            }
            Tag::CodeBlock(kind) => {
                let (lang, filename) = match kind {
                    CodeBlockKind::Indented => (String::new(), None),
                    CodeBlockKind::Fenced(info) => parse_code_fence_info(&info),
                };
                self.open_leaf(LeafKind::CodeBlock { lang, filename }, offset);
            }
            Tag::HtmlBlock => self.open_leaf(LeafKind::HtmlBlock, offset),
            Tag::BlockQuote(kind) => {
                self.close_leaf(offset);
                self.stack.push(Frame::Quote {
                    kind: alert_kind(kind),
                    blocks: Vec::new(),
                    start_line: line_of(self.line_starts, offset),
                });
            }
            Tag::List(number) => {
                self.close_leaf(offset);
                self.stack.push(Frame::List {
                    ordered: number.is_some(),
                    start: number.unwrap_or(1),
                    items: Vec::new(),
                    start_line: line_of(self.line_starts, offset),
                });
            }
            Tag::Item => {
                self.close_leaf(offset);
                self.stack.push(Frame::Item {
                    blocks: Vec::new(),
                    checked: None,
                });
            }
            Tag::Table(alignments) => {
                self.close_leaf(offset);
                let alignments = alignments.into_iter().map(align_from).collect();
                self.stack.push(Frame::Table {
                    alignments,
                    header: Vec::new(),
                    rows: Vec::new(),
                    in_head: false,
                    start_line: line_of(self.line_starts, offset),
                });
            }
            Tag::TableHead => {
                self.close_leaf(offset);
                if let Some(Frame::Table {
                    header, in_head, ..
                }) = self.stack.last_mut()
                {
                    header.push(Vec::new());
                    *in_head = true;
                }
            }
            Tag::TableRow => {
                self.close_leaf(offset);
                if let Some(Frame::Table {
                    rows,
                    in_head,
                    header,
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
                }
            }
            Tag::TableCell => self.open_leaf(LeafKind::TableCell, offset),
            Tag::Emphasis => {
                self.ensure_leaf(offset);
                self.inline_stack.push(InlineBuilder::Emphasis {
                    children: Vec::new(),
                });
            }
            Tag::Strong => {
                self.ensure_leaf(offset);
                self.inline_stack.push(InlineBuilder::Strong {
                    children: Vec::new(),
                });
            }
            Tag::Strikethrough => {
                self.ensure_leaf(offset);
                self.inline_stack.push(InlineBuilder::Strikethrough {
                    children: Vec::new(),
                });
            }
            Tag::Link {
                dest_url, title, ..
            } => {
                self.ensure_leaf(offset);
                self.inline_stack.push(InlineBuilder::Link {
                    url: dest_url.into_string(),
                    title: title.into_string(),
                    children: Vec::new(),
                });
            }
            Tag::Image {
                dest_url, title, ..
            } => {
                self.ensure_leaf(offset);
                self.inline_stack.push(InlineBuilder::Image {
                    url: dest_url.into_string(),
                    title: title.into_string(),
                    children: Vec::new(),
                });
            }
            // Definition lists / metadata blocks are not enabled; ignore.
            Tag::FootnoteDefinition(name) => {
                self.close_leaf(offset);
                self.stack.push(Frame::Footnote {
                    name: name.into_string(),
                    blocks: Vec::new(),
                });
            }
            Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::MetadataBlock(_)
            | Tag::Superscript
            | Tag::Subscript => {}
        }
    }

    fn end(&mut self, tag: TagEnd, offset: usize) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::HtmlBlock => {
                self.close_leaf(offset);
            }
            TagEnd::TableCell => self.close_leaf(offset),
            TagEnd::BlockQuote(_) => {
                self.close_leaf(offset);
                self.close_unclosed_details(offset);
                let Some(frame) =
                    self.pop_frame("BlockQuote", |f| matches!(f, Frame::Quote { .. }))
                else {
                    return;
                };
                let (kind, blocks, start_line) = match frame {
                    Frame::Quote {
                        kind,
                        blocks,
                        start_line,
                    } => (kind, blocks, start_line),
                    _ => return,
                };
                let block = Block::new(
                    self.take_id(),
                    BlockKind::Quote { kind, blocks },
                    start_line,
                    line_of(self.line_starts, offset),
                );
                self.push_block(block);
            }
            TagEnd::List(_) => {
                self.close_leaf(offset);
                self.close_unclosed_details(offset);
                let Some(frame) = self.pop_frame("List", |f| matches!(f, Frame::List { .. }))
                else {
                    return;
                };
                let (ordered, start, items, start_line) = match frame {
                    Frame::List {
                        ordered,
                        start,
                        items,
                        start_line,
                    } => (ordered, start, items, start_line),
                    _ => return,
                };
                let block = Block::new(
                    self.take_id(),
                    BlockKind::List {
                        ordered,
                        start,
                        items,
                    },
                    start_line,
                    line_of(self.line_starts, offset),
                );
                self.push_block(block);
            }
            TagEnd::Item => {
                self.close_leaf(offset);
                self.close_unclosed_details(offset);
                let Some(frame) = self.pop_frame("Item", |f| matches!(f, Frame::Item { .. }))
                else {
                    return;
                };
                let (blocks, checked) = match frame {
                    Frame::Item {
                        blocks, checked, ..
                    } => (blocks, checked),
                    _ => return,
                };
                let item = ListItem { blocks, checked };
                if matches!(self.stack.last(), Some(Frame::List { .. })) {
                    if let Some(Frame::List { items, .. }) = self.stack.last_mut() {
                        items.push(item);
                    }
                } else {
                    // Not inside a list (malformed nesting): keep the item's
                    // content instead of dropping it.
                    debug_assert!(false, "Item outside List");
                    for block in item.blocks {
                        self.push_block(block);
                    }
                }
            }
            TagEnd::Table => {
                self.close_leaf(offset);
                self.close_unclosed_details(offset);
                let Some(frame) = self.pop_frame("Table", |f| matches!(f, Frame::Table { .. }))
                else {
                    return;
                };
                let (alignments, header, rows, start_line) = match frame {
                    Frame::Table {
                        alignments,
                        header,
                        rows,
                        start_line,
                        ..
                    } => (alignments, header, rows, start_line),
                    _ => return,
                };
                let block = Block::new(
                    self.take_id(),
                    BlockKind::Table {
                        alignments,
                        header,
                        rows,
                    },
                    start_line,
                    line_of(self.line_starts, offset),
                );
                self.push_block(block);
            }
            TagEnd::TableHead => {
                if let Some(Frame::Table { in_head, .. }) = self.stack.last_mut() {
                    *in_head = false;
                }
            }
            TagEnd::TableRow => {}
            TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Link
            | TagEnd::Image => self.close_inline(offset),
            TagEnd::FootnoteDefinition => {
                self.close_leaf(offset);
                self.close_unclosed_details(offset);
                let Some(frame) = self.pop_frame("FootnoteDefinition", |f| {
                    matches!(f, Frame::Footnote { .. })
                }) else {
                    return;
                };
                let (name, blocks) = match frame {
                    Frame::Footnote { name, blocks, .. } => (name, blocks),
                    _ => return,
                };
                self.footnotes.push(Footnote {
                    name,
                    number: 0, // assigned in `finish`
                    blocks,
                });
            }
            TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
            | TagEnd::MetadataBlock(_)
            | TagEnd::Superscript
            | TagEnd::Subscript => {}
        }
    }

    /// Open a leaf block, replacing any previous (unclosed) leaf.
    fn open_leaf(&mut self, kind: LeafKind, offset: usize) {
        self.leaf = Some(Leaf {
            kind,
            inlines: Vec::new(),
            text: String::new(),
            start_line: line_of(self.line_starts, offset),
            align: self.current_align(),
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
    fn close_unclosed_details(&mut self, offset: usize) {
        let end_line = line_of(self.line_starts, offset);
        while matches!(self.stack.last(), Some(Frame::Details { .. })) {
            let Some(Frame::Details {
                summary,
                blocks,
                open,
                start_line,
            }) = self.stack.pop()
            else {
                break;
            };
            let block = Block::new(
                self.take_id(),
                BlockKind::Details {
                    summary,
                    blocks,
                    open,
                },
                start_line,
                end_line,
            );
            self.push_block(block);
        }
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

    fn close_leaf(&mut self, offset: usize) {
        // Inline HTML/Markdown left open inside a paragraph, heading or table
        // cell must not swallow the following blocks. Close it here so a
        // `<b>foo` in one paragraph cannot keep `bar` of the next block inside
        // the same inline element (the text is kept in both cases).
        while let Some(builder) = self.inline_stack.pop() {
            self.finish_builder(builder, offset);
        }
        let Some(leaf) = self.leaf.take() else {
            return;
        };
        let end_line = line_of(self.line_starts, offset);
        if matches!(&leaf.kind, LeafKind::HtmlBlock) {
            self.finish_html_block(leaf.text, leaf.start_line, end_line);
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
            LeafKind::TableCell => {
                let inlines = leaf.inlines;
                if let Some(Frame::Table {
                    header,
                    rows,
                    in_head,
                    ..
                }) = self.stack.last_mut()
                {
                    let target = if *in_head {
                        header.last_mut()
                    } else {
                        rows.last_mut()
                    };
                    if let Some(row) = target {
                        row.push(inlines);
                    }
                }
                return;
            }
            LeafKind::CodeBlock { lang, filename } => {
                if lang.eq_ignore_ascii_case("math") || lang.eq_ignore_ascii_case("latex") {
                    BlockKind::MathBlock { tex: leaf.text }
                } else if lang.eq_ignore_ascii_case("mermaid") {
                    BlockKind::Mermaid { source: leaf.text }
                } else {
                    BlockKind::CodeBlock {
                        lang,
                        filename,
                        text: leaf.text,
                    }
                }
            }
            LeafKind::HtmlBlock => unreachable!("handled above"),
        };
        let block = Block::new(self.take_id(), kind, leaf.start_line, end_line);
        self.push_block(block);
    }

    fn close_inline(&mut self, offset: usize) {
        let Some(builder) = self.inline_stack.pop() else {
            return;
        };
        self.finish_builder(builder, offset);
    }

    fn finish_builder(&mut self, builder: InlineBuilder, offset: usize) {
        let inline = match builder {
            InlineBuilder::Strong { children } => Inline::Strong(children.into_boxed_slice()),
            InlineBuilder::Emphasis { children } => Inline::Emphasis(children.into_boxed_slice()),
            InlineBuilder::Strikethrough { children } => {
                Inline::Strikethrough(children.into_boxed_slice())
            }
            InlineBuilder::Link {
                url,
                title,
                children,
            } => Inline::Link(Box::new(LinkInline {
                url: url.into_boxed_str(),
                title: title.into_boxed_str(),
                children: children.into_boxed_slice(),
            })),
            InlineBuilder::Image {
                url,
                title,
                children,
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
        };
        if let Some(parent) = self.inline_stack.last_mut() {
            parent.children_mut().push(inline);
        } else {
            self.ensure_leaf(offset);
            if let Some(leaf) = self.leaf.as_mut() {
                leaf.inlines.push(inline);
            }
        }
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
            self.finish_builder(builder, offset);
        }
        let builder = self.inline_stack.pop().expect("matching builder");
        self.finish_builder(builder, offset);
    }

    /// Feed raw inline HTML (`<b>`, `<kbd>`, `<img>`, `<br>`, …) into the
    /// inline builder stack.
    fn feed_inline_html(&mut self, source: &str, offset: usize) {
        let tokens = html::tokenize(source);
        let mut index = 0usize;
        while index < tokens.len() {
            // Still inside `<script>`/`<style>`/…: skip until its close tag.
            if let Some(hidden) = self.hidden_inline.clone() {
                let close = tokens[index..].iter().position(|token| {
                    matches!(token.kind, html::TokenKind::Close(name) if name.eq_ignore_ascii_case(&hidden))
                });
                match close {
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
                    if html::is_hidden_tag(name) {
                        // Void tags (`<meta>`, `<link>`, `<base>`, `<embed>`)
                        // and self-closing tags have no content to hide; they
                        // must not suppress the rest of the document.
                        if token.self_closing || html::is_void_tag(name) {
                            continue;
                        }
                        // Hide only the content up to the matching close tag,
                        // then resume with whatever follows in this token run
                        // (`<script>x</script>y` keeps `y`).
                        let close = tokens[index..].iter().position(|token| {
                            matches!(token.kind, html::TokenKind::Close(close) if close.eq_ignore_ascii_case(name))
                        });
                        match close {
                            Some(position) => index += position + 1,
                            None => {
                                self.hidden_inline = Some(name.to_ascii_lowercase());
                                return;
                            }
                        }
                        continue;
                    }
                    if name.eq_ignore_ascii_case("br") {
                        self.push_inline(Inline::HardBreak, offset);
                        continue;
                    }
                    if name.eq_ignore_ascii_case("img") {
                        self.push_html_image(token, offset);
                        continue;
                    }
                    match html::inline_kind(name) {
                        Some(kind) => {
                            let url = (kind == InlineKind::Link)
                                .then(|| token.attr("href"))
                                .flatten()
                                .map(html::decode_entities);
                            self.ensure_leaf(offset);
                            self.inline_stack.push(InlineBuilder::Html {
                                kind,
                                url,
                                children: Vec::new(),
                            });
                        }
                        // Unknown tags stay visible as text rather than being
                        // silently dropped.
                        None => self.push_inline(
                            Inline::Text(token.raw.to_owned().into_boxed_str()),
                            offset,
                        ),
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

    fn push_html_image(&mut self, token: &html::Token<'_>, offset: usize) {
        if let Some(inline) = image_inline(token) {
            self.push_inline(inline, offset);
        }
    }

    /// Handle one raw HTML block (`HtmlBlock` leaf).
    fn finish_html_block(&mut self, text: String, start_line: usize, end_line: usize) {
        match html::classify_block(&text) {
            HtmlBlock::Hidden => {
                // The hidden element's own content is dropped, but text after
                // its closing tag in the same raw block stays visible
                // (`<script>x</script>y` shows `y`).
                if let Some(rest) = html::hidden_block_remainder(&text) {
                    let inlines = self.parse_inline_fragment(&rest);
                    if !inlines.is_empty() {
                        let block = Block::new(
                            self.take_id(),
                            BlockKind::Paragraph {
                                inlines,
                                align: self.current_align(),
                            },
                            start_line,
                            end_line,
                        );
                        self.push_block(block);
                    }
                }
            }
            HtmlBlock::Details(DetailsStart {
                open,
                summary,
                complete,
                inner,
                ..
            }) => {
                let summary = self.parse_inline_fragment(&summary);
                if complete {
                    let blocks =
                        self.import_markdown(&inner, self.depth.saturating_add(1), Align::None);
                    let block = Block::new(
                        self.take_id(),
                        BlockKind::Details {
                            summary,
                            blocks,
                            open,
                        },
                        start_line,
                        end_line,
                    );
                    self.push_block(block);
                } else {
                    let blocks =
                        self.import_markdown(&inner, self.depth.saturating_add(1), Align::None);
                    self.stack.push(Frame::Details {
                        summary,
                        blocks,
                        open,
                        start_line,
                    });
                }
            }
            HtmlBlock::DetailsClose => {
                // Only close an actually open `<details>`. A stray `</details>`
                // (e.g. inside a quote or list item) must not pop the enclosing
                // container frame.
                if matches!(self.stack.last(), Some(Frame::Details { .. })) {
                    if let Some(Frame::Details {
                        summary,
                        blocks,
                        open,
                        start_line,
                    }) = self.stack.pop()
                    {
                        let block = Block::new(
                            self.take_id(),
                            BlockKind::Details {
                                summary,
                                blocks,
                                open,
                            },
                            start_line,
                            end_line,
                        );
                        self.push_block(block);
                    }
                }
            }
            HtmlBlock::Heading { level, inner } => {
                let inlines = self.parse_inline_fragment(&inner);
                let slug = slugify(&flatten_text(&inlines));
                let block = Block::new(
                    self.take_id(),
                    BlockKind::Heading {
                        level,
                        inlines,
                        slug,
                    },
                    start_line,
                    end_line,
                );
                self.push_block(block);
            }
            HtmlBlock::Rule => {
                let block = Block::new(self.take_id(), BlockKind::Rule, start_line, start_line);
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
            HtmlBlock::Raw => {
                // A standalone `<img>` is too common to leave as text: parse it
                // back through the inline HTML path so the image renders.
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
                        let block = Block::new(
                            self.take_id(),
                            BlockKind::Paragraph {
                                inlines: vec![inline],
                                align: self.current_align(),
                            },
                            start_line,
                            end_line,
                        );
                        self.push_block(block);
                        return;
                    }
                }
                let block = Block::new(
                    self.take_id(),
                    BlockKind::RawHtml { text },
                    start_line,
                    end_line,
                );
                self.push_block(block);
            }
        }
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
        let document =
            Document::parse_inner(text, self.depth.saturating_add(1), self.current_align());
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
        let mut blocks = Document::parse_inner(markdown, depth, align).blocks;
        self.renumber(&mut blocks);
        blocks
    }

    fn renumber(&mut self, blocks: &mut [Block]) {
        for block in blocks {
            block.id = self.take_id();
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
        // Unclosed inline HTML is auto-closed so its text is not lost.
        while let Some(builder) = self.inline_stack.pop() {
            self.finish_builder(builder, end);
        }
        self.close_leaf(end);
        // Unwind any container frames that are still open (an unterminated
        // `<details>`, or a document that ends inside a quote/list/footnote) so
        // the collected content always ends up in the document.
        self.flush_unclosed_frames(end);
        debug_assert!(self.inline_stack.is_empty());
        debug_assert!(self.leaf.is_none());
        debug_assert!(self.stack.is_empty());
        finish_document(
            std::mem::take(&mut self.root),
            std::mem::take(&mut self.footnotes),
            &self.footnote_numbers,
            &mut self.next_footnote,
            &mut self.next_id,
        )
    }

    /// Pop every remaining container frame, innermost first, turning it into a
    /// block pushed into its parent.
    fn flush_unclosed_frames(&mut self, offset: usize) {
        let end_line = line_of(self.line_starts, offset);
        while let Some(frame) = self.stack.pop() {
            match frame {
                Frame::Details {
                    summary,
                    blocks,
                    open,
                    start_line,
                } => {
                    let block = Block::new(
                        self.take_id(),
                        BlockKind::Details {
                            summary,
                            blocks,
                            open,
                        },
                        start_line,
                        end_line,
                    );
                    self.push_block(block);
                }
                Frame::Quote {
                    kind,
                    blocks,
                    start_line,
                } => {
                    let block = Block::new(
                        self.take_id(),
                        BlockKind::Quote { kind, blocks },
                        start_line,
                        end_line,
                    );
                    self.push_block(block);
                }
                Frame::List {
                    ordered,
                    start,
                    items,
                    start_line,
                } => {
                    let block = Block::new(
                        self.take_id(),
                        BlockKind::List {
                            ordered,
                            start,
                            items,
                        },
                        start_line,
                        end_line,
                    );
                    self.push_block(block);
                }
                Frame::Item { blocks, checked } => {
                    let item = ListItem { blocks, checked };
                    if let Some(Frame::List { items, .. }) = self.stack.last_mut() {
                        items.push(item);
                    } else {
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
                    ..
                } => {
                    let block = Block::new(
                        self.take_id(),
                        BlockKind::Table {
                            alignments,
                            header,
                            rows,
                        },
                        start_line,
                        end_line,
                    );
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
}

fn finish_document(
    mut root: Vec<Block>,
    mut footnotes: Vec<Footnote>,
    footnote_numbers: &HashMap<String, usize>,
    next_footnote: &mut usize,
    next_id: &mut usize,
) -> Document {
    let mut used = HashSet::new();
    let mut next_slug = HashMap::new();
    dedupe_slugs(&mut root, &mut used, &mut next_slug);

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
    if !footnotes.is_empty() {
        let slug = dedupe_slug("脚注", &mut used, &mut next_slug);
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
                    }],
                },
                0,
                0,
            ));
            *next_id += 1;
            footnote_targets.push((def.number, index));
        }
    }

    // Drop the over-allocation left behind by the incremental builders
    // (`Vec` doubles its capacity; the AST is immutable afterwards).
    // The footnote definitions stay in `Document::footnotes` *and* are cloned
    // into the appended section above, so both copies need compacting.
    for def in footnotes.iter_mut() {
        compact_blocks(&mut def.blocks);
    }
    footnotes.shrink_to_fit();
    compact_blocks(&mut root);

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
    let block_count = count_blocks(&root);
    let has_code = has_code_blocks(&root);

    Document {
        blocks: root,
        footnotes,
        footnote_targets,
        outline,
        block_count,
        has_code,
    }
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
/// children and table cells are *not* blocks).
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
/// `next` remembers the next free suffix per base slug, so a document with
/// thousands of identical headings stays O(n) instead of rescanning suffixes.
fn dedupe_slug(
    slug: &str,
    used: &mut HashSet<String>,
    next: &mut HashMap<String, usize>,
) -> String {
    if used.insert(slug.to_owned()) {
        next.entry(slug.to_owned()).or_insert(1);
        return slug.to_owned();
    }
    let counter = next.entry(slug.to_owned()).or_insert(1);
    loop {
        let candidate = format!("{slug}-{counter}");
        *counter += 1;
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
}

fn dedupe_slugs(
    blocks: &mut [Block],
    used: &mut HashSet<String>,
    next: &mut HashMap<String, usize>,
) {
    for block in blocks {
        match &mut block.kind {
            BlockKind::Heading { slug, .. } => {
                let base = slug.clone();
                *slug = dedupe_slug(&base, used, next);
            }
            BlockKind::List { items, .. } => {
                for item in items {
                    dedupe_slugs(&mut item.blocks, used, next);
                }
            }
            BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                dedupe_slugs(blocks, used, next);
            }
            _ => {}
        }
    }
}

impl InlineBuilder {
    fn children_mut(&mut self) -> &mut Vec<Inline> {
        match self {
            InlineBuilder::Strong { children }
            | InlineBuilder::Emphasis { children }
            | InlineBuilder::Strikethrough { children }
            | InlineBuilder::Link { children, .. }
            | InlineBuilder::Image { children, .. }
            | InlineBuilder::Html { children, .. } => children,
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
fn flatten_text(inlines: &[Inline]) -> String {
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

#[cfg(test)]
mod tests {
    use super::{flatten_text, AlertKind, Align, Block, BlockKind, Document, Inline};

    fn parse(md: &str) -> Document {
        Document::parse(md)
    }

    fn blocks(md: &str) -> Vec<BlockKind> {
        parse(md).blocks.into_iter().map(|b| b.kind).collect()
    }

    #[test]
    fn parses_headings_with_levels_and_lines() {
        let doc = parse("# A\n\n### B\n");
        let kinds = blocks("# A\n\n### B\n");
        assert_eq!(kinds.len(), 2);
        match &kinds[0] {
            BlockKind::Heading {
                level,
                inlines,
                slug,
            } => {
                assert_eq!(*level, 1);
                assert_eq!(inlines, &[Inline::Text("A".into())]);
                assert_eq!(slug, "a");
            }
            other => panic!("expected heading, got {other:?}"),
        }
        match &kinds[1] {
            BlockKind::Heading { level, .. } => assert_eq!(*level, 3),
            other => panic!("expected heading, got {other:?}"),
        }
        let doc_blocks = &doc.blocks;
        assert_eq!(doc_blocks[0].start_line, 1);
        assert_eq!(doc_blocks[0].end_line, 1);
        assert_eq!(doc_blocks[1].start_line, 3);
        assert_eq!(doc_blocks[1].end_line, 3);
    }

    #[test]
    fn heading_slug_handles_japanese_and_punctuation() {
        let kinds = blocks("## Hello, World! 日本語\n");
        match &kinds[0] {
            BlockKind::Heading { slug, .. } => assert_eq!(slug, "hello-world-日本語"),
            other => panic!("expected heading, got {other:?}"),
        }
    }

    #[test]
    fn multi_line_block_end_line_is_inclusive() {
        let doc = parse("one\ntwo\nthree\n");
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.blocks[0].start_line, 1);
        assert_eq!(doc.blocks[0].end_line, 3);

        let doc = parse("> a\n>\n> b\n");
        let quote = &doc.blocks[0];
        assert_eq!(quote.start_line, 1);
        assert_eq!(quote.end_line, 3);
        match &quote.kind {
            BlockKind::Quote { blocks, .. } => {
                assert_eq!(blocks[0].start_line, 1);
                assert_eq!(blocks[0].end_line, 1);
                assert_eq!(blocks[1].start_line, 3);
                assert_eq!(blocks[1].end_line, 3);
            }
            other => panic!("expected quote, got {other:?}"),
        }
    }

    #[test]
    fn parses_paragraph_inlines() {
        let kinds = blocks("plain **bold** *em* `code` [link](https://x)");
        match &kinds[0] {
            BlockKind::Paragraph { inlines, .. } => assert_eq!(inlines.len(), 8),
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn parses_strikethrough() {
        let kinds = blocks("~~gone~~");
        match &kinds[0] {
            BlockKind::Paragraph { inlines, .. } => {
                assert!(matches!(inlines[0], Inline::Strikethrough(_)));
            }
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn parses_link_title() {
        let kinds = blocks("[link](https://x \"the title\")");
        match &kinds[0] {
            BlockKind::Paragraph { inlines, .. } => match &inlines[0] {
                Inline::Link(link) => {
                    assert_eq!(&*link.url, "https://x");
                    assert_eq!(&*link.title, "the title");
                }
                other => panic!("expected link, got {other:?}"),
            },
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn parses_nested_lists() {
        let kinds = blocks("- a\n  - b\n- c\n");
        match &kinds[0] {
            BlockKind::List { ordered, items, .. } => {
                assert!(!ordered);
                assert_eq!(items.len(), 2);
                // First item contains a nested list.
                assert!(matches!(items[0].blocks[1].kind, BlockKind::List { .. }));
            }
            other => panic!("expected list, got {other:?}"),
        }
    }

    #[test]
    fn parses_ordered_list() {
        let kinds = blocks("1. one\n2. two\n");
        match &kinds[0] {
            BlockKind::List { ordered, items, .. } => {
                assert!(ordered);
                assert_eq!(items.len(), 2);
            }
            other => panic!("expected list, got {other:?}"),
        }
    }

    #[test]
    fn parses_task_list() {
        let kinds = blocks("- [x] done\n- [ ] todo\n");
        match &kinds[0] {
            BlockKind::List { items, .. } => {
                assert_eq!(items[0].checked, Some(true));
                assert_eq!(items[1].checked, Some(false));
            }
            other => panic!("expected list, got {other:?}"),
        }
    }

    #[test]
    fn parses_quote() {
        let kinds = blocks("> quoted\n");
        match &kinds[0] {
            BlockKind::Quote { kind, blocks } => {
                assert_eq!(*kind, AlertKind::Plain);
                assert_eq!(blocks.len(), 1);
                assert!(matches!(blocks[0].kind, BlockKind::Paragraph { .. }));
            }
            other => panic!("expected quote, got {other:?}"),
        }
    }

    #[test]
    fn parses_github_alert_quote() {
        let kinds = blocks("> [!WARNING]\n> careful\n");
        match &kinds[0] {
            BlockKind::Quote { kind, .. } => assert_eq!(*kind, AlertKind::Warning),
            other => panic!("expected quote, got {other:?}"),
        }
    }

    #[test]
    fn parses_code_block_with_lang() {
        let kinds = blocks("```rust\nfn main() {}\n```\n");
        match &kinds[0] {
            BlockKind::CodeBlock {
                lang,
                filename,
                text,
            } => {
                assert_eq!(lang, "rust");
                assert_eq!(*filename, None);
                assert_eq!(text, "fn main() {}\n");
            }
            other => panic!("expected code block, got {other:?}"),
        }
    }

    #[test]
    fn parses_code_fence_info_forms() {
        let cases: &[(&str, (&str, Option<&str>))] = &[
            ("rust", ("rust", None)),
            ("rust:src/main.rs", ("rust", Some("src/main.rs"))),
            (":Makefile", ("", Some("Makefile"))),
            ("ts title=\"app.ts\"", ("ts", Some("app.ts"))),
            ("ts filename=\"app.ts\"", ("ts", Some("app.ts"))),
            ("ts file=\"app.ts\"", ("ts", Some("app.ts"))),
            ("ts name=\"app.ts\"", ("ts", Some("app.ts"))),
            ("js [config.js]", ("js", Some("config.js"))),
            ("[Makefile]", ("", Some("Makefile"))),
            ("ts title='app.ts'", ("ts", Some("app.ts"))),
            ("", ("", None)),
        ];
        for (info, expected) in cases {
            let actual = super::parse_code_fence_info(info);
            assert_eq!(actual.0, expected.0, "lang for {info:?}");
            assert_eq!(actual.1.as_deref(), expected.1, "filename for {info:?}");
        }
    }

    #[test]
    fn fenced_code_block_keeps_its_filename() {
        let kinds = blocks("```rust:src/main.rs\nfn main() {}\n```\n");
        match &kinds[0] {
            BlockKind::CodeBlock {
                lang,
                filename,
                text,
            } => {
                assert_eq!(lang, "rust");
                assert_eq!(filename.as_deref(), Some("src/main.rs"));
                assert_eq!(text, "fn main() {}\n");
            }
            other => panic!("expected code block, got {other:?}"),
        }
    }

    #[test]
    fn code_block_text_finds_nested_blocks() {
        let doc = parse(
            "- item\n\n  ```rust\n  fn listed() {}\n  ```\n\n> ```js\n> const quoted = 1;\n> ```\n",
        );
        let ids = code_block_ids(&doc.blocks);
        assert_eq!(ids.len(), 2, "nested code blocks missing: {ids:?}");
        assert_eq!(doc.code_block_text(ids[0]), Some("fn listed() {}\n"));
        assert_eq!(doc.code_block_text(ids[1]), Some("const quoted = 1;\n"));
        assert_eq!(doc.code_block_text(usize::MAX), None);
        // A block id that is not a code block yields no text.
        assert_eq!(doc.code_block_text(doc.blocks[0].id), None);
    }

    fn code_block_ids(blocks: &[Block]) -> Vec<usize> {
        fn walk(blocks: &[Block], out: &mut Vec<usize>) {
            for block in blocks {
                if matches!(block.kind, BlockKind::CodeBlock { .. }) {
                    out.push(block.id);
                }
                match &block.kind {
                    BlockKind::List { items, .. } => {
                        for item in items {
                            walk(&item.blocks, out);
                        }
                    }
                    BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                        walk(blocks, out);
                    }
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(blocks, &mut out);
        out
    }

    #[test]
    fn parses_rule_and_raw_html() {
        // HTML block types we do not interpret are preserved verbatim.
        let kinds = blocks("---\n\n<table><tr><td>hi</td></tr></table>\n");
        assert!(matches!(kinds[0], BlockKind::Rule));
        assert!(matches!(kinds[1], BlockKind::RawHtml { .. }));
    }

    #[test]
    fn preserves_table_structure() {
        let kinds = blocks("| a | b |\n| - | - |\n| 1 | 2 |\n");
        match &kinds[0] {
            BlockKind::Table { header, rows, .. } => {
                assert_eq!(header.len(), 1);
                assert_eq!(header[0].len(), 2);
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].len(), 2);
            }
            other => panic!("expected table, got {other:?}"),
        }
    }

    #[test]
    fn parses_image_alt() {
        let kinds = blocks("![alt text](img.png)");
        match &kinds[0] {
            BlockKind::Paragraph { inlines, .. } => {
                assert!(matches!(&inlines[0], Inline::Image(image) if &*image.alt == "alt text"));
            }
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    // --- Regression tests for tight-list inline content (no Paragraph tag) ---

    fn first_item_inlines(md: &str) -> Vec<Inline> {
        let kinds = blocks(md);
        match &kinds[0] {
            BlockKind::List { items, .. } => match &items[0].blocks[0].kind {
                BlockKind::Paragraph { inlines, .. } => inlines.clone(),
                other => panic!("expected paragraph in item, got {other:?}"),
            },
            other => panic!("expected list, got {other:?}"),
        }
    }

    #[test]
    fn tight_list_item_with_bold_does_not_panic() {
        let inlines = first_item_inlines("- **bold**\n");
        assert_eq!(inlines.len(), 1);
        match &inlines[0] {
            Inline::Strong(children) => {
                assert_eq!(children.as_ref(), &[Inline::Text("bold".into())]);
            }
            other => panic!("expected strong, got {other:?}"),
        }
    }

    #[test]
    fn tight_list_item_with_link_does_not_panic() {
        let inlines = first_item_inlines("- [link](https://example.com)\n");
        assert_eq!(inlines.len(), 1);
        match &inlines[0] {
            Inline::Link(link) => {
                assert_eq!(&*link.url, "https://example.com");
                assert_eq!(link.children.as_ref(), &[Inline::Text("link".into())]);
            }
            other => panic!("expected link, got {other:?}"),
        }
    }

    #[test]
    fn tight_ordered_list_item_with_emphasis_does_not_panic() {
        let inlines = first_item_inlines("1. *em*\n");
        assert_eq!(inlines.len(), 1);
        assert!(matches!(&inlines[0], Inline::Emphasis(_)));
    }

    #[test]
    fn empty_document_parses_to_no_blocks() {
        assert!(parse("").blocks.is_empty());
    }

    // --- Phase 3b: footnotes, slugs, outline, alerts ---

    fn paragraph_inlines(kind: &BlockKind) -> &[Inline] {
        match kind {
            BlockKind::Paragraph { inlines, .. } => inlines,
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn parses_footnote_reference_and_definition() {
        let doc = parse("text[^note]\n\n[^note]: the definition\n");
        let inlines = paragraph_inlines(&doc.blocks[0].kind);
        assert!(matches!(
            &inlines[1],
            Inline::FootnoteReference(reference) if reference.number == 1
        ));
        assert_eq!(doc.footnotes.len(), 1);
        assert_eq!(doc.footnotes[0].name, "note");
        assert_eq!(doc.footnotes[0].number, 1);
        assert!(matches!(
            doc.footnotes[0].blocks[0].kind,
            BlockKind::Paragraph { .. }
        ));

        // The definitions are rendered at the end as a "脚注" section + list.
        let heading = doc
            .blocks
            .iter()
            .position(
                |block| matches!(&block.kind, BlockKind::Heading { slug, .. } if slug == "脚注"),
            )
            .expect("footnote heading");
        let list_index = doc.footnote_index(1).expect("footnote target");
        assert_eq!(list_index, heading + 1);
        match &doc.blocks[list_index].kind {
            BlockKind::List { ordered, start, .. } => {
                assert!(ordered);
                assert_eq!(*start, 1);
            }
            other => panic!("expected footnote list, got {other:?}"),
        }
    }

    #[test]
    fn footnote_definition_blocks_release_capacity_slack() {
        // The definition is kept in `Document::footnotes` and cloned into the
        // appended "脚注" section; both copies must be compacted.
        let doc = parse("text[^note]\n\n[^note]: the definition\n");
        assert_eq!(doc.footnotes.len(), 1);
        let blocks = &doc.footnotes[0].blocks;
        assert_eq!(blocks.len(), 1);
        assert_eq!(
            blocks.capacity(),
            blocks.len(),
            "footnote definition Vec capacity must be shrunk"
        );
        assert_eq!(
            doc.footnotes.capacity(),
            doc.footnotes.len(),
            "footnote collection capacity must be shrunk"
        );
    }

    #[test]
    fn footnote_numbers_follow_reference_order() {
        let doc = parse("first[^b] second[^a]\n\n[^a]: A\n[^b]: B\n");
        let numbers: Vec<usize> = doc.footnotes.iter().map(|def| def.number).collect();
        assert_eq!(numbers, vec![1, 2]);
        assert_eq!(doc.footnotes[0].name, "b");
        assert_eq!(doc.footnotes[1].name, "a");
        // Repeated references keep the first number.
        let doc = parse("a[^x] b[^x]\n\n[^x]: X\n");
        for block in &doc.blocks {
            if let BlockKind::Paragraph { inlines, .. } = &block.kind {
                for inline in inlines {
                    if let Inline::FootnoteReference(reference) = inline {
                        assert_eq!(reference.number, 1);
                    }
                }
            }
        }
    }

    #[test]
    fn duplicate_heading_slugs_get_numeric_suffixes() {
        let kinds = blocks("# Intro\n\n## Intro\n\n### Intro\n");
        let slugs: Vec<String> = kinds
            .iter()
            .filter_map(|kind| match kind {
                BlockKind::Heading { slug, .. } => Some(slug.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(slugs, vec!["intro", "intro-1", "intro-2"]);
    }

    #[test]
    fn outline_lists_levels_text_and_slugs() {
        let doc = parse("# Title\n\ntext\n\n## 日本語の節\n\n### Deep\n");
        let outline = doc.outline();
        assert_eq!(outline.len(), 3);
        assert_eq!(outline[0].level, 1);
        assert_eq!(outline[0].text, "Title");
        assert_eq!(outline[0].slug, "title");
        assert_eq!(outline[1].level, 2);
        assert_eq!(outline[1].text, "日本語の節");
        assert_eq!(outline[1].slug, "日本語の節");
        assert_eq!(outline[1].block, 2);
        assert_eq!(outline[2].level, 3);
    }

    #[test]
    fn find_heading_accepts_hash_and_normalized_slugs() {
        let doc = parse("# Hello, World!\n");
        assert_eq!(doc.find_heading("#hello-world"), Some(0));
        assert_eq!(doc.find_heading("Hello World"), Some(0));
        assert_eq!(doc.find_heading("#missing"), None);
    }

    #[test]
    fn alert_kinds_are_case_insensitive_and_first_line_only() {
        for (text, expected) in [
            ("> [!note]\n> body\n", AlertKind::Note),
            ("> [!Note]\n> body\n", AlertKind::Note),
            ("> [!TIP]\n> body\n", AlertKind::Tip),
            ("> [!Important]\n> body\n", AlertKind::Important),
            ("> [!WARNING]\n> body\n", AlertKind::Warning),
            ("> [!caution]\n> body\n", AlertKind::Caution),
        ] {
            let kinds = blocks(text);
            match &kinds[0] {
                BlockKind::Quote { kind, .. } => assert_eq!(*kind, expected, "{text:?}"),
                other => panic!("expected quote, got {other:?}"),
            }
        }
        // A marker that is not on the first line stays a plain quote.
        let kinds = blocks("> body\n> [!NOTE]\n");
        match &kinds[0] {
            BlockKind::Quote { kind, .. } => assert_eq!(*kind, AlertKind::Plain),
            other => panic!("expected quote, got {other:?}"),
        }
    }

    // --- Phase 3b-2: GitHub-compatible HTML ----------------------------

    #[test]
    fn parses_details_open_closed_and_nested() {
        let md = "<details>\n<summary>Outer</summary>\n\nouter **body**\n\n\
                  <details open>\n<summary>Inner</summary>\n\ninner body\n\n</details>\n\n</details>\n";
        let doc = parse(md);
        let details = doc
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockKind::Details {
                    summary,
                    blocks,
                    open,
                } => Some((summary, blocks, *open)),
                _ => None,
            })
            .expect("outer details");
        assert!(!details.2, "details without `open` starts closed");
        assert_eq!(flatten_text(details.0), "Outer");
        assert!(details.1.iter().any(|block| matches!(
            &block.kind,
            BlockKind::Paragraph { inlines, .. } if flatten_text(inlines).contains("outer body")
        )));
        let nested = details.1.iter().find_map(|block| match &block.kind {
            BlockKind::Details { open, blocks, .. } => Some((*open, blocks)),
            _ => None,
        });
        let (nested_open, nested_blocks) = nested.expect("nested details");
        assert!(nested_open);
        assert!(nested_blocks.iter().any(|block| matches!(
            &block.kind,
            BlockKind::Paragraph { inlines, .. } if flatten_text(inlines).contains("inner body")
        )));
    }

    #[test]
    fn details_state_toggles_by_block_id() {
        let mut doc = parse("<details>\n<summary>S</summary>\n\nbody\n\n</details>\n");
        let id = doc
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockKind::Details { .. } => Some(block.id),
                _ => None,
            })
            .expect("details id");
        assert_eq!(doc.toggle_details(id), Some(true));
        assert_eq!(doc.toggle_details(id), Some(false));
        assert_eq!(doc.toggle_details(9999), None);
    }

    #[test]
    fn maps_inline_html_to_renderer_styles() {
        let doc = parse(
            "a <b>B</b> <i>I</i> <s>S</s> <kbd>K</kbd> E<sup>2</sup> H<sub>2</sub>O<br>x \
             <a href=\"https://example.com/a\">L</a>\n",
        );
        let inlines = paragraph_inlines(&doc.blocks[0].kind);
        assert!(inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Strong(_))));
        assert!(inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Emphasis(_))));
        assert!(inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Strikethrough(_))));
        assert!(inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Kbd(_))));
        assert!(inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Superscript(_))));
        assert!(inlines
            .iter()
            .any(|inline| matches!(inline, Inline::Subscript(_))));
        assert!(inlines
            .iter()
            .any(|inline| matches!(inline, Inline::HardBreak)));
        assert!(inlines.iter().any(|inline| matches!(
            inline,
            Inline::Link(link) if &*link.url == "https://example.com/a"
        )));
    }

    #[test]
    fn hidden_html_content_is_not_rendered() {
        let doc = parse("before<script>alert('x')</script><style>p{}</style>after\n");
        let text = flatten_text(paragraph_inlines(&doc.blocks[0].kind));
        assert!(text.contains("before"));
        assert!(text.contains("after"));
        assert!(!text.contains("alert"), "script body leaked: {text}");
        assert!(!text.contains("display"), "style body leaked: {text}");
    }

    #[test]
    fn html_alignment_wrappers_align_paragraphs() {
        let doc = parse(
            "<p align=\"center\">centered</p>\n\n<center>middle</center>\n\n\
             <div align=\"right\">\n\nright side\n\n</div>\n",
        );
        let aligns: Vec<Align> = doc
            .blocks
            .iter()
            .filter_map(|block| match &block.kind {
                BlockKind::Paragraph { align, .. } => Some(*align),
                _ => None,
            })
            .collect();
        assert!(aligns.contains(&Align::Center));
        assert!(aligns.contains(&Align::Right));
    }

    #[test]
    fn unclosed_inline_html_never_panics_or_drops_text() {
        let doc = parse("<b>unclosed **x**\n");
        let text: String = doc
            .blocks
            .iter()
            .filter_map(|block| match &block.kind {
                BlockKind::Paragraph { inlines, .. } => Some(flatten_text(inlines)),
                BlockKind::RawHtml { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(text.contains("unclosed"), "content lost: {text:?}");
        assert!(text.contains("x"), "content lost: {text:?}");
        // Unknown tags are kept visible as text.
        let doc = parse("<marquee>hello</marquee>\n");
        let text: String = doc
            .blocks
            .iter()
            .filter_map(|block| match &block.kind {
                BlockKind::Paragraph { inlines, .. } => Some(flatten_text(inlines)),
                BlockKind::RawHtml { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(text.contains("marquee"));
        assert!(text.contains("hello"));
    }

    #[test]
    fn sample4_fixture_parses_all_html_without_recursion() {
        let markdown = include_str!("../../../fixtures/sample4.md");
        let doc = Document::parse(markdown);
        fn count(block: &Block, details: &mut usize, images: &mut usize, kbd: &mut usize) {
            match &block.kind {
                BlockKind::Details {
                    summary, blocks, ..
                } => {
                    *details += 1;
                    let _ = summary;
                    for child in blocks {
                        count(child, details, images, kbd);
                    }
                }
                BlockKind::Paragraph { inlines, .. } | BlockKind::Heading { inlines, .. } => {
                    fn walk_inline(inline: &Inline, images: &mut usize, kbd: &mut usize) {
                        match inline {
                            Inline::Image(_) => *images += 1,
                            Inline::Kbd(_) => *kbd += 1,
                            Inline::Strong(c)
                            | Inline::Emphasis(c)
                            | Inline::Strikethrough(c)
                            | Inline::Superscript(c)
                            | Inline::Subscript(c) => {
                                for child in c {
                                    walk_inline(child, images, kbd);
                                }
                            }
                            Inline::Link(link) => {
                                for child in &link.children {
                                    walk_inline(child, images, kbd);
                                }
                            }
                            _ => {}
                        }
                    }
                    for inline in inlines {
                        walk_inline(inline, images, kbd);
                    }
                }
                BlockKind::List { items, .. } => {
                    for item in items {
                        for child in &item.blocks {
                            count(child, details, images, kbd);
                        }
                    }
                }
                BlockKind::Quote { blocks, .. } => {
                    for child in blocks {
                        count(child, details, images, kbd);
                    }
                }
                _ => {}
            }
        }
        let (mut details, mut images, mut kbd) = (0, 0, 0);
        for block in &doc.blocks {
            count(block, &mut details, &mut images, &mut kbd);
        }
        assert!(details >= 3, "details not parsed: {details}");
        assert!(images >= 5, "images not parsed: {images}");
        assert!(kbd >= 3, "kbd not parsed: {kbd}");
    }

    fn all_text(blocks: &[Block]) -> String {
        fn walk(blocks: &[Block], out: &mut String) {
            for block in blocks {
                match &block.kind {
                    BlockKind::Paragraph { inlines, .. } | BlockKind::Heading { inlines, .. } => {
                        out.push_str(&flatten_text(inlines));
                        out.push('\n');
                    }
                    BlockKind::List { items, .. } => {
                        for item in items {
                            walk(&item.blocks, out);
                        }
                    }
                    BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                        walk(blocks, out);
                    }
                    BlockKind::CodeBlock { text, .. }
                    | BlockKind::MathBlock { tex: text }
                    | BlockKind::Mermaid { source: text }
                    | BlockKind::RawHtml { text } => {
                        out.push_str(text);
                        out.push('\n');
                    }
                    BlockKind::Table { header, rows, .. } => {
                        for row in header.iter().chain(rows) {
                            for cell in row {
                                out.push_str(&flatten_text(cell));
                                out.push('\n');
                            }
                        }
                    }
                    BlockKind::Rule => {}
                }
            }
        }
        let mut out = String::new();
        walk(blocks, &mut out);
        out
    }

    fn has_details(blocks: &[Block]) -> bool {
        blocks.iter().any(|block| match &block.kind {
            BlockKind::Details { .. } => true,
            BlockKind::List { items, .. } => items.iter().any(|item| has_details(&item.blocks)),
            BlockKind::Quote { blocks, .. } => has_details(blocks),
            _ => false,
        })
    }

    #[test]
    fn html_imports_keep_block_ids_unique_and_dense() {
        let doc =
            parse("<details>\n<summary>S</summary>\n\n- item\n- item2\n\n</details>\n\nafter\n");
        let mut ids = Vec::new();
        fn walk(block: &Block, ids: &mut Vec<usize>) {
            ids.push(block.id);
            match &block.kind {
                BlockKind::List { items, .. } => {
                    for item in items {
                        for child in &item.blocks {
                            walk(child, ids);
                        }
                    }
                }
                BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                    for child in blocks {
                        walk(child, ids);
                    }
                }
                _ => {}
            }
        }
        for block in &doc.blocks {
            walk(block, &mut ids);
        }
        ids.sort_unstable();
        assert_eq!(ids, (0..ids.len()).collect::<Vec<_>>());
    }

    // --- Phase 3.5a: malformed HTML regressions ---------------------------

    #[test]
    fn stray_details_close_tags_do_not_break_containers() {
        for md in [
            "> </details>\n",
            "- </details>\n",
            "> before\n>\n> </details>\n>\n> after\n",
            "- a\n- </details>\n- b\n",
            "1. </details>\n2. second\n",
        ] {
            let doc = parse(md);
            assert!(!doc.blocks.is_empty(), "{md:?} lost every block");
            let text = all_text(&doc.blocks);
            if md.contains("after") {
                assert!(text.contains("after"), "{md:?} lost content: {text:?}");
            }
        }
    }

    #[test]
    fn unclosed_details_inside_containers_is_closed_safely() {
        for (md, needle) in [
            (
                "> <details>\n> <summary>S</summary>\n>\n> quoted body\n",
                "quoted body",
            ),
            (
                "- <details>\n  <summary>S</summary>\n\n  list body\n",
                "list body",
            ),
            (
                "Body[^1]\n\n[^1]: <details>\n    <summary>S</summary>\n\n    note body\n",
                "note body",
            ),
        ] {
            let doc = parse(md);
            let text = all_text(&doc.blocks);
            assert!(text.contains(needle), "{md:?} lost content: {text:?}");
            assert!(has_details(&doc.blocks), "{md:?} lost the details block");
        }
    }

    #[test]
    fn deeply_nested_div_wrappers_stop_at_the_depth_limit() {
        let depth = 100;
        let mut md = String::new();
        for _ in 0..depth {
            md.push_str("<div>\n");
        }
        md.push_str("deep body\n");
        for _ in 0..depth {
            md.push_str("</div>\n");
        }
        md.push_str("\nafter paragraph\n");

        // Must return without exhausting the stack; content beyond the depth
        // limit may be dropped (documented safe-side behaviour), but the text
        // after the raw HTML block must survive.
        let doc = parse(&md);
        let text = all_text(&doc.blocks);
        assert!(
            text.contains("after paragraph"),
            "lost trailing text: {text:?}"
        );
    }

    #[test]
    fn void_hidden_tags_do_not_hide_the_rest_of_the_paragraph() {
        for md in [
            "prefix <meta charset=\"utf-8\">visible text\n",
            "prefix <link rel=\"stylesheet\" href=\"a.css\">after link\n",
            "prefix <base href=\"/\">after base\n",
            "prefix <embed src=\"x.swf\">after embed\n",
            "prefix <script src=\"x.js\" />after script\n",
        ] {
            let doc = parse(md);
            let text = all_text(&doc.blocks);
            assert!(
                text.contains("after") || text.contains("visible"),
                "{md:?} lost the following text: {text:?}"
            );
        }
    }

    #[test]
    fn hidden_tags_resume_text_after_their_close_tag() {
        let doc = parse("<script>x</script>y\n");
        let text = all_text(&doc.blocks);
        assert!(text.contains('y'), "text after </script> lost: {text:?}");
        assert!(!text.contains('x'), "script body leaked: {text:?}");

        let doc = parse("prefix <style>p{}</style>tail\n");
        let text = all_text(&doc.blocks);
        assert!(text.contains("tail"), "text after </style> lost: {text:?}");
        assert!(!text.contains("p{}"), "style body leaked: {text:?}");
    }

    #[test]
    fn unclosed_hidden_tag_safely_hides_the_rest() {
        let doc = parse("before\n\n<script>\nalert(1)\n");
        let text = all_text(&doc.blocks);
        assert!(text.contains("before"), "content lost: {text:?}");
        assert!(!text.contains("alert"), "script body leaked: {text:?}");
    }

    #[test]
    fn unclosed_inline_html_is_closed_at_the_block_boundary() {
        // The `<b>` of the first paragraph must not swallow the second one.
        let doc = parse("<b>foo\n\nbar\n");
        let text = all_text(&doc.blocks);
        assert!(text.contains("foo"), "first paragraph lost: {text:?}");
        assert!(text.contains("bar"), "second paragraph lost: {text:?}");
        let blocks = &doc.blocks;
        assert_eq!(blocks.len(), 2, "inline HTML merged two blocks: {text:?}");
        match &blocks[0].kind {
            BlockKind::Paragraph { inlines, .. } => match &inlines[0] {
                Inline::Strong(children) => assert_eq!(flatten_text(children), "foo"),
                other => panic!("expected bold foo, got {other:?}"),
            },
            other => panic!("expected paragraph, got {other:?}"),
        }
        match &blocks[1].kind {
            BlockKind::Paragraph { inlines, .. } => match &inlines[0] {
                Inline::Text(text) => assert_eq!(&**text, "bar"),
                other => panic!("expected plain bar, got {other:?}"),
            },
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn unclosed_inline_html_in_a_table_cell_does_not_escape_the_cell() {
        let doc = parse("| a | b |\n| - | - |\n| <b>x | y |\n\nafter\n");
        let text = all_text(&doc.blocks);
        assert!(text.contains('x'), "cell text lost: {text:?}");
        assert!(text.contains('y'), "second cell lost: {text:?}");
        assert!(text.contains("after"), "following paragraph lost: {text:?}");
        // `after` is a separate paragraph block, not part of the table.
        assert!(doc.blocks.iter().any(|block| matches!(
            &block.kind,
            BlockKind::Paragraph { inlines, .. }
                if flatten_text(inlines).contains("after")
        )));
        // The bold run stops inside its cell: `y` stays plain.
        let table = doc
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockKind::Table { header, rows, .. } => Some((header, rows)),
                _ => None,
            })
            .expect("table");
        let body = &table.1[0];
        assert_eq!(flatten_text(&body[0]), "x");
        assert_eq!(flatten_text(&body[1]), "y");
        assert!(matches!(body[0][0], Inline::Strong(_)));
        assert!(matches!(body[1][0], Inline::Text(_)));
    }

    #[test]
    fn nested_details_and_divs_keep_the_content_after_the_inner_close() {
        // Both inner and outer details content must survive.
        let doc = parse(
            "<details>\n<summary>outer</summary>\n\n<details>\n<summary>inner</summary>\n\ninner body\n\n</details>\n\nouter tail\n\n</details>\n\nlast\n",
        );
        let text = all_text(&doc.blocks);
        assert!(text.contains("outer"), "outer summary lost: {text:?}");
        assert!(text.contains("inner body"), "inner body lost: {text:?}");
        assert!(text.contains("outer tail"), "outer tail lost: {text:?}");
        assert!(text.contains("last"), "text after details lost: {text:?}");
        // Still one outer <details> block, and it is not cut at the inner close.
        let outer = doc
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockKind::Details { blocks, .. } => Some(blocks),
                _ => None,
            })
            .expect("outer details");
        assert!(has_details(outer), "nested details missing: {text:?}");

        // Same for nested divs: the outer `</div>` must be matched by depth.
        let doc = parse(
            "<div align=\"center\">\nouter start\n\n<div>\ninner body\n</div>\n\nouter end\n</div>\n\nafter\n",
        );
        let text = all_text(&doc.blocks);
        assert!(text.contains("outer start"), "outer start lost: {text:?}");
        assert!(text.contains("inner body"), "inner body lost: {text:?}");
        assert!(text.contains("outer end"), "outer end lost: {text:?}");
        assert!(text.contains("after"), "following text lost: {text:?}");
    }

    #[test]
    fn math_inline_and_display_are_parsed() {
        let doc = parse("Euler: $e^{i\\pi} + 1 = 0$.\n");
        let paragraph = paragraph_inlines(&doc.blocks[0].kind);
        let math = paragraph
            .iter()
            .find_map(|inline| match inline {
                Inline::Math(math) => Some((math.display, math.tex.clone())),
                _ => None,
            })
            .expect("inline math");
        assert!(!math.0);
        assert!(math.1.contains("e^{i\\pi}"));

        let doc = parse("$$\n\\frac{1}{2} + \\sqrt{2}\n$$\n");
        let math = doc
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockKind::Paragraph { inlines, .. } => {
                    inlines.iter().find_map(|inline| match inline {
                        Inline::Math(math) => Some((math.display, math.tex.clone())),
                        _ => None,
                    })
                }
                _ => None,
            })
            .expect("display math");
        assert!(math.0, "$$…$$ must be display math");
        assert!(math.1.contains("\\frac"), "tex lost: {math:?}");
        // Multi-line display math keeps the newline inside the TeX source.
        assert!(math.1.contains('\n'), "newlines lost: {math:?}");
    }

    #[test]
    fn escaped_dollar_is_not_math() {
        let doc = parse("price \\$5 and \\$10\n");
        let paragraph = paragraph_inlines(&doc.blocks[0].kind);
        assert!(
            !paragraph
                .iter()
                .any(|inline| matches!(inline, Inline::Math(_))),
            "escaped dollar became math: {paragraph:?}"
        );
        assert_eq!(flatten_text(paragraph), "price $5 and $10");
    }

    #[test]
    fn math_fences_become_math_blocks() {
        let doc = parse(
            "```math\n\\sum_{i=0}^{n} i\n```\n\n```latex\nx^2\n```\n\n```rust\nfn main() {}\n```\n",
        );
        let math_blocks: Vec<&str> = doc
            .blocks
            .iter()
            .filter_map(|block| match &block.kind {
                BlockKind::MathBlock { tex } => Some(tex.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(math_blocks.len(), 2, "math fences missing: {math_blocks:?}");
        assert!(math_blocks[0].contains("\\sum"));
        assert!(math_blocks[1].contains("x^2"));
        assert!(doc.blocks.iter().any(
            |block| matches!(&block.kind, BlockKind::CodeBlock { lang, .. } if lang == "rust")
        ));
    }

    #[test]
    fn special_fences_with_filenames_keep_their_kind() {
        let doc = parse(
            "```math:formula.tex\nx^2\n```\n\n```mermaid:diagram.mmd\nflowchart TD\nA --> B\n```\n",
        );
        assert!(
            doc.blocks
                .iter()
                .any(|block| matches!(&block.kind, BlockKind::MathBlock { tex } if tex == "x^2\n")),
            "math fence with a filename was not a MathBlock: {:?}",
            doc.blocks
        );
        assert!(
            doc.blocks.iter().any(
                |block| matches!(&block.kind, BlockKind::Mermaid { source } if source.contains("flowchart TD"))
            ),
            "mermaid fence with a filename was not a Mermaid block: {:?}",
            doc.blocks
        );
    }

    #[test]
    fn math_text_is_included_in_the_search_projection() {
        let doc = parse("before $x^2$ after\n\n```math\n\\alpha\n```\n");
        let index = crate::search::text_index(&doc);
        assert!(index.text.contains("x^2"), "inline math missing");
        assert!(index.text.contains("\\alpha"), "fence math missing");
    }

    #[test]
    fn mermaid_fences_become_mermaid_blocks() {
        let source = "```mermaid\nflowchart TD\nA --> B\n```\n\n```Mermaid\npie title x\n\"a\": 1\n```\n\n```rust\nfn main() {}\n```\n";
        let doc = parse(source);
        let diagrams: Vec<&str> = doc
            .blocks
            .iter()
            .filter_map(|block| match &block.kind {
                BlockKind::Mermaid { source } => Some(source.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(diagrams.len(), 2, "mermaid fences missing: {diagrams:?}");
        assert!(diagrams[0].contains("flowchart TD"));
        assert!(diagrams[1].contains("pie title"));
        assert!(doc.blocks.iter().any(
            |block| matches!(&block.kind, BlockKind::CodeBlock { lang, .. } if lang == "rust")
        ));
    }

    #[test]
    fn mermaid_source_is_included_in_the_search_projection() {
        let doc = parse("```mermaid\nsequenceDiagram\nA->>B: hello\n```\n");
        let index = crate::search::text_index(&doc);
        assert!(index.text.contains("sequenceDiagram"));
        assert!(index.text.contains("A->>B: hello"));
    }

    #[test]
    fn inline_ast_stays_compact() {
        let size = std::mem::size_of::<Inline>();
        assert!(size <= 24, "Inline grew to {size} bytes");
    }

    #[test]
    fn block_ast_does_not_grow() {
        let block = std::mem::size_of::<Block>();
        let kind = std::mem::size_of::<BlockKind>();
        assert!(block <= 104, "Block grew to {block} bytes");
        assert!(kind <= 80, "BlockKind grew to {kind} bytes");
    }
}
