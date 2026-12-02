//! OS-independent Markdown/code to GitHub-compatible HTML renderer.
//!
//! This is the Android counterpart of `qmdv-render`: instead of rasterising the
//! `qmdv-core` document model, it emits a self-contained HTML page that the
//! Android WebView displays. Everything that touches the network or the file
//! system is deliberately absent:
//!
//! * All Markdown text, code and math/mermaid sources are HTML escaped, so raw
//!   `<script>` blocks and `onerror=` attributes can never execute.
//! * Links go through [`qmdv_core::links::classify_link`]; only `http(s)` /
//!   `mailto:` links become real `href`s. Relative files become inert
//!   placeholders (the WebView cannot read SAF documents anyway) and every
//!   other scheme is refused.
//! * Images are rendered as placeholders; remote images are never fetched and
//!   local paths are never exposed as `src`.
//! * Code highlighting uses `qmdv-highlight` and is emitted as `hl-N` spans
//!   backed by a page-local stylesheet, so light/dark/AMOLED switching is a
//!   pure CSS change (no re-render, no network, no theme CSS files).
//!
//! The module is window-free and fully unit tested on the host.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use qmdv_core::doc::{AlertKind, Align, Block, BlockKind, Document, Inline, ListItem};
use qmdv_core::lines::LineSource;
use qmdv_core::links::{classify_link, LinkTarget};
use qmdv_highlight::{
    HighlightStyle, Highlighter, LineHighlighter, StyledSpan, MAX_CHECKPOINT_FILE_BYTES, TAB_WIDTH,
};
use serde::Serialize;

/// Maximum number of source lines rendered for one document/code page.
///
/// The Android WebView has to parse the whole HTML string, so an enormous file
/// would freeze the UI. Beyond this limit the head of the file is rendered with
/// an explicit truncation notice.
pub const MAX_RENDER_LINES: usize = 20_000;

/// Lucide `copy` icon (ISC, see `assets/icons/`) for the icon-only copy button.
const COPY_ICON_SVG: &str = concat!(
    r#"<svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">"#,
    r#"<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/>"#,
    r#"<path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>"#,
    "</svg>"
);

/// Maximum number of AST blocks rendered into one Markdown page.
///
/// The byte cap alone is not enough: 4 MiB of very short lines (e.g. `a\n\n`
/// repeated) becomes hundreds of thousands of `<p>` elements and a DOM that
/// freezes the WebView. Rendering stops after this many blocks (nested list /
/// quote / details members count too) and appends the same truncation banner
/// style used by the byte limit.
pub const MAX_RENDER_BLOCKS: usize = 20_000;

/// Maximum Markdown source size accepted by [`render_markdown`] (4 MiB).
///
/// The parsed AST, the generated HTML and the WebView's DOM all live in the
/// app heap at the same time, so an unbounded input can OOM a low-memory
/// device. Larger documents are cut at a UTF-8 character boundary and the page
/// starts with an explicit truncation banner.
pub const MAX_MARKDOWN_BYTES: usize = 4 * 1024 * 1024;

/// Origin served by `WebViewAssetLoader` on Android.
const ASSET_HOST: &str = "appassets.androidplatform.net";

/// Code fences (inside Markdown) larger than this are shown as plain escaped
/// text instead of being tokenised; the full-file limit is reused because the
/// resident highlight cost is the same.
const MAX_HIGHLIGHTED_CODE_BLOCK_BYTES: usize = qmdv_highlight::MAX_FULL_FILE_BYTES;

/// One heading of the document outline (table of contents).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TocItem {
    /// Heading level, 1–6.
    pub level: u8,
    /// Plain-text heading text.
    pub text: String,
    /// GitHub anchor slug (matches the `id` of the rendered heading).
    pub slug: String,
}

/// Rendered HTML plus the extracted outline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RenderResult {
    /// Complete standalone HTML document (CSS + bundled asset references).
    pub html: String,
    /// Headings found in the document, in source order.
    pub toc: Vec<TocItem>,
    /// Whether the page contains a code block (highlight styles were emitted).
    pub has_code: bool,
    /// Whether the page contains math, so KaTeX was bundled into the page.
    pub has_math: bool,
    /// Whether the page contains Mermaid diagrams, so mermaid.js was bundled.
    pub has_mermaid: bool,
}

/// Assets a page actually needs. Loading the 5.5 MB Mermaid bundle (and KaTeX)
/// for a plain Markdown page wastes startup time and memory on a phone, so the
/// shell only references them when the document really uses them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PageFeatures {
    has_math: bool,
    has_mermaid: bool,
    has_code: bool,
}

/// Version string reported to the Android UI.
pub fn version() -> &'static str {
    qmdv_core::VERSION
}

/// Render Markdown to a complete HTML page and extract its outline.
pub fn render_markdown(markdown: &str, dark: bool) -> RenderResult {
    let (markdown, truncated) = clamp_source(markdown, MAX_MARKDOWN_BYTES);
    let document = Document::parse(markdown);
    let toc = collect_toc(&document);

    let mut renderer = HtmlRenderer {
        highlighter: Highlighter::global(),
        has_math: false,
        has_mermaid: false,
        has_code: false,
        rendered_blocks: 0,
        truncated: false,
        styles: StyleRegistry::default(),
        footnote_blocks: document
            .footnote_targets
            .iter()
            .map(|(number, index)| (*index, *number))
            .collect(),
    };

    let mut body = String::with_capacity(markdown.len() * 3 / 2 + 256);
    if truncated {
        writeln!(
            body,
            "<p class=\"qmdv-truncated\">入力が大きすぎるため先頭 {} MiB のみ表示します</p>",
            MAX_MARKDOWN_BYTES / (1024 * 1024)
        )
        .ok();
    }
    renderer.render_blocks(&document.blocks, &mut body, true);
    if renderer.truncated {
        writeln!(
            body,
            "<p class=\"qmdv-truncated\">ブロック数が多すぎるため先頭 {} ブロックのみ表示します</p>",
            MAX_RENDER_BLOCKS
        )
        .ok();
    }

    let features = renderer.features();
    RenderResult {
        html: page_html(
            &body,
            dark,
            "qmdv-markdown-page",
            features,
            &renderer.styles.css(),
        ),
        toc,
        has_code: features.has_code,
        has_math: features.has_math,
        has_mermaid: features.has_mermaid,
    }
}

/// Clamp a source string to at most `max` bytes without splitting a UTF-8
/// character. Returns the (possibly shortened) slice plus whether it was cut.
fn clamp_source(source: &str, max: usize) -> (&str, bool) {
    if source.len() <= max {
        return (source, false);
    }
    let mut end = max;
    while end > 0 && !source.is_char_boundary(end) {
        end -= 1;
    }
    (&source[..end], true)
}

/// Render Markdown as the JSON string consumed by `NativeBridge`.
///
/// Shape: `{"html":"…","toc":[…],"has_code":false,"has_math":false,
/// "has_mermaid":false}`.
pub fn render_markdown_json(markdown: &str, dark: bool) -> String {
    let result = render_markdown(markdown, dark);
    serde_json::to_string(&result).unwrap_or_else(|_| "{\"html\":\"\",\"toc\":[]}".to_owned())
}

/// Render a source file as a line-numbered, syntax-highlighted HTML page.
pub fn render_code(source: &str, filename: &str, dark: bool) -> String {
    // Markdown と同じ 4MiB 上限をコードページにも適用する。Kotlin 側は上限より
    // 数バイト多く読むため、超過時は UTF-8 境界で切り詰めてバナーを表示する
    //（以前は行数上限だけで、行数が少ない巨大ファイルは黙って切れていた）。
    let (source, truncated) = clamp_source(source, MAX_MARKDOWN_BYTES);
    let lines = LineSource::from_text(source);
    let total = lines.line_count();
    let limit = total.min(MAX_RENDER_LINES);
    let bytes = source.len();

    // One forward pass: the incremental highlighter is driven line by line, so
    // highlighting `limit` lines costs O(limit) regardless of the file size.
    // (`HighlightJob::spans_for_line` would re-parse from the nearest
    // checkpoint for every line, i.e. O(limit x checkpoint interval).)
    //
    // Both palettes are advanced together so every token gets a class that
    // resolves to a light and a dark colour: the WebView can then switch theme
    // by flipping `data-theme` instead of re-rendering the whole page.
    let mut highlighters = if bytes <= MAX_CHECKPOINT_FILE_BYTES {
        let highlighter = Highlighter::global();
        let syntax = highlighter.syntax_for_path(Path::new(filename));
        Some((
            highlighter.line_highlighter(syntax, false),
            highlighter.line_highlighter(syntax, true),
        ))
    } else {
        None
    };
    let mut styles = StyleRegistry::default();

    let mut body = String::with_capacity(bytes + limit.saturating_mul(96) + 1024);
    if truncated {
        writeln!(
            body,
            "<p class=\"qmdv-truncated\">入力が大きすぎるため先頭 {} MiB のみ表示します</p>",
            MAX_MARKDOWN_BYTES / (1024 * 1024)
        )
        .ok();
    }
    body.push_str("<div class=\"qmdv-code-file-wrap\">\n");
    body.push_str("<div class=\"qmdv-file-header\">");
    if !filename.is_empty() {
        body.push_str("<span class=\"qmdv-code-title\">");
        push_escaped(&mut body, filename);
        body.push_str("</span>");
    }
    body.push_str(
        "<button class=\"qmdv-copy\" type=\"button\" onclick=\"qmdvCopyFile()\" \
         aria-label=\"コピー\" title=\"コピー\">",
    );
    body.push_str(COPY_ICON_SVG);
    body.push_str("</button>");
    body.push_str("</div>\n");
    // The gutter width follows the total line count so five-digit files do not
    // push the code to the right on every line. Count digits without building a
    // temporary String for the line number.
    let mut gutter_digits = 1usize;
    let mut line_number = total.max(1);
    while line_number >= 10 {
        gutter_digits += 1;
        line_number /= 10;
    }
    write!(
        body,
        "<pre class=\"qmdv-code qmdv-code-file\" style=\"--ln-ch: {gutter_digits}ch\">"
    )
    .ok();
    for index in 0..limit {
        body.push_str("<span class=\"code-line\"><span class=\"ln\">");
        write!(body, "{}", index + 1).ok();
        body.push_str("</span><span class=\"lc\">");
        match highlighters.as_mut() {
            Some((light, dark_spans)) => {
                push_highlighted_line(&mut body, &lines, light, dark_spans, &mut styles, index);
            }
            None => push_escaped(&mut body, lines.line(index).unwrap_or("")),
        }
        body.push_str("</span></span>");
    }
    body.push_str("</pre>\n");
    if total > limit {
        writeln!(
            body,
            "<p class=\"qmdv-truncated\">先頭 {} 行のみ表示（全 {} 行）</p>",
            limit, total
        )
        .ok();
    }
    body.push_str("</div>\n");

    page_html(
        &body,
        dark,
        "qmdv-code-page",
        PageFeatures {
            has_code: true,
            ..PageFeatures::default()
        },
        &styles.css(),
    )
}

/// Whether a file name should be opened in the Markdown renderer.
pub fn is_markdown_filename(name: &str) -> bool {
    let extension = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => extension,
        _ => return false,
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "md" | "markdown" | "mdown" | "mkd" | "mkdn" | "mdx" | "mdtxt" | "mdtext"
    )
}

/// Heuristic binary sniffing for files opened from a SAF document.
///
/// A NUL byte or a high ratio of control bytes in the first 8 KiB marks the
/// file as binary. Valid UTF-8 multi-byte sequences are *not* considered
/// binary, so Japanese text is classified as text as expected.
pub fn is_binary_bytes(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(8192)];
    if sample.is_empty() {
        return false;
    }
    if sample.contains(&0) {
        return true;
    }
    let mut suspicious = 0usize;
    for &byte in sample {
        let control = byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r' | 0x0c | 0x08 | 0x1b);
        if control || byte == 0x7f {
            suspicious += 1;
        }
    }
    suspicious * 100 >= sample.len() * 15
}

