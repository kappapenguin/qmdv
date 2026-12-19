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
//! * Images are rendered as placeholders. Remote `http(s)` images carry only
//!   `data-remote-src` (never a direct `src`); the Android host validates and
//!   proxies them through a pinned `/remote-media/<token>` URL only when the
//!   setting is enabled. Local paths become `data-src` placeholders, and
//!   dangerous schemes stay inert `qmdv-image-blocked` text.
//! * Code highlighting uses `qmdv-highlight` and is emitted as `hl-N` spans
//!   backed by a page-local stylesheet, so light/dark/AMOLED switching is a
//!   pure CSS change (no re-render, no network, no theme CSS files).
//!
//! The module is window-free and fully unit tested on the host.

mod code;
mod markdown;
#[cfg(test)]
mod tests;

use std::fmt::Write as _;
use std::path::Path;

use qmdv_core::doc::Document;
use qmdv_core::lines::LineSource;
use qmdv_core::settings::{TAB_WIDTH_DEFAULT, sanitize_tab_width};
use qmdv_highlight::{Highlighter, MAX_CHECKPOINT_FILE_BYTES};
use serde::Serialize;

pub use code::MAX_CELL_ALIGN_SPANS;
use code::{
    CellAlignment, StyleRegistry, push_cell_aligned, push_highlighted_line, wants_cell_alignment,
};
use markdown::HtmlRenderer;

/// Embedded viewer stylesheet (externalised for readability and tooling).
const STYLE: &str = include_str!("assets/viewer.css");

/// Embedded viewer script (externalised for readability and tooling).
const SCRIPT: &str = include_str!("assets/viewer.js");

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

/// Hard cap on HTML bytes emitted into one Markdown page body (8 MiB).
///
/// A 4 MiB Markdown source can expand without bound when it contains many
/// inline elements (e.g. hundreds of thousands of inline images), so the
/// renderer stops at a safe node boundary, closes open tags and appends the
/// same truncation banner style used by the block limit.
pub const MAX_RENDER_HTML_BYTES: usize = 8 * 1024 * 1024;

/// Maximum Markdown source size accepted by [`render_markdown`] (4 MiB).
///
/// The parsed AST, the generated HTML and the WebView's DOM all live in the
/// app heap at the same time, so an unbounded input can OOM a low-memory
/// device. Larger documents are cut at a UTF-8 character boundary and the page
/// starts with an explicit truncation banner.
pub const MAX_MARKDOWN_BYTES: usize = 4 * 1024 * 1024;

/// Maximum displayed length of a code-fence file name / language label.
///
/// The fence info string itself is bounded by [`MAX_MARKDOWN_BYTES`], but
/// echoing a multi-megabyte label would expand to up to 6x its size in HTML.
/// Labels are clamped to this many bytes on a character boundary first.
const MAX_CODE_FENCE_LABEL_BYTES: usize = 256;

/// Room kept free for the closing tags and truncation banner of a code block
/// so an early stop always leaves balanced markup inside the byte cap.
const CODE_BLOCK_TAIL_RESERVE: usize = 512;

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
    tab_width: usize,
}

/// Version string reported to the Android UI.
pub fn version() -> &'static str {
    qmdv_core::VERSION
}

/// Render Markdown to a complete HTML page and extract its outline (default tab width 4).
pub fn render_markdown(markdown: &str, dark: bool) -> RenderResult {
    render_markdown_with_tab_width(markdown, dark, TAB_WIDTH_DEFAULT)
}

