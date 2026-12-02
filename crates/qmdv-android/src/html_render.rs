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
//! * Code highlighting uses `qmdv-highlight` and is emitted as inline coloured
//!   `<span>`s (no CSS classes from the highlight theme, so the output stays
//!   stable offline).
//!
//! The module is window-free and fully unit tested on the host.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

use qmdv_core::doc::{AlertKind, Align, Block, BlockKind, Document, Inline, ListItem};
use qmdv_core::lines::LineSource;
use qmdv_core::links::{classify_link, LinkTarget};
use qmdv_highlight::{
    Highlighter, LineHighlighter, StyledSpan, MAX_CHECKPOINT_FILE_BYTES, TAB_WIDTH,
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
        dark,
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

    RenderResult {
        html: page_html(&body, dark, "qmdv-markdown-page"),
        toc,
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
/// Shape: `{"html":"…","toc":[{"level":1,"text":"…","slug":"…"}]}`.
pub fn render_markdown_json(markdown: &str, dark: bool) -> String {
    let result = render_markdown(markdown, dark);
    serde_json::to_string(&result).unwrap_or_else(|_| "{\"html\":\"\",\"toc\":[]}".to_owned())
}

/// Render a source file as a line-numbered, syntax-highlighted HTML page.
pub fn render_code(source: &str, filename: &str, dark: bool) -> String {
    let lines = LineSource::from_text(source);
    let total = lines.line_count();
    let limit = total.min(MAX_RENDER_LINES);
    let bytes = source.len();

    // One forward pass: the incremental highlighter is driven line by line, so
    // highlighting `limit` lines costs O(limit) regardless of the file size.
    // (`HighlightJob::spans_for_line` would re-parse from the nearest
    // checkpoint for every line, i.e. O(limit x checkpoint interval).)
    let mut line_highlighter = if bytes <= MAX_CHECKPOINT_FILE_BYTES {
        let highlighter = Highlighter::global();
        let syntax = highlighter.syntax_for_path(Path::new(filename));
        Some(highlighter.line_highlighter(syntax, dark))
    } else {
        None
    };

    let mut body = String::with_capacity(bytes.min(256 * 1024) + 1024);
    body.push_str("<div class=\"qmdv-code-file-wrap\">\n");
    body.push_str("<div class=\"qmdv-file-header\">");
    if !filename.is_empty() {
        write!(
            body,
            "<span class=\"qmdv-code-title\">{}</span>",
            escape_html(filename)
        )
        .ok();
    }
    body.push_str(
        "<button class=\"qmdv-copy\" type=\"button\" onclick=\"qmdvCopyFile()\" \
         aria-label=\"コピー\" title=\"コピー\">",
    );
    body.push_str(COPY_ICON_SVG);
    body.push_str("</button>");
    body.push_str("</div>\n");
    body.push_str("<pre class=\"qmdv-code qmdv-code-file\">");
    for index in 0..limit {
        body.push_str("<span class=\"code-line\"><span class=\"ln\">");
        write!(body, "{}", index + 1).ok();
        body.push_str("</span><span class=\"lc\">");
        match line_highlighter.as_mut() {
            Some(highlighter) => push_highlighted_line(&mut body, &lines, highlighter, index),
            None => body.push_str(&escape_html(lines.line(index).unwrap_or(""))),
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

    page_html(&body, dark, "qmdv-code-page")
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
        .into_iter()
        .filter(|item| {
            document
                .blocks
                .get(item.block)
                .is_some_and(|block| block.start_line > 0)
        })
        .map(|item| TocItem {
            level: item.level,
            text: item.text,
            slug: item.slug,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// HTML rendering
// ---------------------------------------------------------------------------

struct HtmlRenderer {
    highlighter: Highlighter,
    dark: bool,
    /// Top-level block index -> footnote number (for `<li id="fn-N">`).
    footnote_blocks: HashMap<usize, usize>,
}

impl HtmlRenderer {
    fn render_blocks(&mut self, blocks: &[Block], out: &mut String, top_level: bool) {
        for (index, block) in blocks.iter().enumerate() {
            let footnote = if top_level {
                self.footnote_blocks.get(&index).copied()
            } else {
                None
            };
            self.render_block(block, footnote, out);
        }
    }

    fn render_block(&mut self, block: &Block, footnote: Option<usize>, out: &mut String) {
        match &block.kind {
            BlockKind::Heading {
                level,
                inlines,
                slug,
            } => {
                let level = (*level).clamp(1, 6);
                write!(out, "<h{level} id=\"{}\">", escape_html(slug)).ok();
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
                writeln!(
                    out,
                    "<div class=\"qmdv-math-block\" data-tex=\"{}\">{}</div>",
                    escape_html(tex),
                    escape_html(tex)
                )
                .ok();
            }
            BlockKind::Mermaid { source } => {
                writeln!(out, "<div class=\"mermaid\">{}</div>", escape_html(source)).ok();
            }
            BlockKind::Rule => out.push_str("<hr>\n"),
            BlockKind::RawHtml { text } => {
                // Never interpolate raw HTML: unknown mark-up is shown verbatim
                // as escaped text, exactly like a browser would show a broken
                // tag but without ever executing it.
                writeln!(
                    out,
                    "<pre class=\"qmdv-raw-html\"><code>{}</code></pre>",
                    escape_html(text)
                )
                .ok();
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
        let source = LineSource::from_text(text);
        let total = source.line_count();
        let limit = total.min(MAX_RENDER_LINES);

        // The header (file name / language / copy button) is a sibling of
        // `<pre>`, never inside it: copying `pre code` must not include it.
        out.push_str("<div class=\"qmdv-code-block\">\n<div class=\"qmdv-code-header\">");
        if let Some(filename) = filename.filter(|name| !name.is_empty()) {
            write!(
                out,
                "<span class=\"qmdv-code-title\">{}</span>",
                escape_html(filename)
            )
            .ok();
        }
        write!(
            out,
            "<span class=\"qmdv-code-lang\">{}</span>",
            escape_html(if lang.is_empty() { "text" } else { lang })
        )
        .ok();
        out.push_str(
            "<button class=\"qmdv-copy\" type=\"button\" onclick=\"qmdvCopyCode(this)\" \
             aria-label=\"コピー\" title=\"コピー\">",
        );
        out.push_str(COPY_ICON_SVG);
        out.push_str("</button>");
        out.push_str("</div>\n<pre class=\"qmdv-code\"><code");
        if !lang.is_empty() {
            write!(out, " class=\"language-{}\"", escape_html(lang)).ok();
        }
        out.push('>');

        if text.len() <= MAX_HIGHLIGHTED_CODE_BLOCK_BYTES {
            let syntax = self.highlighter.syntax_for_token(lang);
            let mut highlighter = self.highlighter.line_highlighter(syntax, self.dark);
            for index in 0..limit {
                if index > 0 {
                    out.push('\n');
                }
                push_highlighted_line(out, &source, &mut highlighter, index);
            }
        } else {
            for index in 0..limit {
                if index > 0 {
                    out.push('\n');
                }
                out.push_str(&escape_html(source.line(index).unwrap_or("")));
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
            Inline::Text(text) => out.push_str(&escape_html(text)),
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
                write!(out, "<code>{}</code>", escape_html(code)).ok();
            }
            Inline::Link { url, children, .. } => self.render_link(url, children, out),
            Inline::Image {
                url, alt, width, ..
            } => self.render_image(url, alt, *width, out),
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
            Inline::Math { display, tex } => {
                let class = if *display {
                    "qmdv-math-block"
                } else {
                    "qmdv-math-inline"
                };
                write!(
                    out,
                    "<span class=\"{class}\" data-tex=\"{}\">{}</span>",
                    escape_html(tex),
                    escape_html(tex)
                )
                .ok();
            }
            Inline::FootnoteReference { number, .. } => {
                write!(
                    out,
                    "<sup class=\"qmdv-footnote-ref\">\
                     <a id=\"fnref-{number}\" href=\"#fn-{number}\">{number}</a></sup>"
                )
                .ok();
            }
            Inline::RawHtml(text) => out.push_str(&escape_html(text)),
        }
    }

    fn render_link(&mut self, url: &str, children: &[Inline], out: &mut String) {
        match classify_link(url, Path::new("")) {
            LinkTarget::Anchor(fragment) => {
                write!(
                    out,
                    "<a class=\"qmdv-anchor-link\" href=\"#{}\">",
                    escape_html(&fragment)
                )
                .ok();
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
                write!(
                    out,
                    "<a href=\"{}\" rel=\"noopener noreferrer\" referrerpolicy=\"no-referrer\">",
                    escape_html(&external)
                )
                .ok();
                self.render_inlines(children, out);
                out.push_str("</a>");
            }
            LinkTarget::File(path) => {
                // SAF documents cannot be navigated to from the WebView, so the
                // path is only kept as inert metadata for a future in-app open.
                // A `<span>` (rather than `href="#"`) avoids a jump to the top.
                write!(
                    out,
                    "<span class=\"qmdv-file-link\" data-path=\"{}\">",
                    escape_html(&path.to_string_lossy())
                )
                .ok();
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
                write!(
                    out,
                    "<span class=\"qmdv-image\" role=\"img\" alt=\"{}\" data-src=\"{}\"",
                    escape_html(alt),
                    escape_html(&path.to_string_lossy())
                )
                .ok();
                if let Some(width) = width {
                    write!(out, " data-width=\"{width}\"").ok();
                }
                write!(out, ">{}</span>", escape_html(alt)).ok();
            }
            _ => {
                write!(
                    out,
                    "<span class=\"qmdv-image-blocked\" title=\"外部画像は読み込みません\">[画像: {}]</span>",
                    escape_html(alt)
                )
                .ok();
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
/// The caller's [`LineHighlighter`] must be advanced in source order: this is
/// the single forward pass that replaces the per-line checkpoint re-parsing of
/// `HighlightJob::spans_for_line`.
fn push_highlighted_line(
    out: &mut String,
    source: &LineSource,
    highlighter: &mut LineHighlighter<'_>,
    index: usize,
) {
    let display = source
        .display_line(index, TAB_WIDTH)
        .unwrap_or(std::borrow::Cow::Borrowed(""));
    let spans = highlighter.highlight_line(&display);
    push_spans(out, &display, &spans);
}

fn push_spans(out: &mut String, line: &str, spans: &[StyledSpan]) {
    if spans.is_empty() {
        out.push_str(&escape_html(line));
        return;
    }
    // Generic colouring (plain text / unknown languages) deliberately leaves
    // unstyled gaps between tokens, so emit the text between spans as plain
    // escaped HTML instead of dropping it.
    let mut covered = 0usize;
    for span in spans {
        let start = snap_boundary(line, span.range.start);
        let end = snap_boundary(line, span.range.end);
        if start > covered {
            out.push_str(&escape_html(&line[covered..start]));
            covered = start;
        }
        if end <= covered {
            continue;
        }
        let text = &line[covered.max(start)..end];
        let mut style = String::with_capacity(48);
        write!(
            style,
            "color:#{:02x}{:02x}{:02x}",
            span.style.fg.r, span.style.fg.g, span.style.fg.b
        )
        .ok();
        if span.style.bold {
            style.push_str(";font-weight:bold");
        }
        if span.style.italic {
            style.push_str(";font-style:italic");
        }
        if span.style.underline {
            style.push_str(";text-decoration:underline");
        }
        write!(
            out,
            "<span style=\"{}\">{}</span>",
            style,
            escape_html(text)
        )
        .ok();
        covered = end;
    }
    if covered < line.len() {
        out.push_str(&escape_html(&line[covered..]));
    }
}

/// Clamp `byte` to `line` and snap it down to a character boundary.
fn snap_boundary(line: &str, mut byte: usize) -> usize {
    byte = byte.min(line.len());
    while byte > 0 && !line.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// HTML-escape text for both element content and quoted attribute values.
///
/// Escaping the five significant characters is enough because every rendered
/// string ends up inside either an element body or a double-quoted attribute;
/// no raw HTML from the document is ever emitted.
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Page shell (CSS + bundled Mermaid/KaTeX scripts)
// ---------------------------------------------------------------------------

fn page_html(body: &str, dark: bool, body_class: &str) -> String {
    let mut html = String::with_capacity(body.len() + STYLE.len() + SCRIPT.len() + 4096);
    html.push_str("<!DOCTYPE html>\n<html lang=\"ja\" data-theme=\"");
    html.push_str(if dark { "dark" } else { "light" });
    html.push_str("\">\n<head>\n<meta charset=\"utf-8\">\n");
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
    html.push_str("<link rel=\"stylesheet\" href=\"katex/katex.min.css\">\n<style>\n");
    html.push_str(STYLE);
    html.push_str("</style>\n</head>\n<body class=\"");
    html.push_str(body_class);
    html.push_str("\">\n<main class=\"markdown-body\">\n");
    html.push_str(body);
    html.push_str("\n</main>\n");
    html.push_str("<script src=\"katex/katex.min.js\"></script>\n");
    html.push_str("<script src=\"mermaid/mermaid.min.js\"></script>\n<script>\n");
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
}
pre.qmdv-code code { white-space: pre; }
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
    width: 24px;
    height: 22px;
    margin-left: auto;
    padding: 0;
    color: var(--muted);
    background: transparent;
    border: 1px solid var(--border);
    border-radius: 6px;
    font-family: inherit;
    font-size: 11px;
    line-height: 1.4;
    cursor: pointer;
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
.qmdv-table-wrap { overflow-x: auto; margin: 0 0 16px; }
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
summary { cursor: pointer; font-weight: 600; margin-bottom: 8px; }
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
.qmdv-math-inline { white-space: nowrap; }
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
    min-width: 3.4em;
    padding: 0 10px 0 6px;
    text-align: right;
    color: var(--muted);
    border-right: 1px solid var(--border-muted);
    user-select: none;
    -webkit-user-select: none;
}
.qmdv-code-file .lc {
    flex: 1 1 auto;
    padding: 0 12px;
    white-space: pre;
}
.qmdv-code-file .code-line:target { background: var(--mark-bg); }
::selection { background: rgba(84, 174, 255, 0.4); }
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
  function renderDiagrams(theme) {
    if (!window.mermaid || diagrams.length === 0) { return; }
    var gen = ++renderGen;
    try {
      mermaid.initialize({
        startOnLoad: false,
        securityLevel: "strict",
        theme: theme,
        htmlLabels: false,
        fontFamily: "inherit"
      });
    } catch (error) {
      return;
    }
    var index = 0;
    function next() {
      if (gen !== renderGen || index >= diagrams.length) { return; }
      var el = diagrams[index++];
      var src = el.getAttribute("data-src") || "";
      var id = "qmdv-mermaid-" + (diagramSequence++);
      try {
        Promise.resolve(mermaid.render(id, src)).then(function (out) {
          if (gen !== renderGen) { return; }
          el.innerHTML = (typeof out === "string") ? out : ((out && out.svg) || "");
          el.classList.add("qmdv-diagram-ready");
          next();
        }).catch(function () {
          if (gen !== renderGen) { return; }
          el.textContent = src;
          el.classList.add("qmdv-diagram-error");
          next();
        });
      } catch (error) {
        if (gen !== renderGen) { return; }
        el.textContent = src;
        next();
      }
    }
    next();
  }

  function isDark() {
    return root.getAttribute("data-theme") === "dark";
  }

  window.qmdvApplyTheme = function (dark) {
    var theme = dark ? "dark" : "light";
    if (root.getAttribute("data-theme") === theme) { return; }
    root.setAttribute("data-theme", theme);
    for (var i = 0; i < diagrams.length; i++) {
      var src = diagrams[i].getAttribute("data-src");
      if (src !== null) {
        diagrams[i].textContent = src;
        diagrams[i].classList.remove("qmdv-diagram-ready");
        diagrams[i].classList.remove("qmdv-diagram-error");
      }
    }
    renderDiagrams(dark ? "dark" : "default");
  };

  window.qmdvScrollToAnchor = function (slug) {
    var el = document.getElementById(slug);
    if (!el) { return false; }
    el.scrollIntoView({ block: "start" });
    return true;
  };

  renderMath();
  renderDiagrams(isDark() ? "dark" : "default");
})();
"#;

#[cfg(test)]
mod tests {
    use super::{
        is_binary_bytes, is_markdown_filename, render_code, render_markdown, render_markdown_json,
        MAX_MARKDOWN_BYTES, MAX_RENDER_LINES,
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
        assert!(rendered.contains("style=\"color:#"), "{rendered}");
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
        assert!(page.contains("style=\"color:#"), "{page}");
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
        assert!(page.contains("style=\"color:#"), "no highlighted spans");
        assert!(
            !page.contains("<p class=\"qmdv-truncated\">"),
            "unexpected truncation"
        );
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
    fn page_references_bundled_assets_and_locks_network_down() {
        let page = html("text");
        assert!(page.contains("katex/katex.min.css"));
        assert!(page.contains("katex/katex.min.js"));
        assert!(page.contains("mermaid/mermaid.min.js"));
        assert!(page.contains("default-src 'none'"));
        assert!(page.contains("connect-src 'none'"));
        assert!(page.contains("data-theme=\"light\""));
        assert!(render_markdown("x", true)
            .html
            .contains("data-theme=\"dark\""));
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