/// Extract the table of contents, dropping the synthetic `脚注` section that
/// `qmdv-core` appends for footnote definitions (it has no source line).
fn collect_toc(document: &Document) -> Vec<TocItem> {
    document
        .outline()
        .iter()
        .filter(|item| {
            document
                .blocks
                .get(item.block)
                .is_some_and(|block| block.start_line > 0)
        })
        .map(|item| TocItem {
            level: item.level,
            text: item.text.clone(),
            slug: item.slug.clone(),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// HTML rendering
// ---------------------------------------------------------------------------

struct HtmlRenderer {
    highlighter: Highlighter,
    has_math: bool,
    has_mermaid: bool,
    has_code: bool,
    /// Blocks emitted so far (top-level and nested), capped by
    /// [`MAX_RENDER_BLOCKS`].
    rendered_blocks: usize,
    /// Set when the block cap stopped rendering early.
    truncated: bool,
    /// Interned highlight classes for this page (light + dark palettes).
    styles: StyleRegistry,
    /// Top-level block index -> footnote number (for `<li id="fn-N">`).
    footnote_blocks: HashMap<usize, usize>,
}

impl HtmlRenderer {
    fn features(&self) -> PageFeatures {
        PageFeatures {
            has_math: self.has_math,
            has_mermaid: self.has_mermaid,
            has_code: self.has_code,
        }
    }

    fn render_blocks(&mut self, blocks: &[Block], out: &mut String, top_level: bool) {
        for (index, block) in blocks.iter().enumerate() {
            if !self.take_block_budget() {
                return;
            }
            let footnote = if top_level {
                self.footnote_blocks.get(&index).copied()
            } else {
                None
            };
            self.render_block(block, footnote, out);
        }
    }

    /// Charge one block against [`MAX_RENDER_BLOCKS`]. Returns `false` (and
    /// marks the page truncated) once the budget is exhausted, so the caller
    /// can stop at a safe boundary and still close its tags.
    fn take_block_budget(&mut self) -> bool {
        if self.truncated {
            return false;
        }
        if self.rendered_blocks >= MAX_RENDER_BLOCKS {
            self.truncated = true;
            return false;
        }
        self.rendered_blocks += 1;
        true
    }

    fn render_block(&mut self, block: &Block, footnote: Option<usize>, out: &mut String) {
        match &block.kind {
            BlockKind::Heading {
                level,
                inlines,
                slug,
            } => {
                let level = (*level).clamp(1, 6);
                write!(out, "<h{level} id=\"").ok();
                push_escaped(out, slug);
                write!(out, "\">").ok();
                self.render_inlines(inlines, out);
                writeln!(out, "</h{level}>").ok();
            }
            BlockKind::Paragraph { inlines, align } => {
                match align {
                    Align::None => out.push_str("<p>"),
                    Align::Left => out.push_str("<p style=\"text-align:left\">"),
                    Align::Center => out.push_str("<p style=\"text-align:center\">"),
                    Align::Right => out.push_str("<p style=\"text-align:right\">"),
                }
                self.render_inlines(inlines, out);
                out.push_str("</p>\n");
            }
            BlockKind::List {
                ordered,
                start,
                items,
            } => self.render_list(*ordered, *start, items, footnote, out),
            BlockKind::Quote { kind, blocks } => {
                if kind.is_alert() {
                    let name = alert_name(*kind);
                    write!(
                        out,
                        "<div class=\"markdown-alert markdown-alert-{name}\">\n\
                         <p class=\"markdown-alert-title\">{}</p>\n",
                        kind.label()
                    )
                    .ok();
                    self.render_blocks(blocks, out, false);
                    out.push_str("</div>\n");
                } else {
                    out.push_str("<blockquote>\n");
                    self.render_blocks(blocks, out, false);
                    out.push_str("</blockquote>\n");
                }
            }
            BlockKind::CodeBlock {
                lang,
                filename,
                text,
            } => self.render_code_block(lang, filename.as_deref(), text, out),
            BlockKind::MathBlock { tex } => {
                self.has_math = true;
                out.push_str("<div class=\"qmdv-math-block\" data-tex=\"");
                push_escaped(out, tex);
                out.push_str("\">");
                push_escaped(out, tex);
                out.push_str("</div>\n");
            }
            BlockKind::Mermaid { source } => {
                self.has_mermaid = true;
                out.push_str("<div class=\"mermaid\">");
                push_escaped(out, source);
                out.push_str("</div>\n");
            }
            BlockKind::Rule => out.push_str("<hr>\n"),
            BlockKind::RawHtml { text } => {
                // Never interpolate raw HTML: unknown mark-up is shown verbatim
                // as escaped text, exactly like a browser would show a broken
                // tag but without ever executing it.
                out.push_str("<pre class=\"qmdv-raw-html\"><code>");
                push_escaped(out, text);
                out.push_str("</code></pre>\n");
            }
            BlockKind::Table {
                alignments,
                header,
                rows,
            } => self.render_table(alignments, header, rows, out),
            BlockKind::Details {
                summary,
                blocks,
                open,
            } => {
                out.push_str("<details");
                if *open {
                    out.push_str(" open");
                }
                out.push_str(">\n<summary>");
                if summary.is_empty() {
                    out.push_str("詳細");
                } else {
                    self.render_inlines(summary, out);
                }
                out.push_str("</summary>\n");
                self.render_blocks(blocks, out, false);
                out.push_str("</details>\n");
            }
        }
    }

    fn render_list(
        &mut self,
        ordered: bool,
        start: u64,
        items: &[ListItem],
        footnote: Option<usize>,
        out: &mut String,
    ) {
        let tag = if ordered { "ol" } else { "ul" };
        write!(out, "<{tag}").ok();
        if ordered && start != 1 {
            write!(out, " start=\"{start}\"").ok();
        }
        let has_tasks = items.iter().any(|item| item.checked.is_some());
        let mut classes = String::new();
        if has_tasks {
            classes.push_str("contains-task-list");
        }
        if footnote.is_some() {
            if !classes.is_empty() {
                classes.push(' ');
            }
            classes.push_str("qmdv-footnote-list");
        }
        if !classes.is_empty() {
            write!(out, " class=\"{classes}\"").ok();
        }
        // The back-reference target lives on the single `<li>` below; an extra
        // `id` on the `<ol>` would create a duplicate DOM id.
        out.push_str(">\n");

        for item in items {
            if !self.take_block_budget() {
                break;
            }
            out.push_str("<li");
            let mut classes = String::new();
            if item.checked.is_some() {
                classes.push_str("task-list-item");
            }
            if !classes.is_empty() {
                write!(out, " class=\"{classes}\"").ok();
            }
            if let Some(number) = footnote {
                write!(out, " id=\"fn-{number}\"").ok();
            }
            out.push('>');
            match item.checked {
                Some(true) => out.push_str(
                    "<input type=\"checkbox\" class=\"task-list-item-checkbox\" checked disabled> ",
                ),
                Some(false) => out.push_str(
                    "<input type=\"checkbox\" class=\"task-list-item-checkbox\" disabled> ",
                ),
                None => {}
            }
            self.render_blocks(&item.blocks, out, false);
            if let Some(number) = footnote {
                write!(
                    out,
                    "<a class=\"qmdv-footnote-backref\" href=\"#fnref-{number}\">↩</a>"
                )
                .ok();
            }
            out.push_str("</li>\n");
        }
        writeln!(out, "</{tag}>").ok();
    }

    fn render_table(
        &mut self,
        alignments: &[Align],
        header: &[Vec<Vec<Inline>>],
        rows: &[Vec<Vec<Inline>>],
        out: &mut String,
    ) {
        out.push_str("<div class=\"qmdv-table-wrap\">\n<table>\n");
        if !header.is_empty() {
            out.push_str("<thead>\n");
            for row in header {
                if !self.take_block_budget() {
                    break;
                }
                out.push_str("<tr>");
                for (index, cell) in row.iter().enumerate() {
                    let align = alignments.get(index).copied().unwrap_or(Align::None);
                    write!(out, "<th{}>", align_style(align)).ok();
                    self.render_inlines(cell, out);
                    out.push_str("</th>");
                }
                out.push_str("</tr>\n");
            }
            out.push_str("</thead>\n");
        }
        if !rows.is_empty() {
            out.push_str("<tbody>\n");
            for row in rows {
                if !self.take_block_budget() {
                    break;
                }
                out.push_str("<tr>");
                for (index, cell) in row.iter().enumerate() {
                    let align = alignments.get(index).copied().unwrap_or(Align::None);
                    write!(out, "<td{}>", align_style(align)).ok();
                    self.render_inlines(cell, out);
                    out.push_str("</td>");
                }
                out.push_str("</tr>\n");
            }
            out.push_str("</tbody>\n");
        }
        out.push_str("</table>\n</div>\n");
    }

    fn render_code_block(
        &mut self,
        lang: &str,
        filename: Option<&str>,
        text: &str,
        out: &mut String,
    ) {
        self.has_code = true;
        let source = LineSource::from_text(text);
        let total = source.line_count();
        let limit = total.min(MAX_RENDER_LINES);

        // The header (file name / language / copy button) is a sibling of
        // `<pre>`, never inside it: copying `pre code` must not include it.
        out.push_str("<div class=\"qmdv-code-block\">\n<div class=\"qmdv-code-header\">");
        if let Some(filename) = filename.filter(|name| !name.is_empty()) {
            out.push_str("<span class=\"qmdv-code-title\">");
            push_escaped(out, filename);
            out.push_str("</span>");
        }
        out.push_str("<span class=\"qmdv-code-lang\">");
        push_escaped(out, if lang.is_empty() { "text" } else { lang });
        out.push_str("</span>");
        out.push_str(
            "<button class=\"qmdv-copy\" type=\"button\" onclick=\"qmdvCopyCode(this)\" \
             aria-label=\"コピー\" title=\"コピー\">",
        );
        out.push_str(COPY_ICON_SVG);
        out.push_str("</button>");
        out.push_str("</div>\n<pre class=\"qmdv-code\"><code");
        if !lang.is_empty() {
            out.push_str(" class=\"language-");
            push_escaped(out, lang);
            out.push('"');
        }
        out.push('>');

        if text.len() <= MAX_HIGHLIGHTED_CODE_BLOCK_BYTES {
            let syntax = self.highlighter.syntax_for_token(lang);
            let mut light = self.highlighter.line_highlighter(syntax, false);
            let mut dark = self.highlighter.line_highlighter(syntax, true);
            for index in 0..limit {
                if index > 0 {
                    out.push('\n');
                }
                push_highlighted_line(out, &source, &mut light, &mut dark, &mut self.styles, index);
            }
        } else {
            for index in 0..limit {
                if index > 0 {
                    out.push('\n');
                }
                push_escaped(out, source.line(index).unwrap_or(""));
            }
        }
        out.push_str("</code></pre>\n</div>\n");
        if total > limit {
            writeln!(
                out,
                "<p class=\"qmdv-truncated\">先頭 {} 行のみ表示（全 {} 行）</p>",
                limit, total
            )
            .ok();
        }
    }

    fn render_inlines(&mut self, inlines: &[Inline], out: &mut String) {
        for inline in inlines {
            self.render_inline(inline, out);
        }
    }

    fn render_inline(&mut self, inline: &Inline, out: &mut String) {
        match inline {
            Inline::Text(text) => push_escaped(out, text),
            Inline::Strong(children) => {
                out.push_str("<strong>");
                self.render_inlines(children, out);
                out.push_str("</strong>");
            }
            Inline::Emphasis(children) => {
                out.push_str("<em>");
                self.render_inlines(children, out);
                out.push_str("</em>");
            }
            Inline::Strikethrough(children) => {
                out.push_str("<del>");
                self.render_inlines(children, out);
                out.push_str("</del>");
            }
            Inline::Code(code) => {
                out.push_str("<code>");
                push_escaped(out, code);
                out.push_str("</code>");
            }
            Inline::Link(link) => self.render_link(&link.url, &link.children, out),
            Inline::Image(image) => self.render_image(&image.url, &image.alt, image.width, out),
            Inline::SoftBreak => out.push('\n'),
            Inline::HardBreak => out.push_str("<br>\n"),
            Inline::Kbd(children) => {
                out.push_str("<kbd>");
                self.render_inlines(children, out);
                out.push_str("</kbd>");
            }
            Inline::Superscript(children) => {
                out.push_str("<sup>");
                self.render_inlines(children, out);
                out.push_str("</sup>");
            }
            Inline::Subscript(children) => {
                out.push_str("<sub>");
                self.render_inlines(children, out);
                out.push_str("</sub>");
            }
            Inline::Math(math) => {
                self.has_math = true;
                let class = if math.display {
                    "qmdv-math-block"
                } else {
                    "qmdv-math-inline"
                };
                write!(out, "<span class=\"{class}\" data-tex=\"").ok();
                push_escaped(out, &math.tex);
                out.push_str("\">");
                push_escaped(out, &math.tex);
                out.push_str("</span>");
            }
            Inline::FootnoteReference(reference) => {
                let number = reference.number;
                write!(
                    out,
                    "<sup class=\"qmdv-footnote-ref\">\
                     <a id=\"fnref-{number}\" href=\"#fn-{number}\">{number}</a></sup>"
                )
                .ok();
            }
            Inline::RawHtml(text) => push_escaped(out, text),
        }
    }

    fn render_link(&mut self, url: &str, children: &[Inline], out: &mut String) {
        match classify_link(url, Path::new("")) {
            LinkTarget::Anchor(fragment) => {
                out.push_str("<a class=\"qmdv-anchor-link\" href=\"#");
                push_escaped(out, &fragment);
                out.push_str("\">");
                self.render_inlines(children, out);
                out.push_str("</a>");
            }
            LinkTarget::External(external) => {
                // The bundled asset origin is the page's own origin: emitting
                // it as a real link would let the WebView navigate away from
                // the rendered document, so it is inert like a blocked link.
                if is_asset_origin(&external) {
                    out.push_str("<span class=\"qmdv-link-blocked\">");
                    self.render_inlines(children, out);
                    out.push_str("</span>");
                    return;
                }
                out.push_str("<a href=\"");
                push_escaped(out, &external);
                out.push_str("\" rel=\"noopener noreferrer\" referrerpolicy=\"no-referrer\">");
                self.render_inlines(children, out);
                out.push_str("</a>");
            }
            LinkTarget::File(path) => {
                // SAF documents cannot be navigated to from the WebView, so the
                // path is only kept as inert metadata for a future in-app open.
                // A `<span>` (rather than `href="#"`) avoids a jump to the top.
                out.push_str("<span class=\"qmdv-file-link\" data-path=\"");
                push_escaped(out, &path.to_string_lossy());
                out.push_str("\">");
                self.render_inlines(children, out);
                out.push_str("</span>");
            }
            LinkTarget::None => {
                out.push_str("<span class=\"qmdv-link-blocked\">");
                self.render_inlines(children, out);
                out.push_str("</span>");
            }
        }
    }

    fn render_image(&mut self, url: &str, alt: &str, width: Option<u32>, out: &mut String) {
        let alt = if alt.is_empty() { "画像" } else { alt };
        match classify_link(url, Path::new("")) {
            LinkTarget::File(path) => {
                // Placeholder only: the WebView must not request the file, and
                // SAF documents are not reachable from the asset origin.
                out.push_str("<span class=\"qmdv-image\" role=\"img\" alt=\"");
                push_escaped(out, alt);
                out.push_str("\" data-src=\"");
                push_escaped(out, &path.to_string_lossy());
                out.push('"');
                if let Some(width) = width {
                    write!(out, " data-width=\"{width}\"").ok();
                }
                out.push('>');
                push_escaped(out, alt);
                out.push_str("</span>");
            }
            _ => {
                out.push_str(
                    "<span class=\"qmdv-image-blocked\" title=\"外部画像は読み込みません\">[画像: ",
                );
                push_escaped(out, alt);
                out.push_str("]</span>");
            }
        }
    }
}

fn alert_name(kind: AlertKind) -> &'static str {
    match kind {
        AlertKind::Note => "note",
        AlertKind::Tip => "tip",
        AlertKind::Important => "important",
        AlertKind::Warning => "warning",
        AlertKind::Caution => "caution",
        AlertKind::Plain => "note",
    }
}

fn align_style(align: Align) -> &'static str {
    match align {
        Align::None => "",
        Align::Left => " style=\"text-align:left\"",
        Align::Center => " style=\"text-align:center\"",
        Align::Right => " style=\"text-align:right\"",
    }
}

/// Whether an `http(s)` URL points at the local asset origin.
///
/// The comparison is deliberately scheme/port/userinfo tolerant: any URL whose
/// host is [`ASSET_HOST`] must never become a navigable external link.
fn is_asset_origin(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    let Some(rest) = rest else {
        return false;
    };
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = host_port.split(':').next().unwrap_or(host_port);
    host == ASSET_HOST
}

/// Append one line of a highlight job as escaped, coloured spans.
///
/// Both palette highlighters must be advanced in source order: this is the
/// single forward pass that replaces the per-line checkpoint re-parsing of
/// `HighlightJob::spans_for_line`. The light and dark spans cover the same
/// source text, so they can be paired into one class that resolves per theme.
fn push_highlighted_line(
    out: &mut String,
    source: &LineSource,
    light: &mut LineHighlighter<'_>,
    dark: &mut LineHighlighter<'_>,
    styles: &mut StyleRegistry,
    index: usize,
) {
    let display = source
        .display_line(index, TAB_WIDTH)
        .unwrap_or(std::borrow::Cow::Borrowed(""));
    let light_spans = light.highlight_line(&display);
    let dark_spans = dark.highlight_line(&display);
    push_spans(out, &display, &light_spans, &dark_spans, styles);
}

fn push_spans(
    out: &mut String,
    line: &str,
    light_spans: &[StyledSpan],
    dark_spans: &[StyledSpan],
    styles: &mut StyleRegistry,
) {
    if light_spans.is_empty() && dark_spans.is_empty() {
        push_escaped(out, line);
        return;
    }

    // Fast path: both themes produced the same token boundaries (the usual
    // case for plain text and for most syntect languages), so the pair can be
    // emitted without allocating a boundary list.
    let same_ranges = light_spans.len() == dark_spans.len()
        && light_spans
            .iter()
            .zip(dark_spans)
            .all(|(light, dark)| light.range == dark.range);
    if same_ranges {
        let mut covered = 0usize;
        for (light, dark) in light_spans.iter().zip(dark_spans) {
            let start = snap_boundary(line, light.range.start);
            let end = snap_boundary(line, light.range.end);
            if start > covered {
                push_escaped(out, &line[covered..start]);
                covered = start;
            }
            if end <= covered {
                continue;
            }
            let start = covered.max(start);
            let class = styles.class_for(light.style, dark.style);
            write!(out, "<span class=\"hl-{class}\">").ok();
            push_escaped(out, &line[start..end]);
            out.push_str("</span>");
            covered = end;
        }
        if covered < line.len() {
            push_escaped(out, &line[covered..]);
        }
        return;
    }

    // Slow path: the themes merged different runs. Split at every boundary so
    // each character range has one light and one dark style.
    let mut boundaries = Vec::with_capacity(light_spans.len() * 2 + dark_spans.len() * 2 + 2);
    boundaries.push(0);
    boundaries.push(line.len());
    for span in light_spans.iter().chain(dark_spans) {
        boundaries.push(snap_boundary(line, span.range.start));
        boundaries.push(snap_boundary(line, span.range.end));
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    for pair in boundaries.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        match (style_at(light_spans, start), style_at(dark_spans, start)) {
            (None, None) => push_escaped(out, &line[start..end]),
            (light, dark) => {
                // A gap in one theme only (rare) borrows the other palette's
                // style so the text still gets a class.
                let pair = match (light, dark) {
                    (Some(light), Some(dark)) => (light, dark),
                    (Some(style), None) | (None, Some(style)) => (style, style),
                    (None, None) => unreachable!(),
                };
                let class = styles.class_for(pair.0, pair.1);
                write!(out, "<span class=\"hl-{class}\">").ok();
                push_escaped(out, &line[start..end]);
                out.push_str("</span>");
            }
        }
    }
}

/// Style covering `offset`, or `None` when the offset falls in an unstyled gap
/// (the generic tokenizer deliberately leaves punctuation uncoloured).
fn style_at(spans: &[StyledSpan], offset: usize) -> Option<HighlightStyle> {
    spans
        .iter()
        .find(|span| span.range.start <= offset && offset < span.range.end)
        .map(|span| span.style)
}

/// Clamp `byte` to `line` and snap it down to a character boundary.
fn snap_boundary(line: &str, mut byte: usize) -> usize {
    byte = byte.min(line.len());
    while byte > 0 && !line.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// A highlight style reduced to a hashable key (`fg` plus font flags).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct StyleKey {
    fg: u32,
    flags: u8,
}

impl StyleKey {
    fn from_style(style: HighlightStyle) -> Self {
        let fg =
            (u32::from(style.fg.r) << 16) | (u32::from(style.fg.g) << 8) | u32::from(style.fg.b);
        let mut flags = 0;
        if style.bold {
            flags |= 1;
        }
        if style.italic {
            flags |= 2;
        }
        if style.underline {
            flags |= 4;
        }
        Self { fg, flags }
    }

    fn push_css(self, out: &mut String) {
        write!(out, "color:#{:06x}", self.fg).ok();
        if self.flags & 1 != 0 {
            out.push_str(";font-weight:bold");
        }
        if self.flags & 2 != 0 {
            out.push_str(";font-style:italic");
        }
        if self.flags & 4 != 0 {
            out.push_str(";text-decoration:underline");
        }
    }
}

/// Interns `(light, dark)` style pairs into `hl-N` classes for one page.
///
/// The emitted CSS is keyed on `html[data-theme]`, so switching between light,
/// dark and AMOLED only changes the theme attribute: the WebView never has to
/// re-render the HTML.
#[derive(Debug, Default)]
struct StyleRegistry {
    classes: HashMap<(StyleKey, StyleKey), usize>,
    pairs: Vec<(StyleKey, StyleKey)>,
}

impl StyleRegistry {
    fn class_for(&mut self, light: HighlightStyle, dark: HighlightStyle) -> usize {
        let key = (StyleKey::from_style(light), StyleKey::from_style(dark));
        if let Some(&index) = self.classes.get(&key) {
            return index;
        }
        let index = self.pairs.len();
        self.classes.insert(key, index);
        self.pairs.push(key);
        index
    }

    fn css(&self) -> String {
        if self.pairs.is_empty() {
            return String::new();
        }
        let mut css = String::with_capacity(self.pairs.len() * 200 + 16);
        for (index, (light, dark)) in self.pairs.iter().enumerate() {
            write!(css, "html[data-theme=\"light\"] .hl-{index}{{").ok();
            light.push_css(&mut css);
            css.push_str("}\n");
            // AMOLED reuses the dark token palette; only the surfaces change.
            for theme in ["dark", "amoled"] {
                write!(css, "html[data-theme=\"{theme}\"] .hl-{index}{{").ok();
                dark.push_css(&mut css);
                css.push_str("}\n");
            }
        }
        css
    }
}

/// Append `text` with the five HTML-significant characters escaped.
///
/// This is the allocation-free path used for both element bodies and quoted
/// attribute values, so the renderer never builds a temporary escaped String.
fn push_escaped(out: &mut String, text: &str) {
    let mut last = 0usize;
    for (index, byte) in text.bytes().enumerate() {
        let replacement = match byte {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            _ => continue,
        };
        if last < index {
            out.push_str(&text[last..index]);
        }
        out.push_str(replacement);
        last = index + 1;
    }
    if last < text.len() {
        out.push_str(&text[last..]);
    }
}

// ---------------------------------------------------------------------------
// Page shell (CSS + bundled Mermaid/KaTeX scripts)
// ---------------------------------------------------------------------------

fn page_html(
    body: &str,
    dark: bool,
    body_class: &str,
    features: PageFeatures,
    highlight_css: &str,
) -> String {
    page_html_with_theme(
        body,
        if dark { "dark" } else { "light" },
        body_class,
        features,
        highlight_css,
    )
}

/// Shell with an explicit theme name, so an AMOLED document can be produced
/// without changing the existing `dark: bool` entry points.
fn page_html_with_theme(
    body: &str,
    theme: &str,
    body_class: &str,
    features: PageFeatures,
    highlight_css: &str,
) -> String {
    let mut html =
        String::with_capacity(body.len() + STYLE.len() + SCRIPT.len() + highlight_css.len() + 4096);
    html.push_str("<!DOCTYPE html>\n<html lang=\"ja\" data-theme=\"");
    html.push_str(theme);
    html.push_str("\" data-wrap=\"0\"");
    if features.has_code {
        html.push_str(" data-code=\"1\"");
    }
    html.push_str(">\n<head>\n<meta charset=\"utf-8\">\n");
    html.push_str(
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, maximum-scale=5, user-scalable=yes\">\n",
    );
    html.push_str("<meta name=\"referrer\" content=\"no-referrer\">\n");
    html.push_str(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; \
         script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; \
         font-src 'self' data:; img-src 'self' data:; connect-src 'none'; \
         frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'\">\n",
    );
    // KaTeX's stylesheet is only useful (and only costs a request) when the
    // document has math.
    if features.has_math {
        html.push_str("<link rel=\"stylesheet\" href=\"katex/katex.min.css\">\n");
    }
    html.push_str("<style>\n");
    html.push_str(STYLE);
    html.push_str(highlight_css);
    html.push_str("</style>\n</head>\n<body class=\"");
    html.push_str(body_class);
    html.push_str("\">\n<main class=\"markdown-body\">\n");
    html.push_str(body);
    html.push_str("\n</main>\n");
    // Deferred scripts run before DOMContentLoaded, which is where the inline
    // script starts rendering math/diagrams (see `initPage`).
    if features.has_math {
        html.push_str("<script defer src=\"katex/katex.min.js\"></script>\n");
    }
    if features.has_mermaid {
        html.push_str("<script defer src=\"mermaid/mermaid.min.js\"></script>\n");
    }
    html.push_str("<script>\n");
    html.push_str(SCRIPT);
    html.push_str("</script>\n</body>\n</html>\n");
    html
}

const STYLE: &str = r#"
:root {
    color-scheme: light;
    --bg: #ffffff;
    --fg: #1f2328;
    --muted: #59636e;
    --border: #d1d9e0;
    --border-muted: #eef1f4;
    --link: #0969da;
    --code-bg: #f6f8fa;
    --inline-code-bg: rgba(129, 139, 152, 0.15);
    --quote-fg: #59636e;
    --quote-border: #d1d9e0;
    --table-header: #f6f8fa;
    --table-stripe: #f6f8fa;
    --kbd-bg: #f6f8fa;
    --kbd-border: #d1d9e0;
    --image-bg: #f6f8fa;
    --alert-note: #0969da;
    --alert-tip: #1a7f37;
    --alert-important: #8250df;
    --alert-warning: #9a6700;
    --alert-caution: #d1242f;
    --alert-note-bg: #ddf4ff;
    --alert-tip-bg: #dafbe1;
    --alert-important-bg: #fbefff;
    --alert-warning-bg: #fff8c5;
    --alert-caution-bg: #ffebe9;
    --mark-bg: #fff8c5;
}
html[data-theme="dark"] {
    color-scheme: dark;
    --bg: #0d1117;
    --fg: #e6edf3;
    --muted: #9198a1;
    --border: #3d444d;
    --border-muted: #21262d;
    --link: #4493f8;
    --code-bg: #151b23;
    --inline-code-bg: rgba(101, 108, 118, 0.35);
    --quote-fg: #9198a1;
    --quote-border: #3d444d;
    --table-header: #151b23;
    --table-stripe: #151b23;
    --kbd-bg: #151b23;
    --kbd-border: #3d444d;
    --image-bg: #151b23;
    --alert-note: #4493f8;
    --alert-tip: #3fb950;
    --alert-important: #ab7df8;
    --alert-warning: #d29922;
    --alert-caution: #f85149;
    --alert-note-bg: #121d2f;
    --alert-tip-bg: #12261e;
    --alert-important-bg: #21182f;
    --alert-warning-bg: #282113;
    --alert-caution-bg: #2d1214;
    --mark-bg: #3b2300;
}
html[data-theme="amoled"] {
    color-scheme: dark;
    --bg: #000000;
    --fg: #e6edf3;
    --muted: #8b949e;
    --border: #21262d;
    --border-muted: #161b22;
    --link: #58a6ff;
    --code-bg: #0a0d12;
    --inline-code-bg: rgba(110, 118, 129, 0.3);
    --quote-fg: #8b949e;
    --quote-border: #21262d;
    --table-header: #0a0d12;
    --table-stripe: #0a0d12;
    --kbd-bg: #0a0d12;
    --kbd-border: #21262d;
    --image-bg: #0a0d12;
    --alert-note: #58a6ff;
    --alert-tip: #3fb950;
    --alert-important: #ab7df8;
    --alert-warning: #d29922;
    --alert-caution: #f85149;
    --alert-note-bg: #0b1624;
    --alert-tip-bg: #0b1d14;
    --alert-important-bg: #1a1227;
    --alert-warning-bg: #1f1a0e;
    --alert-caution-bg: #240e10;
    --mark-bg: #3b2300;
}
* { box-sizing: border-box; }
html { -webkit-text-size-adjust: 100%; }
html, body {
    margin: 0;
    padding: 0;
    background: var(--bg);
    color: var(--fg);
}
body {
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Helvetica Neue",
        Arial, "Noto Sans", "Noto Sans JP", sans-serif;
    font-size: 16px;
    line-height: 1.6;
    overflow-wrap: break-word;
    word-break: break-word;
}
.markdown-body {
    padding: 16px 16px 72px;
    max-width: 100%;
}
body.qmdv-code-page .markdown-body { padding: 0 0 72px; }
a { color: var(--link); text-decoration: none; }
a:active { text-decoration: underline; }
h1, h2, h3, h4, h5, h6 {
    margin: 24px 0 16px;
    font-weight: 600;
    line-height: 1.25;
    scroll-margin-top: 44px;
}
h1 { font-size: 1.75em; padding-bottom: 0.3em; border-bottom: 1px solid var(--border); }
h2 { font-size: 1.4em; padding-bottom: 0.3em; border-bottom: 1px solid var(--border); }
h3 { font-size: 1.2em; }
h4 { font-size: 1.05em; }
h5 { font-size: 1em; }
h6 { font-size: 0.95em; color: var(--muted); }
h1:first-child, h2:first-child, h3:first-child { margin-top: 0; }
p { margin: 0 0 16px; }
ul, ol { margin: 0 0 16px; padding-left: 2em; }
li { margin: 4px 0; }
li > ul, li > ol { margin: 4px 0; }
ul.contains-task-list, ol.contains-task-list { list-style: none; padding-left: 1.2em; }
li.task-list-item { list-style: none; }
.task-list-item-checkbox { margin: 0 0.45em 0.15em 0; vertical-align: middle; }
blockquote {
    margin: 0 0 16px;
    padding: 0 1em;
    color: var(--quote-fg);
    border-left: 0.25em solid var(--quote-border);
}
blockquote > :last-child { margin-bottom: 0; }
.markdown-alert {
    margin: 0 0 16px;
    padding: 8px 16px;
    border-left: 0.25em solid var(--border);
    border-radius: 6px;
}
.markdown-alert > :last-child { margin-bottom: 0; }
.markdown-alert-title {
    margin: 0 0 8px;
    font-weight: 600;
    font-size: 0.95em;
    letter-spacing: 0.02em;
}
.markdown-alert-note { border-left-color: var(--alert-note); background: var(--alert-note-bg); }
.markdown-alert-note .markdown-alert-title { color: var(--alert-note); }
.markdown-alert-tip { border-left-color: var(--alert-tip); background: var(--alert-tip-bg); }
.markdown-alert-tip .markdown-alert-title { color: var(--alert-tip); }
.markdown-alert-important { border-left-color: var(--alert-important); background: var(--alert-important-bg); }
.markdown-alert-important .markdown-alert-title { color: var(--alert-important); }
.markdown-alert-warning { border-left-color: var(--alert-warning); background: var(--alert-warning-bg); }
.markdown-alert-warning .markdown-alert-title { color: var(--alert-warning); }
.markdown-alert-caution { border-left-color: var(--alert-caution); background: var(--alert-caution-bg); }
.markdown-alert-caution .markdown-alert-title { color: var(--alert-caution); }
code, kbd, pre, samp {
    font-family: ui-monospace, SFMono-Regular, "SF Mono", Menlo, Consolas,
        "Liberation Mono", monospace;
}
code {
    padding: 0.2em 0.4em;
    font-size: 0.9em;
    background: var(--inline-code-bg);
    border-radius: 6px;
}
pre code { padding: 0; background: transparent; border-radius: 0; font-size: inherit; }
pre.qmdv-code {
    margin: 0 0 16px;
    padding: 12px 14px;
    overflow-x: auto;
    background: var(--code-bg);
    border-radius: 6px;
    font-size: 13px;
    line-height: 1.45;
    tab-size: 4;
    -webkit-user-select: text;
    user-select: text;
}
pre.qmdv-code code {
    white-space: pre;
    -webkit-user-select: text;
    user-select: text;
}
.qmdv-code-block {
    margin: 0 0 16px;
    background: var(--code-bg);
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow: hidden;
}
.qmdv-code-block > pre.qmdv-code {
    margin: 0;
    border-radius: 0;
}
.qmdv-code-header {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 44px;
    padding: 4px 10px;
    color: var(--muted);
    background: var(--code-bg);
    border-bottom: 1px solid var(--border);
    font-size: 12px;
    line-height: 1.5;
}
.qmdv-code-title {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--fg);
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
}
.qmdv-code-lang {
    flex: 0 0 auto;
    color: var(--muted);
    font-size: 11px;
}
.qmdv-copy {
    flex: 0 0 auto;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 40px;
    min-height: 36px;
    margin-left: auto;
    padding: 6px 10px;
    color: var(--muted);
    background: transparent;
    border: 1px solid var(--border);
    border-radius: 6px;
    font-family: inherit;
    font-size: 11px;
    line-height: 1.4;
    cursor: pointer;
    -webkit-user-select: none;
    user-select: none;
    -webkit-tap-highlight-color: transparent;
}
.qmdv-copy svg {
    width: 14px;
    height: 14px;
    display: block;
    fill: none;
    stroke: currentColor;
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
}
.qmdv-copy:active { background: var(--border-muted); }
.qmdv-copy.is-copied { color: var(--link); border-color: currentColor; }
.qmdv-code-file-wrap > .qmdv-file-header {
    display: flex;
    align-items: center;
    gap: 8px;
}