/// Render Markdown to a complete HTML page using `tab_width` for code blocks.
pub fn render_markdown_with_tab_width(
    markdown: &str,
    dark: bool,
    tab_width: usize,
) -> RenderResult {
    let tab_width = sanitize_tab_width(tab_width);
    let (markdown, truncated) = clamp_source(markdown, MAX_MARKDOWN_BYTES);
    let document = Document::parse(markdown);
    let toc = collect_toc(&document);

    let mut renderer = HtmlRenderer::new(&document, tab_width);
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
    if renderer.html_truncated {
        writeln!(
            body,
            "<p class=\"qmdv-truncated\">出力が大きすぎるため先頭 {} MiB のみ表示します</p>",
            MAX_RENDER_HTML_BYTES / (1024 * 1024)
        )
        .ok();
    } else if renderer.truncated {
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

/// Render Markdown as the JSON string consumed by `NativeBridge`.
///
/// Shape: `{"html":"…","toc":[…],"has_code":false,"has_math":false,
/// "has_mermaid":false}`.
pub fn render_markdown_json(markdown: &str, dark: bool) -> String {
    render_markdown_json_with_tab_width(markdown, dark, TAB_WIDTH_DEFAULT)
}

/// Render Markdown as JSON using `tab_width` for code blocks.
pub fn render_markdown_json_with_tab_width(markdown: &str, dark: bool, tab_width: usize) -> String {
    let result = render_markdown_with_tab_width(markdown, dark, tab_width);
    serde_json::to_string(&result).unwrap_or_else(|_| "{\"html\":\"\",\"toc\":[]}".to_owned())
}

/// Render a source file as a line-numbered, syntax-highlighted HTML page (default tab width 4).
pub fn render_code(source: &str, filename: &str, dark: bool) -> String {
    render_code_with_tab_width(source, filename, dark, TAB_WIDTH_DEFAULT)
}

/// Render a source file as HTML using `tab_width` for tab expansion.
pub fn render_code_with_tab_width(
    source: &str,
    filename: &str,
    dark: bool,
    tab_width: usize,
) -> String {
    let tab_width = sanitize_tab_width(tab_width);
    // Markdown と同じ 4MiB 上限をコードページにも適用する。Kotlin 側は上限より
    // 数バイト多く読むため、超過時は UTF-8 境界で切り詰めてバナーを表示する
    //（以前は行数上限だけで、行数が少ない巨大ファイルは黙って切れていた）。
    let (source, truncated) = clamp_source(source, MAX_MARKDOWN_BYTES);
    let display_filename = clamp_label(filename, MAX_CODE_FENCE_LABEL_BYTES);
    let lines = LineSource::from_text(source);
    let total = lines.line_count();
    let limit = total.min(MAX_RENDER_LINES);
    let bytes = source.len();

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

    // Build the header (wrapper + file header + <pre> open) first so its bytes,
    // including the clamped/escaped filename, are charged against
    // MAX_RENDER_HTML_BYTES before any code line is considered.
    let header = build_code_page_header(display_filename, total);
    let mut html_truncated = body
        .len()
        .saturating_add(header.len())
        .saturating_add(CODE_BLOCK_TAIL_RESERVE)
        > MAX_RENDER_HTML_BYTES;
    body.push_str(&header);
    if !html_truncated {
        html_truncated = append_code_page_lines(
            &mut body,
            &lines,
            source,
            filename,
            limit,
            tab_width,
            &mut styles,
        );
    }

    body.push_str("</pre>\n");
    if html_truncated {
        writeln!(
            body,
            "<p class=\"qmdv-truncated\">出力が大きすぎるため先頭 {} MiB のみ表示します</p>",
            MAX_RENDER_HTML_BYTES / (1024 * 1024)
        )
        .ok();
    } else if total > limit {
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
            tab_width,
            ..PageFeatures::default()
        },
        &styles.css(),
    )
}

fn build_code_page_header(display_filename: &str, total: usize) -> String {
    let mut header = String::new();
    header.push_str("<div class=\"qmdv-code-file-wrap\">\n");
    header.push_str("<div class=\"qmdv-file-header\">");
    if !display_filename.is_empty() {
        header.push_str("<span class=\"qmdv-code-title\">");
        push_escaped(&mut header, display_filename);
        header.push_str("</span>");
    }
    header.push_str(
        "<button class=\"qmdv-copy\" type=\"button\" onclick=\"qmdvCopyFile()\" \
         aria-label=\"コピー\" title=\"コピー\">",
    );
    header.push_str(COPY_ICON_SVG);
    header.push_str("</button>");
    header.push_str("</div>\n");
    // The gutter width follows the total line count so five-digit files do not
    // push the code to the right on every line. Count digits without building a
    // temporary String for the line number.
    let gutter_digits = decimal_digits(total.max(1));
    write!(
        header,
        "<pre class=\"qmdv-code qmdv-code-file\" style=\"--ln-ch: {gutter_digits}ch\">"
    )
    .ok();
    header
}

fn append_code_page_lines(
    body: &mut String,
    lines: &LineSource,
    source: &str,
    filename: &str,
    limit: usize,
    tab_width: usize,
    styles: &mut StyleRegistry,
) -> bool {
    // One forward pass: the incremental highlighter is driven line by line, so
    // highlighting `limit` lines costs O(limit) regardless of the file size.
    // (`HighlightJob::spans_for_line` would re-parse from the nearest
    // checkpoint for every line, i.e. O(limit x checkpoint interval).)
    //
    // Both palettes are advanced together so every token gets a class that
    // resolves to a light and a dark colour: the WebView can then switch theme
    // by flipping `data-theme` instead of re-rendering the whole page.
    let mut cell_spans_used = 0usize;
    let mut cell_align = CellAlignment::new(wants_cell_alignment(source), &mut cell_spans_used);
    let mut highlighters = if source.len() <= MAX_CHECKPOINT_FILE_BYTES {
        let highlighter = Highlighter::global();
        let syntax = highlighter.syntax_for_path(Path::new(filename));
        Some((
            highlighter.line_highlighter(syntax, false),
            highlighter.line_highlighter(syntax, true),
        ))
    } else {
        None
    };

    for index in 0..limit {
        let remaining = MAX_RENDER_HTML_BYTES.saturating_sub(body.len());
        if remaining <= CODE_BLOCK_TAIL_RESERVE {
            return true;
        }
        let mut line_budget = remaining - CODE_BLOCK_TAIL_RESERVE;
        body.push_str("<span class=\"code-line\"><span class=\"ln\">");
        write!(body, "{}", index + 1).ok();
        body.push_str("</span><span class=\"lc\">");
        let display = lines
            .display_line(index, tab_width)
            .unwrap_or(std::borrow::Cow::Borrowed(""));
        let complete = match highlighters.as_mut() {
            Some((light, dark_spans)) => push_highlighted_line(
                body,
                &display,
                light,
                dark_spans,
                styles,
                &mut cell_align,
                &mut line_budget,
            ),
            None => push_cell_aligned(body, &display, &mut cell_align, &mut line_budget),
        };
        body.push_str("</span></span>");
        if !complete {
            return true;
        }
    }
    false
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

/// Clamp a displayed code-fence label to `max_bytes` on a UTF-8 boundary.
fn clamp_label(label: &str, max_bytes: usize) -> &str {
    clamp_source(label, max_bytes).0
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

fn decimal_digits(mut value: usize) -> usize {
    let mut digits = 1;
    while value >= 10 {
        value /= 10;
        digits += 1;
    }
    digits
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

/// Append `text` escaped while spending from `budget`. Returns `false` (after
/// a complete UTF-8 character / entity) when the text did not fit.
fn push_escaped_budgeted(out: &mut String, text: &str, budget: &mut usize) -> bool {
    if text.len().saturating_mul(6) <= *budget {
        let before = out.len();
        push_escaped(out, text);
        *budget -= out.len() - before;
        return true;
    }
    for ch in text.chars() {
        let entity = match ch {
            '&' => Some("&amp;"),
            '<' => Some("&lt;"),
            '>' => Some("&gt;"),
            '"' => Some("&quot;"),
            '\'' => Some("&#39;"),
            _ => None,
        };
        let len = entity.map_or_else(|| ch.len_utf8(), str::len);
        if len > *budget {
            return false;
        }
        match entity {
            Some(entity) => out.push_str(entity),
            None => out.push(ch),
        }
        *budget -= len;
    }
    true
}

/// Append `text` escaped while keeping the escaped output within `budget`
/// bytes. Returns `false` (after a complete UTF-8 character) when the text did
/// not fully fit; never splits a character or an HTML entity.
fn push_escaped_limited(out: &mut String, text: &str, budget: usize) -> bool {
    let mut used = 0usize;
    for ch in text.chars() {
        let entity = match ch {
            '&' => Some("&amp;"),
            '<' => Some("&lt;"),
            '>' => Some("&gt;"),
            '"' => Some("&quot;"),
            '\'' => Some("&#39;"),
            _ => None,
        };
        let len = entity.map_or_else(|| ch.len_utf8(), str::len);
        if used.saturating_add(len) > budget {
            return false;
        }
        match entity {
            Some(entity) => out.push_str(entity),
            None => out.push(ch),
        }
        used += len;
    }
    true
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
    html.push_str("\" data-wrap=\"0\" data-breaks=\"0\" data-page-width=\"auto\"");
    if features.has_code {
        html.push_str(" data-code=\"1\"");
    }
    let tab_width = sanitize_tab_width(features.tab_width);
    if tab_width != TAB_WIDTH_DEFAULT {
        write!(html, " style=\"--tab-size:{tab_width}\"").ok();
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
