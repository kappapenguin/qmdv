//! AST and source-mapping data types for [`Document`].

use std::ops::Range;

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
    /// UTF-8 byte range in the original Markdown source for each block, indexed
    /// by [`Block::id`]. `0..0` indicates a synthetic or recursively re-parsed
    /// block that does not map directly to a verbatim source slice.
    pub block_source_ranges: Vec<Range<usize>>,
    /// Per-block plain-text-to-source span maps, indexed by [`Block::id`].
    pub block_source_maps: Vec<SourceSpanMap>,
}

/// Mapping between a plain-text byte span (inside a block's rendered text)
/// and the corresponding byte ranges in the original Markdown source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSpan {
    /// Byte range inside the block's flattened plain text.
    pub plain: Range<usize>,
    /// Byte range of the inner text content in the original source.
    pub source: Range<usize>,
    /// Byte range including any enclosing inline Markdown delimiters
    /// (e.g. `**...**`, `` `...` ``, `[...](url)`).
    pub outer_source: Range<usize>,
}

/// Per-block mapping between plain-text byte offsets and original Markdown
/// source byte offsets.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceSpanMap {
    pub(super) spans: Vec<SourceSpan>,
    pub(super) inline_spans: Vec<SourceSpan>,
    pub(super) plain_len: usize,
    /// Optional start byte of an enclosing list item / quote prefix (e.g.
    /// `- [ ] ` or `> `) included when selection begins at plain offset 0.
    pub(super) prefix_start: Option<usize>,
}

impl SourceSpanMap {
    /// Leaf text / code / break spans recorded in plain-text order.
    pub fn spans(&self) -> &[SourceSpan] {
        &self.spans
    }

    /// Enclosing inline formatting frames (`Strong`, `Emphasis`, `Link`, …).
    pub fn inline_spans(&self) -> &[SourceSpan] {
        &self.inline_spans
    }

    /// Total plain-text byte length mapped for this block.
    pub fn plain_len(&self) -> usize {
        self.plain_len
    }

    /// Enclosing container prefix start byte (list bullet, checkbox, `> `), if any.
    pub fn prefix_start(&self) -> Option<usize> {
        self.prefix_start
    }

    /// Whether this map has no recorded leaf spans.
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }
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
    pub(super) fn new(id: usize, kind: BlockKind, start_line: usize, end_line: usize) -> Self {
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
    /// Byte offset of the task marker's middle character (`' '` / `'x'` /
    /// `'X'` inside `[ ]` / `[x]` / `[X]`) in the decoded UTF-8 source text.
    ///
    /// `None` for non-task items and for items parsed from transformed /
    /// recursively re-parsed HTML fragments where source offsets cannot be
    /// mapped back safely.
    pub task_offset: Option<usize>,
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