pre.qmdv-raw-html {
    margin: 0 0 16px;
    padding: 12px 14px;
    overflow-x: auto;
    background: var(--code-bg);
    border: 1px dashed var(--border);
    border-radius: 6px;
    font-size: 13px;
    white-space: pre-wrap;
}
.qmdv-table-wrap {
    overflow-x: auto;
    margin: 0 0 16px;
    background:
        linear-gradient(to right, var(--bg) 30%, rgba(0, 0, 0, 0)) left center,
        linear-gradient(to left, var(--bg) 30%, rgba(0, 0, 0, 0)) right center,
        linear-gradient(to right, rgba(0, 0, 0, 0.18), rgba(0, 0, 0, 0)) left center,
        linear-gradient(to left, rgba(0, 0, 0, 0.18), rgba(0, 0, 0, 0)) right center;
    background-repeat: no-repeat;
    background-size: 24px 100%, 24px 100%, 24px 100%, 24px 100%;
    background-attachment: local, local, scroll, scroll;
    -webkit-overflow-scrolling: touch;
    touch-action: pan-x pan-y;
}
table { border-collapse: collapse; border-spacing: 0; }
th, td {
    padding: 6px 13px;
    border: 1px solid var(--border);
}
th { font-weight: 600; background: var(--table-header); }
tbody tr:nth-child(2n) { background: var(--table-stripe); }
hr {
    height: 0.25em;
    margin: 24px 0;
    padding: 0;
    border: 0;
    background: var(--border);
}
kbd {
    display: inline-block;
    padding: 0.15em 0.4em;
    font-size: 0.85em;
    line-height: 1;
    color: var(--fg);
    background: var(--kbd-bg);
    border: 1px solid var(--kbd-border);
    border-bottom-width: 2px;
    border-radius: 6px;
}
details {
    margin: 0 0 16px;
    padding: 0 0 0 1em;
    border-left: 2px solid var(--border-muted);
}
summary {
    cursor: pointer;
    font-weight: 600;
    display: flex;
    align-items: center;
    min-height: 44px;
    padding: 8px 4px;
    margin-bottom: 8px;
}
sup, sub { font-size: 0.75em; line-height: 0; }
.qmdv-footnote-ref a { padding: 0 0.15em; }
.qmdv-footnote-backref { margin-left: 0.4em; }
.qmdv-image {
    display: inline-block;
    padding: 6px 10px;
    margin: 2px 0;
    color: var(--muted);
    background: var(--image-bg);
    border: 1px dashed var(--border);
    border-radius: 6px;
    font-size: 0.9em;
}
.qmdv-image-blocked { color: var(--muted); font-size: 0.9em; }
.qmdv-link-blocked { color: var(--muted); text-decoration: line-through; }
.qmdv-math-inline {
    display: inline-block;
    max-width: 100%;
    overflow-x: auto;
    vertical-align: middle;
}
.qmdv-math-block {
    display: block;
    margin: 0 0 16px;
    padding: 4px 0;
    overflow-x: auto;
    text-align: center;
}
.qmdv-math-inline[data-tex], .qmdv-math-block[data-tex] { font-family: inherit; }
.mermaid {
    margin: 0 0 16px;
    text-align: center;
    white-space: pre-wrap;
    font-size: 13px;
}
.mermaid svg { max-width: 100%; height: auto; }
.mermaid.qmdv-diagram-ready { cursor: zoom-in; }
/* Full-screen Mermaid lightbox (pinch zoom + one-finger pan). */
.qmdv-lightbox {
    position: fixed;
    inset: 0;
    z-index: 2147483000;
    display: none;
    background: rgba(0, 0, 0, 0.9);
    overscroll-behavior: contain;
    touch-action: none;
    -webkit-user-select: none;
    user-select: none;
}
.qmdv-lightbox.is-open { display: block; }
.qmdv-lightbox-stage {
    position: absolute;
    inset: 0;
    overflow: hidden;
    touch-action: none;
    cursor: grab;
}
.qmdv-lightbox-stage:active { cursor: grabbing; }
.qmdv-lightbox-content {
    position: absolute;
    left: 50%;
    top: 50%;
    transform: translate(-50%, -50%);
    transform-origin: center center;
    will-change: transform;
}
.qmdv-lightbox-content svg {
    display: block;
    width: auto;
    height: auto;
    max-width: 92vw;
    max-height: 70vh;
    background: var(--bg);
    border-radius: 6px;
}
.qmdv-lightbox-toolbar {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 10px;
    padding: 12px 12px calc(12px + env(safe-area-inset-bottom, 0px));
    background: linear-gradient(to top, rgba(0, 0, 0, 0.7), rgba(0, 0, 0, 0));
}
.qmdv-lightbox-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 48px;
    min-height: 48px;
    padding: 0 12px;
    color: #f0f6fc;
    background: rgba(255, 255, 255, 0.14);
    border: 1px solid rgba(255, 255, 255, 0.3);
    border-radius: 10px;
    font-family: inherit;
    font-size: 16px;
    line-height: 1;
    cursor: pointer;
    -webkit-user-select: none;
    user-select: none;
    -webkit-tap-highlight-color: transparent;
}
.qmdv-lightbox-btn:active { background: rgba(255, 255, 255, 0.3); }
.qmdv-lightbox-zoom-label {
    min-width: 64px;
    font-variant-numeric: tabular-nums;
    font-size: 14px;
}
.qmdv-truncated {
    margin: 8px 0 16px;
    padding: 8px 12px;
    color: var(--muted);
    background: var(--code-bg);
    border-radius: 6px;
    font-size: 0.85em;
}
.qmdv-file-header {
    position: sticky;
    top: 0;
    z-index: 2;
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 44px;
    padding: 8px 14px;
    color: var(--muted);
    background: var(--code-bg);
    border-bottom: 1px solid var(--border);
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-size: 12px;
    white-space: nowrap;
    overflow-x: auto;
}
pre.qmdv-code-file { margin: 0; border-radius: 0; padding: 8px 0; background: var(--bg); }
.qmdv-code-file .code-line { display: flex; align-items: flex-start; }
.qmdv-code-file .ln {
    flex: 0 0 auto;
    position: sticky;
    left: 0;
    z-index: 1;
    min-width: calc(var(--ln-ch, 3ch) + 14px);
    padding: 0 10px 0 6px;
    text-align: right;
    color: var(--muted);
    background: var(--bg);
    border-right: 1px solid var(--border-muted);
    user-select: none;
    -webkit-user-select: none;
}
.qmdv-code-file .lc {
    flex: 1 1 auto;
    padding: 0 12px;
    white-space: pre;
}
html[data-wrap="1"] pre.qmdv-code code,
html[data-wrap="1"] .qmdv-code-file .lc {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    word-break: break-word;
}
.qmdv-code-file .code-line:target { background: var(--mark-bg); }
/* Current-chapter badge pinned to the top of the reading area. */
.qmdv-chapter {
    position: fixed;
    top: 0;
    left: 0;
    right: 0;
    z-index: 5;
    display: none;
    align-items: center;
    gap: 8px;
    min-height: 34px;
    padding: 6px 14px;
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
    background: var(--bg);
    border-bottom: 1px solid var(--border-muted);
    white-space: nowrap;
    pointer-events: none;
    -webkit-user-select: none;
    user-select: none;
}
.qmdv-chapter.is-visible { display: flex; }
.qmdv-chapter::before {
    content: "";
    flex: 0 0 auto;
    width: 3px;
    height: 14px;
    border-radius: 2px;
    background: var(--link);
}
.qmdv-chapter-text {
    overflow: hidden;
    text-overflow: ellipsis;
}
html[data-chapter="0"] .qmdv-chapter { display: none !important; }

