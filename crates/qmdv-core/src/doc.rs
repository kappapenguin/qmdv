//! Markdown (GFM) document model built on top of `pulldown-cmark`.
//!
//! The model is a lightweight, owned AST that is intentionally easy to extend
//! in later phases (tables, math, mermaid, etc.). It records, for every block,
//! the 1-based source line range it came from.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

/// A parsed Markdown document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
}

/// A block-level element together with its 1-based source line range
/// (inclusive on both ends).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    pub start_line: usize,
    pub end_line: usize,
}

impl Block {
    fn new(kind: BlockKind, start_line: usize, end_line: usize) -> Self {
        Self {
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
        children: Vec<Inline>,
    },
    Image {
        url: String,
        alt: String,
    },
    SoftBreak,
    HardBreak,
    /// Raw inline HTML kept as text.
    RawHtml(String),
}

impl Document {
    /// Parse Markdown (GFM subset: tables, strikethrough, task lists) into a
    /// [`Document`].
    pub fn parse(markdown: &str) -> Document {
        let mut options = Options::empty();
        options.insert(Options::ENABLE_TABLES);
        options.insert(Options::ENABLE_STRIKETHROUGH);
        options.insert(Options::ENABLE_TASKLISTS);

        let line_starts = line_starts(markdown);
        let mut parser = ParserState::new(&line_starts);

        for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
            parser.feed(event, range.start);
        }
        parser.finish()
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
    starts.partition_point(|&s| s <= offset)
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
    Heading(u8),
    TableCell,
    CodeBlock { lang: String },
    HtmlBlock,
}

/// A container block being collected.
enum Frame {
    Quote {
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
        rows: Vec<Vec<Vec<Inline>>>,
        start_line: usize,
    },
}

/// A nested inline element being collected.
enum InlineBuilder {
    Strong { children: Vec<Inline> },
    Emphasis { children: Vec<Inline> },
    Strikethrough { children: Vec<Inline> },
    Link { url: String, children: Vec<Inline> },
    Image { url: String, children: Vec<Inline> },
}

struct ParserState<'a> {
    line_starts: &'a [usize],
    root: Vec<Block>,
    stack: Vec<Frame>,
    leaf: Option<Leaf>,
    inline_stack: Vec<InlineBuilder>,
}

impl<'a> ParserState<'a> {
    fn new(line_starts: &'a [usize]) -> Self {
        Self {
            line_starts,
            root: Vec::new(),
            stack: Vec::new(),
            leaf: None,
            inline_stack: Vec::new(),
        }
    }

    fn feed(&mut self, event: Event<'_>, offset: usize) {
        match event {
            Event::Start(tag) => self.start(tag, offset),
            Event::End(tag) => self.end(tag, offset),
            Event::Text(s) => {
                if matches!(
                    self.leaf.as_ref().map(|l| &l.kind),
                    Some(LeafKind::CodeBlock { .. })
                ) {
                    self.append_leaf_text(&s);
                } else {
                    self.push_inline(Inline::Text(s.into_string()), offset);
                }
            }
            Event::Code(s) => self.push_inline(Inline::Code(s.into_string()), offset),
            Event::Html(s) => {
                if matches!(
                    self.leaf.as_ref().map(|l| &l.kind),
                    Some(LeafKind::HtmlBlock)
                ) {
                    self.append_leaf_text(&s);
                } else {
                    self.push_inline(Inline::RawHtml(s.into_string()), offset);
                }
            }
            Event::InlineHtml(s) => self.push_inline(Inline::RawHtml(s.into_string()), offset),
            Event::SoftBreak => self.push_inline(Inline::SoftBreak, offset),
            Event::HardBreak => self.push_inline(Inline::HardBreak, offset),
            Event::Rule => self.push_block(Block::new(
                BlockKind::Rule,
                line_of(self.line_starts, offset),
                line_of(self.line_starts, offset),
            )),
            Event::TaskListMarker(checked) => {
                if let Some(Frame::Item { checked: slot, .. }) = self.stack.last_mut() {
                    *slot = Some(checked);
                }
            }
            // Not produced with the options we enable, but keep the text so no
            // content is ever silently dropped.
            Event::FootnoteReference(s) => self.push_inline(Inline::Text(s.into_string()), offset),
            Event::InlineMath(s) | Event::DisplayMath(s) => {
                self.push_inline(Inline::Code(s.into_string()), offset);
            }
        }
    }

    fn append_leaf_text(&mut self, s: &str) {
        if let Some(leaf) = self.leaf.as_mut() {
            leaf.text.push_str(s);
        }
    }

