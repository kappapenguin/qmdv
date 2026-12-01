//! Markdown (GFM) document model built on top of `pulldown-cmark`.
//!
//! The model is a lightweight, owned AST that is intentionally easy to extend
//! in later phases (tables, math, mermaid, etc.). It records, for every block,
//! the 1-based source line range it came from and a stable, dense `id` that the
//! renderer uses as a height-cache key.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

/// A parsed Markdown document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
    /// Footnote definitions in reference order.
    pub footnotes: Vec<Footnote>,
    /// `(number, top-level block index)` of each definition rendered at the end
    /// of [`Document::blocks`]; used to scroll a footnote reference to it.
    pub footnote_targets: Vec<(usize, usize)>,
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
        lang: String,
        text: String,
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

/// Inline-level element kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Strong(Vec<Inline>),
    Emphasis(Vec<Inline>),
    Strikethrough(Vec<Inline>),
    Code(String),
    Link {
        url: String,
        title: String,
        children: Vec<Inline>,
    },
    Image {
        url: String,
        title: String,
        alt: String,
    },
    SoftBreak,
    HardBreak,
    /// A `[^label]` reference. `number` is assigned in first-reference order.
    FootnoteReference {
        name: String,
        number: usize,
    },
    /// Raw inline HTML kept as text.
    RawHtml(String),
}

impl Document {
    /// Parse Markdown (GFM subset: tables, strikethrough, task lists, alerts)
    /// into a [`Document`].
    pub fn parse(markdown: &str) -> Document {
        let mut options = Options::empty();
        options.insert(Options::ENABLE_TABLES);
        options.insert(Options::ENABLE_STRIKETHROUGH);
        options.insert(Options::ENABLE_TASKLISTS);
        options.insert(Options::ENABLE_FOOTNOTES);
        options.insert(Options::ENABLE_GFM);

        let line_starts = line_starts(markdown);
        let mut parser = ParserState::new(&line_starts, markdown.len());

        for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
            parser.feed(event, range);
        }
        parser.finish()
    }

    /// Number of top-level headings (cheap; no allocation).
    pub fn heading_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|block| matches!(block.kind, BlockKind::Heading { .. }))
            .count()
    }

    /// Top-level headings in document order (table of contents).
    ///
    /// Synthetic footnote headings are included, so the outline also lists the
    /// appended definition section.
    pub fn outline(&self) -> Vec<OutlineItem> {
        let mut items = Vec::new();
        for (index, block) in self.blocks.iter().enumerate() {
            if let BlockKind::Heading {
                level,
                inlines,
                slug,
            } = &block.kind
            {
                items.push(OutlineItem {
                    level: *level,
                    text: flatten_text(inlines),
                    slug: slug.clone(),
                    block: index,
                });
            }
        }
        items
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
        for (index, block) in self.blocks.iter().enumerate() {
            if let BlockKind::Heading { slug, .. } = &block.kind {
                if slug == fragment || *slug == normalized || slug.to_lowercase() == lower {
                    return Some(index);
                }
            }
        }
        None
    }

    /// Top-level block index of the definition for footnote `number`.
    pub fn footnote_index(&self, number: usize) -> Option<usize> {
        self.footnote_targets
            .iter()
            .find(|(n, _)| *n == number)
            .map(|(_, index)| *index)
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
}

enum LeafKind {
    Paragraph,
    Heading { level: u8, id: Option<String> },
    TableCell,
    CodeBlock { lang: String },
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
}