::selection { background: rgba(84, 174, 255, 0.4); }
@media (max-width: 480px) {
    .markdown-body { padding: 12px 12px 72px; }
    h1 { font-size: 1.5em; }
    h2 { font-size: 1.3em; }
    h3 { font-size: 1.12em; }
    h4 { font-size: 1.02em; }
    ul, ol { padding-left: 1.4em; }
    th, td { padding: 5px 8px; }
}
"#;

const SCRIPT: &str = r#"
(function () {
  "use strict";
  var root = document.documentElement;

  // ------------------------------------------------------------------
  // Copy to clipboard (Markdown code blocks + standalone code pages)
  // ------------------------------------------------------------------

  var QMDV_COPY_ICON = '<svg viewBox="0 0 24 24" aria-hidden="true" focusable="false"><rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/></svg>';
  var QMDV_CHECK_ICON = '<svg viewBox="0 0 24 24" aria-hidden="true" focusable="false"><path d="M20 6 9 17l-5-5"/></svg>';

  function copyFeedback(button) {
    if (!button) { return; }
    button.innerHTML = QMDV_CHECK_ICON;
    button.classList.add("is-copied");
    button.setAttribute("aria-label", "コピー済み");
    button.setAttribute("title", "コピー済み");
    if (button._qmdvCopyTimer) { clearTimeout(button._qmdvCopyTimer); }
    button._qmdvCopyTimer = setTimeout(function () {
      button.innerHTML = QMDV_COPY_ICON;
      button.classList.remove("is-copied");
      button.setAttribute("aria-label", "コピー");
      button.setAttribute("title", "コピー");
    }, 1500);
  }

  function legacyCopy(text) {
    var area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.top = "-1000px";
    area.style.opacity = "0";
    document.body.appendChild(area);
    var copied = false;
    try {
      area.select();
      area.setSelectionRange(0, text.length);
      copied = document.execCommand("copy");
    } catch (error) {
      copied = false;
    }
    document.body.removeChild(area);
    return copied;
  }

  window.qmdvCopyText = function (text, button) {
    text = (text === null || text === undefined) ? "" : String(text);
    try {
      if (window.QmdvClipboard && typeof window.QmdvClipboard.copy === "function") {
        window.QmdvClipboard.copy(text);
        copyFeedback(button);
        return true;
      }
    } catch (error) {
      // Fall through to the WebView clipboard APIs below.
    }
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(function () {
          copyFeedback(button);
        }, function () {
          if (legacyCopy(text)) { copyFeedback(button); }
        });
        return true;
      }
    } catch (error) {
      // Fall through to the textarea fallback.
    }
    if (legacyCopy(text)) {
      copyFeedback(button);
      return true;
    }
    return false;
  };

  window.qmdvCopyCode = function (button) {
    var block = button && button.closest ? button.closest(".qmdv-code-block") : null;
    var code = block ? block.querySelector("pre code") : null;
    return window.qmdvCopyText(code ? code.innerText : "", button);
  };

  // Copy the standalone code file page without the `.ln` line numbers.
  window.qmdvCopyFile = function () {
    var lines = document.querySelectorAll(".qmdv-code-file .lc");
    var parts = [];
    for (var i = 0; i < lines.length; i++) {
      parts.push(lines[i].textContent || "");
    }
    var button = document.querySelector(".qmdv-file-header .qmdv-copy");
    return window.qmdvCopyText(parts.join("\n"), button);
  };

  function renderMath() {
    if (!window.katex) { return; }
    var nodes = document.querySelectorAll(
      ".qmdv-math-inline[data-tex], .qmdv-math-block[data-tex]"
    );
    for (var i = 0; i < nodes.length; i++) {
      var el = nodes[i];
      if (el.getAttribute("data-katex") === "1") { continue; }
      var tex = el.getAttribute("data-tex") || "";
      try {
        katex.render(tex, el, {
          displayMode: el.classList.contains("qmdv-math-block"),
          throwOnError: false,
          strict: false,
          trust: false
        });
        el.setAttribute("data-katex", "1");
      } catch (error) {
        el.textContent = tex;
        el.setAttribute("data-katex", "error");
      }
    }
  }

  var diagrams = Array.prototype.slice.call(document.querySelectorAll(".mermaid"));
  for (var d = 0; d < diagrams.length; d++) {
    if (diagrams[d].getAttribute("data-src") === null) {
      diagrams[d].setAttribute("data-src", diagrams[d].textContent || "");
    }
  }

  var diagramSequence = 0;
  // Generation counter: a theme switch starts a new pass, and any Promise that
  // resolves for an older pass is dropped instead of overwriting newer output.
  var renderGen = 0;
  // Diagrams currently within the observer's root margin, so a theme switch
  // only re-renders what the user can actually see.
  var visibleDiagrams = [];

  function mermaidTheme() {
    return root.getAttribute("data-theme") === "light" ? "default" : "dark";
  }

  function initMermaid(theme) {
    if (!window.mermaid) { return false; }
    try {
      mermaid.initialize({
        startOnLoad: false,
        securityLevel: "strict",
        theme: theme,
        htmlLabels: false,
        fontFamily: "inherit"
      });
      return true;
    } catch (error) {
      return false;
    }
  }

  function renderDiagram(el) {
    if (!window.mermaid) { return; }
    var theme = mermaidTheme();
    if (el.getAttribute("data-qmdv-theme") === theme &&
        el.classList.contains("qmdv-diagram-ready")) {
      return;
    }
    var src = el.getAttribute("data-src") || "";
    if (!src) { return; }
    var gen = renderGen;
    var id = "qmdv-mermaid-" + (diagramSequence++);
    try {
      Promise.resolve(mermaid.render(id, src)).then(function (out) {
        if (gen !== renderGen) { return; }
        el.innerHTML = (typeof out === "string") ? out : ((out && out.svg) || "");
        el.classList.add("qmdv-diagram-ready");
        el.classList.remove("qmdv-diagram-error");
        el.setAttribute("data-qmdv-theme", theme);
        bindDiagramLightbox(el);
      }).catch(function () {
        if (gen !== renderGen) { return; }
        el.textContent = src;
        el.classList.add("qmdv-diagram-error");
        el.classList.remove("qmdv-diagram-ready");
        el.setAttribute("data-qmdv-theme", theme);
      });
    } catch (error) {
      el.textContent = src;
      el.classList.add("qmdv-diagram-error");
    }
  }

  function initDiagrams() {
    if (diagrams.length === 0) { return; }
    initMermaid(mermaidTheme());
    for (var n = 0; n < diagrams.length; n++) { bindDiagramLightbox(diagrams[n]); }
    if (!window.IntersectionObserver) {
      for (var i = 0; i < diagrams.length; i++) { renderDiagram(diagrams[i]); }
      return;
    }
    // Only parse diagrams near the viewport; a long document can contain many
    // Mermaid blocks and parsing them all up front stalls the WebView.
    var observer = new IntersectionObserver(function (entries) {
      for (var i = 0; i < entries.length; i++) {
        var el = entries[i].target;
        var at = visibleDiagrams.indexOf(el);
        if (entries[i].isIntersecting) {
          if (at < 0) { visibleDiagrams.push(el); }
          renderDiagram(el);
        } else if (at >= 0) {
          visibleDiagrams.splice(at, 1);
        }
      }
    }, { rootMargin: "300px 0px" });
    for (var j = 0; j < diagrams.length; j++) { observer.observe(diagrams[j]); }
  }

  // ------------------------------------------------------------------
  // Mermaid lightbox: pinch zoom (0.5x-5x) + one-finger pan
  // ------------------------------------------------------------------

  var QMDV_MIN_SCALE = 0.5;
  var QMDV_MAX_SCALE = 5;
  var lightbox = null;
  var lightboxState = { scale: 1, x: 0, y: 0 };
  var lightboxPointers = Object.create(null);
  var lightboxGesture = null;
  var lightboxSuppressBackdrop = false;
  var lightboxBodyOverflow = "";

  // Report the overlay state to the Android host so the system back gesture
  // closes the lightbox before leaving the document. Optional in a browser.
  function notifyLightbox(open) {
    try {
      if (window.QmdvHost && typeof window.QmdvHost.setLightboxOpen === "function") {
        window.QmdvHost.setLightboxOpen(!!open);
      }
    } catch (error) {
      // No host bridge (tests / desktop browser): nothing to notify.
    }
  }

  function lightboxPointersList() {
    var list = [];
    for (var key in lightboxPointers) {
      if (Object.prototype.hasOwnProperty.call(lightboxPointers, key)) {
        list.push(lightboxPointers[key]);
      }
    }
    return list;
  }

  function clampLightboxScale(value) {
    return Math.min(QMDV_MAX_SCALE, Math.max(QMDV_MIN_SCALE, value));
  }

  function applyLightboxTransform() {
    if (!lightbox) { return; }
    var content = lightbox.querySelector(".qmdv-lightbox-content");
    if (!content) { return; }
    var state = lightboxState;
    content.style.transform =
      "translate(-50%, -50%) translate(" + state.x.toFixed(2) + "px, " +
      state.y.toFixed(2) + "px) scale(" + state.scale.toFixed(3) + ")";
    var label = lightbox.querySelector('[data-action="reset"]');
    if (label) { label.textContent = Math.round(state.scale * 100) + "%"; }
  }

  function startLightboxGesture() {
    var points = lightboxPointersList();
    if (points.length >= 2) {
      var dx = points[1].x - points[0].x;
      var dy = points[1].y - points[0].y;
      lightboxGesture = {
        type: "pinch",
        distance: Math.max(1, Math.sqrt(dx * dx + dy * dy)),
        midX: (points[0].x + points[1].x) / 2,
        midY: (points[0].y + points[1].y) / 2,
        scale: lightboxState.scale,
        x: lightboxState.x,
        y: lightboxState.y,
        moved: true
      };
    } else if (points.length === 1) {
      lightboxGesture = {
        type: "pan",
        startX: points[0].x,
        startY: points[0].y,
        x: lightboxState.x,
        y: lightboxState.y,
        moved: false
      };
    } else {
      lightboxGesture = null;
    }
  }

  function moveLightboxGesture() {
    var gesture = lightboxGesture;
    if (!gesture) { return; }
    var points = lightboxPointersList();
    if (gesture.type === "pan") {
      if (points.length !== 1) { return; }
      var dx = points[0].x - gesture.startX;
      var dy = points[0].y - gesture.startY;
      if (Math.abs(dx) > 4 || Math.abs(dy) > 4) { gesture.moved = true; }
      lightboxState.x = gesture.x + dx;
      lightboxState.y = gesture.y + dy;
    } else if (gesture.type === "pinch") {
      if (points.length < 2) { return; }
      var pdx = points[1].x - points[0].x;
      var pdy = points[1].y - points[0].y;
      var distance = Math.max(1, Math.sqrt(pdx * pdx + pdy * pdy));
      var midX = (points[0].x + points[1].x) / 2;
      var midY = (points[0].y + points[1].y) / 2;
      var scale = clampLightboxScale(gesture.scale * (distance / gesture.distance));
      // Keep the content point under the initial midpoint anchored to the
      // current midpoint, so pinch and two-finger drag work together.
      var anchorX = (gesture.midX - window.innerWidth / 2 - gesture.x) / gesture.scale;
      var anchorY = (gesture.midY - window.innerHeight / 2 - gesture.y) / gesture.scale;
      lightboxState.scale = scale;
      lightboxState.x = midX - window.innerWidth / 2 - anchorX * scale;
      lightboxState.y = midY - window.innerHeight / 2 - anchorY * scale;
    } else {
      return;
    }
    applyLightboxTransform();
  }

  function zoomLightbox(factor) {
    var next = clampLightboxScale(lightboxState.scale * factor);
    if (next === lightboxState.scale) { return; }
    var ratio = next / lightboxState.scale;
    lightboxState.scale = next;
    lightboxState.x *= ratio;
    lightboxState.y *= ratio;
    applyLightboxTransform();
  }

  function resetLightbox() {
    lightboxState = { scale: 1, x: 0, y: 0 };
    applyLightboxTransform();
  }

  function onLightboxKeydown(event) {
    if (event.key === "Escape" || event.key === "Esc") {
      event.preventDefault();
      closeLightbox();
    }
  }

  function closeLightbox() {
    if (!lightbox || !lightbox.classList.contains("is-open")) { return; }
    lightbox.classList.remove("is-open");
    var content = lightbox.querySelector(".qmdv-lightbox-content");
    if (content) {
      while (content.firstChild) { content.removeChild(content.firstChild); }
    }
    lightboxPointers = Object.create(null);
    lightboxGesture = null;
    lightboxSuppressBackdrop = false;
    document.body.style.overflow = lightboxBodyOverflow;
    document.removeEventListener("keydown", onLightboxKeydown);
    notifyLightbox(false);
  }

  // Called by the Android back handler. Returns whether a lightbox was open.
  window.qmdvCloseLightbox = function () {
    if (!lightbox || !lightbox.classList.contains("is-open")) { return false; }
    closeLightbox();
    return true;
  };

  function createLightbox() {
    var el = document.createElement("div");
    el.className = "qmdv-lightbox";
    el.setAttribute("role", "dialog");
    el.setAttribute("aria-modal", "true");
    el.setAttribute("aria-label", "図の拡大表示");
    el.innerHTML =
      '<div class="qmdv-lightbox-stage">' +
        '<div class="qmdv-lightbox-content"></div>' +
      "</div>" +
      '<div class="qmdv-lightbox-toolbar" role="toolbar" aria-label="拡大表示の操作">' +
        '<button type="button" class="qmdv-lightbox-btn" data-action="zoom-out" aria-label="縮小">&minus;</button>' +
        '<button type="button" class="qmdv-lightbox-btn qmdv-lightbox-zoom-label" data-action="reset" aria-label="拡大率を100%に戻す">100%</button>' +
        '<button type="button" class="qmdv-lightbox-btn" data-action="zoom-in" aria-label="拡大">+</button>' +
        '<button type="button" class="qmdv-lightbox-btn" data-action="close" aria-label="閉じる">&times;</button>' +
      "</div>";
    document.body.appendChild(el);

    var stage = el.querySelector(".qmdv-lightbox-stage");
    el.addEventListener("click", function (event) {
      var button = (event.target && event.target.closest)
        ? event.target.closest(".qmdv-lightbox-btn")
        : null;
      if (button) {
        event.preventDefault();
        var action = button.getAttribute("data-action");
        if (action === "close") {
          closeLightbox();
        } else if (action === "reset") {
          resetLightbox();
        } else if (action === "zoom-in") {
          zoomLightbox(1.25);
        } else if (action === "zoom-out") {
          zoomLightbox(1 / 1.25);
        }
        return;
      }
      if (event.target === stage || event.target === el) {
        if (lightboxSuppressBackdrop) {
          lightboxSuppressBackdrop = false;
          return;
        }
        closeLightbox();
      }
    });

    stage.addEventListener("pointerdown", function (event) {
      if (event.pointerType === "mouse" && event.button !== 0) { return; }
      if (stage.setPointerCapture) {
        try { stage.setPointerCapture(event.pointerId); } catch (error) { /* ignore */ }
      }
      lightboxPointers[event.pointerId] = { x: event.clientX, y: event.clientY };
      startLightboxGesture();
    });
    stage.addEventListener("pointermove", function (event) {
      if (!lightboxPointers[event.pointerId]) { return; }
      lightboxPointers[event.pointerId] = { x: event.clientX, y: event.clientY };
      moveLightboxGesture();
    });
    function endLightboxPointer(event) {
      if (!lightboxPointers[event.pointerId]) { return; }
      delete lightboxPointers[event.pointerId];
      if (lightboxGesture && lightboxGesture.moved) {
        lightboxSuppressBackdrop = true;
        window.setTimeout(function () { lightboxSuppressBackdrop = false; }, 350);
      }
      startLightboxGesture();
    }
    stage.addEventListener("pointerup", endLightboxPointer);
    stage.addEventListener("pointercancel", endLightboxPointer);

    return el;
  }

  function openLightbox(sourceSvg) {
    if (!sourceSvg ||
        sourceSvg.namespaceURI !== "http://www.w3.org/2000/svg" ||
        sourceSvg.childNodes.length === 0) {
      return;
    }
    if (!lightbox) { lightbox = createLightbox(); }
    var content = lightbox.querySelector(".qmdv-lightbox-content");
    while (content.firstChild) { content.removeChild(content.firstChild); }

    var clone = sourceSvg.cloneNode(true);
    // Mermaid may leave a pixel max-width on the source; size the clone to the
    // viewport instead so 100% is always a comfortable fit.
    clone.removeAttribute("style");
    var width = 0;
    var height = 0;
    try {
      if (clone.viewBox && clone.viewBox.baseVal && clone.viewBox.baseVal.width > 0) {
        width = clone.viewBox.baseVal.width;
        height = clone.viewBox.baseVal.height;
      }
    } catch (error) { /* fall back to the laid-out size */ }
    if (!(width > 0) || !(height > 0)) {
      var rect = sourceSvg.getBoundingClientRect();
      width = rect.width || 320;
      height = rect.height || 240;
    }
    var maxWidth = Math.max(160, window.innerWidth * 0.9);
    var maxHeight = Math.max(160, window.innerHeight * 0.68);
    var fit = Math.min(maxWidth / width, maxHeight / height);
    clone.style.width = Math.round(width * fit) + "px";
    clone.style.height = Math.round(height * fit) + "px";
    clone.style.maxWidth = "none";
    clone.style.maxHeight = "none";
    content.appendChild(clone);

    lightboxState = { scale: 1, x: 0, y: 0 };
    applyLightboxTransform();
    lightboxBodyOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    lightbox.classList.add("is-open");
    notifyLightbox(true);
    document.addEventListener("keydown", onLightboxKeydown);
    var closeButton = lightbox.querySelector('[data-action="close"]');
    if (closeButton && closeButton.focus) { closeButton.focus(); }
  }

  function bindDiagramLightbox(el) {
    if (!el || el.getAttribute("data-qmdv-lightbox") === "1") { return; }
    el.setAttribute("data-qmdv-lightbox", "1");
    el.addEventListener("click", function (event) {
      if (!el.classList.contains("qmdv-diagram-ready")) { return; }
      var svg = el.querySelector("svg");
      if (!svg) { return; }
      event.preventDefault();
      openLightbox(svg);
    });
  }

  window.qmdvApplyTheme = function (mode) {
    var theme = "light";
    if (mode === true || mode === "dark") {
      theme = "dark";
    } else if (mode === "amoled") {
      theme = "amoled";
    }
    if (root.getAttribute("data-theme") === theme) { return; }
    // Mermaid only has a light/dark palette; dark and AMOLED share "dark".
    var previousMermaidTheme = mermaidTheme();
    root.setAttribute("data-theme", theme);
    // The lightbox shows a detached clone; close it rather than leaving a
    // diagram in the old palette on screen.
    closeLightbox();
    if (diagrams.length === 0) { return; }
    // AMOLED と dark は実効 Mermaid テーマが同じなので再描画しない
    //（再描画するとスクロール位置の図が一瞬消える）。
    if (mermaidTheme() === previousMermaidTheme) { return; }
    // Drop in-flight renders and re-render the diagrams near the viewport.
    // Off-screen diagrams keep their old output and refresh when they scroll
    // back into range (the observer sees the stale theme attribute).
    renderGen++;
    initMermaid(mermaidTheme());
    for (var i = 0; i < visibleDiagrams.length; i++) {
      var el = visibleDiagrams[i];
      el.classList.remove("qmdv-diagram-ready");
      el.classList.remove("qmdv-diagram-error");
      el.removeAttribute("data-qmdv-theme");
      renderDiagram(el);
    }
  };

  window.qmdvSetWordWrap = function (enabled) {
    root.setAttribute("data-wrap", enabled ? "1" : "0");
  };

  // Topmost heading at the viewport edge, for the outline drawer. A scroll
  // scan is cheaper than keeping an IntersectionObserver in sync.
  window.qmdvCurrentHeading = function () {
    var headings = document.querySelectorAll(
      "h1[id], h2[id], h3[id], h4[id], h5[id], h6[id]"
    );
    var current = "";
    var firstVisible = "";
    for (var i = 0; i < headings.length; i++) {
      var rect = headings[i].getBoundingClientRect();
      // 閉じた <details> 内の見出しは幅・高さ 0 で top も 0 を返すため飛ばす。
      if (rect.width === 0 && rect.height === 0) { continue; }
      if (!firstVisible) { firstVisible = headings[i].id; }
      if (rect.top <= 24) {
        current = headings[i].id;
      } else {
        break;
      }
    }
    if (!current) { current = firstVisible; }
    return current;
  };

  // A small badge pinned to the top of the reading area showing the chapter
  // the reader is currently in. Android can hide it with
  // `qmdvSetChapterBadge(false)`.
  var chapterBadge = null;
  var chapterBadgeText = null;
  var chapterHeadings = null;
  var chapterFrame = 0;

  function chapterNodes() {
    if (!chapterHeadings) {
      chapterHeadings = Array.prototype.slice.call(
        document.querySelectorAll("h1, h2, h3, h4, h5, h6")
      );
    }
    return chapterHeadings;
  }

  function updateChapterBadge() {
    chapterFrame = 0;
    if (root.getAttribute("data-chapter") === "0") { return; }
    var headings = chapterNodes();
    if (!headings.length) { return; }
    if (!chapterBadge) {
      chapterBadge = document.createElement("div");
      chapterBadge.className = "qmdv-chapter";
      chapterBadge.setAttribute("aria-hidden", "true");
      chapterBadgeText = document.createElement("span");
      chapterBadgeText.className = "qmdv-chapter-text";
      chapterBadge.appendChild(chapterBadgeText);
      document.body.appendChild(chapterBadge);
    }
    // Last heading whose top has scrolled past the badge.
    var current = null;
    for (var i = 0; i < headings.length; i++) {
      var rect = headings[i].getBoundingClientRect();
      // 閉じた <details> 内は幅・高さ 0 / top 0 になるので現在章にしない。
      if (rect.width === 0 && rect.height === 0) { continue; }
      if (rect.top <= 4) {
        current = headings[i];
      } else {
        break;
      }
    }
    var scrolled = (window.pageYOffset || 0) > 48;
    var text = current ? (current.textContent || "").trim() : "";
    if (!scrolled || !text) {
      chapterBadge.classList.remove("is-visible");
      return;
    }
    chapterBadgeText.textContent = text;
    chapterBadge.classList.add("is-visible");
  }

  function scheduleChapterBadge() {
    if (chapterFrame) { return; }
    chapterFrame = window.requestAnimationFrame
      ? window.requestAnimationFrame(updateChapterBadge)
      : window.setTimeout(updateChapterBadge, 50);
  }

  window.addEventListener("scroll", scheduleChapterBadge, { passive: true });
  window.addEventListener("resize", scheduleChapterBadge, { passive: true });
  window.addEventListener("load", scheduleChapterBadge);
  scheduleChapterBadge();

  window.qmdvSetChapterBadge = function (enabled) {
    root.setAttribute("data-chapter", enabled ? "1" : "0");
    if (!enabled) {
      if (chapterBadge) {
        chapterBadge.classList.remove("is-visible");
      }
      return;
    }
    // OFF で読み込まれたページはバッジ DOM がまだ存在しない。ON にした時点で
    // updateChapterBadge に生成・表示させる（以前は何も起きなかった）。
    scheduleChapterBadge();
  };

  window.qmdvScrollToAnchor = function (slug) {
    var el = document.getElementById(slug);
    if (!el) { return false; }
    el.scrollIntoView({ block: "start" });
    return true;
  };

  function initPage() {
    renderMath();
    initDiagrams();
  }

  // The bundled KaTeX/Mermaid scripts are deferred, so they are only ready by
  // DOMContentLoaded; the inline script itself runs while the body is parsed.
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", initPage);
  } else {
    initPage();
  }
})();
"#;