    fn start(&mut self, tag: Tag<'_>, offset: usize) {
        match tag {
            Tag::Paragraph => self.open_leaf(LeafKind::Paragraph, offset),
            Tag::Heading { level, .. } => {
                self.open_leaf(LeafKind::Heading(level as u8), offset);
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
            Tag::BlockQuote(_) => {
                self.close_leaf(offset);
                self.stack.push(Frame::Quote {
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
                    rows: Vec::new(),
                    start_line: line_of(self.line_starts, offset),
                });
            }
            Tag::TableHead | Tag::TableRow => {
                self.close_leaf(offset);
                if let Some(Frame::Table { rows, .. }) = self.stack.last_mut() {
                    rows.push(Vec::new());
                }
            }
            Tag::TableCell => self.open_leaf(LeafKind::TableCell, offset),
            Tag::Emphasis => self.inline_stack.push(InlineBuilder::Emphasis {
                children: Vec::new(),
            }),
            Tag::Strong => self.inline_stack.push(InlineBuilder::Strong {
                children: Vec::new(),
            }),
            Tag::Strikethrough => self.inline_stack.push(InlineBuilder::Strikethrough {
                children: Vec::new(),
            }),
            Tag::Link { dest_url, .. } => self.inline_stack.push(InlineBuilder::Link {
                url: dest_url.into_string(),
                children: Vec::new(),
            }),
            Tag::Image { dest_url, .. } => self.inline_stack.push(InlineBuilder::Image {
                url: dest_url.into_string(),
                children: Vec::new(),
            }),
            // Definition lists / metadata blocks are not enabled; ignore.
            Tag::FootnoteDefinition(_)
            | Tag::DefinitionList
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
                let (blocks, start_line) = match frame {
                    Frame::Quote {
                        blocks, start_line, ..
                    } => (blocks, start_line),
                    _ => unreachable!(),
                };
                self.push_block(Block::new(
                    BlockKind::Quote { blocks },
                    start_line,
                    line_of(self.line_starts, offset),
                ));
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
                self.push_block(Block::new(
                    BlockKind::List {
                        ordered,
                        start,
                        items,
                    },
                    start_line,
                    line_of(self.line_starts, offset),
                ));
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
                let (alignments, rows, start_line) = match frame {
                    Frame::Table {
                        alignments,
                        rows,
                        start_line,
                    } => (alignments, rows, start_line),
                    _ => unreachable!(),
                };
                self.push_block(Block::new(
                    BlockKind::Table { alignments, rows },
                    start_line,
                    line_of(self.line_starts, offset),
                ));
            }
            TagEnd::TableHead | TagEnd::TableRow => {}
            TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Link
            | TagEnd::Image => self.close_inline(),
            TagEnd::FootnoteDefinition
            | TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
            | TagEnd::MetadataBlock(_)
            | TagEnd::Superscript
            | TagEnd::Subscript => {}
        }
    }

    fn open_leaf(&mut self, kind: LeafKind, offset: usize) {
        self.leaf = Some(Leaf {
            kind,
            inlines: Vec::new(),
            text: String::new(),
            start_line: line_of(self.line_starts, offset),
        });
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
            LeafKind::Heading(level) => BlockKind::Heading {
                level,
                inlines: leaf.inlines,
            },
            LeafKind::TableCell => {
                let inlines = leaf.inlines;
                if let Some(Frame::Table { rows, .. }) = self.stack.last_mut() {
                    if let Some(row) = rows.last_mut() {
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
        self.push_block(Block::new(kind, leaf.start_line, end_line));
    }

    fn close_inline(&mut self) {
        let Some(builder) = self.inline_stack.pop() else {
            return;
        };
        let inline = match builder {
            InlineBuilder::Strong { children } => Inline::Strong(children),
            InlineBuilder::Emphasis { children } => Inline::Emphasis(children),
            InlineBuilder::Strikethrough { children } => Inline::Strikethrough(children),
            InlineBuilder::Link { url, children } => Inline::Link { url, children },
            InlineBuilder::Image { url, children } => Inline::Image {
                alt: flatten_text(&children),
                url,
            },
        };
        if let Some(parent) = self.inline_stack.last_mut() {
            parent.children_mut().push(inline);
        } else {
            self.leaf
                .as_mut()
                .expect("inline content outside a leaf")
                .inlines
                .push(inline);
        }
    }

    fn push_inline(&mut self, inline: Inline, offset: usize) {
        if let Some(builder) = self.inline_stack.last_mut() {
            builder.children_mut().push(inline);
        } else {
            if self.leaf.is_none() {
                // Tight-list inline content: synthesize a paragraph.
                self.open_leaf(LeafKind::Paragraph, offset);
            }
            self.leaf
                .as_mut()
                .expect("inline content outside a leaf")
                .inlines
                .push(inline);
        }
    }

    fn push_block(&mut self, block: Block) {
        match self.stack.last_mut() {
            Some(Frame::Quote { blocks, .. }) | Some(Frame::Item { blocks, .. }) => {
                blocks.push(block)
            }
            Some(_) => {} // Table / List frames do not directly hold blocks.
            None => self.root.push(block),
        }
    }

    fn finish(mut self) -> Document {
        self.close_leaf(self.line_starts.len());
        debug_assert!(self.inline_stack.is_empty());
        Document { blocks: self.root }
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

/// Flatten nested inline elements into their visible text (used for image alt
/// text).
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
            Inline::SoftBreak | Inline::HardBreak => out.push(' '),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{BlockKind, Document, Inline};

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
            BlockKind::Heading { level, inlines } => {
                assert_eq!(*level, 1);
                assert_eq!(inlines, &[Inline::Text("A".into())]);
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
            BlockKind::Quote { blocks } => {
                assert_eq!(blocks.len(), 1);
                assert!(matches!(blocks[0].kind, BlockKind::Paragraph { .. }));
            }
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
            BlockKind::Table { rows, .. } => {
                assert_eq!(rows.len(), 2);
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
}