impl<'a> ParserState<'a> {
    fn new(line_starts: &'a [usize], text_len: usize) -> Self {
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
                } else {
                    self.push_inline(Inline::Text(s.into_string()), start);
                }
            }
            Event::Code(s) => self.push_inline(Inline::Code(s.into_string()), start),
            Event::Html(s) => {
                if matches!(
                    self.leaf.as_ref().map(|l| &l.kind),
                    Some(LeafKind::HtmlBlock)
                ) {
                    self.append_leaf_text(&s);
                } else {
                    self.push_inline(Inline::RawHtml(s.into_string()), start);
                }
            }
            Event::InlineHtml(s) => self.push_inline(Inline::RawHtml(s.into_string()), start),
            Event::SoftBreak => self.push_inline(Inline::SoftBreak, start),
            Event::HardBreak => self.push_inline(Inline::HardBreak, start),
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
                self.push_inline(Inline::FootnoteReference { name, number }, start);
            }
            Event::InlineMath(s) | Event::DisplayMath(s) => {
                self.push_inline(Inline::Code(s.into_string()), start);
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
                let lang = match kind {
                    CodeBlockKind::Indented => String::new(),
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").to_owned()
                    }
                };
                self.open_leaf(LeafKind::CodeBlock { lang }, offset);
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
                let frame = self.stack.pop().expect("balanced BlockQuote");
                let (kind, blocks, start_line) = match frame {
                    Frame::Quote {
                        kind,
                        blocks,
                        start_line,
                    } => (kind, blocks, start_line),
                    _ => unreachable!(),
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
                let frame = self.stack.pop().expect("balanced List");
                let (ordered, start, items, start_line) = match frame {
                    Frame::List {
                        ordered,
                        start,
                        items,
                        start_line,
                    } => (ordered, start, items, start_line),
                    _ => unreachable!(),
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
                let frame = self.stack.pop().expect("balanced Item");
                let (blocks, checked) = match frame {
                    Frame::Item {
                        blocks, checked, ..
                    } => (blocks, checked),
                    _ => unreachable!(),
                };
                let item = ListItem { blocks, checked };
                match self.stack.last_mut() {
                    Some(Frame::List { items, .. }) => items.push(item),
                    _ => unreachable!("Item outside List"),
                }
            }
            TagEnd::Table => {
                self.close_leaf(offset);
                let frame = self.stack.pop().expect("balanced Table");
                let (alignments, header, rows, start_line) = match frame {
                    Frame::Table {
                        alignments,
                        header,
                        rows,
                        start_line,
                        ..
                    } => (alignments, header, rows, start_line),
                    _ => unreachable!(),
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
                let frame = self.stack.pop().expect("balanced FootnoteDefinition");
                let (name, blocks) = match frame {
                    Frame::Footnote { name, blocks, .. } => (name, blocks),
                    _ => unreachable!(),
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
        });
    }

    /// Make sure a leaf exists before pushing inline content. Tight list items
    /// omit the `Paragraph` wrapper in some cases, and inline tags can open
    /// before any text event; synthesize a paragraph in both cases.
    fn ensure_leaf(&mut self, offset: usize) {
        if self.leaf.is_none() {
            self.open_leaf(LeafKind::Paragraph, offset);
        }
    }

    fn close_leaf(&mut self, offset: usize) {
        let Some(leaf) = self.leaf.take() else {
            return;
        };
        let end_line = line_of(self.line_starts, offset);
        let kind = match leaf.kind {
            LeafKind::Paragraph => BlockKind::Paragraph {
                inlines: leaf.inlines,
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
            LeafKind::CodeBlock { lang } => BlockKind::CodeBlock {
                lang,
                text: leaf.text,
            },
            LeafKind::HtmlBlock => BlockKind::RawHtml { text: leaf.text },
        };
        let block = Block::new(self.take_id(), kind, leaf.start_line, end_line);
        self.push_block(block);
    }

    fn close_inline(&mut self, offset: usize) {
        let Some(builder) = self.inline_stack.pop() else {
            return;
        };
        let inline = match builder {
            InlineBuilder::Strong { children } => Inline::Strong(children),
            InlineBuilder::Emphasis { children } => Inline::Emphasis(children),
            InlineBuilder::Strikethrough { children } => Inline::Strikethrough(children),
            InlineBuilder::Link {
                url,
                title,
                children,
            } => Inline::Link {
                url,
                title,
                children,
            },
            InlineBuilder::Image {
                url,
                title,
                children,
            } => Inline::Image {
                alt: flatten_text(&children),
                url,
                title,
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
            | Some(Frame::Footnote { blocks, .. }) => blocks.push(block),
            Some(_) => {} // Table / List frames do not directly hold blocks.
            None => self.root.push(block),
        }
    }

    fn finish(mut self) -> Document {
        // Byte offset of the last character (not `line_starts.len()`, which is
        // a count and unrelated to the file length).
        self.close_leaf(self.text_len.saturating_sub(1));
        debug_assert!(self.inline_stack.is_empty());
        debug_assert!(self.leaf.is_none());
        finish_document(
            std::mem::take(&mut self.root),
            std::mem::take(&mut self.footnotes),
            &self.footnote_numbers,
            &mut self.next_footnote,
            &mut self.next_id,
        )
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
    dedupe_slugs(&mut root, &mut used);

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
        let slug = dedupe_slug("脚注", &mut used);
        root.push(Block::new(
            *next_id,
            BlockKind::Heading {
                level: 2,
                inlines: vec![Inline::Text("脚注".to_owned())],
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

    Document {
        blocks: root,
        footnotes,
        footnote_targets,
    }
}

/// GitHub-style unique anchor slug: the first occurrence keeps its slug and
/// later duplicates become `slug-1`, `slug-2`, …
fn dedupe_slug(slug: &str, used: &mut HashSet<String>) -> String {
    if used.insert(slug.to_owned()) {
        return slug.to_owned();
    }
    let mut n = 1usize;
    loop {
        let candidate = format!("{slug}-{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn dedupe_slugs(blocks: &mut [Block], used: &mut HashSet<String>) {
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
            BlockKind::Quote { blocks, .. } => dedupe_slugs(blocks, used),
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
            | InlineBuilder::Image { children, .. } => children,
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
fn slugify(text: &str) -> String {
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

/// Flatten nested inline elements into their visible text (used for image alt
/// text and heading slugs).
fn flatten_text(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        match inline {
            Inline::Text(t) | Inline::Code(t) | Inline::RawHtml(t) => out.push_str(t),
            Inline::Strong(children)
            | Inline::Emphasis(children)
            | Inline::Strikethrough(children) => out.push_str(&flatten_text(children)),
            Inline::Link { children, .. } => out.push_str(&flatten_text(children)),
            Inline::Image { alt, .. } => out.push_str(alt),
            Inline::FootnoteReference { number, .. } => out.push_str(&number.to_string()),
            Inline::SoftBreak | Inline::HardBreak => out.push(' '),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{AlertKind, BlockKind, Document, Inline};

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
            BlockKind::Paragraph { inlines } => assert_eq!(inlines.len(), 8),
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn parses_strikethrough() {
        let kinds = blocks("~~gone~~");
        match &kinds[0] {
            BlockKind::Paragraph { inlines } => {
                assert!(matches!(inlines[0], Inline::Strikethrough(_)));
            }
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn parses_link_title() {
        let kinds = blocks("[link](https://x \"the title\")");
        match &kinds[0] {
            BlockKind::Paragraph { inlines } => match &inlines[0] {
                Inline::Link { url, title, .. } => {
                    assert_eq!(url, "https://x");
                    assert_eq!(title, "the title");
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
            BlockKind::CodeBlock { lang, text } => {
                assert_eq!(lang, "rust");
                assert_eq!(text, "fn main() {}\n");
            }
            other => panic!("expected code block, got {other:?}"),
        }
    }

    #[test]
    fn parses_rule_and_raw_html() {
        let kinds = blocks("---\n\n<div>hi</div>\n");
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
            BlockKind::Paragraph { inlines } => {
                assert!(matches!(&inlines[0], Inline::Image { alt, .. } if alt == "alt text"));
            }
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    // --- Regression tests for tight-list inline content (no Paragraph tag) ---

    fn first_item_inlines(md: &str) -> Vec<Inline> {
        let kinds = blocks(md);
        match &kinds[0] {
            BlockKind::List { items, .. } => match &items[0].blocks[0].kind {
                BlockKind::Paragraph { inlines } => inlines.clone(),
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
                assert_eq!(children, &[Inline::Text("bold".into())]);
            }
            other => panic!("expected strong, got {other:?}"),
        }
    }

    #[test]
    fn tight_list_item_with_link_does_not_panic() {
        let inlines = first_item_inlines("- [link](https://example.com)\n");
        assert_eq!(inlines.len(), 1);
        match &inlines[0] {
            Inline::Link { url, children, .. } => {
                assert_eq!(url, "https://example.com");
                assert_eq!(children, &[Inline::Text("link".into())]);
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
            BlockKind::Paragraph { inlines } => inlines,
            other => panic!("expected paragraph, got {other:?}"),
        }
    }

    #[test]
    fn parses_footnote_reference_and_definition() {
        let doc = parse("text[^note]\n\n[^note]: the definition\n");
        let inlines = paragraph_inlines(&doc.blocks[0].kind);
        assert!(matches!(
            inlines[1],
            Inline::FootnoteReference { number: 1, .. }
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
    fn footnote_numbers_follow_reference_order() {
        let doc = parse("first[^b] second[^a]\n\n[^a]: A\n[^b]: B\n");
        let numbers: Vec<usize> = doc.footnotes.iter().map(|def| def.number).collect();
        assert_eq!(numbers, vec![1, 2]);
        assert_eq!(doc.footnotes[0].name, "b");
        assert_eq!(doc.footnotes[1].name, "a");
        // Repeated references keep the first number.
        let doc = parse("a[^x] b[^x]\n\n[^x]: X\n");
        for block in &doc.blocks {
            if let BlockKind::Paragraph { inlines } = &block.kind {
                for inline in inlines {
                    if let Inline::FootnoteReference { number, .. } = inline {
                        assert_eq!(*number, 1);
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
}