#[cfg(test)]
mod tests {
    use super::{
        is_binary_bytes, is_markdown_filename, render_code, render_markdown, render_markdown_json,
        MAX_MARKDOWN_BYTES, MAX_RENDER_BLOCKS, MAX_RENDER_LINES,
    };

    fn html(markdown: &str) -> String {
        render_markdown(markdown, false).html
    }

    /// Only the rendered document body (the page also embeds the CSS, which
    /// mentions class names such as `markdown-alert`).
    fn body(markdown: &str) -> String {
        let page = html(markdown);
        let start = page.find("<main class=\"markdown-body\">").expect("main");
        let end = page.rfind("</main>").expect("main end");
        page[start..end].to_owned()
    }

    #[test]
    fn toc_and_heading_ids_are_extracted() {
        let result = render_markdown("# Title\n\n## 日本語の節\n\ntext\n\n### Deep\n", false);
        assert_eq!(result.toc.len(), 3);
        assert_eq!(result.toc[0].level, 1);
        assert_eq!(result.toc[0].slug, "title");
        assert_eq!(result.toc[1].text, "日本語の節");
        assert_eq!(result.toc[2].level, 3);
        assert!(result.html.contains("<h1 id=\"title\">"));
        assert!(result.html.contains("id=\"日本語の節\""));
        // Duplicate headings get numeric suffixes from qmdv-core.
        let result = render_markdown("# A\n\n# A\n", false);
        assert_eq!(result.toc[1].slug, "a-1");
    }

    #[test]
    fn heading_links_and_inline_formatting_render() {
        let rendered = html(
            "**bold** *em* ~~gone~~ `code` <kbd>Ctrl</kbd> E<sup>2</sup> H<sub>2</sub>O<br>tail\n",
        );
        for needle in [
            "<strong>bold</strong>",
            "<em>em</em>",
            "<del>gone</del>",
            "<code>code</code>",
            "<kbd>Ctrl</kbd>",
            "<sup>2</sup>",
            "<sub>2</sub>",
            "<br>",
        ] {
            assert!(rendered.contains(needle), "missing {needle}: {rendered}");
        }
    }

    #[test]
    fn lists_tasks_and_nested_items_render() {
        let rendered = html("- [x] done\n- [ ] todo\n  - nested\n");
        assert!(rendered.contains("contains-task-list"));
        assert!(rendered.contains("checked disabled"));
        assert!(rendered.contains("task-list-item"));
        assert!(rendered.contains("nested"));

        let rendered = html("3. three\n4. four\n");
        assert!(rendered.contains("<ol start=\"3\">"), "{rendered}");
    }

    #[test]
    fn all_github_alerts_render_with_their_class() {
        for (marker, class, label) in [
            ("NOTE", "markdown-alert-note", "NOTE"),
            ("TIP", "markdown-alert-tip", "TIP"),
            ("IMPORTANT", "markdown-alert-important", "IMPORTANT"),
            ("WARNING", "markdown-alert-warning", "WARNING"),
            ("CAUTION", "markdown-alert-caution", "CAUTION"),
        ] {
            let markdown = format!("> [!{marker}]\n> body\n");
            let rendered = html(&markdown);
            assert!(rendered.contains(class), "{marker}: {rendered}");
            assert!(
                rendered.contains(&format!("markdown-alert-title\">{label}<")),
                "{marker}: {rendered}"
            );
        }
        let plain = body("> quoted\n");
        assert!(plain.contains("<blockquote>"));
        assert!(!plain.contains("markdown-alert"));
    }

    #[test]
    fn footnotes_link_to_the_appended_definitions() {
        let rendered = html("text[^note]\n\n[^note]: the definition\n");
        assert!(rendered.contains("href=\"#fn-1\""), "{rendered}");
        assert!(rendered.contains("id=\"fnref-1\""), "{rendered}");
        assert!(rendered.contains("id=\"fn-1\""), "{rendered}");
        // The target id exists exactly once, on the `<li>`, not twice on the
        // `<ol>` and the item.
        assert_eq!(rendered.matches("id=\"fn-1\"").count(), 1, "{rendered}");
        assert!(rendered.contains("qmdv-footnote-backref"));
        assert!(rendered.contains("the definition"));
        // The synthetic footnote heading is not part of the outline.
        assert!(render_markdown("text[^n]\n\n[^n]: d\n", false)
            .toc
            .is_empty());
    }

    #[test]
    fn details_render_summary_and_content() {
        let rendered =
            html("<details open>\n<summary>More</summary>\n\ninner **body**\n\n</details>\n");
        assert!(rendered.contains("<details open>"), "{rendered}");
        assert!(rendered.contains("<summary>More</summary>"), "{rendered}");
        assert!(rendered.contains("<strong>body</strong>"), "{rendered}");
        let closed = html("<details>\n<summary>S</summary>\n\nbody\n\n</details>\n");
        assert!(closed.contains("<details>"), "{closed}");
        assert!(!closed.contains("<details open>"));
    }

    #[test]
    fn tables_render_header_body_and_alignment() {
        let rendered = html("| a | b | c |\n|:--|:-:|--:|\n| 1 | 2 | 3 |\n");
        assert!(rendered.contains("<table>"));
        assert!(rendered.contains("<thead>"));
        assert!(rendered.contains("<tbody>"));
        assert!(rendered.contains("style=\"text-align:left\""), "{rendered}");
        assert!(rendered.contains("style=\"text-align:center\""));
        assert!(rendered.contains("style=\"text-align:right\""));
        assert!(rendered.contains("<th"));
        assert!(rendered.contains("<td"));
    }

    #[test]
    fn math_and_mermaid_containers_escape_their_source() {
        let rendered = html("Euler: $e^{i\\pi} + 1 = 0$\n\n$$\n\\frac{1}{2}\n$$\n");
        assert!(
            rendered.contains("class=\"qmdv-math-inline\""),
            "{rendered}"
        );
        assert!(
            rendered.contains("data-tex=\"e^{i\\pi} + 1 = 0\""),
            "{rendered}"
        );
        assert!(rendered.contains("class=\"qmdv-math-block\""));

        let rendered = html("$a < b$\n");
        assert!(rendered.contains("data-tex=\"a &lt; b\""), "{rendered}");

        let rendered = html("```mermaid\nflowchart TD\n  A[\"<x>\"] --> B\n```\n");
        assert!(rendered.contains("<div class=\"mermaid\">"), "{rendered}");
        assert!(rendered.contains("&lt;x&gt;"), "{rendered}");
        assert!(!rendered.contains("<x>"), "{rendered}");
    }

    #[test]
    fn dangerous_html_and_schemes_never_survive() {
        let rendered = html(
            "[x](javascript:alert(1))\n\n\
             <script>alert(1)</script>\n\n\
             <img src=x onerror=alert(2)>\n\n\
             [ok](https://example.com/a)\n\n\
             [local](other.md)\n\n\
             [ftp](ftp://example.com/x)\n",
        );
        assert!(!rendered.contains("href=\"javascript:"), "{rendered}");
        assert!(!rendered.contains("<script>alert"), "{rendered}");
        assert!(!rendered.contains("onerror="), "{rendered}");
        assert!(
            rendered.contains("href=\"https://example.com/a\""),
            "{rendered}"
        );
        assert!(rendered.contains("rel=\"noopener noreferrer\""));
        // Relative links are inert (no navigation to the document directory)
        // and are `<span>`s, so tapping them cannot jump to the page top.
        assert!(
            rendered.contains("<span class=\"qmdv-file-link\""),
            "{rendered}"
        );
        assert!(!rendered.contains("href=\"#\" class=\"qmdv-file-link\""));
        assert!(!rendered.contains("ftp://example.com/x"), "{rendered}");
        // Unknown inline tags are shown as escaped text, never as markup.
        let unknown = html("<custom-tag>hello</custom-tag>\n");
        assert!(unknown.contains("&lt;custom-tag&gt;"), "{unknown}");
        assert!(!unknown.contains("<custom-tag>"), "{unknown}");
        // Raw HTML blocks are escaped too.
        let raw = html("<table><tr><td>rawblock</td></tr></table>\n");
        assert!(!raw.contains("<table><tr>"), "{raw}");
        assert!(raw.contains("rawblock"), "{raw}");
    }

    #[test]
    fn images_are_placeholders_and_remote_images_are_blocked() {
        let rendered =
            html("![local pic](assets/pic.png)\n\n![remote](https://example.com/a.png)\n");
        assert!(rendered.contains("class=\"qmdv-image\""), "{rendered}");
        assert!(rendered.contains("data-src=\"assets"), "{rendered}");
        assert!(rendered.contains("pic.png"), "{rendered}");
        assert!(!rendered.contains("<img"), "{rendered}");
        assert!(rendered.contains("qmdv-image-blocked"));
        assert!(
            !rendered.contains("https://example.com/a.png"),
            "{rendered}"
        );
    }

    #[test]
    fn code_blocks_are_syntax_highlighted() {
        let rendered = html("```rust\nfn main() {\n    let s = \"hi\";\n}\n```\n");
        assert!(rendered.contains("<pre class=\"qmdv-code\">"), "{rendered}");
        assert!(rendered.contains("language-rust"));
        assert!(rendered.contains("class=\"hl-"), "{rendered}");
        assert!(
            rendered.contains("html[data-theme=\"light\"] .hl-"),
            "{rendered}"
        );
        assert!(rendered.contains("fn"), "{rendered}");
    }

    #[test]
    fn fenced_code_block_header_shows_filename_language_and_copy() {
        let rendered = body("```rust:src/main.rs\nfn main() {}\n```\n");
        assert!(rendered.contains("class=\"qmdv-code-block\""), "{rendered}");
        assert!(
            rendered.contains("class=\"qmdv-code-header\""),
            "{rendered}"
        );
        assert!(
            rendered.contains("qmdv-code-title\">src/main.rs<"),
            "{rendered}"
        );
        assert!(rendered.contains("qmdv-code-lang\">rust<"), "{rendered}");
        assert!(rendered.contains("qmdv-copy"), "{rendered}");
        assert!(rendered.contains("<svg"), "copy button must be icon-only");
        assert!(
            !rendered.contains(">コピー</button>"),
            "copy button must not contain a text label: {rendered}"
        );
        assert!(
            rendered.contains("onclick=\"qmdvCopyCode(this)\""),
            "{rendered}"
        );
        // The header must be a sibling of `<pre>`, never inside it.
        let pre = rendered.find("<pre class=\"qmdv-code\">").expect("pre");
        let header = rendered.find("qmdv-code-header").expect("header");
        assert!(header < pre, "{rendered}");
        assert!(rendered.contains("language-rust"), "{rendered}");
    }

    #[test]
    fn fenced_code_block_without_language_is_labelled_text() {
        let rendered = body("```\nplain\n```\n");
        assert!(rendered.contains("qmdv-code-lang\">text<"), "{rendered}");
        assert!(!rendered.contains("language-"), "{rendered}");
    }

    #[test]
    fn code_block_filename_and_language_are_escaped() {
        let rendered = body("```rust:<script>alert(1)</script>\nbody\n```\n");
        assert!(!rendered.contains("<script>alert"), "{rendered}");
        assert!(rendered.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        let rendered = body("```<script>\nbody\n```\n");
        assert!(!rendered.contains("<script>body"), "{rendered}");
        assert!(
            rendered.contains("qmdv-code-lang\">&lt;script&gt;<"),
            "{rendered}"
        );
    }

    #[test]
    fn render_code_numbers_and_highlights_lines() {
        let page = render_code("fn main() {\n    println!(\"hi\");\n}\n", "main.rs", false);
        assert!(page.contains("class=\"qmdv-file-header\""), "{page}");
        assert!(page.contains("qmdv-code-title\">main.rs<"), "{page}");
        assert!(page.contains("onclick=\"qmdvCopyFile()\""), "{page}");
        assert!(page.contains("qmdv-copy"), "{page}");
        assert!(page.contains("<svg"), "copy button must be icon-only");
        assert!(
            !page.contains(">コピー</button>"),
            "copy button must not contain a text label: {page}"
        );
        assert!(page.contains("class=\"ln\">1<"), "{page}");
        assert!(page.contains("class=\"ln\">2<"), "{page}");
        assert!(page.contains("class=\"ln\">3<"), "{page}");
        assert!(page.contains("class=\"hl-"), "{page}");
        assert!(page.contains("html[data-theme=\"dark\"] .hl-"), "{page}");
        assert!(page.contains("println!"));
        assert_eq!(MAX_RENDER_LINES, 20_000);

        let escaped = render_code("let s = \"<script>alert(1)</script>\";\n", "x.js", false);
        assert!(escaped.contains("&lt;script&gt;"), "{escaped}");
        assert!(!escaped.contains("<script>alert"), "{escaped}");
    }

    #[test]
    fn large_code_files_highlight_in_one_forward_pass() {
        // > 512 KiB: the old `spans_for_line` path re-parsed from a checkpoint
        // for every line (O(N x 100)); the forward `LineHighlighter` pass is
        // O(N) and must still produce coloured spans.
        let mut source = String::with_capacity(700 * 1024);
        while source.len() < 600 * 1024 {
            source.push_str("fn qmdv_large_function() -> usize { return 42; }\n");
        }
        assert!(source.len() > qmdv_highlight::MAX_FULL_FILE_BYTES);
        assert!(source.len() < qmdv_highlight::MAX_CHECKPOINT_FILE_BYTES);
        let page = render_code(&source, "large.rs", true);
        assert!(page.contains("qmdv-code-file"), "code page missing");
        assert!(page.contains("qmdv_large_function"), "content missing");
        assert!(page.contains("class=\"hl-"), "no highlighted spans");
        assert!(
            !page.contains("<p class=\"qmdv-truncated\">"),
            "unexpected truncation"
        );
    }

    #[test]
    fn oversized_code_is_truncated_with_a_banner() {
        // 300-byte lines stay below MAX_RENDER_LINES, so only the new byte
        // clamp can produce the banner (the old code silently cut the tail).
        let line = "a".repeat(300) + "\n";
        let source = line.repeat(MAX_MARKDOWN_BYTES / line.len() + 16);
        assert!(source.len() > MAX_MARKDOWN_BYTES);
        let page = render_code(&source, "large.txt", false);
        assert!(
            page.contains("<p class=\"qmdv-truncated\">"),
            "banner missing"
        );
        assert!(page.contains("先頭 4 MiB"), "banner text missing");
    }

    #[test]
    fn excessive_block_count_is_truncated_with_a_banner() {
        // 4 MiB of very short lines passes the byte cap but would create an
        // enormous DOM; the block cap must stop early and explain itself.
        let source = "a\n\n".repeat(MAX_RENDER_BLOCKS + 250);
        assert!(source.len() < MAX_MARKDOWN_BYTES);
        let result = render_markdown(&source, false);
        assert!(
            result
                .html
                .contains("<p class=\"qmdv-truncated\">ブロック数が多すぎる"),
            "block truncation banner missing"
        );
        assert_eq!(
            result.html.matches("<p>a</p>").count(),
            MAX_RENDER_BLOCKS,
            "rendering must stop at the block cap"
        );
        assert_eq!(result.toc.len(), 0);
    }

    #[test]
    fn oversized_list_is_truncated_at_the_block_cap() {
        // One top-level list with thousands of items: counting only the list
        // block would still build an enormous DOM, so items are charged too.
        let source = "- item\n".repeat(MAX_RENDER_BLOCKS + 250);
        assert!(source.len() < MAX_MARKDOWN_BYTES);
        let result = render_markdown(&source, false);
        assert!(
            result
                .html
                .contains("<p class=\"qmdv-truncated\">ブロック数が多すぎる"),
            "list truncation banner missing"
        );
        let items = result.html.matches("<li>").count();
        assert!(items > 0, "no list items rendered");
        assert!(items < MAX_RENDER_BLOCKS, "list was not capped: {items}");
        // The list markup stays balanced for the truncated page.
        assert!(result.html.contains("</ul>"));
    }

    #[test]
    fn oversized_markdown_is_truncated_at_a_character_boundary() {
        let mut source = String::with_capacity(MAX_MARKDOWN_BYTES + 128 * 1024);
        source.push_str("# Start\n\n");
        // Multi-byte characters so the 4 MiB cut has to back off to a boundary.
        while source.len() < MAX_MARKDOWN_BYTES + 64 * 1024 {
            source.push_str("日本語の段落です。\n");
        }
        let result = render_markdown(&source, false);
        assert!(
            result.html.contains("<p class=\"qmdv-truncated\">"),
            "banner missing"
        );
        assert!(result.html.contains("先頭 4 MiB"), "banner text missing");
        assert!(result.html.len() < MAX_MARKDOWN_BYTES * 3);
        assert_eq!(result.toc.len(), 1);
    }

    #[test]
    fn asset_origin_links_are_not_navigable() {
        let rendered = html(
            "[a](https://appassets.androidplatform.net/assets/x.md)\n\n\
             [b](https://user@appassets.androidplatform.net:443/assets/y)\n\n\
             [c](https://example.com/)\n",
        );
        assert!(
            !rendered.contains("href=\"https://appassets.androidplatform.net"),
            "{rendered}"
        );
        assert!(
            !rendered.contains("href=\"https://user@appassets"),
            "{rendered}"
        );
        assert!(rendered.contains("qmdv-link-blocked"), "{rendered}");
        assert!(
            rendered.contains("href=\"https://example.com/\""),
            "{rendered}"
        );
    }

    #[test]
    fn markdown_and_binary_sniffing() {
        for name in ["README.md", "a.MD", "doc.markdown", "note.mdx", "x.mkd"] {
            assert!(is_markdown_filename(name), "{name}");
        }
        for name in ["README", "main.rs", "a.md.bak", ".md", ""] {
            assert!(!is_markdown_filename(name), "{name}");
        }
        assert!(is_binary_bytes(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"));
        assert!(!is_binary_bytes("日本語のテキスト\n".as_bytes()));
        assert!(!is_binary_bytes(b"plain ascii\nline two\n"));
        assert!(!is_binary_bytes(b""));
    }

    #[test]
    fn json_bridge_shape_is_stable() {
        let json = render_markdown_json("# Hi\n\ntext\n", false);
        let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert!(value["html"]
            .as_str()
            .is_some_and(|html| html.contains("<h1")));
        let toc = value["toc"].as_array().expect("toc array");
        assert_eq!(toc.len(), 1);
        assert_eq!(toc[0]["level"], 1);
        assert_eq!(toc[0]["slug"], "hi");
        assert_eq!(toc[0]["text"], "Hi");
    }

    #[test]
    fn page_loads_bundled_assets_only_when_the_document_needs_them() {
        let page = html("text");
        assert!(!page.contains("katex/katex.min.css"), "{page}");
        assert!(!page.contains("katex/katex.min.js"), "{page}");
        assert!(!page.contains("mermaid/mermaid.min.js"), "{page}");
        assert!(page.contains("default-src 'none'"));
        assert!(page.contains("connect-src 'none'"));
        assert!(page.contains("data-theme=\"light\""));
        assert!(render_markdown("x", true)
            .html
            .contains("data-theme=\"dark\""));

        let math = html("Euler: $e^{i\\pi} + 1 = 0$\n");
        assert!(math.contains("katex/katex.min.css"), "{math}");
        assert!(math.contains("katex/katex.min.js"), "{math}");
        assert!(!math.contains("mermaid/mermaid.min.js"), "{math}");

        let mermaid = html("```mermaid\nflowchart TD\n  A --> B\n```\n");
        assert!(mermaid.contains("mermaid/mermaid.min.js"), "{mermaid}");
        assert!(!mermaid.contains("katex/katex.min.css"), "{mermaid}");
        assert!(!mermaid.contains("katex/katex.min.js"), "{mermaid}");

        let code = render_code("fn main() {}\n", "main.rs", false);
        assert!(!code.contains("katex/katex.min"), "{code}");
        assert!(!code.contains("mermaid/mermaid.min.js"), "{code}");
    }

    #[test]
    fn render_result_reports_which_assets_are_needed() {
        let plain = render_markdown("plain text\n", false);
        assert!(!plain.has_code && !plain.has_math && !plain.has_mermaid);
        let all = render_markdown(
            "$x$\n\n```mermaid\nA --> B\n```\n\n```rust\nfn main() {}\n```\n",
            false,
        );
        assert!(all.has_math, "math feature missing");
        assert!(all.has_mermaid, "mermaid feature missing");
        assert!(all.has_code, "code feature missing");

        // The JSON bridge exposes the same flags (Kotlin ignores unknown keys).
        let json = render_markdown_json("$x$\n", false);
        let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(value["has_math"], true);
        assert_eq!(value["has_mermaid"], false);
        assert_eq!(value["has_code"], false);
    }

    #[test]
    fn mobile_theme_and_word_wrap_hooks_are_present() {
        let page = html("text");
        assert!(page.contains("data-wrap=\"0\""), "{page}");
        assert!(page.contains("qmdvSetWordWrap"), "{page}");
        assert!(page.contains("qmdvCurrentHeading"), "{page}");
        assert!(page.contains("qmdvApplyTheme"), "{page}");
        assert!(page.contains("html[data-theme=\"amoled\"]"), "{page}");
        assert!(
            page.contains("html[data-wrap=\"1\"] pre.qmdv-code code"),
            "{page}"
        );
        assert!(page.contains("scroll-margin-top: 44px"), "{page}");
        assert!(page.contains("qmdv-chapter"), "{page}");
        assert!(page.contains("qmdvSetChapterBadge"), "{page}");
    }

    #[test]
    fn mermaid_pages_bundle_the_lightbox_and_its_controls() {
        // Plain documents still get the (inert) lightbox script but never the
        // 5.5 MB Mermaid bundle.
        let plain = html("plain text\n");
        assert!(!plain.contains("mermaid/mermaid.min.js"), "{plain}");
        assert!(plain.contains("qmdv-lightbox"), "{plain}");

        let page = html("```mermaid\nflowchart TD\n  A --> B\n```\n");
        assert!(page.contains("mermaid/mermaid.min.js"), "{page}");
        assert!(page.contains(".qmdv-lightbox"), "{page}");
        assert!(page.contains("pointerdown"), "{page}");
        assert!(page.contains("pointermove"), "{page}");
        assert!(page.contains("Escape"), "{page}");
        assert!(page.contains("data-action=\"close\""), "{page}");
        assert!(page.contains("data-action=\"reset\""), "{page}");
        assert!(page.contains("data-action=\"zoom-in\""), "{page}");
        assert!(page.contains("data-action=\"zoom-out\""), "{page}");
        assert!(page.contains("QMDV_MIN_SCALE = 0.5"), "{page}");
        assert!(page.contains("QMDV_MAX_SCALE = 5"), "{page}");
        assert!(page.contains("document.body.style.overflow"), "{page}");
        assert!(page.contains("bindDiagramLightbox"), "{page}");
        // No CDN: the lightbox only uses the bundled Mermaid script.
        assert!(!page.contains("cdn.jsdelivr.net"), "{page}");
        // Long-press selection inside code must stay possible while the copy
        // control never captures a selection.
        assert!(page.contains("-webkit-user-select: text"), "{page}");
        // Wide tables keep the scroll fade and touch panning.
        assert!(page.contains("touch-action: pan-x pan-y"), "{page}");
    }

    #[test]
    fn code_page_gutter_width_follows_the_line_count() {
        let page = render_code("a\nb\n", "x.txt", false);
        assert!(page.contains("--ln-ch: 1ch"), "{page}");
        let many = "line\n".repeat(120);
        let page = render_code(&many, "x.txt", false);
        assert!(page.contains("--ln-ch: 3ch"), "{page}");
    }

    #[test]
    fn fixtures_render_without_losing_content() {
        let sample3 = html(include_str!("../../../fixtures/sample3.md"));
        assert!(sample3.contains("markdown-alert-note"));
        assert!(sample3.contains("<table>"));
        assert!(sample3.contains("qmdv-footnote-ref"));

        let sample5 = html(include_str!("../../../fixtures/sample5.md"));
        assert!(sample5.contains("qmdv-math-block"));
        assert!(sample5.contains("qmdv-math-inline"));

        let sample6 = html(include_str!("../../../fixtures/sample6.md"));
        assert!(sample6.contains("class=\"mermaid\""));
    }
}
